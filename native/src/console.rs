use crate::unity_mcp::Extra;
use crate::{Native, button, unity_mcp};
use gpui::{Context, div, prelude::*, px, rgb};
use serde_json::{Value, json};
use std::{
    path::{Component, Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

#[derive(Default)]
pub struct Console {
    project: String,
    pub(crate) state: Value,
    client: Option<unity_mcp::Client>,
    mcp: bool,
    error: String,
    last: Option<Instant>,
    healthy_at: Option<Instant>,
    latency: Option<Duration>,
    failures: u8,
    busy: bool,
    pub(crate) refresh: bool,
    sending: bool,
    command: Option<&'static str>,
    filter: usize,
    selected: Option<Value>,
    tab: usize,
    pub(crate) page: crate::hierarchy::Page,
    extra: Option<Extra>,
    test: Value,
    run: Option<TestRun>,
    test_error: String,
    proposed: std::collections::BTreeSet<String>,
}

#[derive(Clone, PartialEq, Debug)]
struct Inputs {
    project: PathBuf,
    head: Option<String>,
    version: u64,
}

impl Inputs {
    fn capture(path: &Path) -> Result<Self, String> {
        use std::{
            fs,
            hash::{DefaultHasher, Hash, Hasher},
            os::windows::fs::MetadataExt,
        };
        let project = path.canonicalize().map_err(|e| e.to_string())?;
        let head = if project
            .join(".git")
            .try_exists()
            .map_err(|e| e.to_string())?
        {
            let rev = crate::review::git(&project, &["rev-parse", "--verify", "HEAD"])?;
            Some(
                String::from_utf8(rev)
                    .map_err(|e| e.to_string())?
                    .trim()
                    .to_owned(),
            )
        } else {
            None
        };
        // shortcut: Unity input versions use path, size and mtime. Hash bytes if tools preserve timestamps.
        fn scan(dir: &Path, hasher: &mut DefaultHasher) -> std::io::Result<()> {
            let mut files = fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
            files.sort_by_cached_key(|f| f.file_name());
            for entry in files {
                let meta = entry.metadata()?;
                if meta.file_attributes() & 0x400 != 0 {
                    return Err(std::io::Error::other(
                        "Bağlantılı Unity girdisi doğrulanamadı",
                    ));
                }
                entry.path().hash(hasher);
                if meta.is_dir() {
                    scan(&entry.path(), hasher)?;
                } else {
                    meta.len().hash(hasher);
                    meta.modified()?.hash(hasher);
                }
            }
            Ok(())
        }
        let mut hasher = DefaultHasher::new();
        for name in ["Assets", "Packages", "ProjectSettings"] {
            let dir = project.join(name);
            if name != "Assets" && !dir.try_exists().map_err(|e| e.to_string())? {
                continue;
            }
            if fs::symlink_metadata(&dir)
                .map_err(|e| e.to_string())?
                .file_attributes()
                & 0x400
                != 0
            {
                return Err("Bağlantılı proje dizini doğrulanamadı".into());
            }
            scan(&dir, &mut hasher).map_err(|e| e.to_string())?;
        }
        Ok(Self {
            project,
            head,
            version: hasher.finish(),
        })
    }
}

#[derive(Clone)]
pub(crate) struct TestRun {
    input: Inputs,
    pub(crate) started: SystemTime,
    mode: &'static str,
    result: String,
    pub(crate) passed: bool,
}

fn tests_passed(job: &Value) -> bool {
    let summary = &job["result"]["summary"];
    let (Some(total), Some(passed), Some(skipped)) = (
        summary["total"].as_u64(),
        summary["passed"].as_u64(),
        summary["skipped"].as_u64(),
    ) else {
        return false;
    };
    job["status"] == "succeeded"
        && summary["failed"] == 0
        && passed > 0
        && passed.checked_add(skipped) == Some(total)
        && (summary.get("inconclusive").is_none() || summary["inconclusive"] == 0)
}

impl TestRun {
    fn is_current(&self, inputs: Option<&Inputs>, previous: &Value, state: &Value) -> bool {
        inputs == Some(&self.input)
            && state["compiling"] == false
            && (previous.is_null()
                || previous["instance"] == state["instance"]
                    && previous["endpoint"] == state["endpoint"])
    }
    fn label(&self) -> String {
        let t = self
            .started
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        format!(
            "{} · {} · {:02}.{:02}.{:02} UTC · {} · {:016x}",
            self.mode,
            self.result,
            t / 3600 % 24,
            t / 60 % 60,
            t % 60,
            self.input
                .head
                .as_deref()
                .unwrap_or("Git yok")
                .chars()
                .take(8)
                .collect::<String>(),
            self.input.version
        )
    }
    fn matches_tree(&self, tree: &Path, base: &str) -> bool {
        self.input.head.as_deref() == Some(base)
            && Inputs::capture(tree).is_ok_and(|v| v == self.input)
    }
    pub(crate) fn require_pass(&self, tree: &Path, base: &str) -> Result<(), String> {
        if !self.passed {
            return Err(format!("Başarılı Unity testi gerekli · {}", self.label()));
        }
        if !self.matches_tree(tree, base) {
            return Err("Kopya veya sürüm değişti · Unity testini yeniden çalıştır".into());
        }
        Ok(())
    }
    pub(crate) fn for_tree(&self, tree: &Path, base: &str) -> String {
        if !self.matches_tree(tree, base) {
            return "Test geçersiz · Kopya veya sürüm değişti".into();
        }
        self.label()
    }
}

fn suggestion(state: &Value, proposed: &std::collections::BTreeSet<String>) -> Option<String> {
    state["entries"]
        .as_array()?
        .iter()
        .filter(|e| e["kind"] == "error")
        .map(|e| {
            format!(
                "{}:{} · {}",
                e["file"].as_str().unwrap_or(""),
                e["line"].as_u64().unwrap_or(0),
                e["message"].as_str().unwrap_or("")
            )
            .chars()
            .take(2000)
            .collect::<String>()
        })
        .find(|key| !proposed.contains(key))
}

impl Console {
    fn next_error(&self, project: &str) -> Option<String> {
        if !self.fresh(project) {
            return None;
        }
        suggestion(&self.state, &self.proposed)
    }
    pub fn fresh(&self, project: &str) -> bool {
        self.project == project
            && !self.state.is_null()
            && self.error.is_empty()
            && !self.refresh
            && self
                .healthy_at
                .is_some_and(|at| at.elapsed() < Duration::from_secs(5))
    }
    pub fn doctor(&self) -> String {
        let source = if self.mcp { "MCP" } else { "Yerel eklenti" };
        let status = if self.project.is_empty()
            || (!self.busy && self.state.is_null() && self.error.is_empty())
        {
            "Panel kapalı"
        } else if self.fresh(&self.project) {
            "Bağlı"
        } else if !self.state.is_null() {
            "Eski veri"
        } else if self.busy {
            "Bağlanıyor"
        } else {
            "Bağlı değil"
        };
        let mut text = format!("{source} · {status}");
        if let Some(addr) = self.state["endpoint"].as_str() {
            text.push_str(&format!(" · {addr}"));
        }
        if let Some(elapsed) = self.latency {
            text.push_str(&format!(" · {} ms", elapsed.as_millis()));
        }
        if !self.error.is_empty() {
            text.push_str(&format!(" · {}", self.error));
        }
        text
    }
    fn delay(&self) -> Option<Duration> {
        if !self.mcp {
            return Some(Duration::from_millis(650));
        }
        if self.error.is_empty() {
            return Some(Duration::from_millis(1600));
        }
        if self.state["endpoint"].is_string() && (1..=3).contains(&self.failures) {
            return Some(Duration::from_secs(1 << self.failures));
        }
        None
    }
    fn failed(&mut self, error: String, retryable: bool) {
        self.command = None;
        self.extra = None;
        self.last = Some(Instant::now());
        self.healthy_at = None;
        self.selected = None;
        if self.test["status"] != "running" {
            self.test = Value::Null;
            self.run = None;
        }
        self.failures = if retryable {
            self.failures.saturating_add(1)
        } else {
            u8::MAX
        };
        self.error = error;
    }
    pub(crate) fn invalidate_after_edit(&mut self) {
        self.refresh = true;
        self.healthy_at = None;
        self.test = Value::Null;
        self.run = None;
        self.test_error.clear();
        self.page = Default::default();
    }
    pub(crate) fn can_query(&self) -> bool {
        !self.sending && self.command.is_none() && self.extra.is_none()
    }
    fn test_running(&self) -> bool {
        self.test["status"] == "running" || self.state["tests"]["is_running"] == true
    }
    fn update_scene(&mut self, state: &Value) -> bool {
        let changed = self.state["scene"] != state["scene"]
            || self.state["endpoint"] != state["endpoint"]
            || self.state["instance"] != state["instance"];
        if changed || !self.state.is_null() && self.healthy_at.is_none() {
            self.page = Default::default();
            self.selected = None;
        } else if self.selected.as_ref().is_some_and(|item| {
            !state["entries"]
                .as_array()
                .is_some_and(|rows| rows.contains(item))
        }) {
            self.selected = None;
        }
        changed
    }
    fn begin_refresh(&mut self) {
        self.refresh = false;
        self.mcp |= self.state.is_null() || !self.error.is_empty();
        self.failures = 0;
        self.error.clear();
        self.last = None;
    }
    fn context(&self, project: &str, tag: &str) -> Result<String, String> {
        if !self.fresh(project) {
            return Err("Bu projede Unity bağlantısı yok".into());
        }
        match tag {
            "@hierarchy" => self.page.context(&self.state["scene"]),
            "@error" => {
                let error = self
                    .selected
                    .as_ref()
                    .filter(|e| e["kind"] == "error")
                    .ok_or("Önce Unity Console’da bir hata seç")?;
                Ok(format!(
                    "@error · {}:{}\n{}\n{}",
                    error["file"].as_str().unwrap_or(""),
                    error["line"].as_u64().unwrap_or(0),
                    error["message"].as_str().unwrap_or(""),
                    error["stack"].as_str().unwrap_or("")
                )
                .chars()
                .take(3500)
                .collect())
            }
            _ => Err("Bilinmeyen Unity bağlamı".into()),
        }
    }
}

impl Native {
    pub fn unity_context(&self, tag: &str) -> Result<String, String> {
        self.console.context(&self.project(), tag)
    }
    fn enable_mcp(&mut self) {
        let project = self.project();
        if project != self.console.project {
            self.console = Console {
                project,
                ..Default::default()
            };
        }
        let c = &mut self.console;
        if !c.mcp {
            c.mcp = true;
            c.busy = false;
            c.state = Value::Null;
            c.selected = None;
        }
        c.error.clear();
        c.failures = 0;
        c.last = None;
    }
    pub(crate) fn load_hierarchy(&mut self, cx: &mut Context<Self>) {
        if !self.console.can_query() || self.waiting {
            return;
        }
        self.enable_mcp();
        self.console.page.clear();
        self.console.extra = Some(self.console.page.request());
        self.poll_console(cx);
        cx.notify();
    }
    pub fn open_unity_context(&mut self, tag: &str, cx: &mut Context<Self>) {
        if self.projects[self.index]["kind"] != "Unity" || self.asset_blocked(cx) {
            return;
        }
        self.console_open = true;
        self.select_tool(crate::tools_dock::CONSOLE, cx);
        self.poll_console(cx);
        self.console.tab = match tag {
            "@hierarchy" => 1,
            "@tests" => 2,
            _ => 0,
        };
        if tag == "@hierarchy" {
            self.load_hierarchy(cx);
        }
        if tag == "@error" {
            self.console.filter = 1;
        }
        cx.notify();
    }
    pub fn toggle_console(&mut self, cx: &mut Context<Self>) {
        if self.projects[self.index]["kind"] != "Unity" || self.asset_blocked(cx) {
            return;
        }
        if self.reveal_tool(crate::tools_dock::CONSOLE, cx) {
            return;
        }
        self.console_open = !self.console_open;
        if self.console_open {
            self.console.last = None;
        }
        cx.notify();
    }

    pub fn poll_console(&mut self, cx: &mut Context<Self>) {
        if !(self.console_open || self.game_open || self.changes.open
            || (!self.unity_panels.open.is_empty() && self.unity_project() == self.project()))
            || self.projects[self.index]["kind"] != "Unity"
        {
            if !self.console.busy
                && (self.console.mcp
                    || self.console.last.is_some()
                    || !self.console.state.is_null())
            {
                self.console = Console {
                    project: std::mem::take(&mut self.console.project),
                    proposed: std::mem::take(&mut self.console.proposed),
                    run: if self.console.test["status"] == "running" {
                        self.console.run.take()
                    } else {
                        None
                    },
                    test: if self.console.test["status"] == "running" {
                        std::mem::take(&mut self.console.test)
                    } else {
                        Value::Null
                    },
                    ..Default::default()
                };
            }
            return;
        }
        if self.waiting {
            return;
        }
        let path = self.project();
        if self.console.project != path {
            self.console = Console {
                project: path.clone(),
                ..Default::default()
            };
        }
        let con = &mut self.console;
        if con
            .healthy_at
            .is_some_and(|at| at.elapsed() >= Duration::from_secs(5))
        {
            con.healthy_at = None;
            cx.notify();
        }
        if con.busy {
            return;
        }
        if con.refresh && con.can_query() {
            con.begin_refresh();
            if con.tab == 1 && self.console_open && con.mcp {
                con.page.clear();
                con.extra = Some(con.page.request());
            }
            cx.notify();
        }
        if !con.fresh(&path) {
            con.command = None;
            if matches!(con.extra, Some(Extra::Start(_))) {
                con.extra = None;
            }
        }
        if con.command.is_none()
            && con.extra.is_none()
            && con
                .delay()
                .is_none_or(|delay| con.last.is_some_and(|t| t.elapsed() < delay))
        {
            return;
        }
        let command = con.command.take();
        let extra = con.extra.take().or_else(|| {
            if con.mcp && con.failures > 0 && self.console_open && con.tab == 1 {
                return Some(con.page.request());
            }
            if con.mcp
                && command.is_none()
                && con.test["status"] == "running"
                && con.test_error.is_empty()
            {
                con.test["job_id"]
                    .as_str()
                    .map(|id| Extra::Progress(id.to_owned()))
            } else {
                None
            }
        });
        let logs = self.console_open || self.changes.open;
        con.busy = true;
        con.sending =
            command.is_some() || matches!(extra, Some(Extra::Start(_) | Extra::Hierarchy { .. }));
        let mcp = con.mcp;
        let check_inputs = mcp && (con.run.is_some() || matches!(extra, Some(Extra::Start(_))));
        let mut client = con.client.take();
        let task = cx.background_executor().spawn(async move {
            let started = Instant::now();
            let starting = matches!(extra, Some(Extra::Start(_)));
            let mut inputs = starting.then(|| Inputs::capture(Path::new(&path)));
            let timestamp = SystemTime::now();
            let mut retryable = true;
            let result = if mcp {
                (|| {
                    if let Some(Err(e)) = &inputs
                        && matches!(extra, Some(Extra::Start(_)))
                    {
                        return Err(format!("Test başlatılamadı · {e}"));
                    }
                    if client.is_none() {
                        client = Some(unity_mcp::Client::connect(Path::new(&path))?);
                    }
                    client
                        .as_mut()
                        .unwrap()
                        .poll(logs, command, extra.as_ref())
                        .map_err(|e| {
                            retryable = !matches!(
                                e.kind(),
                                std::io::ErrorKind::PermissionDenied
                                    | std::io::ErrorKind::InvalidData
                            );
                            e.to_string()
                        })
                })()
            } else {
                crate::bridge::poll(Path::new(&path), command)
            };
            if check_inputs && !starting && result.is_ok() {
                inputs = Some(Inputs::capture(Path::new(&path)));
            }
            (
                path,
                result,
                client,
                extra,
                started.elapsed(),
                retryable,
                inputs,
                timestamp,
            )
        });
        cx.spawn(async move |this, cx| {
            let (path, result, client, extra, latency, retryable, inputs, timestamp) = task.await;
            let _ = this.update(cx, |s, cx| {
                let con = &mut s.console;
                if con.project != path || con.mcp != mcp {
                    return;
                }
                con.busy = false;
                con.latency = Some(latency);
                con.sending = false;
                con.last = if logs != (s.console_open || s.changes.open) || command.is_some() {
                    None
                } else {
                    Some(Instant::now())
                };
                match result {
                    Err(e) => {
                        if matches!(extra, Some(Extra::Start(_))) {
                            con.test_error =
                                format!("Sonuç belirsiz. Unity Test Runner’ı kontrol et. {e}");
                        }
                        if command.is_some() {
                            s.status = format!("Unity · {e}");
                        }
                        if mcp {
                            s.status = e.clone();
                        }
                        con.failed(e, retryable);
                    }
                    Ok(mut state) => {
                        con.client = client;
                        let changed=con.update_scene(&state);
                        let invalid=con.run.as_ref().is_some_and(|r|!r.is_current(
                            inputs.as_ref().and_then(|v|v.as_ref().ok()), &con.state, &state
                        ));
                        if invalid {
                            con.run=None;
                            con.test=Value::Null;
                            con.test_error="Test geçersiz · Unity bağlantısı, derleme veya dosya sürümü değişti".into();
                            s.changes.tests.remove(&path);
                        }
                        if con.test["status"] != "running"
                            && (changed && !con.state.is_null()
                                || state["compiling"] == true
                                || state["tests"]["is_running"] == true)
                        {
                            con.test = Value::Null;
                            con.run=None;
                            s.changes.tests.remove(&path);
                        }
                        con.healthy_at = Some(Instant::now());
                        con.failures = 0;
                        con.error.clear();
                        if let Some(op) = extra {
                            let error =
                                state["extra_error"].as_str().unwrap_or_default().to_owned();
                            let data = state["extra"].take();
                            match op {
                                Extra::Hierarchy { .. } if op==con.page.request() && (!changed || con.state.is_null()) => {
                                    con.page.data = data;
                                    con.page.error = error;
                                }
                                Extra::Hierarchy { .. } => {}
                                Extra::Progress(ref id) if con.test["job_id"] != *id => {}
                                _ => {
                                    if error.is_empty() {
                                        if let Extra::Start(mode)=op && let Some(Ok(input))=inputs {
                                            con.run=Some(TestRun{input,started:timestamp,mode,result:"Sürüyor".into(),passed:false});
                                        }
                                        con.test = data;
                                        if let Some(run)=&mut con.run {
                                            con.test["mode"]=json!(run.mode);
                                            if con.test["status"]!="running" {
                                                run.passed=tests_passed(&con.test) && state["compiling"] == false;
                                                run.result=test_label(&con.test).strip_prefix(&format!("{} · ",run.mode)).unwrap_or("Sonuç eksik").to_owned();
                                                s.changes.tests.insert(path.clone(),run.clone());
                                            }
                                        }
                                    } else {
                                        s.status = error.clone();
                                    }
                                    con.test_error = error;
                                }
                            }
                        }
                        con.state = state;
                        if let Some(cmd) = command {
                            s.status = format!("Unity · {cmd} gönderildi");
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn location(root: &Path, file: &str, line: u64) -> Option<Value> {
    if line == 0 || line > u32::MAX as u64 {
        return None;
    }
    let name = file.trim().replace('\\', "/");
    let path = Path::new(&name);
    let relative = path.strip_prefix(root).unwrap_or(path);
    if !(relative.starts_with("Assets") || relative.starts_with("Packages"))
        || !relative
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        || relative.to_string_lossy().contains(':')
        || relative.extension()?.to_str()? != "cs"
    {
        return None;
    }
    Some(json!({"file":relative.to_str()?.replace('/',"\\"),"line":line}))
}
fn source(root: &Path, item: &Value) -> Option<Value> {
    if let Some(loc) = location(
        root,
        item["file"].as_str().unwrap_or_default(),
        item["line"].as_u64().unwrap_or(0),
    ) {
        return Some(loc);
    }
    for key in ["message", "stack"] {
        for row in item[key].as_str().unwrap_or_default().lines() {
            if let Some((file, rest)) = row.split_once(".cs(")
                && let Some(n) = rest.split([',', ')']).next().and_then(|s| s.parse().ok())
                && let Some(loc) = location(root, &format!("{file}.cs"), n)
            {
                return Some(loc);
            }
            if let Some((_, at)) = row.rsplit_once("(at ")
                && let Some((file, n)) = at.trim_end_matches(')').rsplit_once(':')
                && let Ok(n) = n.parse()
                && let Some(loc) = location(root, file, n)
            {
                return Some(loc);
            }
        }
    }
    None
}

pub fn toolbar(s: &Native, cx: &mut Context<Native>) -> impl IntoElement + use<> {
    let c = &s.console;
    let mut bar = div()
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .h(px(33.))
        .flex_none()
        .bg(rgb(0x1b2025))
        .text_size(px(12.));
    let ready = c.fresh(&s.project());
    let playing = c.state["playing"] == true;
    let paused = c.state["paused"] == true;
    let compiling = c.state["compiling"] == true;
    let label = if !ready && !c.state.is_null() {
        if c.mcp && c.delay().is_none() {
            "Eski veri · Yenile"
        } else {
            "Eski veri · Yeniden bağlanıyor"
        }
    } else if c.sending {
        "Gönderiliyor…"
    } else if !ready {
        if c.error.is_empty() {
            "Bağlanıyor…"
        } else {
            "Bağlı değil"
        }
    } else if compiling {
        "Derleniyor"
    } else if paused {
        "Duraklatıldı"
    } else if playing {
        "Play"
    } else {
        "Edit"
    };
    bar = bar.child(
        button(
            "mcp-connect",
            if c.mcp {
                if c.error.is_empty() {
                    "MCP · Bırak"
                } else {
                    "Yerel eklenti"
                }
            } else {
                "MCP’ye bağlan"
            },
            c.mcp,
        )
        .on_click(cx.listener(|s, _, _, cx| {
            if !s.console.can_query() || (s.console.busy && s.console.mcp) {
                return;
            }
            let toggle = !s.console.mcp;
            s.console = Console {
                mcp: toggle,
                project: s.project(),
                tab: s.console.tab,
                test: if s.console.test["status"] == "running" {
                    std::mem::take(&mut s.console.test)
                } else {
                    Value::Null
                },
                ..Default::default()
            };
            s.poll_console(cx);
            cx.notify();
        })),
    );
    bar = bar.child(
        div()
            .text_color(rgb(if ready { 0x8fe1bf } else { 0xe5bd82 }))
            .child(format!(
                "{}  ·  {label}",
                if c.mcp { "MCP" } else { "Unity" }
            )),
    );
    if ready && !compiling && !c.test_running()
        && (crate::unity_panels::playback_panel(s).is_none() || s.unity_project() != s.project()) {
        bar = bar.child(playback(s,cx));
    }
    bar.child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .px_1()
            .text_color(rgb(0xc9ae92))
            .child(if ready && c.mcp {
                format!(
                    "{} · {} · {}",
                    c.state["instance"].as_str().unwrap_or("Unity"),
                    c.state["endpoint"].as_str().unwrap_or("?"),
                    c.state["projectRoot"].as_str().unwrap_or(&c.project)
                )
            } else {
                c.error.clone()
            }),
    )
    .child(
        button("unity-retry", "Yenile", false).on_click(cx.listener(|s, _, _, cx| {
            s.console.refresh = true;
            s.poll_console(cx);
        })),
    )
}

pub fn playback(s: &Native, cx: &mut Context<Native>) -> gpui::Div {
    let c = &s.console;
    let mut bar = div().flex().flex_none().items_center().gap_1().text_size(px(12.));
    if !c.fresh(&s.project()) || c.state["compiling"] == true || c.test_running() {
        let label = if c.test_running() { "Test çalışıyor" }
            else if c.state["compiling"] == true { "Derleniyor…" }
            else if c.error.is_empty() { "Unity bağlanıyor…" }
            else { "Unity · Yenile" };
        return bar.child(button("unity-playback-refresh", label, false)
            .on_click(cx.listener(|s,_,_,cx| {
                s.console.refresh = true;
                s.poll_console(cx);
            })));
    } else {
        let playing = c.state["playing"] == true;
        let paused = c.state["paused"] == true;
        for (action, title, visible) in [
            ("play", "▶ Play", !playing),
            ("pause", "Ⅱ Pause", playing && !paused),
            ("resume", "▶ Devam", playing && paused),
            ("step", "▷ Step", playing && paused),
            ("stop", "■ Stop", playing),
        ] {
            if visible {
                bar = bar.child(button(action, title, c.command == Some(action)).on_click(
                    cx.listener(move |s, _, _, cx| {
                        if s.waiting || !s.console.can_query() || !s.console.fresh(&s.project())
                            || s.console.state["compiling"] == true || s.console.test_running() {
                            return;
                        }
                        s.console.command = Some(action);
                        s.status = format!("Unity · {action}…");
                        s.poll_console(cx);
                        cx.notify();
                    }),
                ));
            }
        }
    }
    bar
}

pub fn panel(s: &Native, cx: &mut Context<Native>) -> impl IntoElement + use<> {
    let con = &s.console;
    let all = con.state["entries"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut filters = div()
        .flex()
        .items_center()
        .gap_1()
        .h(px(31.))
        .flex_none()
        .px_2();
    for (tab, title) in ["Console", "Hierarchy · MCP", "Testler", "Görevler"]
        .iter()
        .enumerate()
    {
        filters = filters.child(button(("unity-tab", tab), *title, con.tab == tab).on_click(
            cx.listener(move |s, _, _, cx| {
                s.console.tab = tab;
                if tab == 1 {
                    s.load_hierarchy(cx);
                }
                cx.notify();
            }),
        ));
    }
    let kinds = ["", "error", "warning", "log"];
    if con.tab == 0 {
        for (i, title) in ["Tümü", "Hata", "Uyarı", "Log"].iter().enumerate() {
            let count = all
                .iter()
                .filter(|v| i == 0 || v["kind"] == kinds[i])
                .count();
            filters = filters.child(
                button(("severity", i), format!("{title} {count}"), con.filter == i).on_click(
                    cx.listener(move |s, _, _, cx| {
                        s.console.filter = i;
                        s.console.selected = None;
                        cx.notify();
                    }),
                ),
            );
        }
    }
    let project = s.project();
    if con.tab == 0
        && let Some(key) = con.next_error(&project)
    {
        filters = filters.child(
            button("suggest-unity", "Yeni hata → Taslak", true).on_click(cx.listener(
                move |s, _, _, cx| {
                    if s.project() == project
                        && s.console.next_error(&project).as_ref() == Some(&key)
                    {
                        s.console.proposed.insert(key.clone());
                        s.share(
                            format!("Unity hatasının nedenini ve çözümünü incele.\n{key}"),
                            true,
                            cx,
                        );
                    }
                },
            )),
        );
    }
    filters = filters.child(div().flex_1()).child(
        button("hide-console", "×", false)
            .on_click(cx.listener(|s, _, _, cx| s.toggle_console(cx))),
    );
    let shell = div()
        .size_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .text_size(px(12.))
        .bg(rgb(0x191e23))
        .child(toolbar(s, cx))
        .child(filters);
    if con.tab == 3 {
        let mut feed = div()
            .id("job-events")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_2();
        if s.jobs.queue.log(s.index).next().is_none() {
            feed = feed.child("Bu projede henüz görev hareketi yok");
        }
        for event in s.jobs.queue.log(s.index) {
            feed = feed.child(div().py_1().child(event.clone()));
        }
        return shell.child(feed);
    }
    if con.tab == 1 {
        return shell.child(crate::hierarchy::panel(s, cx));
    }
    if con.tab == 2 {
        return shell.child(test_panel(s, cx));
    }
    let mut list = div()
        .id("unity-logs")
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_y_scroll();
    let root = s.project();
    let mut shown = 0;
    for (i, entry) in all.iter().enumerate() {
        if con.filter != 0 && entry["kind"] != kinds[con.filter] {
            continue;
        }
        shown += 1;
        let loc = source(Path::new(&root), entry);
        let target = loc
            .as_ref()
            .map(|v| {
                format!(
                    "{}:{}",
                    Path::new(v["file"].as_str().unwrap())
                        .file_name()
                        .unwrap()
                        .to_string_lossy(),
                    v["line"]
                )
            })
            .unwrap_or_default();
        let (symbol, tone) = match entry["kind"].as_str() {
            Some("error") => ("●", 0xf28b82),
            Some("warning") => ("▲", 0xeac78e),
            _ => ("●", 0x8fc5eb),
        };
        let label = entry["message"]
            .as_str()
            .unwrap_or_default()
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(320)
            .collect::<String>();
        list = list.child(
            div()
                .id(("unity-log", i))
                .flex()
                .items_center()
                .h(px(26.))
                .gap_2()
                .px_2()
                .cursor_pointer()
                .bg(rgb(if Some(entry) == con.selected.as_ref() {
                    0x25403a
                } else {
                    0x14191e
                }))
                .hover(|d| d.bg(rgb(0x253039)))
                .child(div().text_color(rgb(tone)).child(symbol))
                .child(div().flex_1().truncate().child(label))
                .child(div().text_color(rgb(0x92d5b9)).child(target))
                .on_click(cx.listener(move |s, _, _, cx| {
                    if !s.console.fresh(&s.project()) {
                        return;
                    }
                    let Some(item) = s.console.state["entries"].get(i).cloned() else {
                        return;
                    };
                    s.console.selected = Some(item.clone());
                    if let Some(loc) = source(Path::new(&s.project()), &item) {
                        s.jump_to(&loc, cx);
                    }
                    cx.notify();
                })),
        );
    }
    if shown == 0 {
        list = list.child(
            div()
                .p_3()
                .text_color(rgb(0x9fadb7))
                .child(if !con.error.is_empty() {
                    format!("{} · {}", s.project(), con.error)
                } else if con.state.is_null() {
                    "Unity bekleniyor…".to_owned()
                } else {
                    "Bu filtrede kayıt yok.".to_owned()
                }),
        );
    }
    let mut content = div().flex().flex_1().min_h_0().child(list);
    if let Some(v) = &con.selected {
        let details = format!(
            "{}\n{}",
            v["message"].as_str().unwrap_or(""),
            v["stack"].as_str().unwrap_or("")
        );
        content = content.child(
            div()
                .w(gpui::relative(0.4))
                .flex()
                .flex_col()
                .p_1()
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .child(
                            button("copy-stack", "Kopyala", false).on_click(cx.listener({
                                let copy = details.clone();
                                move |_, _, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        copy.clone(),
                                    ))
                                }
                            })),
                        )
                        .when(con.fresh(&root), |row| {
                            row.child(button("job-stack", "Ajanlara yaz", false).on_click(
                                cx.listener({
                                    let text = details.clone();
                                    let file = source(Path::new(&root), v)
                                        .and_then(|v| v["file"].as_str().map(str::to_owned))
                                        .unwrap_or_default();
                                    move |s, _, _, cx| {
                                        if s.console.fresh(&s.project()) {
                                            s.new_job(text.clone(), file.clone(), cx)
                                        }
                                    }
                                }),
                            ))
                        })
                        .child(button("hide-stack", "×", false).on_click(cx.listener(
                            |s, _, _, cx| {
                                s.console.selected = None;
                                cx.notify();
                            },
                        ))),
                )
                .child(
                    div()
                        .id("unity-stack")
                        .overflow_y_scroll()
                        .flex_1()
                        .min_h_0()
                        .font_family("Consolas")
                        .child(details),
                ),
        );
    }
    shell.child(content)
}
#[test]
#[ignore = "Read-only probe for an idle Unity MCP endpoint"]
fn live_unity_suggestions() {
    let Ok(project) = std::env::var("SHELBAY_QA_UNITY") else {
        return;
    };
    let mut client = unity_mcp::Client::connect(Path::new(&project)).unwrap();
    let mut state = client
        .poll(
            true,
            None,
            Some(&Extra::Hierarchy {
                parent: None,
                cursor: 0,
            }),
        )
        .unwrap();
    let mut c = Console {
        project: project.clone(),
        healthy_at: Some(Instant::now()),
        ..Default::default()
    };
    c.page.data = state["extra"].take();
    c.state = state;
    let errors = c.state["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "error")
        .count();
    let objects = c.page.data["items"].as_array().unwrap().len();
    println!("errors={errors}, objects={objects}");
    assert_eq!(c.next_error(&project).is_some(), errors > 0);
    if objects > 0 {
        c.page.selected = Some(0);
        assert!(c.context(&project, "@hierarchy").is_ok());
    }
    drop(client);
    c.failed("offline".into(), true);
    assert!(c.next_error(&project).is_none());
    assert!(c.context(&project, "@hierarchy").is_err());
}
#[test]
fn scene_change_clears_selection_and_stale_errors() {
    let item = json!({"kind":"error","message":"bad"});
    let mut c = Console {
        project: "Project".into(),
        state: json!({"scene":{"path":"A"},"entries":[item,{"kind":"error","message":"other"}]}),
        selected: Some(item),
        healthy_at: Some(Instant::now()),
        ..Default::default()
    };
    c.page.data = json!({"items":[{"path":"Root/A","instanceID":1}]});
    c.page.selected = Some(0);
    let text = c.context("Project", "@error").unwrap();
    assert!(text.contains("bad") && !text.contains("other") && !text.contains("Root/A"));
    let text = c.context("Project", "@hierarchy").unwrap();
    assert!(text.contains("Root/A") && !text.contains("bad"));
    assert!(c.update_scene(&json!({"scene":{"path":"B"},"entries":[]})));
    assert!(c.selected.is_none() && c.page.selected.is_none() && c.page.data.is_null());
    assert!(c.context("Project", "@error").is_err());
    assert!(c.context("Project", "@hierarchy").is_err());
}

#[test]
fn test_runs_are_bound_to_the_exact_tree_and_version() {
    use crate::review::git;
    use std::fs;
    let temp = std::env::temp_dir().join(format!(
        "shelbay-inputs-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&temp).unwrap();
    let root = temp.join("root");
    let tree = temp.join("copy");
    fs::create_dir_all(root.join("Assets")).unwrap();
    fs::write(root.join("Assets/Board.cs"), "initial").unwrap();
    git(&root, &["init", "-q"]).unwrap();
    git(&root, &["add", "Assets"]).unwrap();
    git(
        &root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--no-gpg-sign",
            "-qm",
            "initial",
        ],
    )
    .unwrap();
    git(&root, &["worktree", "add", "--detach", "../copy", "HEAD"]).unwrap();
    let run = TestRun {
        input: Inputs::capture(&tree).unwrap(),
        started: SystemTime::now(),
        mode: "EditMode",
        result: "1 geçti".into(),
        passed: true,
    };
    let base = run.input.head.as_deref().unwrap();
    assert!(run.require_pass(&tree, base).is_ok());
    assert!(run.require_pass(&root, base).is_err());
    assert!(run.require_pass(&tree, "different").is_err());
    assert!(
        TestRun {
            passed: false,
            ..run.clone()
        }
        .require_pass(&tree, base)
        .is_err()
    );
    assert!(run.for_tree(&tree, base).contains("1 geçti"));
    assert!(run.for_tree(&root, base).contains("geçersiz"));
    assert!(run.for_tree(&tree, "different").contains("geçersiz"));
    let state = json!({"compiling":false});
    assert!(run.is_current(Some(&run.input), &state, &state));
    assert!(!run.is_current(Some(&run.input), &state, &json!({"compiling":true})));
    fs::write(tree.join("Assets/Board.cs"), "modified").unwrap();
    assert!(run.require_pass(&tree, base).is_err());
    assert!(run.for_tree(&tree, base).contains("geçersiz"));
    fs::remove_dir_all(temp).unwrap();
}

#[test]
fn replay_unity_exceptions_and_disconnect() {
    let sample=std::env::var("SHELBAY_QA_CONSOLE_SAMPLE")
        .map(|s|serde_json::from_str::<Value>(&s).unwrap())
        .unwrap_or_else(|_| json!([{"type":"Exception","message":"first"},{"type":"Exception","message":"first"},{"type":"Exception","message":"second"}]));
    let expected: std::collections::BTreeSet<_> = sample
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["message"].as_str().unwrap())
        .collect();
    assert!(!expected.is_empty());
    let count = expected.len();
    let entries = unity_mcp::tests::replay_console(sample);
    let mut c = Console {
        project: "QA".into(),
        state: json!({"entries":entries}),
        healthy_at: Some(Instant::now()),
        ..Default::default()
    };
    for _ in 0..count {
        let key = c.next_error("QA").unwrap();
        assert!(c.proposed.insert(key));
    }
    assert!(c.next_error("QA").is_none());
    c.proposed.clear();
    c.failed("offline".into(), true);
    assert!(c.next_error("QA").is_none());
    println!("{count} distinct suggestions, zero stale");
}
#[test]
fn suggestions_deduplicate_repeated_unity_errors() {
    let error = json!({"kind":"error","message":"bad","line":3,"file":"A.cs"});
    let state = json!({"entries":vec![error;100]});
    let mut seen = std::collections::BTreeSet::new();
    seen.insert(suggestion(&state, &seen).unwrap());
    assert!(suggestion(&state, &seen).is_none());
}
#[test]
fn snapshot_is_read_only_after_failure_and_retries_are_bounded() {
    let mut c = Console {
        project: "A".into(),
        mcp: true,
        state: json!({"endpoint":"127.0.0.1:6401","entries":[{"kind":"error"}]}),
        healthy_at: Some(Instant::now()),
        latency: Some(Duration::from_millis(23)),
        test: json!({"status":"succeeded"}),
        command: Some("play"),
        extra: Some(Extra::Start("PlayMode")),
        ..Default::default()
    };
    assert!(c.fresh("A"));
    assert!(!c.fresh("B"));
    assert!(c.next_error("A").is_some());
    assert!(c.next_error("B").is_none());
    c.healthy_at = Some(Instant::now() - Duration::from_secs(6));
    assert!(!c.fresh("A"));
    assert!(c.next_error("A").is_none());
    for wait in [2, 4, 8] {
        c.failed("timeout".into(), true);
        assert!(c.next_error("A").is_none());
        assert_eq!(c.delay(), Some(Duration::from_secs(wait)));
        assert!(c.command.is_none() && c.extra.is_none() && c.test.is_null());
        assert_eq!(c.state["entries"][0]["kind"], "error");
        assert!(c.doctor().contains("Eski veri") && c.doctor().contains("23 ms"));
    }
    c.failed("timeout".into(), true);
    assert!(c.delay().is_none());
    c.begin_refresh();
    assert!(!c.fresh("A"));
    c.failed("wrong project".into(), false);
    assert!(c.delay().is_none());
}
#[test]
fn editing_invalidates_previous_test_results() {
    let mut c = Console {
        project: "A".into(),
        state: json!({"entries":[]}),
        healthy_at: Some(Instant::now()),
        test: json!({"status":"succeeded"}),
        ..Default::default()
    };
    c.invalidate_after_edit();
    assert!(!c.fresh("A") && c.test.is_null() && c.refresh);
    c.begin_refresh();
    assert!(!c.fresh("A"));
}
#[test]
fn refresh_retries_mcp_and_keeps_a_working_bridge() {
    let mut con = Console {
        error: "offline".into(),
        refresh: true,
        ..Default::default()
    };
    con.begin_refresh();
    assert!(con.mcp && con.error.is_empty() && !con.refresh);
    con.error = "busy".into();
    con.begin_refresh();
    assert!(con.mcp && con.error.is_empty());
    let mut local = Console {
        state: json!({"playing":false}),
        ..Default::default()
    };
    local.begin_refresh();
    assert!(!local.mcp);
}
#[test]
fn routes_project_sources_only() {
    let root = Path::new(r"C:\Test");
    assert_eq!(
        source(root, &json!({"stack":"Call (at Assets/Foo Bar.cs:38)"})).unwrap()["line"],
        38
    );
    assert_eq!(
        source(root, &json!({"message":"Assets/S.cs(7,2): error CS1001"})).unwrap()["line"],
        7
    );
    assert_eq!(
        source(root, &json!({"file":"C:/Test/Assets/S.cs","line":3})).unwrap()["file"],
        r"Assets\S.cs"
    );
    assert!(source(root, &json!({"file":"Assets/../private.cs","line":1})).is_none());
    assert!(source(root, &json!({"file":"C:/Other/Assets/Foo.cs","line":1})).is_none());
}

fn test_label(job: &Value) -> String {
    let mode = job["mode"].as_str().unwrap_or("Test");
    let summary = &job["result"]["summary"];
    match job["status"].as_str() {
        Some("running") => format!(
            "{mode} · {} / {}",
            job["progress"]["completed"].as_u64().unwrap_or(0),
            job["progress"]["total"]
                .as_u64()
                .map(|n| n.to_string())
                .unwrap_or_else(|| "?".into())
        ),
        Some("failed") => format!("{mode} · Çalıştırma hatası"),
        Some("succeeded") if summary["total"] == 0 => format!("{mode} · Test bulunamadı"),
        Some("succeeded") if summary["failed"].is_number() => format!(
            "{mode} · {} geçti · {} hata · {} atlandı",
            summary["passed"], summary["failed"], summary["skipped"]
        ),
        _ => "Testler".into(),
    }
}

fn test_details(job: &Value) -> String {
    let mut text = test_label(job);
    for msg in [
        &job["error"],
        &job["progress"]["current_test_full_name"],
        &job["progress"]["blocked_reason"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    {
        text.push_str(&format!("\n{msg}"));
    }
    for row in job["result"]["results"]
        .as_array()
        .or_else(|| job["progress"]["failures_so_far"].as_array())
        .into_iter()
        .flatten()
        .take(50)
    {
        for field in ["fullName", "full_name", "state", "message", "stackTrace"] {
            if let Some(msg) = row[field].as_str() {
                text.push_str(&format!("\n{msg}"));
            }
        }
        text.push('\n');
    }
    text
}

pub fn test_controls(s: &Native, cx: &mut Context<Native>) -> gpui::Div {
    let c = &s.console;
    let mut bar = div().flex().flex_none().items_center().gap_1();
    if s.projects[s.index]["kind"] != "Unity" {
        return bar;
    }
    bar = bar.child("Seçili proje");
    if !c.mcp || !c.fresh(&s.project()) {
        return bar.child(
            button("tests-mcp", "Testler · MCP’ye bağlan", false).on_click(cx.listener(
                |s, _, _, cx| {
                    if s.console.can_query() && !s.waiting {
                        s.enable_mcp();
                        s.poll_console(cx);
                        cx.notify();
                    }
                },
            )),
        );
    }
    if !c.test_running() && c.state["playing"] == false && c.state["compiling"] == false {
        for mode in ["EditMode", "PlayMode"] {
            bar = bar.child(
                button(mode, format!("▶ {mode}"), false).on_click(cx.listener(
                    move |s, _, _, cx| {
                        if !s.console.fresh(&s.project()) {
                            return;
                        }
                        let c = &mut s.console;
                        if !c.can_query()
                            || c.test_running()
                            || s.waiting
                            || !c.mcp
                            || c.state.is_null()
                        {
                            return;
                        }
                        c.test = Value::Null;
                        c.run = None;
                        s.changes.tests.remove(&c.project);
                        c.test_error.clear();
                        c.extra = Some(Extra::Start(mode));
                        s.status = format!("Unity · {mode} testleri başlatılıyor…");
                        s.poll_console(cx);
                        cx.notify();
                    },
                )),
            );
        }
    }
    let label = if !c.test_error.is_empty() {
        "Test · Hata".into()
    } else if c.test.is_null() && c.test_running() {
        "Unity · Test sürüyor".into()
    } else {
        test_label(&c.test)
    };
    bar.child(
        button("test-detail", label, c.test_running())
            .on_click(cx.listener(|s, _, _, cx| s.open_unity_context("@tests", cx))),
    )
}

fn test_panel(s: &Native, cx: &mut Context<Native>) -> gpui::Div {
    let c = &s.console;
    let mut bar = test_controls(s, cx);
    if !c.mcp || !c.fresh(&s.project()) {
        return div()
            .px_2()
            .child(bar)
            .child("Güncel test durumu için ana projeye ait MCP bağlantısı gerekli.");
    }
    let mut text = if c.test.is_null() {
        "Çalıştırılmadı · Testler seçili Unity projesinde çalışır. PlayMode oyun moduna geçer."
            .to_string()
    } else {
        test_details(&c.test)
    };
    if let Some(run) = &c.run {
        text = format!("{}\n{}\n{text}", run.input.project.display(), run.label());
    }
    if !c.test_error.is_empty() {
        text = format!("{}\n{text}", c.test_error);
        if c.test["status"] == "running" {
            bar = bar
                .child(
                    button("test-retry", "Sonucu sorgula", false).on_click(cx.listener(
                        |s, _, _, cx| {
                            s.console.test_error.clear();
                            s.console.last = None;
                            cx.notify();
                        },
                    )),
                )
                .child(
                    button("test-forget", "İzlemeyi bırak", false).on_click(cx.listener(
                        |s, _, _, cx| {
                            s.console.test = Value::Null;
                            s.console.run = None;
                            s.console.test_error.clear();
                            cx.notify();
                        },
                    )),
                );
        }
    }
    if let Some(id) = c.test["job_id"].as_str() {
        let context = text.chars().take(3500).collect::<String>();
        if c.fresh(&s.project()) {
            bar = bar.child(
                button("test-job", "Ajanlara yaz", false).on_click(cx.listener(
                    move |s, _, _, cx| {
                        if s.console.fresh(&s.project()) {
                            s.new_job(context.clone(), String::new(), cx)
                        }
                    },
                )),
            );
        }
        text = format!("Test ID · {id}\n{text}");
    }
    div()
        .flex()
        .flex_col()
        .gap_1()
        .px_2()
        .flex_1()
        .min_h_0()
        .child(bar)
        .child(
            div()
                .id("test-results")
                .overflow_y_scroll()
                .flex_1()
                .min_h_0()
                .font_family("Consolas")
                .child(text),
        )
}

#[test]
fn only_complete_nonempty_passing_runs_unlock_changes() {
    let mut job = json!({"status":"succeeded","result":{"summary":{"total":2,"failed":0,"passed":1,"skipped":1}}});
    assert!(tests_passed(&job));
    for status in ["running", "failed", "cancelled"] {
        job["status"] = json!(status);
        assert!(!tests_passed(&job));
    }
    job["status"] = json!("succeeded");
    for summary in [
        json!({"total":0,"failed":0,"passed":0,"skipped":0}),
        json!({"total":1,"failed":0,"passed":0,"skipped":1}),
        json!({"total":2,"failed":0,"passed":1,"skipped":0}),
        json!({"total":1,"passed":1,"skipped":0}),
        json!({"total":2,"failed":1,"passed":1,"skipped":0}),
    ] {
        job["result"]["summary"] = summary;
        assert!(!tests_passed(&job));
    }
}

#[test]
fn test_completion_can_have_failures() {
    let job = json!({"status":"succeeded","mode":"PlayMode","result":{"summary":{"total":2,"failed":1,"passed":1,"skipped":0},"results":[{"fullName":"Board.Reset","message":"Missing"}]}});
    let text = test_details(&job);
    assert!(text.contains("1 hata") && text.contains("Board.Reset") && text.contains("Missing"));
}
