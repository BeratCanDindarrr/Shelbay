use super::*;
#[path = "gate.rs"]
mod gate;
use crate::review::Report;
use gate::Step;
#[cfg(test)]
pub(crate) use gate::probe_gate;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub struct Entry {
    pub project: String,
    pub id: u64,
    pub label: String,
    pub tree: String,
    pub base: String,
    pub scope: Vec<String>,
    pub applied: Option<Report>,
}

#[derive(Default)]
pub struct Changes {
    pub entries: Vec<Entry>,
    pub(crate) tests: std::collections::BTreeMap<String, console::TestRun>,
    gates: std::collections::BTreeMap<u64, gate::Gate>,
    pub busy: bool,
    pub open: bool,
    active: Option<u64>,
    compare: Option<(u64, u64, Vec<(String, String)>)>,
    report: Option<Report>,
    warnings: Vec<String>,
    message: String,
    confirm: bool,
    cleanup: Option<(u64, Instant)>,
}
fn comparison_note(different_bases: bool) -> String {
    let warning = if different_bases {
        "Farklı başlangıç commit’leri · "
    } else {
        ""
    };
    format!(
        "{warning}Anlık karşılaştırma · İlk 500 satır · Uygulamadan önce üstten bir kopya seçip yenile"
    )
}
#[derive(Clone, Copy, PartialEq)]
enum Action {
    Check,
    Test,
    Send,
    Apply,
    Undo,
}

fn inspect(e: &Entry) -> Result<(Report, Vec<String>), String> {
    let tree = Path::new(&e.tree);
    let mut report = review::inspect(Path::new(&e.project), tree, &e.base, &e.scope)?;
    let (errors, warnings) = validation::check(tree, &report.files, &e.base)?;
    report.errors.extend(errors);
    Ok((report, warnings))
}

pub(crate) fn comparison(
    e: &Entry,
    estimate: Option<f64>,
    unity: bool,
    run: Option<console::TestRun>,
) -> (String, String) {
    let cost = estimate.map_or("Tahmin yok".into(), |v| format!("Tahmin {v} USD"));
    let title = format!(
        "#{} · {} · {} · {}",
        e.id,
        e.label,
        cost,
        e.base.chars().take(8).collect::<String>()
    );
    let mut body = match inspect(e) {
        Ok((r, w)) => format!(
            "{} dosya · {} hata · {} uyarı\n{}\n{}\n{}",
            r.files.len(),
            r.errors.len(),
            w.len(),
            r.files.join(", "),
            [r.errors, w].concat().join("\n"),
            r.diff.lines().take(500).collect::<Vec<_>>().join("\n")
        ),
        Err(err) => err,
    };
    if unity {
        let status = run.map_or_else(
            || "Çalıştırılmadı".to_string(),
            |r| r.for_tree(Path::new(&e.tree), &e.base),
        );
        body = format!("Unity testi · {status}\n{body}");
    }
    (title, body)
}

fn run(
    e: &Entry,
    action: Action,
    expected: Option<&Report>,
    unity_test: Option<&console::TestRun>,
) -> Result<(Report, Vec<String>), String> {
    let root = Path::new(&e.project);
    let tree = Path::new(&e.tree);
    if action == Action::Undo {
        let snapshot = e.applied.as_ref().ok_or("Geri alma noktası yok")?;
        review::undo(root, tree, &e.base, &e.scope, snapshot)?;
        return Ok((snapshot.clone(), Vec::new()));
    }
    let (report, warnings) = inspect(e)?;
    if action != Action::Check {
        if expected != Some(&report) || !report.errors.is_empty() || report.files.is_empty() {
            return Err("Değişiklikler farklı veya doğrulama başarısız. Tekrar incele.".into());
        }
        if let Some(run) = unity_test {
            run.require_pass(tree, &e.base)?;
        }
        if action == Action::Apply {
            review::apply(root, tree, &e.base, &e.scope, &report)?;
        }
    }
    Ok((report, warnings))
}

