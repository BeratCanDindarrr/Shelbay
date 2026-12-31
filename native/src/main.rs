#![windows_subsystem = "windows"]
mod agents;
#[path = "../../src/backend.rs"]
mod backend;
mod blocks;
mod bridge;
mod budget;
mod changes;
mod code_search;
mod codeview;
mod comfy;
mod completions;
mod console;
mod doctor;
mod editor;
mod game;
mod guard;
mod hierarchy;
mod host;
mod inbox;
mod jobs;
mod layouts;
mod links;
mod meter;
mod palette;
mod panels;
mod popup;
mod profile;
mod project;
mod questions;
mod recovery;
mod reload;
mod updates;
mod review;
mod selection;
mod sharing;
mod shell;
mod stream;
mod texture;
mod theme;
mod tools_dock;
mod typing;
mod unity_mcp;
mod unity_panels;
#[path = "../../src/usage.rs"]
mod usage;
mod validation;
use backend::{Backend, Sink};
use gpui::{
    App, Bounds, Context, FocusHandle, KeyDownEvent, Window, WindowBounds, WindowOptions, div,
    prelude::*, px, rgb,
};
use serde_json::{Value, json};
use std::path::Path;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

struct Session {
    ask: questions::State,
    last_output: Option<Instant>,
    blocks: blocks::Log,
    generation: u64,
    dsr: String,
    cache: panels::Cache,
    name: String,
    screen: vt100::Parser,
    selection: Option<selection::Selection>,
    viewport: selection::Viewport,
    shell: shell::Shell,
    id: u64,
    project: usize,
    ended: bool,
    alert: bool,
    question: String,
    job: jobs::Record,
}
struct Native {
    update: updates::State,
    link: agents::Link,
    palette: palette::Palette,
    sharing: Option<sharing::Pending>,
    ctrl_links: bool,
    clock_second: u64,
    notice: Option<u64>,
    archive: Vec<(usize, blocks::Record)>,
    doctor: doctor::State,
    comfy: comfy::Gallery,
    jobs: jobs::Board,
    recovery: recovery::Recovery,
    changes: changes::Changes,
    codeview: codeview::View,
    inbox: bool,
    client: bool,
    theme: theme::Theme,
    game: game::Game,
    game_open: bool,
    unity_panels: unity_panels::Panels,
    unity_host: i64,
    console_open: bool,
    console: console::Console,
    layouts: layouts::Layouts,
    handoff: bool,
    waiting: bool,
    pending_io: [u64; 5],
    last_input: Option<Instant>,
    reload_pending: bool,
    detached: std::collections::BTreeMap<u64, (f32, f32)>,
    main_window: gpui::AnyWindowHandle,
    dragging: Option<u64>,
    profile: Value,
    profile_source: String,
    backend: Arc<Backend>,
    sender: Sink,
    focus: FocusHandle,
    projects: Vec<Value>,
    index: usize,
    commands: Value,
    sessions: Vec<Session>,
    active: usize,
    seq: u64,
    dock: panels::Dock,
    browser: project::Browser,
    project_open: bool,
    project_height: f32,
    launcher: bool,
    editor_open: bool,
    split: f32,
    area: (f32, f32),
    code: String,
    file: String,
    original: String,
    caret: usize,
    diagnostics: Value,
    editor_focus: bool,
    tool_focus: Option<u64>,
    edit: editor::EditorState,
    status: String,
    meter: meter::Meter,
    show_meter: bool,
    task: Option<String>,
    finder: bool,
    query: String,
    files: Vec<String>,
    recent: Vec<String>,
    recent_files: Vec<String>,
    code_search: code_search::Search,
    sidebar: bool,
    agent_view: bool,
    last_close: Option<Instant>,
    closing: Option<u64>,
    hide_project: Option<usize>,
}
fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<String>,
    active: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_2()
        .py_1()
        .rounded_sm()
        .cursor_pointer()
        .whitespace_nowrap()
        .overflow_hidden()
        .bg(rgb(if active { 0x244438 } else { 0x1a1e22 }))
        .text_color(rgb(if active { 0x91ebc3 } else { 0xd0d7dc }))
        .hover(|el| el.bg(rgb(0x333b40)))
        .child(label.into())
}
impl Native {
    fn new(window: &mut Window, cx: &mut Context<Self>, snapshot: Value) -> Self {
        let unity_host = unity_panels::register(window);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let backend = Arc::new(Backend::default());
        let (rx, sender) = stream::Queue::new(|| {});
        let client = std::env::args().any(|a| a == "--client");
        if client {
            reload::connect(sender.clone());
            window.on_next_frame(|w, _| {
                w.on_next_frame(|_, _| {
                    let _ = reload::send("ready", &Value::Null);
                })
            });
        }
        let init = backend.call("init", json!([]), sender.clone()).unwrap();
        let projects = init["projects"].as_array().unwrap().clone();
        let index = projects
            .iter()
            .position(|p| p["name"] == "TrafficYarn" && p["hidden"] != true)
            .or_else(|| projects.iter().position(|p| p["hidden"] != true))
            .unwrap_or(0);
        let weak = cx.weak_entity();
        window.on_window_should_close(cx,move|_,cx|weak.update(cx,|v,cx|{
    if v.pending_io[4]!=0||v.waiting||v.changes.busy||v.jobs.busy||v.jobs.queue.starting.is_some(){return false;}
    if (!v.jobs.queue.empty()||v.browser.dirty()||v.code!=v.original||v.sessions.iter().any(|s|!s.ended))&&!v.last_close.is_some_and(|t|t.elapsed()<Duration::from_secs(4)){
      v.last_close=Some(Instant::now());v.status=format!("Açık işler veya değişiklikler var. Sıradaki {} iş silinecek. Çıkmak için 4 saniye içinde tekrar kapat.",v.jobs.queue.len());cx.notify();return false
    }
    if !unity_panels::can_close(v,cx) {return false;}
    if !v.install_on_exit(cx) {return false;}
    if !doctor::safe_mode()&&!std::env::args().any(|arg|arg=="--verify"||arg=="--bridge-test"||arg=="--agents"){
     let _=std::fs::create_dir_all(".local");
     let _=std::fs::write(".local/layout.json",json!({"project":v.project(),"project_open":v.project_open,"project_height":v.project_height,"split":v.split,"codeview":v.codeview,"editor":v.editor_open,"file":v.file,"owner":v.edit.owner,"recent":v.recent}).to_string());
    }
    v.autosave(true);v.shutdown_sessions();if !v.detached.is_empty(){cx.quit();}true
  }).unwrap_or(true));
        cx.spawn(async move |this, cx| {
            let mut poll = Instant::now();
            loop {
                if rx.pending() {
                    cx.background_executor()
                        .timer(Duration::from_millis(2))
                        .await;
                } else {
                    rx.wait(
                        cx.background_executor()
                            .timer(poll.saturating_duration_since(Instant::now())),
                    )
                    .await;
                }

                if this
                    .update(cx, |v, cx| {
                        let mut changed = false;
                        if Instant::now() >= poll {
                            poll = Instant::now()
                                + Duration::from_millis(
                                    if v.game_open || v.console_open || v.changes.open || !v.unity_panels.open.is_empty() {
                                        80
                                    } else {
                                        250
                                    },
                                );
                            v.clock_tick(cx);
                            v.pump_palette(cx);
                            v.poll_doctor(cx);
                            v.poll_diagnostics(cx);
                            v.autosave(false);
                            v.poll_theme(cx);
                            v.poll_game(cx);
                            v.poll_unity_panels(cx);
                            v.poll_console(cx);
                            v.poll_comfy(cx);
                            v.pump_jobs(cx);
                            if v.reload_pending && !v.busy(cx) {
                                v.reload_pending = false;
                                let _ = reload::send("retry", &Value::Null);
                            }
                        }
                        v.doctor.queue = rx.stats();
                        let started = Instant::now();
                        for _ in 0..64 {
                            let Some(data) = rx.pop() else { break };
                            if v.link.active() {
                                match data[0].as_str() {
                                    Some("agent-request") => {
                                        v.agent_request(data[1].as_str().unwrap_or(""), cx);
                                        continue;
                                    }
                                    Some("agent-exit") => {
                                        v.shutdown_sessions();
                                        cx.quit();
                                        break;
                                    }
                                    Some("agent-offline") => {
                                        v.link.disconnect();
                                        v.status =
                                            "Ajan bağlantısı kapandı · Oturumlar açık".into();
                                        changed = true;
                                        continue;
                                    }
                                    _ => {}
                                }
                            }
                            if data[0] == "handoff" {
                                v.handoff = true;
                                continue;
                            }
                            if data[0] == "retire" {
                                cx.quit();
                                break;
                            }
                            if data[0] == "resume" {
                                v.waiting = false;
                                changed = true;
                                continue;
                            }
                            if data[0] == "reload" {
                                v.reload(cx);
                                cx.notify();
                                break;
                            }
                            if data[0] == "status" {
                                v.status = data[1].as_str().unwrap_or_default().into();
                                changed = true;
                                continue;
                            }
                            let Some(s) = v
                                .sessions
                                .iter_mut()
                                .find(|s| Some(s.id) == data[0].as_u64())
                            else {
                                continue;
                            };
                            let before = (s.alert, s.ended, s.shell.badge());
                            let mut signal = false;
                            let ask_changed;
                            if let Some(text) = data[1].as_str() {
                                if !text.is_empty() {
                                    s.last_output = Some(Instant::now());
                                }
                                if s.shell.integrated {
                                    let row = s.viewport.history
                                        + s.screen.screen().cursor_position().0 as usize;
                                    signal = s.blocks.observe(text, row, s.viewport.history);
                                } else {
                                    s.blocks.external(text)
                                }
                                stream::process(&mut s.screen, &mut s.dsr, text, |r, c| {
                                    let args = json!([s.id, format!("\x1b[{r};{c}R")]);
                                    if v.client {
                                        let _ = reload::send("input", &args);
                                    } else {
                                        let _ = v.backend.call("input", args, v.sender.clone());
                                    }
                                });
                                s.update_history();
                                let last = s.shell.permission_seq;
                                s.shell
                                    .observe_session(text, s.job.structured_permissions());
                                for file in s.shell.files.drain(..) {
                                    if !s.job.outputs.contains(&file) {
                                        if s.job.outputs.len() >= 12 {
                                            s.job.outputs.remove(0);
                                        }
                                        s.job.outputs.push(file);
                                        changed = true;
                                    }
                                }
                                if last != s.shell.permission_seq {
                                    changed = true;
                                    s.alert = false;
                                    s.question.clear();
                                }
                                let typing_echo = v
                                    .last_input
                                    .is_some_and(|t| t.elapsed() < Duration::from_millis(350))
                                    && s.screen.screen().alternate_screen();
                                let heuristic = !s.job.structured_permissions()
                                    && !typing_echo
                                    && inbox::observe(&mut s.question, text);
                                if heuristic || !s.shell.request.is_empty() {
                                    if !s.alert
                                        || s.shell.risk == "Bilinmiyor"
                                        || !s.shell.request.is_empty()
                                    {
                                        let observed = if !s.shell.request.is_empty() {
                                            s.shell.request.as_str()
                                        } else {
                                            text
                                        };
                                        s.shell.risk = inbox::classify(observed).into();
                                    }
                                    s.alert = true;
                                }
                                ask_changed = questions::observe(s, text);
                                if !s.shell.prompt_id.is_empty() && s.job.port != 0 {
                                    v.comfy.track(
                                        v.projects[s.project]["id"].as_str().unwrap_or(""),
                                        s.job.port,
                                        &s.shell.prompt_id,
                                    );
                                }
                            } else {
                                s.shell.running = false;
                                if !s.shell.integrated {
                                    s.shell.code = if s.job.stopping {
                                        None
                                    } else {
                                        data[2].as_i64().map(|c| c as i32)
                                    };
                                    signal = s.blocks.finish(s.shell.code);
                                }
                                s.ended = true;
                                s.job.release_images();
                                s.alert = false;
                                ask_changed = questions::finish(s);
                            }
                            changed |= before != (s.alert, s.ended, s.shell.badge())
                                || s.alert
                                || s.selection.is_none()
                                    && (v.detached.contains_key(&s.id)
                                        || (!v.finder && v.dock.visible(s.id)));
                            let ended = !before.1 && s.ended;
                            let id = s.id;
                            if !before.0 && s.alert {
                                v.jobs
                                    .queue
                                    .record(s.project, format!("#{id} · Yanıt bekliyor"));
                            }
                            let notify = signal || !before.0 && s.alert;
                            if ask_changed {
                                v.resize(cx);
                            }
                            if notify {
                                v.signal(id, cx);
                            }
                            if ended {
                                v.job_event(id, cx);
                                if let Some(i) =
                                    v.sessions.iter().position(|t| t.id == id && t.job.stopping)
                                {
                                    v.close_term(i, cx);
                                }
                            }
                            if started.elapsed() >= Duration::from_millis(5) {
                                break;
                            }
                        }
                        if changed {
                            cx.notify()
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        let mut app = Self {
            link: Default::default(),
            palette: Default::default(),
            sharing: None,
            ctrl_links: false,
            clock_second: 0,
            notice: None,
            archive: vec![],
            doctor: Default::default(),
            jobs: Default::default(),
            recovery: Default::default(),
            comfy: Default::default(),
            changes: Default::default(),
            codeview: Default::default(),
            inbox: false,
            client,
            theme: Default::default(),
            game: Default::default(),
            game_open: false,
            unity_panels: Default::default(),
            unity_host,
            console_open: false,
            console: Default::default(),
            layouts: Default::default(),
            handoff: false,
            waiting: false,
            pending_io: [0; 5],
            last_input: None,
            update: Default::default(),
            reload_pending: false,
            detached: Default::default(),
            main_window: window.window_handle(),
            dragging: None,
            profile: Value::Null,
            profile_source: String::new(),
            backend,
            sender,
            focus,
            projects,
            index,
            commands: init["commands"].clone(),
            sessions: vec![],
            active: 0,
            seq: 0,
            dock: Default::default(),
            browser: Default::default(),
            project_open: false,
            project_height: 235.,
            launcher: false,
            editor_open: false,
            split: 0.53,
            area: (1000., 650.),
            code: String::new(),
            file: String::new(),
            original: String::new(),
            caret: 0,
            diagnostics: Value::Null,
            editor_focus: false,
            tool_focus: None,
            edit: Default::default(),
            status: "Ctrl+Shift+T  Yeni oturum     Ctrl+P  Dosya ara     Alt+F12  Terminal".into(),
            meter: Default::default(),
            show_meter: false,
            task: None,
            finder: false,
            query: String::new(),
            files: vec![],
            recent: vec![],
            recent_files: vec![],
            code_search: Default::default(),
            sidebar: true,
            agent_view: false,
            last_close: None,
            closing: None,
            hide_project: None,
        };
        window.set_window_title("Shelbay");
        if std::env::args().nth(1).as_deref() == Some("--agents") {
            let project = std::env::args().nth(2).unwrap_or_default();
            let Some(i) = app.projects.iter().position(|p| p["id"] == project) else {
                println!("{}", json!({"ready":false,"error":"Kayıtsız proje"}));
                cx.quit();
                return app;
            };
            app.index = i;
            app.reload_profile();
            window.set_window_title("Shelbay · Ajanlar");
            app.status = "Ajan bağlantısı · İzinleri yalnız ilgili terminalde yanıtla".into();
            app.agent_view = true;
            app.link.start(project, app.sender.clone());
            return app;
        }
        #[cfg(test)]
        if std::env::var_os("SHELBAY_PROBE").is_some() {
            return app;
        }
        let verify = std::env::args().any(|arg| arg == "--verify");
        if !snapshot.is_null() {
            app.restore(snapshot, cx);
            app.load_recovery(true);
            return app;
        }
        if !verify
            && !doctor::safe_mode()
            && let Ok(saved) = std::fs::read(".local/layout.json")
            && let Ok(doc) = serde_json::from_slice::<Value>(&saved)
        {
            if let Some(i) = app
                .projects
                .iter()
                .position(|p| p["id"] == doc["project"] && p["hidden"] != true)
            {
                app.index = i
            }
            app.split = doc["split"].as_f64().unwrap_or(0.53).clamp(0.2, 0.8) as f32;
            app.project_height = doc["project_height"].as_f64().unwrap_or(235.).max(110.) as f32;
            app.codeview = serde_json::from_value(doc["codeview"].clone()).unwrap_or_default();
            if doc["project"] == app.projects[app.index]["id"] {
                app.recent = serde_json::from_value(doc["recent"].clone()).unwrap_or_default();
                app.recent.truncate(7);
                if doc["editor"] == true
                    && let Some(name) = doc["file"]
                        .as_str()
                        .filter(|n| !n.is_empty() && *n != profile::NAME)
                {
                    app.restore_file(name, &doc, cx);
                }
            }
            if doc["project_open"] == true {
                app.toggle_project(cx)
            }
        }
        app.reload_profile();
        if !doctor::safe_mode() {
            app.load_recovery(false);
        }
        app.start("PowerShell", cx);
        if updates::enabled() {
            app.check_release(false, cx);
        }
        if client {
            app.status = "Hot reload açık · Rust dosyalarını kaydettiğinde arayüz yenilenir".into();
        }
        if doctor::safe_mode() {
            app.status = "Güvenli mod · Düzen ve taslaklar korunuyor".into();
        }
        if std::env::args().any(|arg| arg == "--verify") {
            app.open_file(r"Assets\_GAME\_Scripts\Core\Board\BoardEvent.cs", cx);
            app.run_editor("diagnostics", cx);
            cx.spawn(async move|this,cx|{
    cx.background_executor().timer(Duration::from_millis(800)).await;
    let _=this.update(cx,|v,cx|{
     let _=v.call("input",json!([1,"Write-Output (17*23)\r"]));
     cx.notify();
    });
    cx.background_executor().timer(Duration::from_millis(1200)).await;
    let _=this.update(cx,|v,cx|{
     let shell=v.sessions.first().is_some_and(|s|s.screen.screen().contents().contains("391"));
     let result=json!({"terminal":shell,"cells":v.sessions.first().map(|s|s.screen.screen().contents().len()),"file":v.file,"status":v.status,"project":v.diagnostics["project"],"ended":v.sessions.first().map(|s|s.ended)});
     let _=std::fs::write(".local/native-check.json",result.to_string());cx.notify();
    });
   }).detach();
        }
        app
    }
    fn project(&self) -> String {
        self.projects[self.index]["id"].as_str().unwrap().to_owned()
    }
    fn background_call(
        &mut self,
        key: &'static str,
        mut args: Value,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Result<Value, String>, &mut Context<Self>) + 'static,
    ) {
        let slot = match key {
            "check" => 0,
            "files" => 1,
            "usage" => 2,
            "comfy" => 3,
            "add" => 4,
            _ => unreachable!(),
        };
        if slot >= 3 && self.pending_io[slot] != 0 {
            return;
        }
        self.pending_io[slot] += 1;
        let revision = self.pending_io[slot];
        if slot == 0 {
            args.as_array_mut().unwrap().push(json!(revision));
            backend::roslyn::supersede(revision);
        }
        self.doctor.started[slot] = Some(Instant::now());
        let backend = self.backend.clone();
        let sender = self.sender.clone();
        let job = cx
            .background_executor()
            .spawn(async move { backend.call(key, args, sender).map_err(|e| e.to_string()) });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |v, cx| {
                if revision != v.pending_io[slot] {
                    return;
                }
                if let Some(start) = v.doctor.started[slot].take() {
                    v.doctor.elapsed[slot] = Some(start.elapsed());
                }
                if slot >= 3 {
                    v.pending_io[slot] = 0;
                }
                if v.status.ends_with("bekleniyor · Doctor") {
                    v.status.clear()
                }
                done(v, result, cx);
                cx.notify()
            });
        })
        .detach();
    }
    fn call(&self, key: &str, args: Value) -> Result<Value, String> {
        if self.client && matches!(key, "input" | "resize" | "start" | "stop") {
            return reload::send(key, &args);
        }
        self.backend
            .call(key, args, self.sender.clone())
            .map_err(|e| e.to_string())
    }
    fn choose(&mut self, i: usize, cx: &mut Context<Self>) -> bool {
        if self.index != i {
            let keep = self.editor_open && self.edit.owner.is_some();
            self.palette = Default::default();
            self.doctor.open = false;

            if self.asset_blocked(cx) {
                return false;
            }
            if !keep && self.code != self.original {
                self.status = "Önce açık dosyayı kaydet · Ctrl+S".into();
                cx.notify();
                return false;
            }
            self.jobs.open = false;
            self.changes.open = false;
            self.inbox = false;
            self.tool_focus = None;
            self.show_meter = false;
            self.doctor.open = false;
            self.unity_panels.switch_project(self.index);
            self.index = i;
            self.console_open = false;
            self.console = Default::default();
            self.game_open = false;
            self.editor_open = keep;
            self.browser = Default::default();
            if self.project_open {
                self.refresh_project(cx);
            }
            self.reload_profile();
            if keep {
                self.recent.retain(|f| f == &self.file);
            } else {
                self.code.clear();
                self.original.clear();
                self.file.clear();
                self.caret = 0;
                self.edit = Default::default();
                self.recent.clear();
            }
            self.recent_files.clear();
            self.code_search = Default::default();
            self.codeview.maximized = false;
            self.files.clear();
            self.editor_focus = false;
            self.finder = false;
            self.task = None;
            if let Some(a) = self
                .sessions
                .iter()
                .position(|s| s.project == i && !s.ended)
            {
                self.active = a;
                self.dock.select(self.sessions[a].id);
            }
        }
        cx.notify();
        true
    }
    fn start(&mut self, name: &str, cx: &mut Context<Self>) {
        self.launcher = false;
        self.seq += 1;
        let mut args = self.launch_args(name);
        if self.task.take().is_some() && !self.query.trim().is_empty() {
            args = vec![
                if name == "Ollama" { "run" } else { "supervise" }.into(),
                self.query.trim().to_string(),
            ];
        }
        let custom = if name == "PowerShell" {
            args = shell::setup(std::env::args().any(|s| s == "--verify" || s == "--bridge-test"));
            self.commands[name].clone()
        } else if self.commands[name].is_null() {
            self.profile["cli"][name].clone()
        } else {
            Value::Null
        };
        if let Err(e) = self.call(
            "start",
            json!([
                self.seq,
                self.project(),
                name,
                args,
                custom,
                name == "PowerShell",
                self.profile["managed_cli"]
                    .as_array()
                    .is_some_and(|list| list.iter().any(|tool| tool == name))
            ]),
        ) {
            self.status = e;
            cx.notify();
            return;
        }
        self.attach(name, Default::default(), true, cx);
    }
    fn attach(&mut self, name: &str, job: jobs::Record, focus: bool, cx: &mut Context<Self>) {
        self.dock
            .add(self.seq, self.sessions.get(self.active).map(|t| t.id));
        self.sessions.push(Session {
            ask: Default::default(),
            last_output: None,
            blocks: blocks::Log::new(name),
            generation: 0,
            dsr: String::new(),
            cache: Default::default(),
            id: self.seq,
            screen: vt100::Parser::new(25, 100, 5000),
            selection: None,
            viewport: Default::default(),
            shell: shell::Shell {
                integrated: name == "PowerShell",
                running: name != "PowerShell",
                ..Default::default()
            },
            name: format!(
                "{}  /  {}  #{}",
                self.projects[self.index]["name"].as_str().unwrap(),
                name,
                self.seq
            ),
            project: self.index,
            ended: false,
            alert: false,
            question: String::new(),
            job,
        });
        if focus || self.sessions.len() == 1 {
            self.select(self.sessions.len() - 1, cx);
        } else {
            self.dock.select(self.sessions[self.active].id);
            if let Some(tool) = self.tool_focus {
                self.dock.select(tool);
            }
        }
    }
    fn select(&mut self, i: usize, cx: &mut Context<Self>) {
        if i < self.sessions.len() && self.choose(self.sessions[i].project, cx) {
            self.active = i;
            if self.notice == Some(self.sessions[i].id) {
                self.notice = None;
            }
            let info = jobs::details(&self.sessions[i]);
            if !info.is_empty() {
                self.status = info;
            }
            if self.detached.remove(&self.sessions[i].id).is_some() {
                self.status = "Terminal ana pencereye döndü".into();
                let main = self.main_window;
                cx.defer(move |cx| {
                    let _ = main.update(cx, |_, w, _| w.activate_window());
                });
            }
            self.dock.select(self.sessions[i].id);
            self.focus_terminal(cx);
            self.resize(cx)
        }
    }
    fn focus_terminal(&mut self, cx: &mut Context<Self>) {
        self.palette = Default::default();
        self.tool_focus = None;
        self.editor_focus = false;
        self.codeview.maximized = false;
        self.finder = false;
        if let Some(t) = self.sessions.get(self.active) {
            self.dock.select(t.id);
            if self.editor_open
                && self.edit.owner.is_some()
                && !self.detached.contains_key(&tools_dock::IDE)
                && !self.dock.visible(tools_dock::IDE)
                && !self.detached.contains_key(&t.id)
            {
                self.codeview.side.dock(&mut self.dock, t.id);
                self.resize(cx);
            }
        }
        cx.notify()
    }
    fn focus_editor(&mut self, cx: &mut Context<Self>) {
        self.palette = Default::default();
        self.tool_focus = Some(tools_dock::IDE);
        self.dock.select(tools_dock::IDE);
        self.editor_open = true;
        self.editor_focus = true;
        self.finder = false;
        cx.notify()
    }
    fn sidebar_close(&mut self, id: u64, confirmed: bool, cx: &mut Context<Self>) {
        let Some(i) = self.sessions.iter().position(|s| s.id == id) else {
            return;
        };
        if !self.sessions[i].ended && !(confirmed && self.closing == Some(id)) {
            self.closing = Some(id);
            cx.notify();
            return;
        }
        self.close_term(i, cx);
    }
    fn close_term(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(s) = self.sessions.get(i) {
            self.closing = None;
            if let Err(e) = self.call("stop", json!([s.id])) {
                self.status = e;
                cx.notify();
                return;
            }
            let id = s.id;
            if !s.ended && s.job.managed() {
                self.sessions[i].job.stopping = true;
                self.status = format!("#{id} kapanıyor · Dosyalar süreç bitince serbest kalacak");
                cx.notify();
                return;
            }
            let background = self.active != i;
            let next = self
                .sessions
                .get(self.active)
                .filter(|t| t.id != id)
                .map(|t| t.id)
                .or_else(|| {
                    self.dock
                        .groups()
                        .into_iter()
                        .find(|g| g.contains(&id))?
                        .into_iter()
                        .find(|&other| other != id)
                });
            self.dock.remove(id);
            self.detached.remove(&id);
            self.archive.extend(
                self.sessions[i]
                    .blocks
                    .records()
                    .map(|r| (self.sessions[i].project, r)),
            );
            if self.archive.len() > 300 {
                self.archive.drain(..self.archive.len() - 300);
            }
            if self.notice == Some(id) {
                self.notice = None
            }
            self.sessions.remove(i);
            self.active = self
                .sessions
                .iter()
                .position(|t| Some(t.id) == next)
                .unwrap_or(0);
            if background {
                self.resize(cx);
                return;
            }
            self.prefer_docked();
            if let Some(t) = self.sessions.get(self.active) {
                let (project, id) = (t.project, t.id);
                if self.index != project {
                    self.choose(project, cx);
                    self.active = self.sessions.iter().position(|t| t.id == id).unwrap();
                }
                self.dock.select(id);
            }
            self.resize(cx)
        }
    }
    fn toggle_ide(&mut self, cx: &mut Context<Self>) {
        if self.reveal_tool(tools_dock::IDE, cx) {
            return;
        }
        if self.editor_open {
            self.hide_editor(cx);
            return;
        }
        if self.file.is_empty() && self.edit.tree_file.is_none() {
            if let Some(file) = self
                .recent
                .iter()
                .find(|f| f.as_str() != profile::NAME)
                .cloned()
            {
                self.open_file(&file, cx);
                if self.editor_open {
                    return;
                }
            }
            self.find(cx);
        } else {
            self.focus_editor(cx)
        }
    }
    fn toggle_project(&mut self, cx: &mut Context<Self>) {
        if self.reveal_tool(tools_dock::PROJECT, cx) {
            return;
        }
        if self.project_open && self.asset_blocked(cx) {
            return;
        }
        self.project_open = !self.project_open;
        if self.project_open {
            self.refresh_project(cx);
        }
        cx.notify()
    }
    fn toggle_launcher(&mut self, cx: &mut Context<Self>) {
        self.launcher = !self.launcher || !self.sidebar;
        self.sidebar = true;
        self.focus_terminal(cx);
    }
    fn resize(&mut self, cx: &mut Context<Self>) {
        for i in 0..self.sessions.len() {
            let (r, c) = panels::dimensions(self, i, self.area.0, self.area.1);
            let s = &mut self.sessions[i];
            if !s.ended && s.screen.screen().size() != (r, c) {
                s.screen.screen_mut().set_size(r, c);
                s.update_history();
                let id = s.id;
                let _ = self.call("resize", json!([id, c, r]));
            }
        }
        cx.notify()
    }
    fn restore_file(&mut self, file: &str, state: &Value, cx: &mut Context<Self>) {
        let current = self.index;
        if let Some(root) = state["owner"].as_str() {
            let Some(i) = self.projects.iter().position(|p| p["id"] == root) else {
                return;
            };
            self.index = i;
        }
        self.open_file(file, cx);
        self.index = current;
    }
    fn open_file(&mut self, file: &str, cx: &mut Context<Self>) {
        if backend::picture(Path::new(file)) {
            if let Err(e) = self.open_image(Path::new(&self.project()), file, false, cx) {
                self.status = e;
            }
            cx.notify();
            return;
        }
        let replace = self.file != file || self.foreign_document();
        if replace && self.original != self.code {
            self.status = "Dosyayı değiştirmeden önce Ctrl+S ile kaydet".into();
            self.finder = false;
            cx.notify();
            return;
        }
        if replace {
            let read = if file == profile::NAME {
                self.settings_text().map(Value::String)
            } else {
                self.call("read", json!([self.project(), file]))
            };
            match read {
                Ok(s) => {
                    if self.foreign_document() {
                        self.recent.clear();
                    }
                    self.code = s.as_str().unwrap().to_string();
                    self.original = self.code.clone();
                    self.file = file.to_string();
                    self.caret = 0;
                    self.edit = Default::default();
                    if editor::document(file).is_some() {
                        self.edit.owner = Some(self.project());
                    }
                    self.invalidate_diagnostics();
                    self.recent.retain(|f| f != file);
                    self.recent.insert(0, file.into());
                    self.recent.truncate(7);
                    self.remember_file(file);
                }
                Err(e) => {
                    self.status = e;
                    cx.notify();
                    return;
                }
            }
        }
        self.focus_editor(cx);
    }
    fn refresh_files(&mut self, cx: &mut Context<Self>) {
        let project = self.project();
        self.background_call("files", json!([project]), cx, move |v, result, _| {
            if v.project() != project || !v.finder || v.task.is_some() {
                return;
            }
            match result {
                Ok(data) => v.files = serde_json::from_value(data).unwrap_or_default(),
                Err(e) => {
                    v.status = e;
                    return;
                }
            }
            if v.projects[v.index]["guide"] == true && !v.files.iter().any(|f| f == "AGENTS.md") {
                v.files.insert(0, "AGENTS.md".into())
            }
            if v.projects[v.index]["kind"] == "Unity" {
                v.files.sort_by_key(|name| !name.ends_with(".cs"));
            }
        });
    }
    fn find(&mut self, cx: &mut Context<Self>) {
        self.begin_finder(cx);
        self.refresh_files(cx);
    }
    fn begin_finder(&mut self, cx: &mut Context<Self>) {
        self.code_search = Default::default();
        self.palette = Default::default();
        self.codeview.maximized = false;
        self.task = None;
        self.finder = true;
        self.query.clear();
        cx.notify()
    }
    fn matches(&self) -> Vec<String> {
        let q = self.query.to_lowercase();
        self.files
            .iter()
            .filter(|s| s.to_lowercase().contains(&q))
            .take(40)
            .cloned()
            .collect()
    }
    fn key(&mut self, ev: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let text = altgr_text(ev);
        let ev = text.as_ref().unwrap_or(ev);
        if self.sharing_key(&ev.keystroke, cx) {
            return;
        }
        if (self.unity_panels.menu || self.unity_panels.target.is_some()) && ev.keystroke.key == "escape" {
            self.unity_panels.target = None;
            self.unity_panels.menu = false;
            cx.notify();
            return;
        }
        if !self.changes.busy
            && !self.jobs.busy
            && (!self.waiting || self.palette.open)
            && self.palette_key(ev, cx)
        {
            return;
        }

        if self.changes.busy || self.jobs.busy {
            return;
        }
        let m = ev.keystroke.modifiers;
        if group_shortcut(ev.keystroke.key.as_str(), m) {
            if !ev.is_held {
                self.sidebar = !self.sidebar;
                cx.notify();
            }
            return;
        }
        if self.tool_focus == Some(tools_dock::DOCTOR)
            && !self.detached.contains_key(&tools_dock::DOCTOR)
            && !self.finder
        {
            if ev.keystroke.key == "escape" {
                self.toggle_doctor(cx)
            }
            return;
        }
        if !self.waiting
            && panel_modifier(
                self.profile["panel_shortcuts"].as_str(),
                ev.keystroke.modifiers,
            )
        {
            match ev.keystroke.key.as_str() {
                "1" => {
                    self.sidebar = !self.sidebar;
                    cx.notify();
                    return;
                }
                "2" => {
                    self.toggle_project(cx);
                    return;
                }
                "3" => {
                    self.toggle_console(cx);
                    return;
                }
                "4" => {
                    self.toggle_ide(cx);
                    return;
                }
                "5" => {
                    self.toggle_changes(cx);
                    return;
                }
                _ => {}
            }
        }
        if !self.finder
            && self.tool_focus.is_some_and(|id| {
                matches!(id, tools_dock::JOBS | tools_dock::INBOX)
                    && !self.detached.contains_key(&id)
            })
        {
            if self.tool_focus == Some(tools_dock::INBOX) {
                if ev.keystroke.key == "escape" {
                    self.close_tool(tools_dock::INBOX, cx);
                }
            } else if !self.waiting {
                self.job_key(&ev.keystroke, cx);
            }
            return;
        }
        if self.waiting {
            if self.tool_focus.is_none()
                && !self.editor_focus
                && self.sessions.get(self.active).is_some_and(|s| {
                    self.dock.visible(s.id)
                        && !self.detached.contains_key(&s.id)
                        && s.project == self.index
                })
            {
                self.shell_key(self.active, ev, cx);
            }
            return;
        }
        self.last_input = Some(Instant::now());
        if self.tool_focus == Some(tools_dock::PROJECT)
            && !self.detached.contains_key(&tools_dock::PROJECT)
            && self.asset_key(&ev.keystroke, cx)
        {
            return;
        }
        self.track();
        let k = &ev.keystroke;
        let key = k.key.as_str();
        let m = k.modifiers;
        if self.code_search_key(ev, cx) {
            return;
        }
        if self.finder {
            match key {
                "escape" => {
                    self.finder = false;
                    self.task = None
                }
                "backspace" => {
                    self.query.pop();
                }
                "v" if m.control => {
                    if let Some(s) = cx.read_from_clipboard().and_then(|x| x.text()) {
                        self.query.push_str(&s.replace(['\r', '\n'], " "))
                    }
                }
                "enter" => {
                    if let Some(name) = self.task.clone() {
                        self.start(&name, cx)
                    } else if let Some(f) = self.matches().first() {
                        self.open_file(f, cx)
                    }
                }
                _ => {
                    if let Some(c) = &k.key_char {
                        self.query.push_str(c)
                    }
                }
            }
            cx.notify();
            return;
        }
        if m.control
            && m.shift
            && key == "j"
            && (self.editor_focus
                || self.tool_focus.is_some()
                || self
                    .sessions
                    .get(self.active)
                    .is_none_or(|s| s.project != self.index))
        {
            self.open_jobs(cx);
            return;
        }
        if m.control && m.shift && key == "t" {
            self.toggle_launcher(cx);
            return;
        }
        if key == "escape" && self.launcher {
            self.launcher = false;
            cx.notify();
            return;
        }
        let editing = self.editor_focus
            && !self.detached.contains_key(&tools_dock::IDE)
            && self.dock.visible(tools_dock::IDE);
        if m.alt
            && !m.control
            && !editing
            && matches!(key, "left" | "right")
            && !self.sessions.is_empty()
        {
            self.dock.reorder(
                self.tool_focus.unwrap_or(self.sessions[self.active].id),
                key == "right",
            );
            cx.notify();
            return;
        }
        if m.control && (key == "p" || (key == "n" && m.shift)) {
            self.find(cx);
            return;
        }
        if m.alt && !m.control && key == "f12" {
            self.focus_terminal(cx);
            return;
        }
        if m.control && key == "tab" && !self.sessions.is_empty() {
            let n = self.sessions.len();
            self.select((self.active + if m.shift { n - 1 } else { 1 }) % n, cx);
            return;
        }
        if self.tool_focus == Some(tools_dock::METER) {
            if key == "escape" {
                self.show_meter = false;
                cx.notify()
            }
            return;
        }
        if editing {
            self.edit_key(ev, w, cx);
            return;
        }
        let Some(s) = self.sessions.get(self.active) else {
            return;
        };
        if self.tool_focus.is_some()
            || !self.dock.visible(s.id)
            || self.detached.contains_key(&s.id)
        {
            return;
        }
        if s.project != self.index {
            self.status = "Önce ilgili proje terminalini seç".into();
            cx.notify();
            return;
        }
        self.shell_key(self.active, ev, cx)
    }
    fn shell_key(&mut self, i: usize, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let text = altgr_text(ev);
        let ev = text.as_ref().unwrap_or(ev);
        if self.sharing_key(&ev.keystroke, cx) {
            return;
        }

        self.last_input = Some(Instant::now());
        let k = &ev.keystroke;
        if self.question_key(i, k, cx) {
            return;
        }
        let key = k.key.as_str();
        let m = k.modifiers;
        if m.control && m.shift && key == "b" {
            if let Some(s) = self.sessions.get(i) {
                self.toggle_blocks(s.id, cx)
            }
            return;
        }
        if m.control && m.shift && key == "e" {
            self.error_summary(i, cx);
            return;
        }
        if let Some(s) = self.sessions.get(i)
            && s.blocks.open
        {
            if key == "escape" {
                self.toggle_blocks(s.id, cx)
            }
            return;
        }
        if m.control
            && key == "c"
            && (m.shift || self.sessions.get(i).is_some_and(|s| s.selection.is_some()))
        {
            self.copy_selection(i, cx);
            return;
        }
        let Some(s) = self.sessions.get_mut(i) else {
            return;
        };
        if key == "j" && m.control && m.shift {
            self.selected_job(i, cx);
            return;
        }
        if m.control && m.shift && key == "r" {
            self.draft_command(i, cx);
            return;
        }
        if m.shift
            && !m.control
            && !m.alt
            && matches!(key, "left" | "right")
            && !s.ended
            && !s.selection.as_ref().is_some_and(|sel| sel.searching())
        {
            s.jump_bottom();
        }
        if s.review(k, cx) {
            cx.notify();
            return;
        }
        let clipboard = if m.control && key == "v" {
            let item = cx.read_from_clipboard();
            let id = s.id;
            if item
                .as_ref()
                .is_some_and(|item| self.insert_files(Some(id), item, cx))
            {
                return;
            }
            item
        } else {
            None
        };
        let s = &mut self.sessions[i];
        if s.ended {
            return;
        }
        let structured_prompt = !s.shell.request.is_empty();
        let confirm_key = if structured_prompt {
            matches!(key, "enter" | "y" | "e" | "1")
        } else {
            key == "enter" && !s.screen.screen().alternate_screen()
        };
        if s.alert && s.shell.risk == "Yıkıcı" && confirm_key {
            if ev.is_held {
                return;
            }
            if s.shell.armed_key != key
                || !s
                    .shell
                    .armed
                    .take()
                    .is_some_and(|t| t.elapsed() < inbox::CONFIRM)
            {
                s.shell.armed_key = key.to_string();
                s.shell.armed = Some(Instant::now());
                self.status =
                    "Yıkıcı işlem olabilir · Yanıtı doğrulamak için 4 saniye içinde tekrar bas"
                        .into();
                cx.notify();
                return;
            }
        } else {
            s.shell.armed = None;
        }
        let bracketed = s.screen.screen().bracketed_paste();
        let integrated = s.shell.integrated
            && !s.shell.running
            && !s.screen.screen().alternate_screen()
            && !s.alert;
        let data = if let Some(code) =
            shell::edit_key(key, m.control, m.shift, m.alt, integrated, bracketed)
        {
            if code.is_empty() {
                self.status = "Bu CLI çok satırlı girişi bildirmiyor · Ctrl+Shift+J ile yaz".into();
                cx.notify();
                return;
            }
            code.to_owned()
        } else {
            match key {
                "enter" => "\r".into(),
                "backspace" => "\x7f".into(),
                "tab" => "\t".into(),
                "escape" => "\x1b".into(),
                "up" => "\x1b[A".into(),
                "down" => "\x1b[B".into(),
                "right" => "\x1b[C".into(),
                "left" => "\x1b[D".into(),
                "home" => "\x1b[H".into(),
                "end" => "\x1b[F".into(),
                "pageup" => "\x1b[5~".into(),
                "pagedown" => "\x1b[6~".into(),
                "delete" => "\x1b[3~".into(),
                "space" => " ".into(),
                "v" if m.control => {
                    let text = clipboard.and_then(|x| x.text()).unwrap_or_default();
                    let pasted = shell::paste(&text, bracketed);
                    self.status = format!(
                        "{} karakter yapıştırıldı{}",
                        text.chars().count(),
                        if !bracketed && text.contains(['\n', '\r']) {
                            " · Tek satır"
                        } else {
                            ""
                        }
                    );
                    pasted
                }
                _ if m.control && !m.alt && key.len() == 1 => {
                    char::from(key.as_bytes()[0] & 31).to_string()
                }
                _ => k.key_char.clone().unwrap_or_default(),
            }
        };
        if data.is_empty() {
            return;
        }
        if key == "enter" && !m.shift && integrated && !ev.is_held {
            s.shell.running = true;
            s.shell.code = None
        }
        if !structured_prompt
            && (key == "enter" && !m.shift
                || key == "escape"
                || (s.alert
                    && (!m.control || m.alt)
                    && k.key_char.is_some()
                    && !matches!(key, "y" | "e" | "1" | "n" | "h")))
        {
            s.question.clear();
            s.alert = false;
            if !structured_prompt {
                s.shell.risk.clear();
            }
        }
        s.screen.screen_mut().set_scrollback(0);
        let id = s.id;
        if let Err(e) = self.call("input", json!([id, data])) {
            self.status = e
        }
        cx.notify()
    }
}
impl Render for Native {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let size = w.viewport_size();
        let compact_footer = f32::from(size.width)
            < if self.projects[self.index]["kind"] == "Unity" {
                980.
            } else {
                850.
            };
        let height = (f32::from(size.height) - 44. - if compact_footer { 24. } else { 0. }).max(0.);
        self.sync_tools(cx);
        let width = (f32::from(size.width) - if self.sidebar { 238. } else { 12. }).max(0.);
        let editor = self.editor_open;
        let maximized = editor
            && self.codeview.maximized
            && !self.palette.open
            && !self.finder
            && !self.detached.contains_key(&tools_dock::IDE);
        let area = (width, height);
        if !maximized && area != self.area {
            self.area = area;
            self.resize(cx)
        }
        let status = || {
            div()
                .min_w_0()
                .truncate()
                .px_2()
                .text_size(px(12.))
                .text_color(rgb(0xb9c9d3))
                .child(self.status.clone())
        };
        let footer = div()
            .id("footer")
            .overflow_x_scroll()
            .flex()
            .items_center()
            .h(px(32.))
            .flex_none()
            .px_1()
            .gap_1()
            .text_size(px(12.))
            .bg(rgb(0x191d21))
            .when(!self.sidebar, |d| d.when_some(self.update_button(cx), |d, b| d.child(b)))
            .child(
                button(
                    "sidebar",
                    if self.agent_view {
                        "Ajanlar"
                    } else {
                        "Oturumlar"
                    },
                    self.sidebar,
                )
                .on_click(cx.listener(|s, _, _, cx| {
                    s.sidebar = !s.sidebar;
                    cx.notify()
                })),
            )
            .child(
                button("ide-panel", "IDE", editor)
                    .on_click(cx.listener(|s, _, _, cx| s.toggle_ide(cx))),
            )
            .child(
                button("changes", "Changes", self.changes.open)
                    .on_click(cx.listener(|s, _, _, cx| s.toggle_changes(cx))),
            )
            .child(
                button("project-panel", "Project", self.project_open)
                    .on_click(cx.listener(|s, _, _, cx| s.toggle_project(cx))),
            )
            .when(self.projects[self.index]["kind"] == "Unity" || !self.unity_panels.open.is_empty(), |d| {
                d.child(button("unity-menu", "Unity", self.unity_panels.menu)
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.unity_panels.target = None;
                        v.unity_panels.menu = !v.unity_panels.menu;
                        cx.notify();
                    })))
            })
            .when(self.sessions.get(self.active).is_some_and(|t| !self.dock.visible(t.id) && !self.detached.contains_key(&t.id))
                && self.unity_panels.open.iter().any(|&id| self.dock.visible(id)), |d| {
                d.child(button("unity-back", "Terminale dön", false).on_click(cx.listener(|s, _, _, cx| {
                    s.unity_panels.menu = false;
                    s.select(s.active, cx);
                })))
            })
            .when(!compact_footer, |d| d.child(status().flex_1()))
            .child(
                button("palette-toggle", "Komutlar", self.palette.open).on_click(cx.listener(
                    |v, _, _, cx| {
                        if v.palette.open {
                            v.palette = Default::default();
                            cx.notify()
                        } else {
                            v.open_palette(false, cx)
                        }
                    },
                )),
            )
            .when_some(self.notice, |d, id| {
                d.child(
                    button("notice", format!("↗ #{id}"), true).on_click(cx.listener(
                        move |v, _, _, cx| {
                            v.notice = None;
                            if let Some(i) = v.sessions.iter().position(|s| s.id == id) {
                                v.select(i, cx)
                            }
                            cx.notify()
                        },
                    )),
                )
            })
            .child(
                button("doctor", "Doctor", self.doctor.open)
                    .on_click(cx.listener(|v, _, _, cx| v.toggle_doctor(cx))),
            )
            .child(
                button("find", "Dosya ara", false).on_click(cx.listener(|s, _, _, cx| s.find(cx))),
            )
            .child(
                button(
                    "settings",
                    "Profil",
                    self.editor_open && self.file == profile::NAME,
                )
                .on_click(cx.listener(|s, _, _, cx| s.open_file(profile::NAME, cx))),
            )
            .child(
                button("context", "Bağlamı kopyala", false).on_click(cx.listener(|s, _, _, cx| {
                    if let Some(text) = s.profile["context"].as_str().filter(|t| !t.is_empty()) {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_owned()));
                        s.status = "Kurallar ve hafıza panoya kopyalandı".into()
                    } else {
                        s.status = "Profil içindeki rules ve memory alanlarını doldur".into()
                    }
                    cx.notify()
                })),
            )
            .child(
                button(
                    "usage",
                    format!("Kullanım · Lv {}", 1 + self.meter.xp(&self.project()) / 60),
                    self.show_meter,
                )
                .on_click(cx.listener(|s, _, _, cx| {
                    if s.reveal_tool(tools_dock::METER, cx) {
                        return;
                    }
                    if s.show_meter {
                        s.show_meter = false;
                        cx.notify()
                    } else {
                        s.show_usage(cx)
                    }
                })),
            );
        let sidebar = div()
            .id("side")
            .w(px(226.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(0x191d21))
            .px_2()
            .py_2()
            .when_some(self.update_button(cx), |d, b| d.child(b))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_color(rgb(0x9faab6))
                    .child("PROJELER")
                    .child(
                        button("add", "＋", false).on_click(cx.listener(|s, _, _, cx| {
                            s.background_call("add", json!([]), cx, |s, result, cx| match result {
                                Ok(p) if !p.is_null() => {
                                    let i = s
                                        .projects
                                        .iter()
                                        .position(|x| {
                                            x["id"]
                                                .as_str()
                                                .zip(p["id"].as_str())
                                                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
                                        })
                                        .unwrap_or(s.projects.len());
                                    if i == s.projects.len() {
                                        s.projects.push(p)
                                    } else {
                                        s.projects[i].as_object_mut().unwrap().remove("hidden");
                                    }
                                    s.choose(i, cx);
                                }
                                Err(e) => s.status = e,
                                _ => (),
                            });
                            cx.notify()
                        })),
                    ),
            );
        let mut projects = div()
            .id("project-rows")
            .overflow_y_scroll()
            .flex_none()
            .max_h(px((height * 0.24 / 29.).floor().clamp(2., 8.) * 29.));
        for (i, p) in self.projects.iter().enumerate() {
            if p["hidden"] == true {
                continue;
            }
            projects = projects.child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        button(
                            ("project", i),
                            format!(
                                "{}  {}",
                                if p["kind"] == "Unity" { "◇" } else { "·" },
                                p["name"].as_str().unwrap()
                            ),
                            self.index == i,
                        )
                        .flex_1()
                        .min_w_0()
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if s.choose(i, cx)
                                && !s.sessions.iter().any(|t| t.project == i && !t.ended)
                            {
                                s.start("PowerShell", cx)
                            }
                        })),
                    )
                    .child(
                        button(("hide-project", i), "−", false)
                            .flex_none()
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.hide_project = (s.hide_project != Some(i)).then_some(i);
                                cx.notify();
                            })),
                    ),
            );
            if self.hide_project == Some(i) {
                projects =
                    projects
                        .child(
                            div()
                                .text_size(px(12.))
                                .px_2()
                                .text_color(rgb(0xadbfc7))
                                .child("Dosyalar ve açık oturumlar korunur."),
                        )
                        .child(
                            div()
                                .flex()
                                .child(button(("hide-ok", i), "Listeden kaldır", false).on_click(
                                    cx.listener(move |s, _, _, cx| {
                                        if s.hide_project != Some(i) {
                                            return;
                                        }
                                        match s.call("hide_project", json!([s.projects[i]["id"]])) {
                                            Ok(_) => {
                                                s.projects[i]["hidden"] = json!(true);
                                                s.status =
                                                    "Listeden kaldırıldı · ＋ ile geri ekle".into();
                                            }
                                            Err(e) => s.status = e,
                                        }
                                        s.hide_project = None;
                                        cx.notify();
                                    }),
                                ))
                                .child(button(("hide-no", i), "Vazgeç", false).on_click(
                                    cx.listener(|s, _, _, cx| {
                                        s.hide_project = None;
                                        cx.notify()
                                    }),
                                )),
                        );
            }
        }
        let sidebar = sidebar.child(projects).child(
            div()
                .mt_1()
                .pt_1()
                .border_t_1()
                .border_color(rgb(0x37434b))
                .mb_1()
                .flex()
                .items_center()
                .justify_between()
                .text_color(rgb(0x9faab6))
                .child(
                    button("session-view", "Oturumlar", !self.agent_view).on_click(cx.listener(
                        |s, _, _, cx| {
                            s.agent_view = false;
                            cx.notify();
                        },
                    )),
                )
                .child(
                    button("agent-view", "Ajanlar", self.agent_view).on_click(cx.listener(
                        |s, _, _, cx| {
                            s.agent_view = true;
                            cx.notify();
                        },
                    )),
                )
                .child(
                    button(
                        "launch",
                        if self.launcher { "×" } else { "＋" },
                        self.launcher,
                    )
                    .on_click(cx.listener(|s, _, _, cx| s.toggle_launcher(cx))),
                ),
        );
        let mut side = div()
            .id("sidebar-content")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .text_size(px(12.));
        if self.launcher {
            for n in [
                "PowerShell",
                "Codex",
                "Antigravity",
                "Gemini",
                "Ollama",
                "Claude",
                "Orchestra",
                "ComfyUI",
            ] {
                if n != "ComfyUI" && self.commands[n].is_null() {
                    continue;
                }
                side = side.child(
                    button(n, n, false).on_click(cx.listener(move |s, _, _, cx| {
                        s.launcher = false;
                        cx.notify();
                        if n == "ComfyUI" {
                            s.background_call(
                                "comfy",
                                json!([s.profile["port"].as_u64().unwrap_or(8188)]),
                                cx,
                                |s, r, _| {
                                    if let Err(e) = r {
                                        s.status = e
                                    }
                                },
                            );
                        } else if matches!(n, "Orchestra" | "Ollama") {
                            s.task = Some(n.to_string());
                            s.query = if n == "Ollama" {
                                s.profile["ollama"].as_str().unwrap_or("").to_owned()
                            } else {
                                String::new()
                            };
                            s.finder = true;
                            s.show_meter = false;
                            cx.notify()
                        } else {
                            s.start(n, cx)
                        }
                    })),
                )
            }
            if let Some(items) = self.profile["cli"].as_object() {
                for (i, n) in items.keys().cloned().enumerate() {
                    if self.commands[&n].is_null() {
                        side = side.child(
                            button(("custom", i), format!("+ {n}"), false)
                                .on_click(cx.listener(move |s, _, _, cx| s.start(&n, cx))),
                        )
                    }
                }
            }
        }
        let pending = self.sessions.iter().filter(|t| t.alert && !t.ended).count();
        side = side.child(
            div()
                .flex()
                .gap_1()
                .my_1()
                .child(
                    button("jobs", "Ajanlara yaz", self.jobs.open)
                        .on_click(cx.listener(|s, _, _, cx| s.open_jobs(cx))),
                )
                .child(
                    button(
                        "inbox",
                        format!("İzinler · {pending}"),
                        self.inbox || pending > 0,
                    )
                    .on_click(cx.listener(|s, _, _, cx| {
                        if s.reveal_tool(tools_dock::INBOX, cx) {
                            return;
                        }
                        s.inbox = !s.inbox;
                        cx.notify()
                    })),
                ),
        );
        side = side.child(jobs::activity(self, cx));
        let groups = if self.agent_view {
            let rows = jobs::agent_rows(self);
            if rows.is_empty() {
                side = side.child(
                    div()
                        .px_2()
                        .text_size(px(12.))
                        .text_color(rgb(0x9eb0ba))
                        .child("Bu projede ajan yok. ＋ ile bir ajan açabilirsin."),
                );
            }
            vec![rows]
        } else {
            side = side.child(layouts::controls(self, cx));
            self.dock
                .groups()
                .into_iter()
                .map(|ids| ids.into_iter().map(|id| (id, 0)).collect())
                .collect()
        };
        for (g, ids) in groups.iter().enumerate() {
            if groups.len() > 1 {
                side = side.child(
                    div()
                        .mt_2()
                        .px_2()
                        .text_size(px(12.))
                        .text_color(rgb(0x94a4b0))
                        .child(format!("GRUP  {}", g + 1)),
                );
            }
            for &(id, depth) in ids {
                if let Some(name) = tools_dock::name(id) {
                    let label = if self.detached.contains_key(&id) {
                        format!("↗ {name}")
                    } else {
                        name.into()
                    };
                    side = side.child(
                        button(("tool-link", id), label, self.tool_focus == Some(id))
                            .on_click(cx.listener(move |v, _, _, cx| v.select_tool(id, cx)))
                            .on_drag(panels::Tab(id, name.into()), |item, _, _, cx| {
                                cx.new(|_| item.clone())
                            }),
                    );
                    continue;
                }
                let Some(i) = self.sessions.iter().position(|t| t.id == id) else {
                    continue;
                };
                let t = &self.sessions[i];
                let label = if self.agent_view {
                    let branch = if depth > 0 { "└ " } else { "" };
                    let window = if self.detached.contains_key(&id) {
                        "↗ "
                    } else {
                        ""
                    };
                    format!(
                        "{branch}{window}#{id}  {}  {}",
                        t.agent_name().unwrap_or_default(),
                        t.job.role_label()
                    )
                } else {
                    format!(
                        "{}  {}",
                        if self.detached.contains_key(&id) {
                            if t.alert {
                                "↗ ! İzin"
                            } else if t.ask.visible() {
                                "↗ ? Soru"
                            } else {
                                "↗"
                            }
                        } else if t.job.stopping {
                            if t.ended { "İptal" } else { "Kapanıyor" }
                        } else if t.alert {
                            "! İzin"
                        } else if t.ask.visible() {
                            "? Soru"
                        } else if t.ended {
                            match t.shell.code {
                                Some(0) => "✓",
                                Some(_) => "× Hata",
                                None => "○",
                            }
                        } else {
                            "●"
                        },
                        t.name
                    )
                };
                let indent = px(10. * depth.min(4) as f32);
                side = side.child(
                    div()
                        .ml(indent)
                        .when(self.agent_view, |d| {
                            d.mt_1().border_t_1().border_color(rgb(0x344049)).pt_1()
                        })
                        .flex()
                        .items_center()
                        .child(
                            button(("session", id), label, self.active == i)
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.))
                                .on_click(cx.listener(move |s, _, _, cx| s.select(i, cx)))
                                .on_drag(panels::Tab(id, t.name.clone()), |tab, _, _, cx| {
                                    cx.new(|_| tab.clone())
                                })
                                .drag_over::<panels::Tab>(|d, _, _, _| d.bg(rgb(0x355f55)))
                                .on_drop(cx.listener(move |s, tab: &panels::Tab, _, cx| {
                                    if tab.0 != id {
                                        panels::dropped(s, tab.0, id, 0, cx);
                                    }
                                })),
                        )
                        .child(
                            button(("end-session", id), "×", false)
                                .flex_none()
                                .on_click(cx.listener(move |s, e: &gpui::ClickEvent, _, cx| {
                                    if e.click_count() == 1 {
                                        s.sidebar_close(id, false, cx);
                                    }
                                })),
                        ),
                );
                if self.closing == Some(id) && !t.ended {
                    side = side
                        .child(
                            div()
                                .px_2()
                                .text_size(px(12.))
                                .text_color(rgb(0xf4c57b))
                                .child(format!(
                                    "#{id} · Oturum ve çalışan işlemleri kapatılsın mı?"
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .child(button(("keep-session", id), "Vazgeç", false).on_click(
                                    cx.listener(|s, _, _, cx| {
                                        s.closing = None;
                                        cx.notify()
                                    }),
                                ))
                                .child(button(("stop-session", id), "Kapat", false).on_click(
                                    cx.listener(move |s, _, _, cx| s.sidebar_close(id, true, cx)),
                                )),
                        );
                }
                if self.agent_view {
                    let (status, color) = t.agent_status();
                    let duration = t.blocks.elapsed_label().unwrap_or_default();
                    let mut info = div()
                        .ml(indent)
                        .px_2()
                        .text_size(px(12.))
                        .text_color(rgb(0x9eb0ba))
                        .child(
                            div()
                                .text_color(rgb(color))
                                .child(format!("{status} · {duration}")),
                        );
                    if !t.job.title.is_empty() {
                        info = info.child(div().truncate().child(t.job.title.clone()));
                    }
                    if t.job.parent != 0 && (depth == 0 || self.active == i) {
                        info = info.child(div().child(format!("Üst ajan #{}", t.job.parent)));
                    }
                    if let Some(n) = t.job.after {
                        info = info.child(div().child(format!("Ön koşul #{n}")));
                    }
                    side = side.child(info);
                    if self.active != i {
                        continue;
                    }
                    if let Some((input, output)) = t.shell.tokens {
                        side = side.child(
                            div()
                                .px_2()
                                .text_size(px(12.))
                                .child(format!("Token · giriş {input} / çıkış {output}")),
                        );
                    }
                    if !t.shell.usage.is_empty() {
                        side = side.child(
                            div()
                                .px_2()
                                .text_size(px(12.))
                                .child(format!("{} USD", t.shell.usage)),
                        );
                    }
                    side = side.child(
                        div()
                            .flex()
                            .text_size(px(12.))
                            .child(
                                button(
                                    ("delegate", id),
                                    if t.selection.is_some() {
                                        "Seçimi devret"
                                    } else {
                                        "Alt görev"
                                    },
                                    false,
                                )
                                .on_click(cx.listener(move |s, _, _, cx| s.selected_job(i, cx))),
                            )
                            .when(self.changes.entries.iter().any(|e| e.id == id), |d| {
                                d.child(
                                    button(("agent-changes", id), "Değişiklikler", false).on_click(
                                        cx.listener(move |s, _, _, cx| s.agent_changes(id, cx)),
                                    ),
                                )
                            }),
                    );
                }
                if (t.job.managed() || self.agent_view) && !t.ended {
                    let elapsed = t.last_output.map_or_else(
                        || "İlk çıktı bekleniyor".into(),
                        |at| format!("Son çıktı · {} sn önce", at.elapsed().as_secs()),
                    );
                    side = side.child(
                        div()
                            .px_2()
                            .text_size(px(12.))
                            .text_color(rgb(0x9eb0ba))
                            .child(elapsed),
                    );
                }
                for (j, file) in t.job.outputs.iter().enumerate() {
                    let file = file.clone();
                    side = side.child(
                        button(("output", id * 16 + j as u64), format!("↳ {file}"), false)
                            .on_click(
                                cx.listener(move |v, _, _, cx| v.view_output(id, file.clone(), cx)),
                            ),
                    );
                }
                if t.ended && (self.agent_view || t.shell.code != Some(0)) && t.job.retry.is_some()
                {
                    side = side.child(
                        button(("retry", id), "Tekrar dene · Taslak", false)
                            .on_click(cx.listener(move |v, _, _, cx| v.retry_job(id, cx))),
                    );
                }
            }
        }
        let middle = if self.palette.open {
            palette::panel(self, cx)
        } else if self.finder && self.task.is_some() {
            let label = if self.task.as_deref() == Some("Ollama") {
                "Ollama · Model adı   /   Liste için boş bırak"
            } else {
                "Orchestra · Görevi yaz   /   supervise"
            };
            div()
                .p_4()
                .flex()
                .flex_col()
                .gap_3()
                .child(label)
                .child(
                    div()
                        .p_3()
                        .bg(rgb(0x222931))
                        .child(format!("{}│", self.query)),
                )
                .child("Enter   Çalıştır      Esc   Vazgeç")
                .into_any_element()
        } else if self.finder && self.code_search.active() {
            code_search::panel(self, cx)
        } else if self.finder {
            let mut matches = div()
                .id("files")
                .size_full()
                .overflow_y_scroll()
                .px_3()
                .child(
                    div()
                        .my_3()
                        .text_color(rgb(0x8fe1bf))
                        .child(format!("Dosya ara   › {}│", self.query)),
                );
            for (i, f) in self.matches().into_iter().enumerate() {
                matches = matches.child(
                    button(("match", i), &f, i == 0)
                        .on_click(cx.listener(move |s, _, _, cx| s.open_file(&f, cx))),
                )
            }
            matches.into_any_element()
        } else if maximized {
            editor::editor(self, cx).into_any_element()
        } else {
            panels::panels(self, w, cx).into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x101417))
            .text_color(rgb(0xdde2e8))
            .font_family("Segoe UI")
            .text_size(px(13.))
            .track_focus(&self.focus)
            .on_modifiers_changed(
                cx.listener(|v, event: &gpui::ModifiersChangedEvent, _, cx| {
                    if v.ctrl_links != event.modifiers.control {
                        v.ctrl_links = event.modifiers.control;
                        cx.notify()
                    }
                }),
            )
            .on_key_down(cx.listener(Self::key))
            .on_drag_move(
                cx.listener(|s, e: &gpui::DragMoveEvent<panels::Tab>, w, cx| {
                    if s.dragging.replace(e.drag(cx).0).is_none() {
                        if unity_panels::index(e.drag(cx).0).is_some() || !s.unity_panels.open.is_empty() {
                            s.unity_panels.begin_move(w);
                        }
                        s.unity_panels.target = None;
                        s.poll_unity_panels(cx);
                        cx.notify();
                    }
                }),
            )
            .capture_any_mouse_down(
                cx.listener(|s, _, w, _| {
                    unity_panels::focus_shell(w);
                    s.dragging = None;
                    s.unity_panels.moving = false;
                }),
            )
            .capture_any_mouse_up(cx.listener(|s, e: &gpui::MouseUpEvent, w, cx| {
                if e.button == gpui::MouseButton::Left {
                    s.unity_panels.end_move(w,cx);
                }
            }))
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(|s, e: &gpui::MouseUpEvent, w, cx| {
                    if popup::inside(w, e.position) || s.dragging.is_none() {
                        s.unity_panels.end_move(w,cx);
                        return;
                    }
                    s.unity_panels.moving = false;
                    if let Some(id) = s.dragging.take()
                        && cx.has_active_drag()
                    {
                        let origin =
                            w.bounds().origin + e.position - gpui::point(px(110.), px(16.));
                        s.detach(id, origin, cx);
                    }
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(self.sidebar, |d| d.child(sidebar.child(side)))
                    .child(
                        div().flex_1().min_w_0().flex().flex_col().p(px(6.)).child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .min_h_0()
                                .overflow_hidden()
                                .child(middle),
                        ),
                    ),
            )
            .when(compact_footer, |d| {
                d.child(status().h(px(24.)).flex_none().bg(rgb(0x171b20)))
            })
            .when(self.unity_panels.menu, |d| d.child(unity_panels::menu(self, cx)))
            .child(footer)
            .when(self.sharing.is_some(), |d| {
                d.relative().child(sharing::panel(self, cx))
            })
            .when(self.waiting || self.changes.busy || self.jobs.busy, |d| {
                d.relative().child(div().absolute().inset_0().occlude())
            })
    }
}
fn main() {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
        && dir.join(".local/check/Check.dll").is_file()
    {
        let _ = std::env::set_current_dir(dir);
    }
    recovery::install_panic_log();
    if std::env::args().any(|a| a == "--soak-test") {
        let result = soak::run();
        let _ = std::fs::create_dir_all(".local");
        let path = format!(".local/soak-{}.json", std::process::id());
        if std::fs::write(path, result.to_string()).is_err() || result["ok"] != true {
            std::process::exit(1)
        }
        return;
    }
    if std::env::args().any(|a| a == "--dev") {
        if let Err(e) = host::run() {
            let _ = std::fs::write(".local/hot-error.log", e.to_string());
        }
        return;
    }
    let snapshot = if std::env::args().any(|a| a == "--client") {
        reload::first()
    } else {
        Value::Null
    };
    if !snapshot.is_null() && !std::env::args().any(|arg| arg == "--managed") {
        if let Err(e) = host::upgrade(snapshot) {
            let _ = std::fs::write(".local/hot-error.log", e.to_string());
        }
        return;
    }
    let boot = doctor::Boot::start();
    gpui_platform::application().run(move |cx: &mut App| {
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_secs(10))
                .await;
            drop(boot);
        })
        .detach();
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        let bounds = Bounds::centered(None, gpui::size(px(1350.), px(850.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(
                    reload::bounds(&snapshot).unwrap_or(WindowBounds::Windowed(bounds)),
                ),
                ..Default::default()
            },
            move |w, cx| cx.new(|cx| Native::new(w, cx, snapshot)),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    })
}

