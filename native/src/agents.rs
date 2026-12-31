//! Private stdin/stdout link for a Shelbay instance explicitly started with --agents.
use super::*;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    io::{BufRead, Read, Write},
    sync::mpsc,
};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
    List,
    Check,
    File {
        path: String,
    },
    Open {
        provider: String,
        #[serde(default)]
        window: bool,
    },
    Review {
        provider: String,
        task: String,
        estimate: Option<f64>,
        #[serde(default)]
        window: bool,
    },
    Result {
        id: u64,
    },
    Close,
}

#[derive(Default)]
pub(crate) struct Link {
    project: String,
    // Only a process started by this controller can appear in its responses.
    sessions: BTreeMap<u64, (String, Option<u64>, bool)>,
    queue: BTreeMap<u64, bool>,
    replies: Option<mpsc::SyncSender<Value>>,
}

fn provider(name: &str) -> Result<&str, String> {
    match name {
        "agy" | "gemini-agy" | "Antigravity" => Ok("Antigravity"),
        "Codex" | "Claude" | "Ollama" | "Gemini" => Ok(name),
        _ => Err("Desteklenmeyen ajan".into()),
    }
}

impl Link {
    pub(crate) fn disconnect(&mut self) {
        self.replies = None;
    }
    pub(crate) fn active(&self) -> bool {
        self.replies.is_some()
    }
    fn reply(&self, value: Value) {
        if let Some(tx) = &self.replies {
            let _ = tx.try_send(value);
        }
    }
    pub(crate) fn start(&mut self, project: String, sender: Sink) {
        let (tx, rx) = mpsc::sync_channel::<Value>(1);
        self.project = project.clone();
        self.replies = Some(tx);
        std::thread::spawn(move || {
            let mut out = std::io::stdout().lock();
            let mut input = std::io::stdin().lock();
            if writeln!(out, "{}", json!({"ready":true,"project":project}))
                .and_then(|_| out.flush())
                .is_err()
            {
                return;
            }
            loop {
                let mut line = String::new();
                match (&mut input).take(65537).read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(n) if n > 65536 => break,
                    _ => {}
                }
                sender(json!(["agent-request", line]));
                let Ok(reply) = rx.recv() else {
                    break;
                };
                if writeln!(out, "{reply}").and_then(|_| out.flush()).is_err() {
                    break;
                }
                if reply["closed"] == true {
                    sender(json!(["agent-exit"]));
                    return;
                }
            }
            sender(json!(["agent-offline"]));
        });
    }
}

