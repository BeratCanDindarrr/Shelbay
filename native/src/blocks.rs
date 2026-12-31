use super::*;
use base64::prelude::*;
use gpui::{AnyElement, prelude::*, rgb};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::time::{SystemTime, UNIX_EPOCH};

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn duration(ms: u64) -> String {
    if ms >= 60000 {
        format!("{}m {:02}s", ms / 60000, ms / 1000 % 60)
    } else {
        format!("{}.{:01}s", ms / 1000, (ms / 100) % 10)
    }
}
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Record {
    pub cmd: String,
    pub started: u64,
    pub code: Option<i32>,
    pub elapsed: Option<u64>,
    hidden: bool,
}
impl Record {
    fn stamp(&self) -> String {
        let status = match self.code {
            Some(0) => "✓ 0".to_string(),
            Some(n) => format!("× {n}"),
            None => "●".into(),
        };
        format!(
            "{status} · {}",
            duration(
                self.elapsed
                    .unwrap_or_else(|| now().saturating_sub(self.started))
            )
        )
    }
}
#[derive(Serialize, Deserialize, Default)]
struct Block {
    record: Record,
    start: usize,
    folded: bool,
    // The UI handoff is in-memory only. Never write this to recovery files.
    #[serde(default)]
    output: String,
}
#[derive(Default, Serialize, Deserialize)]
pub struct Log {
    items: VecDeque<Block>,
    pub open: bool,
    start: Option<u64>,
    elapsed: Option<u64>,
    #[serde(default)]
    pending: String,
    #[serde(default)]
    bytes: usize,
    pub rev: u64,
}
const PREFIX: &str = "\x1b]133;";
impl Log {
    pub fn new(name: &str) -> Self {
        let start = (name != "PowerShell").then(now);
        let mut log = Self {
            start,
            ..Default::default()
        };
        if let Some(started) = start {
            log.items.push_back(Block {
                record: Record {
                    started,
                    cmd: name.to_owned(),
                    hidden: true,
                    ..Default::default()
                },
                ..Default::default()
            });
        }
        log
    }
    pub fn external(&mut self, t: &str) {
        self.append(t)
    }
    fn active(&self) -> bool {
        self.start.is_some() && self.elapsed.is_none()
    }
    pub fn finish(&mut self, code: Option<i32>) -> bool {
        if !self.active() {
            return false;
        }
        let ms = now().saturating_sub(self.start.unwrap());
        self.elapsed = Some(ms);
        if let Some(b) = self.items.back_mut() {
            b.record.code = code;
            b.record.elapsed = Some(ms);
            self.bytes = self.bytes.saturating_sub(b.output.len());
            b.output = inbox::strip(&b.output, false)
                .replace("\r\n", "\n")
                .replace('\r', "\n")
                .trim()
                .to_string();
            self.bytes += b.output.len();
        }
        self.rev += 1;
        ms >= 5000
    }
    fn append(&mut self, t: &str) {
        if t.is_empty() || !self.active() {
            return;
        }
        let Some(b) = self.items.back_mut() else {
            return;
        };
        let out = &mut b.output;
        out.push_str(t);
        self.bytes += t.len();
        if out.len() > 160 * 1024 {
            let cut = out.ceil_char_boundary(out.len() - 128 * 1024);
            out.drain(..cut);
            self.bytes -= cut;
            out.insert_str(0, "…\n");
            self.bytes += 4;
        }
        while self.bytes > 1024 * 1024 && self.items.len() > 1 {
            self.bytes -= self.items.pop_front().unwrap().output.len();
        }
    }
    // Only split at complete OSC markers. Never infer command text from echoed terminal output.
    pub fn observe(&mut self, t: &str, mut row: usize, history: usize) -> bool {
        let mut finished = false;
        let mut buf = std::mem::take(&mut self.pending);
        let mut text = if buf.is_empty() {
            t
        } else {
            buf.push_str(t);
            &buf
        };
        loop {
            let Some((before, rest)) = text.split_once(PREFIX) else {
                let n = (1..PREFIX.len())
                    .rev()
                    .find(|&i| text.ends_with(&PREFIX[..i]))
                    .unwrap_or(0);
                let (a, b) = text.split_at(text.len() - n);
                self.append(a);
                self.pending.push_str(b);
                break;
            };
            self.append(before);
            row += before.matches('\n').count();
            let Some(end) = rest.find(['\x07', '\x1b']) else {
                if rest.len() < 12288 {
                    self.pending.push_str(PREFIX);
                    self.pending.push_str(rest)
                }
                break;
            };
            let msg = &rest[..end];
            text = &rest[end + 1..];
            if rest.as_bytes()[end] == 27 {
                text = text.strip_prefix('\\').unwrap_or(text)
            }
            if let Some(payload) = msg.strip_prefix("C;nt=") {
                let command = BASE64_STANDARD
                    .decode(payload)
                    .ok()
                    .and_then(|v| String::from_utf8(v).ok())
                    .unwrap_or_default();
                let cmd = sharing::mask(&command);
                let hidden = cmd != command
                    || cmd.trim().is_empty()
                    || cmd.chars().any(|c| c.is_control() && c != '\n');
                let started = now();
                if self.active() {
                    self.finish(None);
                }
                self.start = Some(started);
                self.elapsed = None;
                if self.items.len() >= 150 {
                    self.bytes = self
                        .bytes
                        .saturating_sub(self.items.pop_front().unwrap().output.len())
                }
                self.items.push_back(Block {
                    record: Record {
                        cmd: if cmd.is_empty() { "Komut".into() } else { cmd },
                        started,
                        hidden,
                        ..Default::default()
                    },
                    start: row,
                    ..Default::default()
                });
                self.rev += 1;
            } else if let Some(code) = msg.strip_prefix("D;") {
                finished |= self.finish(code.split(';').next().and_then(|v| v.parse().ok()))
            }
        }
        if history == 5000 {
            let dropped = t.matches('\n').count();
            for b in &mut self.items {
                b.start = b.start.saturating_sub(dropped);
            }
        }
        finished
    }
    pub fn launch_name(&self) -> Option<&str> {
        self.items
            .front()
            .filter(|b| b.record.hidden)
            .map(|b| b.record.cmd.as_str())
    }
    pub fn elapsed_label(&self) -> Option<String> {
        self.start
            .map(|start| duration(self.elapsed.unwrap_or_else(|| now().saturating_sub(start))))
    }
    pub fn badge(&self, s: &shell::Shell) -> String {
        let mut badge = s.badge();
        if let Some(elapsed) = self.elapsed_label() {
            if !badge.is_empty() {
                badge.push_str(" · ")
            }
            badge.push_str(&elapsed);
        }
        badge
    }
    pub fn records(&self) -> impl Iterator<Item = Record> + '_ {
        self.items
            .iter()
            .filter(|b| !b.record.hidden && b.record.elapsed.is_some())
            .map(|b| b.record.clone())
    }
    pub fn failed(&self) -> bool {
        self.items.back().is_some_and(|b| {
            !b.record.hidden && b.record.elapsed.is_some() && b.record.code.is_some_and(|c| c != 0)
        })
    }
    pub fn failure(&self) -> Option<String> {
        let b = self.items.back()?;
        if !self.failed() {
            return None;
        }
        Some(sharing::summary(&b.record.cmd, b.record.code, &b.output))
    }
    pub fn last_output(&self) -> &str {
        self.items.back().map_or("", |b| b.output.as_str())
    }
    pub fn available(&self) -> bool {
        !self.items.is_empty()
    }
}
pub fn history(v: &Native) -> Vec<Record> {
    let mut result = v
        .archive
        .iter()
        .filter(|(p, _)| *p == v.index)
        .map(|(_, r)| r.clone())
        .chain(
            v.sessions
                .iter()
                .filter(|s| s.project == v.index)
                .flat_map(|s| s.blocks.records()),
        )
        .collect::<Vec<_>>();
    result.sort_by_key(|r| std::cmp::Reverse(r.started));
    result.truncate(300);
    result
}
fn selected(s: &Session) -> Option<usize> {
    let sc = s
        .selection
        .as_ref()
        .map_or(s.screen.screen(), |sel| &sel.screen);
    if sc.scrollback() > 0 {
        let top = s.history().saturating_sub(sc.scrollback());
        return s
            .blocks
            .items
            .iter()
            .rposition(|b| b.start <= top)
            .or_else(|| s.blocks.available().then_some(0));
    }
    s.blocks.items.len().checked_sub(1)
}
pub fn current(s: &Session) -> Option<(&Record, &str)> {
    let b = s.blocks.items.get(selected(s)?)?;
    Some((&b.record, &b.output))
}
impl Native {
    pub fn toggle_blocks(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) {
            s.blocks.open = !s.blocks.open && s.blocks.available();
            s.blocks.rev += 1;
            cx.notify()
        }
    }
    pub fn clock_tick(&mut self, cx: &mut Context<Self>) {
        let clock = now() / 1000;
        if self.clock_second != clock {
            self.clock_second = clock;
            if self.sessions.iter().any(|s| {
                s.blocks.active()
                    && (self.dock.visible(s.id)
                        || self.detached.contains_key(&s.id)
                        || (self.sidebar
                            && (s.job.managed()
                                || (self.agent_view
                                    && s.project == self.index
                                    && !s.shell.integrated))))
            }) {
                cx.notify()
            }
        }
    }
    pub fn signal(&mut self, id: u64, cx: &mut Context<Self>) {
        let _ = self.main_window.update(cx, |_, w, _| {
            if !w.is_window_active() {
                w.request_attention();
                self.notice = Some(id)
            }
        });
    }
}
fn row(s: &Session, i: usize, sticky: bool, cx: &mut Context<Native>) -> AnyElement {
    let b = &s.blocks.items[i];
    let id = s.id;
    let r = &b.record;
    let time = r.started;
    let mut row = div()
        .flex()
        .items_center()
        .gap_1()
        .flex_none()
        .overflow_hidden()
        .bg(rgb(0x1b2828))
        .text_size(px(12.))
        .text_color(rgb(0xc4deda));
    for (key, label) in [
        (
            0,
            if sticky {
                "≡"
            } else if b.folded {
                "▸"
            } else {
                "▾"
            },
        ),
        (1, "Komut"),
        (2, "Çıktı"),
        (3, "Tekrar"),
        (4, "Ajana sor"),
        (5, "Özet"),
    ] {
        if key == 3 && (r.hidden || r.cmd.contains('\n') || r.elapsed.is_none()) {
            continue;
        }
        if key == 1 {
            row = row
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px_1()
                        .truncate()
                        .child(r.cmd.replace('\n', " ↵ ")),
                )
                .child(
                    div()
                        .text_color(rgb(if r.code.is_some_and(|n| n != 0) {
                            0xe9a780
                        } else {
                            0x8fe1bf
                        }))
                        .child(r.stamp()),
                );
        }
        if sticky && matches!(key, 1 | 2 | 5) {
            continue;
        }
        row = row.child(
            button(
                gpui::SharedString::from(format!("block-action-{id}-{i}-{key}")),
                label,
                false,
            )
            .on_click(cx.listener(move |v, _, _, cx| {
                cx.stop_propagation();
                let Some(n) = v.sessions.iter().position(|s| s.id == id) else {
                    return;
                };
                let s = &mut v.sessions[n];
                let Some(b) = s
                    .blocks
                    .items
                    .get_mut(i)
                    .filter(|b| b.record.started == time)
                else {
                    return;
                };
                if key == 0 {
                    if sticky {
                        s.blocks.open = true
                    } else {
                        b.folded = !b.folded
                    }
                    s.blocks.rev += 1;
                    cx.notify();
                    return;
                }
                let record = b.record.clone();
                let output = if b.record.elapsed.is_none() {
                    inbox::strip(&b.output, false)
                } else {
                    b.output.clone()
                };
                s.blocks.open = false;
                v.select(n, cx);
                if v.active != n || v.sessions[n].project != v.index {
                    return;
                }
                match key {
                    1 => v.share(record.cmd, false, cx),
                    2 => v.share(output, false, cx),
                    3 if !record.hidden => v.prepare_command(record.cmd, cx),
                    4 | 5 => v.share(
                        sharing::summary(&record.cmd, record.code, &output),
                        key == 4,
                        cx,
                    ),
                    _ => (),
                }
            })),
        );
    }
    row.into_any_element()
}
pub fn sticky(s: &Session, cx: &mut Context<Native>) -> AnyElement {
    selected(s).map_or_else(|| div().into_any_element(), |i| row(s, i, true, cx))
}
pub fn list(s: &Session, cx: &mut Context<Native>) -> AnyElement {
    let mut list = div()
        .id(("blocks", s.id))
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .on_scroll(|_, _, cx| cx.stop_propagation());
    for (i, b) in s.blocks.items.iter().enumerate().rev() {
        list = list.child(row(s, i, false, cx));
        if !b.folded {
            let text = if b.output.is_empty() {
                "—".to_owned()
            } else if b.record.elapsed.is_none() {
                inbox::strip(&b.output, false)
            } else {
                b.output.clone()
            };
            list = list.child(
                div()
                    .px_2()
                    .py_1()
                    .font_family("Consolas")
                    .text_size(px(13.))
                    .child(text),
            )
        }
    }
    list.into_any_element()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Run beside newterminal-pty.exe in an isolated SHELBAY_PROBE directory"]
    fn live_powershell_suggestions() {
        if std::env::var_os("SHELBAY_PROBE").is_none() {
            return;
        }
        let root = std::env::current_dir().unwrap();
        assert!(root.ends_with("ShelbayFixture"));
        let backend = Arc::new(Backend::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let send: Sink = Arc::new(move |data| {
            let _ = tx.send(data);
        });
        let call = |op, args| backend.call(op, args, send.clone()).unwrap();
        let init = call("init", json!([]));
        call(
            "start",
            json!([
                1,
                root,
                "PowerShell",
                shell::setup(true),
                init["commands"]["PowerShell"],
                true,
                true
            ]),
        );
        let mut shell = shell::Shell {
            integrated: true,
            ..Default::default()
        };
        let mut log = Log::new("PowerShell");
        let mut vt = vt100::Parser::new(30, 120, 0);
        let mut tail = String::new();
        for cmd in [
            "",
            "Write-Error 'ShelbayFixtureFailure'",
            "Write-Output 'OK'",
        ] {
            let revision = log.rev;
            if !cmd.is_empty() {
                call("input", json!([1, format!("{cmd}\r")]));
            }
            let deadline = Instant::now() + Duration::from_secs(15);
            while shell.code.is_none() || (!cmd.is_empty() && log.rev == revision) {
                let data = rx
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .unwrap();
                let part = data[1].as_str().unwrap();
                stream::process(&mut vt, &mut tail, part, |r, c| {
                    call("input", json!([1, format!("\x1b[{r};{c}R")]));
                });
                shell.observe(part);
                log.observe(part, 0, 0);
            }
            let failed = cmd.starts_with("Write-Error");
            assert_eq!(shell.code != Some(0), failed);
            assert_eq!(
                log.failure()
                    .is_some_and(|s| s.contains("ShelbayFixtureFailure")),
                failed
            );
        }
        backend.shutdown();
    }
    #[test]
    fn split_commands() {
        let mut log = Log::default();
        let stream = format!(
            "{PREFIX}C;nt={}\x07\r\n\x1b[31mHata\x1b[m\r\n{PREFIX}D;2\x07",
            BASE64_STANDARD.encode("Üret")
        );
        for c in stream.chars() {
            log.observe(&c.to_string(), 0, 0);
        }
        let b = &log.items[0];
        assert_eq!(b.record.cmd, "Üret");
        assert_eq!(b.output, "Hata");
        assert_eq!(b.record.code, Some(2));
        assert!(b.record.elapsed.is_some());
    }
}

#[test]
fn external_output_and_reload() {
    let mut l = Log::new("Ollama");
    l.external("error: test");
    l.finish(Some(1));
    assert_eq!(l.records().count(), 0);
    let restored: Log = serde_json::from_value(json!(l)).unwrap();
    assert_eq!(restored.items[0].output, "error: test");
}
