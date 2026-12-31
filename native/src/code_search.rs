use super::*;
use gpui::AnyElement;

const LIMIT: usize = 200;

#[derive(Default)]
pub struct Search {
    open: bool,
    recent: bool,
    index: usize,
    rows: Vec<(String, Value)>,
    note: String,
    request: Arc<()>,
}

impl Search {
    pub fn active(&self) -> bool {
        self.open
    }
}

fn collect(rows: &mut Vec<(String, Value)>, file: &str, text: &str, query: &str) {
    for (i, line) in text.lines().enumerate() {
        let Some(pos) = line.find(query) else {
            continue;
        };
        let prefix = &line[..pos];
        let col = prefix.encode_utf16().count() + 1;
        let start = prefix.char_indices().rev().nth(36).map_or(0, |(j, _)| j);
        let snippet = line[start..]
            .trim_start()
            .chars()
            .take(150)
            .collect::<String>();
        rows.push((
            format!("{file}:{}:{col}    {snippet}", i + 1),
            json!({"file":file, "line":i+1, "column":col}),
        ));
        if rows.len() == LIMIT {
            break;
        }
    }
}

impl Native {
    pub fn remember_file(&mut self, file: &str) {
        self.recent_files.retain(|p| p != file);
        self.recent_files.insert(0, file.into());
        self.recent_files.truncate(30);
    }

    pub fn open_search(&mut self, recent: bool, cx: &mut Context<Self>) {
        self.begin_finder(cx);
        self.code_search.open = true;
        self.code_search.recent = recent;
        self.update_search(cx);
    }

