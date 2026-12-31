use super::*;
use gpui::AnyElement;
use serde::Deserialize;

#[derive(Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Flow {
    title: String,
    #[serde(alias = "command")]
    cmd: String,
    #[serde(alias = "prompt")]
    task: String,
    cli: String,
    agents: Vec<String>,
    role: String,
}

fn safe(s: &str) -> bool {
    s.len() <= 8192
        && !s
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
}
fn replayable(s: &str) -> bool {
    !s.trim().is_empty()
        && s != "Komut"
        && !s.contains("[gizli]")
        && safe(s)
        && crate::sharing::mask(s) == s
}

impl Flow {
    fn parse(title: &str, v: &Value) -> Result<Self, String> {
        let mut flow: Self = serde_json::from_value(v.clone()).map_err(|e| e.to_string())?;
        if flow.title.is_empty() {
            flow.title = title.into();
        }
        for title in [title, flow.title.as_str()] {
            if !safe(title)
                || crate::sharing::mask(title) != title
                || title.trim().is_empty()
                || title.len() > 120
            {
                return Err("Geçersiz iş akışı adı".into());
            }
        }
        if flow.cmd.is_empty() == flow.task.is_empty()
            || flow.template().trim().is_empty()
            || !safe(&flow.cmd)
            || !safe(&flow.task)
        {
            return Err("Tek satırlık cmd veya task gerekli".into());
        }
        if !flow.cli.is_empty() {
            flow.agents.insert(0, flow.cli.clone());
        }
        if !flow.cmd.is_empty() {
            if !flow.agents.is_empty() || !flow.role.is_empty() || !replayable(&flow.cmd) {
                return Err("Komut şablonunu kontrol et".into());
            }
        } else {
            if flow.agents.is_empty() {
                flow.agents.push("Antigravity".into());
            }
            if flow.role.is_empty() {
                flow.role = if flow.agents[0] == "ComfyUI" {
                    "art"
                } else {
                    "review"
                }
                .into();
            }
            if !jobs::ROLES.contains(&flow.role.as_str())
                || flow.agents.iter().enumerate().any(|(i, c)| {
                    !jobs::TARGETS.contains(&c.as_str()) || flow.agents[..i].contains(c)
                })
            {
                return Err("Ajan adı veya rol geçersiz".into());
            }
        }
        flow.params()?;
        Ok(flow)
    }
    fn template(&self) -> &str {
        if self.cmd.is_empty() {
            &self.task
        } else {
            &self.cmd
        }
    }
    fn params(&self) -> Result<Vec<(String, String)>, String> {
        let mut params = vec![];
        let mut tail = self.template();
        while let Some((before, rest)) = tail.split_once("{{") {
            let (name, next) = rest.split_once("}}").ok_or("Kapanmamış parametre")?;
            if before.contains("}}")
                || name.is_empty()
                || name.len() > 48
                || !name.chars().all(|c| c.is_alphanumeric() || c == '_')
            {
                return Err("Geçersiz parametre".into());
            }
            // PowerShell values are inserted as entire single-quoted arguments.
            if !self.cmd.is_empty()
                && (self.cmd.contains(['\'', '"', '`', '‘', '’', '“', '”'])
                    || !before.ends_with(' ')
                    || (!next.is_empty() && !next.starts_with(' ')))
            {
                return Err("Komut parametreleri tırnaksız ve ayrı argüman olmalı".into());
            }
            if !params.iter().any(|(k, _)| k == name) {
                params.push((name.to_string(), String::new()));
            }
            tail = next;
        }
        if tail.contains("}}") || params.len() > 12 {
            return Err("En fazla 12 parametre kullan".into());
        }
        Ok(params)
    }
}

