use super::*;
use std::io::{self, BufRead, Write};

pub fn send(key: &str, args: &Value) -> Result<Value, String> {
    let mut out = io::stdout().lock();
    writeln!(out, "{}", json!([key, args]))
        .and_then(|_| out.flush())
        .map_err(|e| e.to_string())?;
    Ok(Value::Null)
}

pub fn first() -> Value {
    let mut first = String::new();
    io::stdin().read_line(&mut first).expect("dev host");
    serde_json::from_str(&first).expect("dev snapshot")
}
pub fn connect(sender: Sink) {
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str(&line) {
                sender(v);
            }
        }
        sender(json!(["status", "Hot reload baÄŸlantÄ±sÄ± kesildi"]));
    });
}

pub fn bounds(v: &Value) -> Option<WindowBounds> {
    let [x, y, w, h]: [f32; 4] = serde_json::from_value(v["bounds"].clone()).ok()?;
    let b = Bounds::new(gpui::point(px(x), px(y)), gpui::size(px(w), px(h)));
    Some(if v["maximized"] == true {
        WindowBounds::Maximized(b)
    } else {
        WindowBounds::Windowed(b)
    })
}
// Preserve scrollback as text, then replay the current screen with its ANSI attributes.
fn save_screen(screen: &mut vt100::Screen) -> (String, usize) {
    let offset = screen.scrollback();
    let (rows, cols) = screen.size();
    screen.set_scrollback(5000);
    let mut left = screen.scrollback();
    let mut buffer = String::new();
    if left > 0 {
        while left > 0 {
            let count = left.min(rows as usize);
            for row in screen.rows(0, cols).take(count) {
                buffer.push_str(&row);
                buffer.push_str("\r\n");
            }
            left -= count;
            screen.set_scrollback(left);
        }
        for _ in 1..rows {
            buffer.push_str("\r\n");
        }
    }
    buffer.push_str(&String::from_utf8_lossy(&screen.state_formatted()));
    screen.set_scrollback(offset);
    (buffer, offset)
}
#[test]
fn snapshot_includes_scrollback() {
    let mut source = vt100::Parser::new(3, 20, 5000);
    for n in 0..11 {
        source.process(format!("line {n}\r\n").as_bytes());
    }
    source.screen_mut().set_scrollback(4);
    let (data, offset) = save_screen(source.screen_mut());
    let mut dest = vt100::Parser::new(3, 20, 5000);
    dest.process(data.as_bytes());
    assert_eq!(offset, 4);
    for n in [offset, 0, 5000] {
        dest.screen_mut().set_scrollback(n);
        source.screen_mut().set_scrollback(n);
        assert_eq!(dest.screen().contents(), source.screen().contents());
        assert_eq!(dest.screen().scrollback(), source.screen().scrollback());
    }
}
impl Native {
    pub fn busy(&self, cx: &Context<Self>) -> bool {
        self.sharing.is_some()
            || !self.unity_panels.open.is_empty()
            || self.palette.open
            || self.pending_io[4] != 0
            || self.code != self.original
            || self.changes.busy
            || !self.jobs.queue.empty()
            || self.jobs.busy
            || self.sessions.iter().any(|s| s.job.has_images())
            || self.jobs.drafts.iter().any(|d| d.has_images())
            || self.jobs.open
            || self.browser.dirty()
            || self.finder
            || cx.has_active_drag()
            || self
                .last_input
                .is_some_and(|i| i.elapsed() < Duration::from_millis(1800))
    }
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if self.busy(cx) {
            self.reload_pending = true;
            self.status = if self.code != self.original {
                "Güncelleme hazır · Açık dosyayı Ctrl+S ile kaydet"
            } else if self.browser.dirty() {
                "Güncelleme hazır · Inspector değişikliklerini uygula veya geri al"
            } else if self.jobs.open {
                "Güncelleme hazır · Ajan taslağı panelini kapat"
            } else if self.finder || self.palette.open {
                "Güncelleme hazır · Aramayı Esc ile kapat"
            } else {
                "Güncelleme hazır · İşlemin tamamlanması bekleniyor"
            }
            .into();
            let _ = send("defer", &Value::Null);
            return;
        }
        let tabs: Vec<_> = self
            .sessions
            .iter_mut()
            .map(|s| {
                let screen = s.screen.screen_mut();
                let (data, offset) = save_screen(screen);
                json!({"id":s.id,"blocks":s.blocks,"dsr":s.dsr,"name":s.name,"project":s.project,"ended":s.ended,"alert":s.alert,"job":s.job,"shell":s.shell,
                "size":screen.size(),"screen":data,"scrollback":offset})
            })
            .collect();
        let (bounds, maximized) = self
            .main_window
            .update(cx, |_, w, _| {
                let b = w.window_bounds().get_bounds();
                (
                    json!([
                        f32::from(b.origin.x),
                        f32::from(b.origin.y),
                        f32::from(b.size.width),
                        f32::from(b.size.height)
                    ]),
                    w.is_maximized(),
                )
            })
            .unwrap_or((Value::Null, false));
        self.autosave(true);
        let snapshot = json!({"archive":self.archive,"codeview":self.codeview,"recent":self.recent,"recent_files":self.recent_files,
            "changes":self.changes.entries,"changes_open":self.changes.open,"drafts":self.jobs.drafts,"tabs":tabs,"dock":self.dock,"seq":self.seq,"active":self.active,"projects":self.projects,
            "index":self.index,"sidebar":self.sidebar,"agent_view":self.agent_view,"panel":self.project_open,"height":self.project_height,"split":self.split,
            "file":self.file,"owner":self.edit.owner,"editor":self.editor_open&&!self.file.is_empty(),"focus":self.editor_focus,"tool_focus":self.tool_focus,"caret":self.caret,
            "bounds":bounds,"maximized":maximized,"game":self.game_open,"console":self.console_open,"folder":self.browser.folder(),"asset":self.browser.selected(),"windows":self.detached.keys().collect::<Vec<_>>()});
        match send("snapshot", &snapshot) {
            Ok(_) if self.handoff => {
                self.waiting = true;
                cx.notify();
            }
            Ok(_) => cx.quit(),
            Err(e) => self.status = e,
        }
    }
    pub fn restore(&mut self, v: Value, cx: &mut Context<Self>) {
        self.projects = serde_json::from_value(v["projects"].clone()).unwrap();
        self.index = v["index"].as_u64().unwrap() as usize;
        self.archive = serde_json::from_value(v["archive"].clone()).unwrap_or_default();
        self.reload_profile();
        self.recent = serde_json::from_value(v["recent"].clone()).unwrap_or_default();
        self.recent_files = serde_json::from_value(v["recent_files"].clone()).unwrap_or_default();
        self.codeview = serde_json::from_value(v["codeview"].clone()).unwrap_or_default();
        self.changes.entries = serde_json::from_value(v["changes"].clone()).unwrap_or_default();
        self.jobs.drafts = serde_json::from_value(v["drafts"].clone()).unwrap_or_default();
        self.seq = v["seq"].as_u64().unwrap();
        self.active = v["active"].as_u64().unwrap() as usize;
        let saved_dock = serde_json::from_value(v["dock"].clone()).unwrap();
        self.sidebar = v["sidebar"] == true;
        self.agent_view = v["agent_view"] == true;
        self.project_height = v["height"].as_f64().unwrap() as f32;
        self.split = v["split"].as_f64().unwrap() as f32;
        if v["panel"] == true {
            self.project_open = true;
            if let Some(folder) = v["folder"].as_str() {
                self.restore_folder(folder, v["asset"].as_str(), cx);
            } else {
                self.refresh_project(cx);
            }
        }
        for t in v["tabs"].as_array().unwrap() {
            let (r, c) = serde_json::from_value(t["size"].clone()).unwrap();
            let mut screen = vt100::Parser::new(r, c, 5000);
            screen.process(t["screen"].as_str().unwrap().as_bytes());
            screen
                .screen_mut()
                .set_scrollback(t["scrollback"].as_u64().unwrap_or_default() as usize);
            self.sessions.push(Session {
                ask: Default::default(),
                last_output: None,
                blocks: serde_json::from_value(t["blocks"].clone()).unwrap_or_default(),
                generation: 0,
                dsr: t["dsr"].as_str().unwrap_or_default().into(),
                cache: Default::default(),
                viewport: Default::default(),
                shell: serde_json::from_value(t["shell"].clone()).unwrap_or_default(),
                selection: None,
                job: serde_json::from_value(t["job"].clone()).unwrap_or_default(),
                question: String::new(),
                id: t["id"].as_u64().unwrap(),
                name: t["name"].as_str().unwrap().to_owned(),
                screen,
                project: t["project"].as_u64().unwrap() as usize,
                ended: t["ended"] == true,
                alert: t["alert"] == true,
            });
            let s = self.sessions.last_mut().unwrap();
            s.update_history();
            if s.job.port != 0 && !s.shell.prompt_id.is_empty() {
                self.comfy.track(
                    self.projects[s.project]["id"].as_str().unwrap_or(""),
                    s.job.port,
                    &s.shell.prompt_id,
                );
            }
        }
        if v["editor"] == true {
            self.restore_file(v["file"].as_str().unwrap(), &v, cx);
            let caret = v["caret"].as_u64().unwrap_or_default() as usize;
            if self.code.is_char_boundary(caret) {
                self.caret = caret;
            }
        }
        self.game_open = v["game"] == true;
        self.console_open = v["console"] == true;
        self.changes.open = v["changes_open"] == true;
        // Reissue split keys in the new process before any new divider is created.
        self.dock = layouts::remap_dock(
            &saved_dock,
            self.sessions.iter().map(|s| (s.id, s.id)).collect(),
        );
        self.unity_panels.restore(self.dock.groups().into_iter().flatten());
        self.sync_tools(cx);
        self.tool_focus = v["tool_focus"]
            .as_u64()
            .or_else(|| (v["focus"] == true).then_some(tools_dock::IDE))
            .filter(|&id| tools_dock::name(id).is_some() && self.dock.visible(id));
        self.editor_focus = self.tool_focus == Some(tools_dock::IDE);
        let tabs = self.dock.groups();
        for (i, id) in v["windows"].as_array().unwrap().iter().enumerate() {
            let Some(id) = id
                .as_u64()
                .filter(|id| tabs.iter().any(|group| group.contains(id)))
            else {
                continue;
            };
            let p = px(75. + 30. * i as f32);
            self.detach(id, gpui::point(p, p), cx);
        }
        self.status = "Hot reload · Arayüz güncellendi".into();
    }
}