    fn update_search(&mut self, cx: &mut Context<Self>) {
        let s = &mut self.code_search;
        s.index = 0;
        s.rows.clear();
        s.request = Arc::new(());
        if s.recent {
            let q = self.query.to_lowercase();
            for file in self.recent_files.iter().chain(&self.recent) {
                if file.to_lowercase().contains(&q) && !s.rows.iter().any(|(p, _)| p == file) {
                    s.rows.push((file.clone(), json!({"file":file})));
                }
            }
            s.note = format!("{} dosya", s.rows.len());
            return;
        }
        if self.query.is_empty() {
            s.note = "Büyük/küçük harfe duyarlı metin ara".into();
            return;
        }
        s.note = "Aranıyor…".into();
        let request = Arc::downgrade(&s.request);
        let project = self.project();
        let root = project.clone();
        let query = self.query.clone();
        let buffer = if self.foreign_document() {
            Default::default()
        } else {
            (self.file.clone(), self.code.clone())
        };
        let backend = self.backend.clone();
        let send = self.sender.clone();
        let timer = cx.background_executor().timer(Duration::from_millis(160));
        let job = cx.background_executor().spawn(async move {
            timer.await;
            if request.strong_count() == 0 {
                return None;
            }
            let mut rows = Vec::new();
            let mut skipped = 0;
            let files = match backend.call("files", json!([root]), send) {
                Ok(v) => v,
                Err(e) => return Some((request, rows, e.to_string())),
            };
            for path in files.as_array()?.iter().filter_map(Value::as_str) {
                if request.strong_count() == 0 {
                    return None;
                }
                if !backend::source(Path::new(path)) {
                    continue;
                }
                if Path::new(path) == Path::new(&buffer.0) {
                    collect(&mut rows, path, &buffer.1, &query);
                } else if let Some(text) = backend::inside(Path::new(&root), path)
                    .ok()
                    .and_then(|p| backend::read_text(&p).ok())
                {
                    collect(&mut rows, path, &text, &query);
                } else {
                    skipped += 1;
                }
                if rows.len() == LIMIT {
                    break;
                }
            }
            let mut note = if rows.len() == LIMIT {
                format!("İlk {LIMIT} satır · Aramayı daralt")
            } else {
                format!("{} satır", rows.len())
            };
            if skipped != 0 {
                note.push_str(&format!(" · {skipped} dosya okunamadı"));
            }
            Some((request, rows, note))
        });
        cx.spawn(async move |this, cx| {
            if let Some((request, rows, note)) = job.await {
                let _ = this.update(cx, |v, cx| {
                    if request.strong_count() > 0
                        && v.finder
                        && v.task.is_none()
                        && v.project() == project
                    {
                        v.code_search.rows = rows;
                        v.code_search.note = note;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn pick_search(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some((file, loc)) = self.code_search.rows.get(i).cloned() else {
            return;
        };
        self.finder = false;
        if self.code_search.recent {
            self.open_file(&file, cx);
        } else {
            self.jump_to(&loc, cx);
        }
        self.code_search = Default::default();
        cx.notify();
    }

    pub fn code_search_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let k = &ev.keystroke;
        let m = k.modifiers;
        let ctrl = m.control && !m.alt;
        let key = k.key.as_str();
        if self.finder && self.task.is_some() {
            return false;
        }
        if ctrl && ((key == "f" && m.shift) || (key == "e" && !m.shift && self.editor_focus)) {
            if !ev.is_held {
                self.open_search(key == "e", cx);
            }
            return true;
        }
        if !self.finder || !self.code_search.open {
            return false;
        }
        let s = &mut self.code_search;
        match key {
            "escape" => {
                self.finder = false;
                *s = Default::default();
            }
            "enter" => {
                let i = s.index;
                self.pick_search(i, cx);
            }
            "up" | "down" => {
                let count = s.rows.len().max(1);
                s.index = (s.index + if key == "up" { count - 1 } else { 1 }) % count;
            }
            "p" if ctrl => self.find(cx),
            _ => {
                if key == "backspace" {
                    self.query.pop();
                } else if key == "u" && ctrl {
                    self.query.clear();
                } else {
                    let input = if key == "v" && ctrl {
                        cx.read_from_clipboard().and_then(|c| c.text())
                    } else if m.control != m.alt {
                        None
                    } else if key == "space" {
                        Some(" ".into())
                    } else {
                        k.key_char.clone()
                    };
                    let Some(text) = input else { return true };
                    let line = text.lines().next().unwrap_or_default();
                    if self.query.len() + line.len() > 1024 {
                        self.status = "Arama en fazla 1024 bayt".into();
                        cx.notify();
                        return true;
                    }
                    self.query.push_str(line);
                }
                self.update_search(cx);
            }
        }
        cx.notify();
        true
    }
}

pub fn panel(v: &Native, cx: &mut Context<Native>) -> AnyElement {
    let s = &v.code_search;
    let title = if s.recent {
        "Son dosyalar"
    } else if v.projects[v.index]["kind"] == "Unity" {
        "Assets · C# ara"
    } else {
        "Projede kod ara"
    };
    let mut list = div()
        .id(("code-search", s.index / 6))
        .flex_1()
        .min_h_0()
        .overflow_y_scroll();
    for (i, (label, _)) in s.rows.iter().enumerate().skip(s.index / 6 * 6) {
        list = list.child(
            button(("code-result", i), label, i == s.index)
                .on_click(cx.listener(move |s, _, _, cx| s.pick_search(i, cx))),
        );
    }
    div()
        .size_full()
        .flex()
        .flex_col()
        .px_3()
        .child(
            div()
                .my_3()
                .text_color(rgb(0x8fe1bf))
                .child(format!("{title}   › {}│", v.query)),
        )
        .child(format!("{}    ↑ ↓  Enter · Esc", s.note))
        .child(list)
        .into_any_element()
}

#[test]
fn search_utf16_crlf_and_limit() {
    let mut rows = Vec::new();
    collect(
        &mut rows,
        "Board.cs",
        "class C\r\n🧩Ö #if #if\r\n#if",
        "#if",
    );
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].1, json!({"file":"Board.cs","line":2,"column":5}));
    collect(&mut rows, "A.cs", &"X\n".repeat(500), "X");
    assert_eq!(rows.len(), LIMIT);
}