pub fn merge(out: &mut Value, items: &Value) -> Result<(), String> {
    let mut add = |name: &str, v: &Value| -> Result<(), String> {
        if v.is_null() {
            out.as_object_mut().unwrap().remove(name);
        } else {
            Flow::parse(name, v).map_err(|e| format!("workflows · {name} · {e}"))?;
            out[name] = v.clone();
        }
        Ok(())
    };
    match items {
        Value::Object(rows) => {
            for (key, v) in rows {
                add(key, v)?;
            }
        }
        Value::Array(rows) => {
            for v in rows {
                add(v["title"].as_str().ok_or("workflows.title eksik")?, v)?;
            }
        }
        _ => return Err("workflows bir nesne veya liste olmalı".into()),
    }
    Ok(())
}

#[derive(Clone)]
enum Action {
    Tool(&'static str),
    Layout(usize),
    Session(u64),
    Flow(Flow),
    History(String, Option<i32>),
}

#[derive(Default)]
pub struct Palette {
    pub open: bool,
    project: String,
    history: bool,
    result_filter: usize,
    items: Vec<(String, Action)>,
    query: String,
    index: usize,
    flow: Option<Flow>,
    fields: Vec<(String, String)>,
    focus: usize,
    pending: Option<(u64, Instant, String)>,
    error: String,
}

impl Palette {
    fn matches(&self) -> Vec<usize> {
        let q = self.query.to_lowercase();
        self.items
            .iter()
            .enumerate()
            .filter_map(|(i, (label, action))| {
                let fits = match (self.result_filter, action) {
                    (1, Action::History(_, code)) => *code == Some(0),
                    (2, Action::History(_, code)) => code.is_some_and(|n| n != 0),
                    _ => true,
                };
                (fits && label.to_lowercase().contains(&q)).then_some(i)
            })
            .collect()
    }
    fn preview(&self) -> Result<String, String> {
        let flow = self.flow.as_ref().ok_or("İş akışı seç")?;
        if self.fields.is_empty() {
            return replayable(flow.template())
                .then(|| flow.template().to_string())
                .ok_or_else(|| "Gizli veya geçersiz içerik".into());
        }
        let mut text = String::new();
        let mut tail = flow.template();
        while let Some((before, rest)) = tail.split_once("{{") {
            let (name, next) = rest.split_once("}}").ok_or("Parametre hatası")?;
            let value = &self
                .fields
                .iter()
                .find(|(key, _)| key == name)
                .ok_or("Eksik alan")?
                .1;
            if value.trim().is_empty() {
                return Err(format!("{name} gerekli"));
            }
            text.push_str(before);
            if flow.cmd.is_empty() {
                text.push_str(value);
            } else {
                if value.contains(['‘', '’', '‚', '‛']) {
                    return Err("Düz tırnak kullan".into());
                }
                text.push_str(&format!("'{}'", value.replace('\'', "''")));
            }
            if text.len() > 8192 {
                return Err("Metin çok uzun".into());
            }
            tail = next;
        }
        text.push_str(tail);
        if !replayable(&text) {
            return Err("Gizli veya geçersiz içerik".into());
        }
        Ok(text)
    }
}

impl Native {
    pub fn open_palette(&mut self, history: bool, cx: &mut Context<Self>) {
        self.task = None;
        self.finder = false;
        self.codeview.maximized = false;
        let mut p = Palette {
            open: true,
            history,
            project: self.project(),
            ..Default::default()
        };
        if history {
            for row in crate::blocks::history(self) {
                if row.started > 253_402_300_799_999 || !replayable(&row.cmd) {
                    continue;
                }
                let time = row.started / 60000;
                let status = match row.code {
                    Some(0) => "ok".to_owned(),
                    Some(n) => format!("hata {n}"),
                    None => "?".into(),
                };
                p.items.push((
                    format!(
                        "{} {:02}:{:02} UTC  ·  {status}  ·  {}",
                        meter::utc_day(time / 1440),
                        time / 60 % 24,
                        time % 60,
                        row.cmd
                    ),
                    Action::History(row.cmd, row.code),
                ));
            }
        } else {
            for (label, id) in [
                ("PowerShell aç", "ps"),
                ("Ajanlar · Görev oluştur", "job"),
                ("Komut geçmişi  Ctrl+R", "history"),
                ("Dosya ara  Ctrl+P", "find"),
                ("Proje", "project"),
                ("Oturumlar · Sol panel", "sidebar"),
                ("IDE · Editör", "ide"),
                ("Kod ara  Ctrl+Shift+F", "search"),
                ("Son dosyalar  Ctrl+E", "recent"),
                ("Profil · İş akışlarını düzenle", "settings"),
                ("İzin kutusu", "inbox"),
                ("Değişiklikler", "changes"),
                ("Kullanım · Token ve maliyet", "meter"),
                ("Doctor · Tanılama", "doctor"),
                ("Shelbay · Güncellemeleri denetle", "updates"),
                ("Shelbay · Beta sürümlerini de denetle", "beta"),
            ] {
                p.items.push((label.into(), Action::Tool(id)));
            }
            if let Some(label) = self.update.label() {
                p.items.insert(0, (format!("Shelbay · {label}"), Action::Tool("install")));
            }
            if self.projects[self.index]["kind"] == "Unity" {
                p.items.extend([
                    ("Unity · Console".into(), Action::Tool("console")),
                    ("Unity · Hierarchy".into(), Action::Tool("hierarchy")),
                ]);
            }
            if let Some(items) = self.profile["workflows"].as_object() {
                for (key, item) in items {
                    if let Ok(f) = Flow::parse(key, item) {
                        let label = if f.title == *key {
                            key.clone()
                        } else {
                            format!("{} · {key}", f.title)
                        };
                        p.items
                            .push((format!("İş akışı · {label}"), Action::Flow(f)));
                    }
                }
            }
            for i in 0..3 {
                p.items
                    .push((format!("Düzen {} yükle", i + 1), Action::Layout(i)));
            }
            for t in &self.sessions {
                p.items.push((
                    format!("Oturum · {}", crate::sharing::mask(&t.name)),
                    Action::Session(t.id),
                ));
            }
        }
        self.palette = p;
        cx.notify();
    }
    pub fn prepare_command(&mut self, cmd: String, cx: &mut Context<Self>) {
        if !replayable(&cmd) {
            self.status = "Gizli, boş veya çok satırlı komut tekrar kullanılamaz.".into();
            cx.notify();
            return;
        }
        if !self.palette.open {
            self.open_palette(false, cx);
        }
        self.palette.fields.clear();
        self.palette.flow = Some(Flow {
            cmd,
            title: "Yeni PowerShell · Komut önizlemesi".into(),
            ..Default::default()
        });
        cx.notify();
    }
    fn choose_palette(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some((_, action)) = self.palette.items.get(i).cloned() else {
            return;
        };
        match action {
            Action::Flow(flow) => {
                self.palette.fields = flow.params().unwrap_or_default();
                self.palette.focus = 0;
                self.palette.flow = Some(flow);
            }
            Action::History(cmd, _) => self.prepare_command(cmd, cx),
            other => {
                self.palette = Default::default();
                match other {
                    Action::Session(id) => {
                        if let Some(i) = self.sessions.iter().position(|t| t.id == id) {
                            self.select(i, cx);
                        }
                    }
                    Action::Layout(i) => layouts::recall_slot(self, i, cx),
                    Action::Tool("ps") => self.start("PowerShell", cx),
                    Action::Tool("history") => self.open_palette(true, cx),
                    Action::Tool("job") => self.open_jobs(cx),
                    Action::Tool("find") => self.find(cx),
                    Action::Tool("sidebar") => self.sidebar = !self.sidebar,
                    Action::Tool("ide") => self.toggle_ide(cx),
                    Action::Tool("search") => self.open_search(false, cx),
                    Action::Tool("recent") => self.open_search(true, cx),
                    Action::Tool("settings") => self.open_file(profile::NAME, cx),
                    Action::Tool("inbox") => {
                        self.inbox = true;
                        self.select_tool(crate::tools_dock::INBOX, cx);
                    }
                    Action::Tool("changes") => self.toggle_changes(cx),
                    Action::Tool("meter") => self.show_usage(cx),
                    Action::Tool("project") => self.toggle_project(cx),
                    Action::Tool("doctor") => self.toggle_doctor(cx),
                    Action::Tool("updates") => self.check_release(true, cx),
                    Action::Tool("beta") => self.check_beta(cx),
                    Action::Tool("install") => self.download_release(cx),
                    Action::Tool("console") => self.toggle_console(cx),
                    Action::Tool("hierarchy") => self.open_unity_context("@hierarchy", cx),
                    _ => {}
                }
            }
        }
        cx.notify();
    }
    fn confirm_palette(&mut self, cx: &mut Context<Self>) {
        if self.waiting
            || self.jobs.busy
            || self.palette.pending.is_some()
            || self.palette.project != self.project()
        {
            return;
        }
        let Some(flow) = self.palette.flow.clone() else {
            return;
        };
        let text = match self.palette.preview() {
            Ok(v) if replayable(&v) => v,
            _ => {
                self.palette.error = "Önizlemeyi ve alanları kontrol et".into();
                cx.notify();
                return;
            }
        };
        if flow.cmd.is_empty() {
            self.palette = Default::default();
            self.workflow_job(text, &flow.agents, &flow.role, cx);
        } else {
            let n = self.sessions.len();
            self.start("PowerShell", cx);
            if self.sessions.len() == n + 1 {
                self.palette = Palette {
                    open: true,
                    project: self.project(),
                    pending: Some((self.seq, Instant::now(), text)),
                    ..Default::default()
                };
            } else {
                self.palette.error = self.status.clone();
            }
        }
        cx.notify();
    }
    pub fn pump_palette(&mut self, cx: &mut Context<Self>) {
        let Some((id, at, _)) = &self.palette.pending else {
            return;
        };
        let session = self.sessions.get(self.active);
        if !self.palette.open
            || self.palette.project != self.project()
            || at.elapsed() > Duration::from_secs(10)
            || self.waiting
            || !session.is_some_and(|s| {
                s.id == *id
                    && s.project == self.index
                    && s.shell.integrated
                    && !s.alert
                    && !s.ended
                    && !s.shell.running
                    && !self.detached.contains_key(id)
            })
        {
            self.status = "Yeni PowerShell hazır değil. Komut aktarılmadı.".into();
        } else {
            let s = session.unwrap();
            if s.shell.code.is_none() || !s.screen.screen().contents().trim_end().ends_with('>') {
                return;
            }
            let (id, _, text) = self.palette.pending.take().unwrap();
            self.status = match self.call("input", json!([id, text])) {
                Ok(_) => "Komut hazır · Düzenle veya Enter ile çalıştır".into(),
                Err(e) => e,
            };
        }
        self.palette = Default::default();
        cx.notify();
    }
    pub fn palette_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let k = &ev.keystroke;
        let key = k.key.as_str();
        let m = k.modifiers;
        if self.palette.pending.is_some() {
            if key == "escape" {
                self.palette = Default::default();
                cx.notify();
            }
            return true;
        }
        if m.control && !m.alt && ((m.shift && key == "p") || (!m.shift && key == "r")) {
            if !self.waiting && !ev.is_held {
                self.open_palette(key == "r", cx);
            }
            return true;
        }
        if !self.palette.open {
            return false;
        }
        if self.waiting {
            return true;
        }
        let p = &mut self.palette;
        let edit = p.flow.is_some();
        p.error.clear();
        match key {
            "escape" => {
                if edit {
                    p.flow = None;
                    p.fields.clear();
                } else {
                    *p = Default::default();
                }
            }
            "enter" if !ev.is_held => {
                if edit {
                    if m.control {
                        self.confirm_palette(cx);
                    }
                } else if let Some(i) = p.matches().get(p.index) {
                    self.choose_palette(*i, cx);
                }
            }
            "tab" if !edit && p.history => {
                p.result_filter = (p.result_filter + if m.shift { 2 } else { 1 }) % 3;
                p.index = 0;
            }
            "tab" if edit && !p.fields.is_empty() => {
                let n = p.fields.len();
                p.focus = (p.focus + if m.shift { n - 1 } else { 1 }) % n;
            }
            "up" | "down" if !edit => {
                let n = p.matches().len().max(1);
                p.index = (p.index + if key == "up" { n - 1 } else { 1 }) % n;
            }
            _ => {
                let input = if edit {
                    let Some((_, v)) = p.fields.get_mut(p.focus) else {
                        return true;
                    };
                    v
                } else {
                    p.index = 0;
                    &mut p.query
                };
                if key == "backspace" {
                    input.pop();
                } else if key == "u" && m.control {
                    input.clear();
                } else {
                    let s = if key == "v" && m.control {
                        cx.read_from_clipboard()
                            .and_then(|v| v.text())
                            .unwrap_or_default()
                    } else if m.control || m.alt {
                        String::new()
                    } else if key == "space" {
                        " ".into()
                    } else {
                        k.key_char.clone().unwrap_or_default()
                    };
                    if safe(&s) && input.len() + s.len() <= 1024 {
                        input.push_str(&s);
                    } else {
                        p.error = "Tek satır ve en fazla 1024 bayt".into();
                    }
                }
            }
        }
        cx.notify();
        true
    }
}