impl Native {
    pub(crate) fn agent_window(&mut self, id: u64, cx: &mut Context<Self>) {
        let n = (self.detached.len() % 6) as f32;
        self.detach(id, gpui::point(px(36. + n * 42.), px(42. + n * 38.)), cx);
    }
    pub(crate) fn agent_attached(&mut self, q: u64, id: u64, cli: String, cx: &mut Context<Self>) {
        if let Some(window) = self.link.queue.remove(&q) {
            self.link.sessions.insert(id, (cli, Some(q), true));
            if window {
                self.agent_window(id, cx);
            }
        }
    }
    pub(crate) fn agent_request(&mut self, line: &str, cx: &mut Context<Self>) {
        let result = serde_json::from_str::<Request>(line)
            .map_err(|_| "Geçersiz ajan isteği".to_string())
            .and_then(|r| self.agent_action(r, cx));
        self.link
            .reply(result.unwrap_or_else(|e| json!({"error":e})));
        cx.notify();
    }
    fn agent_action(&mut self, r: Request, cx: &mut Context<Self>) -> Result<Value, String> {
        if !self.link.active() {
            return Err("Ajan bağlantısı kapalı".into());
        }
        if matches!(r, Request::List) {
            let sessions=self.sessions.iter().filter_map(|s|{
                let (name,q,_)=self.link.sessions.get(&s.id)?;
                Some(json!({"id":s.id,"provider":name,"queue":q,"ended":s.ended,"code":s.shell.code,
                    "alert":s.alert,"question":s.ask.visible(),"window":self.detached.contains_key(&s.id)}))
            }).collect::<Vec<_>>();
            let pending = self
                .link
                .queue
                .keys()
                .map(|q| self.jobs.queue.agent_status(*q))
                .collect::<Vec<_>>();
            return Ok(json!({"sessions":sessions,"pending":pending}));
        }
        if let Request::Result { id } = r {
            let (_, _, read) = self.link.sessions.get(&id).ok_or("Bilinmeyen oturum")?;
            if !read {
                return Err("Etkileşimli terminal içeriği özel".into());
            }
            let s = self
                .sessions
                .iter()
                .find(|s| s.id == id)
                .ok_or("Oturum kapatıldı")?;
            let output = if s.ended {
                sharing::mask(s.blocks.last_output())
                    .chars()
                    .take(8000)
                    .collect::<String>()
            } else {
                String::new()
            };
            return Ok(json!({"ended":s.ended,"code":s.shell.code,"text":output,"alert":s.alert}));
        }
        if self.project() != self.link.project {
            return Err("Etkin proje değişti".into());
        }
        if self.waiting || self.jobs.busy || self.changes.busy || self.sharing.is_some() {
            return Err("Shelbay meşgul".into());
        }
        match r {
            Request::File { path } => {
                let path = path.strip_prefix("./").unwrap_or(&path).to_owned();
                if !links::in_app(&path)
                    || links::outputs(&format!("SHELBAY_OPEN {path}")) != [path.as_str()]
                {
                    return Err("Geçersiz proje dosyası".into());
                }
                if self.browser.dirty() || self.original != self.code {
                    return Err("Önce değişiklikleri kaydet".into());
                }
                if backend::picture(Path::new(&path)) {
                    self.open_image(Path::new(&self.project()), &path, false, cx)?;
                } else {
                    self.open_file(&path, cx);
                    if self.file != path || !self.editor_open {
                        return Err(self.status.clone());
                    }
                }
                Ok(json!({"opened":path}))
            }
            Request::Close => {
                if self
                    .sessions
                    .iter()
                    .any(|s| !s.ended || !self.link.sessions.contains_key(&s.id))
                    || !self.jobs.queue.empty()
                    || self.jobs.queue.starting.is_some()
                    || self.browser.dirty()
                    || self.original != self.code
                    || self.jobs.drafts.iter().any(|d| !d.fields[0].is_empty())
                {
                    return Err("Pencerede açık işler veya düzenlemeler var".into());
                }
                Ok(json!({"closed":true}))
            }
            Request::Review {
                provider: name,
                task,
                window,
                estimate,
            } => {
                let cli = provider(&name)?;
                if task.trim().is_empty() || task.len() > 16384 || task.contains('\0') {
                    return Err("Geçersiz görev metni".into());
                }
                if !self.commands[cli].is_string() && !self.profile["cli"][cli].is_string() {
                    return Err(format!("{cli} bulunamadı"));
                }
                let q = self.agent_review(cli, task, estimate, cx)?;
                self.link.queue.insert(q, window);
                Ok(json!({"queue":q}))
            }
            Request::Check | Request::Open { .. } => {
                let (cli, window, check) = match &r {
                    Request::Open {
                        provider: name,
                        window,
                    } => (provider(name)?, *window, false),
                    _ => ("Antigravity", false, true),
                };
                let path = self.profile["cli"][cli]
                    .as_str()
                    .or_else(|| self.commands[cli].as_str())
                    .ok_or_else(|| format!("{cli} bulunamadı"))?;
                let id = self.seq + 1;
                if check {
                    self.check_agy(id, &path.to_owned())?;
                } else {
                    self.call(
                        "start",
                        json!([
                            id,
                            self.project(),
                            cli,
                            self.launch_args(cli),
                            path,
                            true,
                            true
                        ]),
                    )?;
                }
                self.seq = id;
                self.link.sessions.insert(id, (cli.into(), None, check));
                self.attach(
                    if check { "agy · ACP" } else { cli },
                    Default::default(),
                    false,
                    cx,
                );
                if window {
                    self.agent_window(id, cx);
                }
                self.resize(cx);
                Ok(json!({"id":id}))
            }
            _ => unreachable!(),
        }
    }
}

#[test]
fn commands_are_scoped() {
    assert_eq!(provider("gemini-agy").unwrap(), "Antigravity");
    assert!(provider("PowerShell").is_err());
    for invalid in [
        r#"{"op":"input","id":1,"text":"yes"}"#,
        r#"{"op":"open","provider":"Codex","args":["--foo"]}"#,
        r#"{"op":"review","provider":"Codex","role":"build","task":"change"}"#,
    ] {
        assert!(serde_json::from_str::<Request>(invalid).is_err());
    }
}