#[cfg(test)]
mod parallel;
mod soak;

// Windows reports AltGr as Ctrl+Alt. Keep the layout's translated character.
fn altgr_text(ev: &KeyDownEvent) -> Option<KeyDownEvent> {
    let k = &ev.keystroke;
    if !k.modifiers.control || !k.modifiers.alt {
        return None;
    }
    let text = k
        .key_char
        .as_ref()
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))?;
    let mut e = ev.clone();
    e.keystroke.modifiers = Default::default();
    e.keystroke.key = text.clone();
    Some(e)
}
fn group_shortcut(key: &str, m: gpui::Modifiers) -> bool {
    key == "g" && m.control && m.shift && !m.alt && !m.platform
}
fn panel_modifier(mode: Option<&str>, m: gpui::Modifiers) -> bool {
    !m.platform
        && match mode {
            Some("left_alt") => m.alt && !m.control && !m.shift,
            Some("ctrl_shift") => m.control && m.shift && !m.alt,
            _ => false,
        }
}
#[test]
fn keyboard_layout_shortcuts() {
    let mut m = gpui::Modifiers::default();
    m.shift = true;
    assert!(!group_shortcut("left", m));
    m.control = true;
    assert!(group_shortcut("g", m));
    assert!(!group_shortcut("left", m));
    m = Default::default();
    m.alt = true;
    assert!(!panel_modifier(None, m));
    assert!(panel_modifier(Some("left_alt"), m));
    m.control = true;
    for c in "#$£½{[]}@".chars() {
        let e = KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: m,
                key: "3".into(),
                key_char: Some(c.to_string()),
            },
            is_held: false,
            prefer_character_input: true,
        };
        let key = altgr_text(&e).unwrap().keystroke;
        assert_eq!(key.key, c.to_string());
        assert!(!key.modifiers.control && !key.modifiers.alt);
        assert!(!panel_modifier(Some("left_alt"), m));
    }
    m.alt = false;
    m.shift = true;
    assert!(panel_modifier(Some("ctrl_shift"), m));
}