pub fn panel(s: &Native, cx: &mut Context<Native>) -> AnyElement {
    let p = &s.palette;
    let title = if p.history {
        "Proje geçmişi · Ctrl+R"
    } else {
        "Komutlar · Ctrl+Shift+P"
    };
    let mut root = div()
        .size_full()
        .bg(rgb(0x171d22))
        .text_color(rgb(0xd0d7dc))
        .text_size(px(13.))
        .p_2()
        .flex()
        .flex_col()
        .gap_1();
    root = root.child(
        div()
            .flex()
            .gap_2()
            .items_center()
            .flex_none()
            .child(div().text_color(rgb(0x91ebc3)).child(title))
            .child(
                div().flex_1().truncate().child(
                    std::path::Path::new(&p.project)
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                ),
            )
            .child(
                button("palette-close", "Kapat · Esc", false).on_click(cx.listener(
                    |s, _, _, cx| {
                        s.palette = Default::default();
                        cx.notify();
                    },
                )),
            ),
    );
    if p.pending.is_some() {
        return root
            .child("Yeni PowerShell hazır olunca komut yazılacak · Esc iptal")
            .into_any_element();
    }
    if !p.error.is_empty() {
        root = root.child(div().text_color(rgb(0xf0bf7d)).child(p.error.clone()));
    }
    if let Some(flow) = &p.flow {
        let target = if flow.cmd.is_empty() {
            format!("{} · {}", flow.agents.join(" + "), flow.role)
        } else {
            "PowerShell · Son Enter sende".into()
        };
        let mut form = div()
            .id("workflow-form")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(format!("{}  ·  {}  ·  Tab / Shift+Tab", flow.title, target));
        for (i, (name, value)) in p.fields.iter().enumerate() {
            form = form.child(
                div().flex().mt_1().child(
                    button(
                        ("workflow-field", i),
                        format!(
                            "{}   {}{}",
                            name,
                            crate::sharing::mask(value),
                            if i == p.focus { "▏" } else { "" }
                        ),
                        i == p.focus,
                    )
                    .flex_1()
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.palette.focus = i;
                        cx.notify();
                    })),
                ),
            );
        }
        let preview = p.preview();
        form = form.child(
            div()
                .mt_2()
                .p_2()
                .bg(rgb(0x101417))
                .font_family("Consolas")
                .child(match &preview {
                    Ok(text) => crate::sharing::mask(text),
                    Err(err) => format!("{} · {err}", crate::sharing::mask(flow.template())),
                }),
        );
        root = root.child(form);
        if preview.is_ok() {
            let name = if flow.cmd.is_empty() {
                "Ajan taslağını aç · Ctrl+Enter"
            } else {
                "Yeni terminale yaz · Ctrl+Enter"
            };
            root = root.child(
                div().flex().child(
                    button("workflow-confirm", name, true)
                        .on_click(cx.listener(|s, _, _, cx| s.confirm_palette(cx))),
                ),
            );
        }
    } else {
        if p.history {
            let mut tabs = div().flex().items_center().gap_1();
            for (i, label) in ["Tümü", "✓ Başarılı", "× Hatalı"].into_iter().enumerate() {
                tabs = tabs.child(
                    button(("past-result", i), label, p.result_filter == i).on_click(cx.listener(
                        move |s, _, _, cx| {
                            s.palette.result_filter = i;
                            s.palette.index = 0;
                            cx.notify()
                        },
                    )),
                );
            }
            root = root.child(tabs.child("Tab · Filtre değiştir"));
        }
        let rows = p.matches();
        root = root.child(div().p_1().bg(rgb(0x0f1418)).child(format!(
            "› {}▏   ·   {} sonuç   ↑ ↓  Enter",
            crate::sharing::mask(&p.query),
            rows.len()
        )));
        if rows.is_empty() {
            root = root.child(if p.history {
                "Eşleşen güvenli komut yok. Yeni bir PowerShell komutu çalıştır."
            } else {
                "Eşleşme yok."
            });
        }
        let mut list = div()
            .id(("palette-page", p.index / 6))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        for (position, &i) in rows.iter().enumerate().skip(p.index / 6 * 6) {
            list = list.child(
                div().flex().child(
                    button(
                        ("palette-pick", i),
                        p.items[i].0.clone(),
                        position == p.index,
                    )
                    .flex_1()
                    .truncate()
                    .on_click(cx.listener(move |s, _, _, cx| s.choose_palette(i, cx))),
                ),
            );
        }
        root = root.child(list);
    }
    root.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn command_parameters_are_literal_and_repeated() {
        let f = Flow::parse("Git", &json!({"cmd":"git show {{file}} -- {{file}}"})).unwrap();
        let mut p = Palette {
            fields: f.params().unwrap(),
            flow: Some(f),
            ..Default::default()
        };
        assert_eq!(p.fields.len(), 1);
        assert!(p.preview().is_err());
        p.fields[0].1 = "a'; echo x; 'b".into();
        assert_eq!(
            p.preview().unwrap(),
            "git show 'a''; echo x; ''b' -- 'a''; echo x; ''b'"
        );
        p.fields[0].1 = "ok\rdelete".into();
        assert!(p.preview().is_err());
        assert!(Flow::parse("Git", &json!({"cmd":"git show '{{file}}'"})).is_err());
        assert!(!replayable("cmd\x1b[1;1R"));
        assert!(!replayable("tool --token testsecret"));
        assert!(!replayable("tool --token [gizli]"));
        assert!(!replayable("Write-Output '[gizli]'"));
        assert!(!replayable("Komut"));
    }
    #[test]
    fn workflow_maps_and_arrays() {
        assert_eq!(
            Flow::parse(
                "unity-test",
                &json!({"title":"Unity Test","cmd":"Unity.exe -testFilter {{filter}}"})
            )
            .unwrap()
            .title,
            "Unity Test"
        );
        assert!(Flow::parse("unity-test", &json!({"title":"bad\nname","cmd":"test"})).is_err());
        let mut out = json!({});
        merge(
            &mut out,
            &json!([{"title":"QA","task":"review {{file}}","cli":"Codex","role":"review"}]),
        )
        .unwrap();
        let f = Flow::parse("QA", &out["QA"]).unwrap();
        assert_eq!(f.agents, ["Codex"]);
        assert_eq!(f.params().unwrap()[0].0, "file");
        assert!(Flow::parse("QA", &json!({"cmd":"abc","task":"xyz"})).is_err());
        merge(&mut out, &json!({"QA":null})).unwrap();
        assert_eq!(out, json!({}));
    }
}

#[test]
fn filters_do_not_confuse_text_with_status() {
    let mut p = Palette {
        history: true,
        items: vec![
            ("hata".into(), Action::History("hata".into(), Some(0))),
            ("ok".into(), Action::History("ok".into(), Some(1))),
        ],
        ..Default::default()
    };
    p.result_filter = 1;
    assert_eq!(p.matches(), [0]);
    p.result_filter = 2;
    assert_eq!(p.matches(), [1]);
}