fn unity(v: &Native) -> (String, bool) {
    if v.projects[v.index]["kind"] != "Unity" {
        return (String::new(), false);
    }
    let state = &v.console.state;
    if state.is_null() {
        return ("Unity bağlı değil · Canlı kontrol yapılamadı".into(), false);
    }
    if !v.console.fresh(&v.project()) {
        return ("Unity · Eski veri · Yenile".into(), true);
    }
    if state["compiling"] == true {
        return ("Unity derleniyor".into(), true);
    }
    if state["tests"]["is_running"] == true {
        return ("Unity testleri sürüyor".into(), true);
    }
    let n = state["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|x| x["kind"] == "error")
        .count();
    (format!("Ana proje · Unity Console {n} hata"), n > 0)
}
impl Native {
    pub fn toggle_changes(&mut self, cx: &mut Context<Self>) {
        if self.changes.busy || self.asset_blocked(cx) {
            return;
        }
        if self.reveal_tool(crate::tools_dock::CHANGES, cx) {
            return;
        }
        self.changes.open = !self.changes.open;
        if self.changes.open {
            let root = self.project();
            let selected = self.sessions.get(self.active).map(|s| s.id);
            let id = self
                .changes
                .entries
                .iter()
                .rev()
                .filter(|e| e.project == root)
                .max_by_key(|e| (Some(e.id) == selected, e.id))
                .map(|e| e.id);
            self.changes.message.clear();
            self.changes.active = None;
            if let Some(id) = id {
                self.inspect_changes(id, cx);
            }
        }
        cx.notify();
    }
    fn compare_changes(&mut self, other: u64, cx: &mut Context<Self>) {
        if self.changes.busy || self.waiting {
            return;
        }
        let Some(id) = self.changes.active else {
            return;
        };
        let project = self.project();
        let entry = |n| {
            self.changes
                .entries
                .iter()
                .find(|e| e.id == n && e.project == project && e.applied.is_none())
                .cloned()
        };
        let (Some(a), Some(b)) = (entry(id), entry(other)) else {
            return;
        };
        if self
            .sessions
            .iter()
            .any(|t| [id, other].contains(&t.id) && !t.ended)
        {
            self.changes.message = "İki ajan da bittikten sonra karşılaştır".into();
            cx.notify();
            return;
        }
        let estimates = [&a, &b].map(|e| {
            self.sessions
                .iter()
                .find(|t| t.id == e.id)
                .and_then(|t| t.job.estimate)
        });
        let different_bases = a.base != b.base;
        let unity = self.projects[self.index]["kind"] == "Unity";
        let runs = [&a, &b].map(|e| {
            self.changes
                .tests
                .iter()
                .find(|(path, _)| path.eq_ignore_ascii_case(&e.tree))
                .map(|(_, run)| run.clone())
        });
        self.changes.busy = true;
        self.changes.confirm = false;
        self.changes.report = None;
        self.changes.compare = None;
        self.changes.message = "İki çalışma alanı denetleniyor…".into();
        let job = cx.background_executor().spawn(async move {
            [a, b]
                .into_iter()
                .zip(estimates)
                .zip(runs)
                .map(|((e, estimate), run)| comparison(&e, estimate, unity, run))
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let rows = job.await;
            let _ = this.update(cx, |s, cx| {
                s.changes.busy = false;
                if s.project() == project {
                    s.changes.compare = Some((id, other, rows));
                    s.changes.message = comparison_note(different_bases);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    pub(crate) fn agent_changes(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.changes.busy || self.asset_blocked(cx) {
            return;
        }
        self.changes.open = true;
        self.select_tool(tools_dock::CHANGES, cx);
        self.inspect_changes(id, cx);
    }
    fn inspect_changes(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.changes.busy {
            return;
        }
        self.changes.compare = None;
        self.changes.active = Some(id);
        self.changes.cleanup = None;
        self.changes.confirm = false;
        self.changes.report = None;
        self.changes.message.clear();
        self.changes.warnings.clear();
        if let Some(snapshot) = self
            .changes
            .entries
            .iter()
            .find(|e| e.id == id)
            .and_then(|e| e.applied.as_ref())
        {
            self.changes.report = Some(snapshot.clone());
            self.changes.message =
                "Ana projeye uygulandı. Unity derlemesini ve Console’u kontrol et.".into();
        } else {
            self.review_action(Action::Check, cx);
        }
        cx.notify()
    }
    fn cleanup_tree(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.changes.busy || self.waiting || self.changes.active != Some(id) {
            return;
        }
        let Some(item) = self
            .changes
            .entries
            .iter()
            .find(|e| e.id == id && e.project == self.project())
            .cloned()
        else {
            return;
        };
        let confirmed = self
            .changes
            .cleanup
            .take()
            .is_some_and(|(old, at)| old == id && at.elapsed() < Duration::from_secs(12));
        self.changes.confirm = false;
        let active = self
            .sessions
            .iter()
            .any(|s| !s.ended && (s.id == id || self.projects[s.project]["id"] == item.tree));
        let message = if active || self.jobs.busy {
            "Önce çalışma alanını kullanan oturumu bitir."
        } else if item.applied.is_some()
            || self
                .changes
                .entries
                .iter()
                .any(|e| e.tree == item.tree && e.applied.is_some())
        {
            "Geri alma noktası olan çalışma alanı korunuyor."
        } else if self.original != self.code || self.browser.dirty() {
            "Önce açık düzenlemeleri kaydet."
        } else if self
            .changes
            .report
            .as_ref()
            .is_none_or(|r| !r.files.is_empty() || !r.errors.is_empty())
        {
            "Yalnız temiz ve doğrulanmış çalışma alanları kaldırılabilir."
        } else if !confirmed {
            self.changes.cleanup = Some((id, Instant::now()));
            "Aşağıdaki ayrı Git klasörü kaldırılacak. Onaylamak için 12 saniye içinde tekrar tıkla."
        } else {
            ""
        };
        if !message.is_empty() {
            self.changes.message = message.into();
            cx.notify();
            return;
        }
        self.changes.busy = true;
        self.changes.message = "Çalışma alanı kontrol ediliyor…".into();
        let job = cx.background_executor().spawn(async move {
            guard::cleanup(Path::new(&item.project), Path::new(&item.tree), &item.base)
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |s, cx| {
                s.changes.busy = false;
                match result {
                    Ok(()) => {
                        if let Some(e) = s.changes.entries.iter().find(|e| e.id == id) {
                            s.changes.tests.remove(&e.tree);
                        }
                        s.changes.gates.remove(&id);
                        s.changes.entries.retain(|e| e.id != id);
                        s.changes.active = None;
                        s.changes.report = None;
                        s.changes.warnings.clear();
                        s.changes.message = format!("#{id} · Ayrı Git çalışma alanı kaldırıldı");
                    }
                    Err(e) => s.changes.message = e,
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn review_action(&mut self, action: Action, cx: &mut Context<Self>) {
        self.changes.cleanup = None;
        if self.changes.busy || self.waiting {
            return;
        }
        let Some(e) = self
            .changes
            .entries
            .iter()
            .find(|e| Some(e.id) == self.changes.active && e.project == self.project())
            .cloned()
        else {
            return;
        };
        let is_unity = self.projects[self.index]["kind"] == "Unity";
        let test = is_unity
            .then(|| self.changes.test_for(&e.tree).cloned())
            .flatten();
        if matches!(action, Action::Send | Action::Apply | Action::Test) {
            let step = self.changes.report.as_ref().map(|r| self.gate_step(&e, r));
            if !matches!(
                (action, step),
                (Action::Send, Some(Step::Send(_)))
                    | (Action::Apply, Some(Step::Apply))
                    | (Action::Test, Some(Step::Test))
            ) || (is_unity && test.is_none())
            {
                self.changes.message = "Test veya inceleme eksik · Yenile".into();
                self.changes.confirm = false;
                cx.notify();
                return;
            }
        }
        if action != Action::Check {
            let message = if self.original != self.code || self.browser.dirty() {
                "Önce açık düzenlemeleri kaydet."
            } else if action == Action::Apply
                && self.sessions.iter().any(|s| s.id == e.id && !s.ended)
            {
                "Ajan bitince veya sekmesi kapandıktan sonra uygula."
            } else if action == Action::Apply && unity(self).1 {
                "Önce Unity derlemesini ve Console hatalarını kontrol et."
            } else if matches!(action, Action::Apply | Action::Undo) && !self.changes.confirm {
                self.changes.confirm = true;
                if action == Action::Apply {
                    "Kapsam ve doğrulama uyarılarını incele. Onaylarsan yalnız listelenen dosyalar uygulanacak."
                } else {
                    "Yalnız bu işlemin değişiklikleri geri alınacak. Onaylamak için tekrar tıkla."
                }
            } else {
                ""
            };
            if !message.is_empty() {
                self.changes.message = message.into();
                cx.notify();
                return;
            }
        }
        self.changes.confirm = false;
        self.changes.busy = true;
        self.changes.message = "Kontrol ediliyor…".into();
        let expected = self.changes.report.clone();
        let id = e.id;
        let checked = e.clone();
        let job = cx.background_executor().spawn(async move {
            let result = run(&checked, action, expected.as_ref(), test.as_ref());
            let validity = if action == Action::Check && is_unity {
                Some(
                    test.ok_or_else(|| "Kopyada Unity testi çalıştırılmadı".to_string())
                        .and_then(|t| {
                            t.require_pass(Path::new(&checked.tree), &checked.base)?;
                            Ok(t)
                        }),
                )
            } else {
                None
            };
            (result, validity)
        });
        cx.spawn(async move |this, cx| {
            let (result, validity) = job.await;
            let _ = this.update(cx, |s, cx| {
                s.changes.busy = false;
                match result {
                    Ok((report, warnings)) => {
                        if matches!(action, Action::Send | Action::Test) {
                            s.changes.message = s
                                .begin_gate(&e, &report, action, cx)
                                .unwrap_or_else(|err| err);
                            cx.notify();
                            return;
                        }
                        if action != Action::Check {
                            s.changes.gates.remove(&id);
                            s.changes.tests.remove(&s.project());
                            if let Some(item) = s.changes.entries.iter_mut().find(|e| e.id == id) {
                                item.applied = (action == Action::Apply).then(|| report.clone());
                            }
                            if !s.foreign_document()
                                && report
                                    .files
                                    .iter()
                                    .any(|f| f.eq_ignore_ascii_case(&s.file.replace('\\', "/")))
                            {
                                let file = std::mem::take(&mut s.file);
                                s.code.clear();
                                s.original.clear();
                                s.editor_open = false;
                                s.editor_focus = false;
                                if Path::new(&s.project()).join(&file).is_file() {
                                    s.open_file(&file, cx);
                                }
                            }
                            s.console.invalidate_after_edit();
                        }
                        s.changes.message = match action {
                            Action::Undo => "Geri alındı · Yenile ile yeniden incele",
                            Action::Apply if !is_unity => "Uygulandı",
                            Action::Apply => {
                                "Uygulandı · Unity derlemesini ve Console’u kontrol et"
                            }
                            _ if report.files.is_empty() => "Henüz değişiklik yok",
                            _ if report.errors.is_empty() => "Dosya kontrolü tamamlandı",
                            _ => "Doğrulama hatası · Uygulama engellendi",
                        }
                        .into();
                        if let Some(validity) = validity {
                            match validity {
                                Ok(t) => s.changes.remember_unity(id, &report, &t),
                                Err(err) => {
                                    s.changes.gates.remove(&id);
                                    s.changes.message = err;
                                }
                            }
                        }
                        s.changes.warnings = warnings;
                        s.changes.report = (action != Action::Undo).then_some(report);
                    }
                    Err(e) => {
                        if matches!(action, Action::Apply | Action::Send | Action::Test) {
                            s.changes.gates.remove(&id);
                            s.changes.report = None;
                        }
                        s.changes.message = e;
                    }
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
}
pub fn panel(v: &Native, cx: &mut Context<Native>) -> gpui::AnyElement {
    let c = &v.changes;
    let root = v.project();
    let mut tabs = div()
        .flex()
        .items_center()
        .gap_1()
        .flex_none()
        .child("Changes");
    let (live, blocked) = unity(v);
    if !live.is_empty() {
        tabs = tabs.child(button("changes-unity", live, false).on_click(cx.listener(
            |s, _, _, cx| {
                s.console.refresh = true;
                s.poll_console(cx);
            },
        )));
    }
    let mut list = div()
        .id("changes-list")
        .overflow_y_scroll()
        .flex_1()
        .min_h_0();
    let mut items = div()
        .id("change-ids")
        .overflow_x_scroll()
        .flex()
        .flex_1()
        .min_w_0();
    let mut n = 0;
    for e in c.entries.iter().rev().filter(|e| e.project == root) {
        let id = e.id;
        n += 1;
        items = items.child(
            button(
                ("tree", id),
                format!("#{id} {}", e.label),
                c.active == Some(id),
            )
            .flex_none()
            .on_click(cx.listener(move |s, _, _, cx| s.inspect_changes(id, cx))),
        );
    }
    tabs = tabs.child(items);
    if let Some((a, b, rows)) = &c.compare
        && c.entries
            .iter()
            .filter(|e| e.project == root && (e.id == *a || e.id == *b))
            .count()
            == 2
    {
        let mut columns = div().flex().w_full().gap_2();
        for (title, body) in rows {
            columns = columns.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(div().text_color(rgb(0x91ebc3)).child(title.clone()))
                    .child(div().font_family("Consolas").child(body.clone())),
            );
        }
        list = list.child(columns);
    }
    if let Some(entry) = c
        .entries
        .iter()
        .find(|e| Some(e.id) == c.active && e.project == root)
    {
        let id = entry.id;
        if entry.applied.is_none() {
            let mut choices = div().flex().gap_1().flex_wrap();
            for e in c
                .entries
                .iter()
                .filter(|e| e.id != id && e.project == root && e.applied.is_none())
            {
                let other = e.id;
                choices = choices.child(
                    button(
                        ("compare", other),
                        format!("#{id} ↔ #{other} karşılaştır"),
                        false,
                    )
                    .on_click(cx.listener(move |s, _, _, cx| s.compare_changes(other, cx))),
                );
            }
            list = list.child(choices);
            tabs = tabs.child(
                button("change-refresh", "Yenile", false)
                    .on_click(cx.listener(move |s, _, _, cx| s.inspect_changes(id, cx))),
            );
            if c.report
                .as_ref()
                .is_some_and(|r| r.files.is_empty() && r.errors.is_empty())
            {
                let confirm = c.cleanup.is_some_and(|(pending, _)| pending == id);
                tabs = tabs.child(
                    button(
                        "clean-tree",
                        if confirm {
                            "Kaldırmayı onayla"
                        } else {
                            "Kopyayı kaldır"
                        },
                        confirm,
                    )
                    .on_click(cx.listener(move |s, _, _, cx| s.cleanup_tree(id, cx))),
                );
            }
        }
        if entry.applied.is_some() {
            tabs = tabs.child(
                button(
                    "undo",
                    if c.confirm {
                        "Geri almayı onayla"
                    } else {
                        "Geri al"
                    },
                    true,
                )
                .on_click(cx.listener(|s, _, _, cx| s.review_action(Action::Undo, cx))),
            );
        } else if !blocked
            && c.report
                .as_ref()
                .is_some_and(|r| !r.files.is_empty() && r.errors.is_empty())
        {
            let report = c.report.as_ref().unwrap();
            match v.gate_step(entry, report) {
                Step::Wait(msg) => list = list.child(msg),
                Step::Test if v.projects[v.index]["kind"] == "Unity" => {
                    list =
                        list.child("Güncel ve başarılı bir EditMode veya PlayMode testi gerekli.");
                }
                Step::Test if v.profile["test_command"].is_array() => {
                    let cmd = &v.profile["test_command"];
                    list = list
                        .child(format!("Kopyada çalıştırılacak test · {cmd}"))
                        .child(button("gate-test", "Testi çalıştır", false).on_click(
                            cx.listener(|s, _, _, cx| s.review_action(Action::Test, cx)),
                        ));
                }
                Step::Test => {
                    list = list.child("Test komutu eksik · .local/profiles.json içinde bu projenin test_command alanını tanımla.");
                }
                Step::Send(cli) => {
                    if let Some(q) = c.gates.get(&id).and_then(|g| g.review) {
                        list = list.child(format!(
                            "S{q} için geçerli onay yok · Önce inceleme çıktısını kontrol et."
                        ));
                    }
                    let count = report.files.len();
                    list = list.child(format!("Test geçti · {count} dosyanın maskelenmiş metin farkı {cli} ile paylaşılsın mı? İkili içerik gönderilmez."))
                        .child(button("gate-send", format!("Onayla ve {cli} ile incele"), false)
                            .on_click(cx.listener(|s, _, _, cx| s.review_action(Action::Send, cx))));
                }
                Step::Apply => {
                    list = list.child("Test ve çapraz inceleme geçti · Son onay bekleniyor");
                    let label = if c.confirm {
                        "Onayla ve uygula"
                    } else {
                        "Uygula"
                    };
                    tabs =
                        tabs.child(button("accept", label, true).on_click(
                            cx.listener(|s, _, _, cx| s.review_action(Action::Apply, cx)),
                        ));
                }
            }
        }
        list = list.child(div().text_color(rgb(0x9daab6)).child(entry.tree.clone()));
        if v.projects[v.index]["kind"] == "Unity" {
            list=list.child("Kopyayı test etmek için bu klasörü Unity’de aç, Shelbay’e proje olarak ekle ve Console → Testler’i çalıştır. Sonra ana projede Yenile’ye bas.");
        }
    }
    tabs = tabs.child(
        button("hide-changes", "×", false)
            .on_click(cx.listener(|s, _, _, cx| s.toggle_changes(cx))),
    );
    if n == 0 {
        list = list.child("Ayrı Git çalışma alanı yok. Terminalde Ajan → Geliştir ile başla.");
    }
    if let Some(r) = &c.report {
        for e in &r.errors {
            list = list.child(div().text_color(rgb(0xff9986)).child(e.clone()));
        }
        for w in &c.warnings {
            list = list.child(div().text_color(rgb(0xf1cd8c)).child(w.clone()));
        }
        list = list.child(div().text_color(rgb(0x8fe1bf)).child(format!(
            "{} dosya · {}",
            r.files.len(),
            r.files.join("  ·  ")
        )));
        for line in r.diff.lines().take(1000) {
            let color = match line.as_bytes().first() {
                Some(b'+') => 0x90dfb8,
                Some(b'-') => 0xff9986,
                Some(b'@') => 0x83c3ec,
                _ => 0xd7dde3,
            };
            list = list.child(
                div()
                    .font_family("Consolas")
                    .text_color(rgb(color))
                    .child(line.to_owned()),
            );
        }
        if r.diff.lines().nth(1000).is_some() {
            list = list.child(
                "Önizleme ilk 1000 satırla sınırlı. Tüm değişiklikler için çalışma alanını incele.",
            );
        }
    }
    div()
        .size_full()
        .flex()
        .flex_col()
        .px_2()
        .text_size(px(12.))
        .bg(rgb(0x171d22))
        .child(tabs)
        .when(v.projects[v.index]["kind"] == "Unity", |d| {
            d.child(crate::console::test_controls(v, cx))
        })
        .child(div().text_color(rgb(0xe9c38b)).child(c.message.clone()))
        .child(list)
        .into_any_element()
}

#[test]
fn compare_marks_different_bases() {
    assert!(comparison_note(true).contains("Farklı başlangıç"));
    assert!(!comparison_note(false).contains("Farklı başlangıç"));
}
