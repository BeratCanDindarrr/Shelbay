use crate::Native;
use gpui::{
    ClipboardItem, Context, HighlightStyle, KeyDownEvent, ListHorizontalSizingBehavior,
    ScrollStrategy, StyledText, UniformListScrollHandle, Window, div, prelude::*, px, rgb,
    uniform_list,
};
use serde_json::{Value, json};
use std::ops::Range;
#[path = "reader.rs"]
mod reader;
pub(crate) use reader::document;

#[derive(Default)]
pub struct EditorState {
    pub(crate) owner: Option<String>,
    source: bool,
    field: Option<usize>,
    pub(crate) preview: Option<String>,
    pub(crate) tree_file: Option<(u64, String)>,
    scroll: UniformListScrollHandle,
    anchor: Option<usize>,
    selecting: bool,
    scopes: Vec<(Option<usize>, usize)>,
    undo: Vec<Edit>,
    typed: Option<std::time::Instant>,
    redo: Vec<Edit>,
    result: Value,
    completing: bool,
    signature: Option<String>,
    diagnostics_due: Option<std::time::Instant>,
    rename: Option<String>,
    selected: usize,
}

struct Edit {
    range: Range<usize>,
    old: String,
    caret: usize,
}
impl Edit {
    fn reverse(self, text: &mut String, caret: &mut usize) -> Self {
        let inverse = Self {
            range: self.range.start..self.range.start + self.old.len(),
            old: text[self.range.clone()].to_owned(),
            caret: *caret,
        };
        text.replace_range(self.range, &self.old);
        *caret = self.caret;
        inverse
    }
}
#[test]
fn delta_roundtrip() {
    let mut text = "abc".to_string();
    let mut caret = 3;
    let before = Edit {
        range: 1..3,
        old: "ğ🙂".into(),
        caret: 7,
    };
    let redo = before.reverse(&mut text, &mut caret);
    assert_eq!((&*text, caret), ("ağ🙂", 7));
    redo.reverse(&mut text, &mut caret);
    assert_eq!((&*text, caret), ("abc", 3))
}
fn starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect()
}
fn line<'a>(text: &'a str, offsets: &[usize], index: usize) -> &'a str {
    let end = offsets.get(index + 1).copied().unwrap_or(text.len());
    text[offsets[index]..end].trim_end_matches(['\r', '\n'])
}
fn edit_span(code: &str, item: &Value) -> Option<Range<usize>> {
    let a = usize::try_from(item["start"].as_u64()?).ok()?;
    let b = usize::try_from(item["end"].as_u64()?).ok()?;
    let start = to_byte(code, a);
    let end = to_byte(code, b);
    (a <= b && code[..start].encode_utf16().count() == a && code[..end].encode_utf16().count() == b)
        .then_some(start..end)
}
#[test]
fn fix_span_respects_surrogate_pairs() {
    let code = "😀üş";
    assert_eq!(edit_span(code, &json!({"start":2,"end":3})), Some(4..6));
    for (a, b) in [(1, 3), (4, 3), (0, 5)] {
        assert_eq!(edit_span(code, &json!({"start":a,"end":b})), None);
    }
}
fn to_byte(s: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (i, c) in s.char_indices() {
        units += c.len_utf16();
        if units > utf16 {
            return i;
        }
    }
    s.len()
}
fn at_column(s: &str, col: usize) -> usize {
    let mut x = 0;
    for (i, c) in s.char_indices() {
        x += if c == '\t' { 4 } else { 1 };
        if x > col {
            return i;
        }
    }
    s.len()
}
fn source_byte(text: &str, displayed: usize) -> usize {
    let mut x = 0;
    for (i, c) in text.char_indices() {
        let width = if c == '\t' { 4 } else { c.len_utf8() };
        if displayed < x + width {
            return if c == '\t' && displayed >= x + 2 {
                i + 1
            } else {
                i
            };
        }
        x += width;
    }
    text.len()
}
fn selected_on_row(sel: Range<usize>, begin: usize, end: usize) -> Option<Range<usize>> {
    let a = sel.start.max(begin);
    let b = sel.end.min(end);
    (a < b).then(|| a - begin..b - begin)
}

fn larger_scope(code: &str, selected: Range<usize>, spans: &Value) -> Option<Range<usize>> {
    let encloses =
        |r: &Range<usize>| r.start <= selected.start && r.end >= selected.end && *r != selected;
    if let Some(spans) = spans.as_array() {
        let from = code[..selected.start].encode_utf16().count();
        let to = from + code[selected.clone()].encode_utf16().count();
        for span in spans {
            let start = span["start"].as_u64()? as usize;
            let end = span["end"].as_u64()? as usize;
            if start <= from && end >= to && (start < from || end > to) {
                return Some(to_byte(code, start)..to_byte(code, end));
            }
        }
    }
    let sep = |c: char| !(c.is_alphanumeric() || c == '_');
    let left = &code[..selected.start];
    let right = &code[selected.end..];
    let word = left.trim_end_matches(|c| !sep(c)).len()
        ..code.len() - right.trim_start_matches(|c| !sep(c)).len();
    let row = left.rfind('\n').map_or(0, |i| i + 1)
        ..selected.end + right.find(['\r', '\n']).unwrap_or(right.len());
    [word, row, 0..code.len()].into_iter().find(encloses)
}

// Each transformation is one undoable edit. Selection endpoints are UTF-8 byte offsets.
fn line_edit(
    code: &str,
    sel: Range<usize>,
    key: &str,
) -> Option<(Range<usize>, String, Range<usize>)> {
    if key == "d" && !sel.is_empty() {
        return Some((
            sel.end..sel.end,
            code[sel.clone()].into(),
            sel.end..sel.end + sel.len(),
        ));
    }
    let rows = starts(code);
    let first = rows.partition_point(|&i| i <= sel.start) - 1;
    let last = rows
        .partition_point(|&i| i < sel.end)
        .saturating_sub(1)
        .max(first);
    let start = rows[first];
    let end = rows[last] + line(code, &rows, last).len();
    let block = &code[start..end];
    if key == "d" {
        let newline =
            if code[end..].starts_with("\r\n") || (end == code.len() && code.contains("\r\n")) {
                "\r\n"
            } else {
                "\n"
            };
        let caret = sel.start + block.len() + newline.len();
        return Some((end..end, format!("{newline}{block}"), caret..caret));
    }
    if matches!(key, "up" | "down") {
        let (span, text, target, following_gap) = if key == "up" {
            let prev = first.checked_sub(1)?;
            let from = rows[prev];
            let before = line(code, &rows, prev);
            let gap = &code[from + before.len()..start];
            (from..end, format!("{block}{gap}{before}"), from, gap.len())
        } else {
            let next = *rows.get(last + 1)?;
            let after = line(code, &rows, last + 1);
            let gap = &code[end..next];
            let stop = next + after.len();
            (
                start..stop,
                format!("{after}{gap}{block}"),
                start + after.len() + gap.len(),
                rows.get(last + 2).map_or(0, |n| n - stop),
            )
        };
        let tail = if sel.end > end { following_gap } else { 0 };
        return Some((
            span,
            text,
            target + (sel.start - start)..target + (sel.end.min(end) - start) + tail,
        ));
    }
    let uncomment = block
        .lines()
        .filter(|s| !s.trim().is_empty())
        .all(|s| s.trim_start().starts_with("//"))
        && !block.trim().is_empty();
    let mut out = String::new();
    let mut caret = sel.start;
    for i in first..=last {
        let row = line(code, &rows, i);
        let indent = row.len() - row.trim_start().len();
        if indent == row.len() && first != last {
            out.push_str(row);
        } else {
            out.push_str(&row[..indent]);
            if uncomment {
                out.push_str(&row[indent + 2..]);
                caret = caret.saturating_sub(2).max(start + indent).min(caret);
            } else {
                out.push_str("//");
                out.push_str(&row[indent..]);
                if caret >= start + indent {
                    caret += 2;
                }
            }
        }
        if i < last {
            out.push_str(&code[rows[i] + row.len()..rows[i + 1]]);
        }
    }
    let after = if sel.is_empty() {
        caret..caret
    } else {
        start..start + out.len() + sel.end.saturating_sub(end)
    };
    Some((start..end, out, after))
}

impl Native {
    pub(crate) fn foreign_document(&self) -> bool {
        self.edit
            .owner
            .as_ref()
            .is_some_and(|p| self.projects[self.index]["id"] != *p)
    }
    fn selection(&self) -> Range<usize> {
        let a = self.edit.anchor.unwrap_or(self.caret);
        a.min(self.caret)..a.max(self.caret)
    }
    pub(crate) fn reveal_caret(&mut self) {
        let n = self.code[..self.caret].matches('\n').count();
        self.edit.scroll.scroll_to_item(n, ScrollStrategy::Nearest);
        let handle = self.edit.scroll.0.borrow().base_handle.clone();
        let mut offset = handle.offset();
        let col = self.code[..self.caret]
            .rsplit('\n')
            .next()
            .unwrap_or("")
            .replace('\t', "    ")
            .chars()
            .count();
        let gutter = self.codeview.gutter();
        let current = px(gutter + col as f32 * self.codeview.font() * 0.55) + offset.x;
        let width = handle.bounds().size.width;
        let pad = px(self.codeview.font());
        if width > px(gutter) + pad {
            if current < px(gutter) {
                offset.x += px(gutter) - current;
            } else if current > width - pad {
                offset.x -= current - width + pad;
            }
            handle.set_offset(offset);
        }
    }
    pub(crate) fn invalidate_diagnostics(&mut self) {
        self.diagnostics = Value::Null;
        self.edit.diagnostics_due = self
            .file
            .ends_with(".cs")
            .then(|| std::time::Instant::now() + std::time::Duration::from_millis(450));
    }
    pub(crate) fn poll_diagnostics(&mut self, cx: &mut Context<Self>) {
        let Some(due) = self.edit.diagnostics_due else {
            return;
        };
        let ide = crate::tools_dock::IDE;
        if self.edit.completing
            || due > std::time::Instant::now()
            || self.doctor.started[0].is_some()
            || !self.editor_open
            || !(self.dock.visible(ide) || self.detached.contains_key(&ide))
            || self.edit.rename.is_some()
            || self.edit.preview.is_some()
            || self.waiting
            || !self.diagnostics.is_null()
        {
            return;
        }
        let project = self.project();
        let file = self.file.clone();
        let request = json!([project, file, self.code, "diagnostics", 0, null]);
        self.background_call("check", request, cx, move |v, result, _| {
            if v.file != file || v.project() != project {
                return;
            }
            v.edit.diagnostics_due = None;
            match result {
                Ok(data) if data["issues"].is_array() => v.diagnostics = data,
                Ok(data) => {
                    v.status = format!(
                        "Roslyn · {}",
                        data["error"].as_str().unwrap_or("Denetim yapılamadı")
                    )
                }
                Err(e) => v.status = format!("Roslyn · {e}"),
            }
        });
    }
    fn show_parameters(&mut self, cx: &mut Context<Self>) {
        if !self.file.ends_with(".cs") || crate::typing::context(&self.code[..self.caret]) != 0 {
            return;
        }
        let pos = self.code[..self.caret].encode_utf16().count();
        let args = json!([
            self.project(),
            self.file,
            self.code,
            "parameters",
            pos,
            null
        ]);
        self.background_call("check", args, cx, |v, result, _| {
            let Ok(r) = result else {
                return;
            };
            if let Some(rows) = r["locations"].as_array() {
                v.edit.signature = rows
                    .iter()
                    .filter_map(|row| row["text"].as_str())
                    .max_by_key(|s| s.matches(',').count())
                    .map(String::from);
            }
        });
    }
    fn queue_completion(&mut self, prior: &Value, manual: bool, cx: &mut Context<Self>) {
        if !self.file.ends_with(".cs")
            || self.edit.preview.is_some()
            || (!manual && !completion_trigger(&self.code[..self.caret]))
        {
            return;
        }
        let caret = self.caret;
        let revision = self.pending_io[0];
        let unity =
            self.projects[self.index]["kind"] == "Unity" || self.code.contains("using UnityEngine");
        if let Some(hints) = crate::completions::immediate(&self.code, caret, unity, prior) {
            self.edit.result = hints;
            self.edit.selected = 0;
            cx.notify();
        }
        self.edit.completing = true;
        let timer = cx
            .background_executor()
            .timer(std::time::Duration::from_millis(if manual {
                0
            } else {
                55
            }));
        cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |s, cx| {
                if revision != s.pending_io[0] || !s.edit.completing {
                    return;
                }
                if !s.editor_focus
                    || !s.editor_open
                    || s.caret != caret
                    || s.finder
                    || s.palette.open
                    || s.waiting
                {
                    s.edit.completing = false;
                    return;
                }
                let project = s.project();
                let file = s.file.clone();
                let pos = s.code[..caret].encode_utf16().count();
                let args = json!([project, file, s.code, "complete", pos, null]);
                s.background_call("check", args, cx, move |v, result, _| {
                    v.edit.completing = false;
                    if !v.editor_focus
                        || v.caret != caret
                        || v.file != file
                        || v.project() != project
                        || v.finder
                        || v.palette.open
                    {
                        return;
                    }
                    let r = match result {
                        Ok(r) if r["error"].is_null() => r,
                        Ok(r) => {
                            v.status = format!("Roslyn · {}", r["error"]);
                            return;
                        }
                        Err(e) => {
                            v.status = format!("Tamamlama · {e}");
                            return;
                        }
                    };
                    let Some(items) = r["items"].as_array() else {
                        return;
                    };
                    if items.is_empty() {
                        if r["unresolved"] != true {
                            v.edit.result = Value::Null;
                        }
                        if manual && v.result_rows().is_empty() {
                            v.status =
                                "Öneri bulunamadı · C# türünü ve proje referanslarını kontrol et"
                                    .into();
                        }
                        return;
                    }
                    let Some(span) = edit_span(&v.code, &r) else {
                        return;
                    };
                    if span.start > caret || caret > span.end {
                        return;
                    }
                    if !manual
                        && items[0].as_str() == Some(&v.code[span.clone()])
                        && !r["snippets"][&v.code[span]].is_string()
                    {
                        v.edit.result = Value::Null;
                        return;
                    }
                    let selected = &v.edit.result["items"][v.edit.selected];
                    if v.edit.selected != 0 {
                        v.edit.selected =
                            items.iter().position(|word| word == selected).unwrap_or(0);
                    }
                    v.edit.result = r;
                });
            });
        })
        .detach();
    }
    fn reset_results(&mut self) {
        self.edit.signature = None;
        self.edit.completing = false;
        self.pending_io[0] += 1;
        crate::backend::roslyn::supersede(self.pending_io[0]);
        self.doctor.started[0] = None;
        self.edit.result = Value::Null;
        self.edit.selected = 0;
        self.edit.rename = None;
    }
    fn change(&mut self, range: Range<usize>, new: &str) -> bool {
        if self.edit.preview.is_some()
            || (self.file.is_empty() && self.edit.tree_file.is_none())
            || self.file.eq_ignore_ascii_case("AGENTS.md")
        {
            self.status = "Bu dosya salt okunur".into();
            return false;
        }
        if self.code.len() - range.len() + new.len() > 512000 {
            self.status = "Düzenleme sınırı 500 KB".into();
            return false;
        }
        let typing =
            range.is_empty() && new.chars().count() == 1 && !new.contains(['\r', '\n', '\t']);
        if typing
            && self
                .edit
                .typed
                .is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(500))
            && let Some(prior) = self.edit.undo.last_mut()
            && prior.range.end == range.start
            && prior.old.is_empty()
        {
            prior.range.end += new.len();
        } else {
            if self.edit.undo.len() >= 32 {
                self.edit.undo.remove(0);
            }
            self.edit.undo.push(Edit {
                range: range.start..range.start + new.len(),
                old: self.code[range.clone()].to_owned(),
                caret: self.caret,
            });
        }
        self.edit.typed = typing.then(std::time::Instant::now);
        self.edit.redo.clear();
        self.caret = range.start + new.len();
        self.code.replace_range(range, new);
        self.edit.anchor = None;
        self.edit.selecting = false;
        self.edit.scopes.clear();
        self.reset_results();
        self.invalidate_diagnostics();
        self.reveal_caret();
        true
    }
    pub(crate) fn jump_to(&mut self, loc: &Value, cx: &mut Context<Self>) {
        if let Some(f) = loc["file"].as_str() {
            if self.file != f || self.foreign_document() {
                self.open_file(f, cx);
                if self.file != f || self.foreign_document() {
                    return;
                }
            }
        }
        let row = (loc["line"].as_u64().unwrap_or(1) as usize).saturating_sub(1);
        self.edit.field = None;
        if row > 0 {
            self.edit.source = true;
        }
        let col = (loc["column"].as_u64().unwrap_or(1) as usize).saturating_sub(1);
        let lines = starts(&self.code);
        if row >= lines.len() {
            return;
        }
        self.caret = lines[row] + to_byte(line(&self.code, &lines, row), col);
        self.edit.anchor = None;
        self.edit.scopes.clear();
        self.reveal_caret();
        self.focus_editor(cx);
    }
    fn save_tree_file(&self, id: u64, name: &str) -> Result<(), String> {
        let entry = self
            .changes
            .entries
            .iter()
            .find(|e| {
                e.id == id
                    && self
                        .edit
                        .owner
                        .as_ref()
                        .map_or_else(|| e.project == self.project(), |p| p == &e.project)
                    && e.applied.is_none()
            })
            .ok_or("Çalışma kopyası uygulanmış veya kapanmış")?;
        let root = std::path::Path::new(&entry.tree);
        crate::guard::owned_marker(std::path::Path::new(&entry.project), root, &entry.base)?;
        let path = crate::backend::inside(root, name).map_err(|e| e.to_string())?;
        crate::backend::validate_edit(&path, &self.original, &self.code)
            .map_err(|e| e.to_string())?;
        crate::backend::save(&path, &self.original, &self.code).map_err(|e| e.to_string())
    }
    fn save_buffer(&mut self) {
        self.status = match self.call(
            "save",
            json!([
                self.edit.owner.clone().unwrap_or_else(|| self.project()),
                self.file,
                self.original,
                self.code
            ]),
        ) {
            Ok(_) => {
                self.original = self.code.clone();
                "Kaydedildi".into()
            }
            Err(e) => format!("Kaydedilemedi · {e}"),
        };
    }
    pub(crate) fn run_editor(&mut self, op: &str, cx: &mut Context<Self>) {
        self.focus_editor(cx);
        if let Some((id, name)) = &self.edit.tree_file
            && op == "save"
        {
            self.status = match self.save_tree_file(*id, name) {
                Ok(()) => {
                    self.original = self.code.clone();
                    "Çalışma kopyasına kaydedildi · Changes ile incele".into()
                }
                Err(e) => format!("Kaydedilemedi · {e}"),
            };
            cx.notify();
            return;
        }
        if self.file.is_empty() {
            self.status = "Önce dosya seç".into();
            return;
        }
        if self.edit.preview.is_some() {
            self.status = "Önizleme salt okunur".into();
            return;
        }
        if op == "save" && self.file == crate::profile::NAME {
            self.status = match self.store_settings() {
                Ok(()) => "Profil kaydedildi".into(),
                Err(e) => e,
            };
            cx.notify();
            return;
        }
        if op == "save" && (self.profile["format_on_save"] != true || !self.file.ends_with(".cs")) {
            self.save_buffer();
            return;
        }
        let format_save = op == "save";
        let op = if format_save { "format" } else { op };
        if !self.file.ends_with(".cs") {
            self.status = "Roslyn için bir C# dosyası seç".into();
            return;
        }
        if op == "complete" {
            self.reset_results();
            self.queue_completion(&Value::Null, true, cx);
            return;
        }
        if op == "rename" && self.edit.rename.is_none() {
            self.reset_results();
            self.edit.rename = Some(String::new());
            return;
        }
        let at = if op == "selection" {
            self.selection().start
        } else {
            self.caret
        };
        let pos = self.code[..at].encode_utf16().count();
        let request = json!([
            self.project(),
            self.file,
            self.code,
            op,
            pos,
            self.edit.rename
        ]);
        self.reset_results();
        let op = op.to_owned();
        let caret = self.caret;
        let project = self.project();
        let file = self.file.clone();
        self.status = "Roslyn · İnceleniyor…".into();
        self.background_call("check", request, cx, move |v, result, cx| {
            if v.project() != project || v.file != file || !v.editor_open {
                return;
            }
            if !format_save && op != "diagnostics" && v.caret != caret {
                v.status = "Roslyn · İmleç değişti".into();
                return;
            }
            match result {
                Err(e) => v.status = e,
                Ok(r) if format_save => {
                    let item = &r["locations"][0];
                    let Some(text) = item["replacement"]
                        .as_str()
                        .filter(|_| edit_span(&v.code, item) == Some(0..v.code.len()))
                    else {
                        v.status = format!(
                            "Kaydedilmedi · {}",
                            r["error"].as_str().unwrap_or("Biçimlendirme başarısız")
                        );
                        return;
                    };
                    let old = v.caret;
                    if text != v.code && !v.change(0..v.code.len(), text) {
                        return;
                    }
                    v.caret = v.code.floor_char_boundary(old.min(v.code.len()));
                    v.reveal_caret();
                    v.save_buffer();
                }
                Ok(r) => v.show_result(&op, r, cx),
            }
        });
    }
    fn show_result(&mut self, op: &str, r: Value, cx: &mut Context<Self>) {
        if let Some(error) = r["error"].as_str() {
            self.status = error.into();
            return;
        }
        if op == "selection" {
            let range = self.selection();
            if let Some(next) = larger_scope(&self.code, range, &r["spans"]) {
                self.edit.scopes.push((self.edit.anchor, self.caret));
                self.edit.anchor = Some(next.start);
                self.caret = next.end;
                self.reveal_caret();
                self.status = "Seçimi daralt · Ctrl+Shift+W".into();
            } else {
                self.status = "En geniş seçim".into();
            }
            return;
        }
        if op == "diagnostics" {
            self.edit.diagnostics_due = None;
            self.diagnostics = r.clone();
            let count = r["issues"].as_array().map_or(0, Vec::len);
            self.status = format!(
                "Roslyn · {} · {} bulgu · {} eksik girdi",
                if r["semantic"] == true {
                    r["project"].as_str().unwrap_or("C#")
                } else {
                    "Yalnız sözdizimi"
                },
                count,
                r["missing"]
            );
        } else if op == "definition" && r["locations"].as_array().is_some_and(|v| v.len() == 1) {
            self.jump_to(&r["locations"][0], cx);
            return;
        } else if r["buffer"].is_string() {
            self.status =
                "Yeniden adlandırma önizlemesi · Enter ile uygula, Esc ile iptal et".into()
        } else {
            self.status = "Roslyn · ↑ ↓ seç · Enter uygula · Esc kapat".into()
        }
        self.edit.result = r;
        if self.result_rows().is_empty() && op != "diagnostics" {
            self.status = if op == "fixes" {
                "Bu satır için otomatik düzeltme bulunamadı"
            } else {
                "Sonuç yok"
            }
            .into()
        }
    }
    fn result_rows(&self) -> &[Value] {
        for key in ["issues", "items", "locations"] {
            if let Some(rows) = self.edit.result[key].as_array() {
                return rows;
            }
        }
        &[]
    }
    fn accept_result(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(item) = self.result_rows().get(index).cloned() else {
            return;
        };
        if let Some(replacement) = item["replacement"].as_str() {
            let Some(range) = edit_span(&self.code, &item) else {
                self.status = "Roslyn geçersiz düzenleme aralığı döndürdü".into();
                return;
            };
            let pos = self.caret;
            let next = if pos < range.start {
                pos
            } else if pos >= range.end {
                pos - range.len() + replacement.len()
            } else {
                pos.min(range.start + replacement.len())
            };
            if self.change(range, replacement) {
                self.caret = self.code.floor_char_boundary(next);
                self.reveal_caret();
                self.status = "Düzenlendi · Ctrl+Z geri al · Ctrl+S kaydet".into();
            }
        } else if let Some(buffer) = self.edit.result["buffer"].as_str().map(String::from) {
            let old = self.caret;
            self.change(0..self.code.len(), &buffer);
            self.caret = self.code.floor_char_boundary(old.min(self.code.len()));
            self.reveal_caret();
        } else if let Some(word) = item.as_str() {
            let Some(span) = edit_span(&self.code, &self.edit.result) else {
                self.reset_results();
                return;
            };
            if span.start <= self.caret && self.caret <= span.end {
                let snippet = self.edit.result["snippets"][word].as_str();
                let (text, pos) = completion_text(&self.code, span.start, snippet.unwrap_or(word));
                let params = snippet.is_some_and(|s| s.ends_with("($0)"));
                if self.change(span, &text) {
                    self.caret = pos;
                    if params {
                        self.show_parameters(cx);
                    }
                    self.reveal_caret();
                    self.status.clear();
                }
            }
        } else {
            if self.edit.result["issues"].is_array() {
                self.edit.selected = index;
            } else {
                self.reset_results();
                self.status.clear();
            }
            self.jump_to(&item, cx);
        }
    }
    pub fn edit_key(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let m = k.modifiers;
        let key = k.key.as_str();
        cx.notify();
        if self.reader_key(k, cx) {
            return;
        }
        if key == "f11" {
            self.maximize_editor(cx);
            return;
        }
        if m.control && !m.alt {
            match key {
                "+" | "=" | "add" => return self.zoom_editor(1, cx),
                "-" | "subtract" => return self.zoom_editor(-1, cx),
                "0" => return self.zoom_editor(0, cx),
                "f4" => return self.close_code_tab(&self.file.clone(), cx),
                _ => {}
            }
        }
        if key == "escape" {
            self.pending_io[0] += 1;
            crate::backend::roslyn::supersede(self.pending_io[0]);
            self.doctor.started[0] = None;
            if self.edit.completing || self.edit.rename.is_some() || !self.result_rows().is_empty()
            {
                self.reset_results()
            } else if self.codeview.maximized {
                self.maximize_editor(cx)
            } else {
                self.focus_terminal(cx)
            }
            return;
        }
        if self.edit.rename.is_some() {
            if key == "enter" {
                self.run_editor("rename", cx);
                return;
            }
            let name = self.edit.rename.as_mut().unwrap();
            if key == "backspace" {
                name.pop();
            } else if let Some(s) = &k.key_char {
                name.push_str(s);
            }
            return;
        }
        if m.control && !m.alt && key == "w" {
            if m.shift {
                self.reset_results();
                if let Some((anchor, caret)) = self.edit.scopes.pop() {
                    self.edit.anchor = anchor;
                    self.caret = caret;
                    self.reveal_caret();
                }
                self.status.clear();
            } else if self.file.ends_with(".cs") {
                self.run_editor("selection", cx);
            } else {
                self.show_result("selection", Value::Null, cx);
            }
            return;
        }
        if !matches!(key, "control" | "shift" | "alt") {
            self.edit.scopes.clear();
        }
        if m.alt && !m.control && !m.shift && !m.platform {
            use crate::codeview::Side;
            let side = match key {
                "left" => Some(Side::Left),
                "right" => Some(Side::Right),
                "up" => Some(Side::Top),
                "down" => Some(Side::Bottom),
                _ => None,
            };
            if let Some(side) = side {
                if !ev.is_held {
                    self.place_editor(side, cx);
                }
                return;
            }
        }
        if (m.control
            && !m.alt
            && (matches!(key, "d" | "/" | "slash" | "divide") || (m.shift && key == "7")))
            || (m.alt && m.shift && !m.control && !m.platform && matches!(key, "up" | "down"))
        {
            let selection = self.selection();
            let reversed = self.caret == selection.start;
            if let Some((range, text, after)) = line_edit(&self.code, selection, key)
                && self.change(range, &text)
            {
                let (anchor, caret) = if reversed {
                    (after.end, after.start)
                } else {
                    (after.start, after.end)
                };
                self.edit.anchor = (anchor != caret).then_some(anchor);
                self.caret = caret;
                self.reveal_caret();
            }
            return;
        }
        let action = match (m.control, m.alt, m.shift, key) {
            (false, true, false, "enter") => Some("fixes"),
            (true, false, false, "f12") => Some("structure"),
            (true, false, true, "space" | " ") => Some("parameters"),
            (true, true, false, "l") | (true, false, true, "l") => Some("format"),
            _ => None,
        };
        if let Some(op) = action {
            self.run_editor(op, cx);
            return;
        }
        let mut prior = Value::Null;
        let count = self.result_rows().len();
        if !self.edit.result["issues"].is_array() && count > 0 {
            match key {
                "up" => {
                    self.edit.selected = (self.edit.selected + count - 1) % count;
                    return;
                }
                "down" => {
                    self.edit.selected = (self.edit.selected + 1) % count;
                    return;
                }
                "pageup" | "pagedown" if self.edit.result["items"].is_array() => {
                    self.edit.selected = if key == "pageup" {
                        self.edit.selected.saturating_sub(6)
                    } else {
                        (self.edit.selected + 6).min(count - 1)
                    };
                    return;
                }
                _ if k.key_char.as_deref() == Some("(")
                    && self.edit.result["items"][self.edit.selected]
                        .as_str()
                        .is_some_and(|word| {
                            self.edit.result["snippets"][word]
                                .as_str()
                                .is_some_and(|s| s.ends_with("($0)"))
                                && edit_span(&self.code, &self.edit.result)
                                    .is_some_and(|span| self.code[span].eq_ignore_ascii_case(word))
                        }) =>
                {
                    self.accept_result(self.edit.selected, cx);
                    return;
                }
                "tab" if self.edit.result["items"].is_array() && !m.shift && !m.control => {
                    self.accept_result(self.edit.selected, cx);
                    return;
                }
                "enter" if !m.shift && !m.control => {
                    self.accept_result(self.edit.selected, cx);
                    return;
                }
                _ => {
                    if self.edit.result["items"].is_array()
                        && k.key_char.is_some()
                        && !m.control
                        && !m.alt
                        && self.selection().is_empty()
                    {
                        prior = self.edit.result.take();
                    }
                    self.reset_results();
                }
            }
        }
        if key == "f2" {
            if count == 0 || !self.edit.result["issues"].is_array() {
                self.run_editor("diagnostics", cx)
            } else {
                self.edit.selected =
                    (self.edit.selected + if m.shift { count - 1 } else { 1 }) % count;
            }
            if !self.result_rows().is_empty() {
                self.accept_result(self.edit.selected, cx)
            }
            return;
        }
        if key == "f6" && m.shift {
            self.run_editor("rename", cx);
            return;
        }
        if key == "f7" && m.alt && !m.control {
            self.run_editor("references", cx);
            return;
        }
        let range = self.selection();
        if key == "backspace" && (m.control || m.alt) {
            let mut cut = if range.is_empty() {
                crate::shell::erase(&self.code, self.caret, m.control, m.shift, m.alt)
            } else {
                range
            };
            if cut.end > cut.start
                && self.code[..cut.end].ends_with('\r')
                && self.code[cut.end..].starts_with('\n')
            {
                cut.end -= 1;
            }
            if cut.start > 0
                && self.code[..cut.start].ends_with('\r')
                && self.code[cut.start..].starts_with('\n')
            {
                cut.start -= 1;
            }
            if !cut.is_empty() {
                self.change(cut, "");
            }
            return;
        }
        let crlf = self.code.contains("\r\n");
        if m.control && !m.alt {
            match key {
                "s" => self.run_editor("save", cx),
                "space" | " " => self.run_editor("complete", cx),
                "b" => self.run_editor("definition", cx),
                "a" => {
                    self.edit.anchor = Some(0);
                    self.caret = self.code.len();
                    self.reveal_caret()
                }
                "c" | "x" if !range.is_empty() => {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        self.code[range.clone()].into(),
                    ));
                    if key == "x" {
                        self.change(range, "");
                    }
                }
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        let text = text.replace("\r\n", "\n");
                        let single = !text.contains('\n');
                        if self.change(
                            range,
                            &if crlf {
                                text.replace('\n', "\r\n")
                            } else {
                                text
                            },
                        ) && single
                        {
                            self.queue_completion(&Value::Null, false, cx);
                        }
                    }
                }
                "z" | "y" => {
                    self.edit.typed = None;
                    let (src, dst) = if m.shift || key == "y" {
                        (&mut self.edit.redo, &mut self.edit.undo)
                    } else {
                        (&mut self.edit.undo, &mut self.edit.redo)
                    };
                    if let Some(edit) = src.pop() {
                        dst.push(edit.reverse(&mut self.code, &mut self.caret));
                        self.edit.anchor = None;
                        self.invalidate_diagnostics();
                        self.reset_results();
                        self.reveal_caret()
                    }
                }
                _ => {}
            }
            return;
        }
        if !m.alt
            && self.edit.preview.is_none()
            && (!self.file.is_empty() || self.edit.tree_file.is_some())
            && !self.file.eq_ignore_ascii_case("AGENTS.md")
        {
            let typed = match key {
                "enter" | "tab" | "backspace" => key,
                _ => k.key_char.as_deref().unwrap_or(""),
            };
            if let Some((span, text, anchor, caret)) =
                crate::typing::edit(&self.code, range.clone(), typed, m.shift)
            {
                if span.is_empty() && text.is_empty() {
                    self.reset_results();
                } else if !self.change(span, &text) {
                    return;
                }
                self.edit.anchor = (anchor != caret).then_some(anchor);
                self.caret = caret;
                if typed == "(" {
                    self.show_parameters(cx);
                }
                self.reveal_caret();
                return;
            }
        }
        let old = self.caret;
        let prev = if self.code[..old].ends_with("\r\n") {
            old - 2
        } else {
            self.code.floor_char_boundary(old.saturating_sub(1))
        };
        let next = if self.code[old..].starts_with("\r\n") {
            old + 2
        } else {
            self.code.ceil_char_boundary((old + 1).min(self.code.len()))
        };
        match key {
            "left" => {
                self.caret = if !m.shift && !range.is_empty() {
                    range.start
                } else {
                    prev
                }
            }
            "right" => {
                self.caret = if !m.shift && !range.is_empty() {
                    range.end
                } else {
                    next
                }
            }
            "home" | "end" | "up" | "down" => {
                let offsets = starts(&self.code);
                let n = offsets.partition_point(|&i| i <= old) - 1;
                let col = self.code[offsets[n]..old]
                    .replace('\t', "    ")
                    .chars()
                    .count();
                let target = match key {
                    "up" => n.saturating_sub(1),
                    "down" => (n + 1).min(offsets.len() - 1),
                    _ => n,
                };
                let row = line(&self.code, &offsets, target);
                self.caret = offsets[target]
                    + match key {
                        "home" => 0,
                        "end" => row.len(),
                        _ => at_column(row, col),
                    };
            }
            "backspace" | "delete" => {
                let cut = if !range.is_empty() {
                    range
                } else if key == "backspace" {
                    prev..old
                } else {
                    old..next
                };
                if !cut.is_empty() && self.change(cut, "") && key == "backspace" {
                    self.queue_completion(&prior, false, cx);
                }
                return;
            }
            "enter" => {
                self.change(range, if crlf { "\r\n" } else { "\n" });
                return;
            }
            "space" => {
                if self.change(range, " ") {
                    self.queue_completion(&prior, false, cx);
                }
                return;
            }
            "tab" => {
                self.change(range, "    ");
                return;
            }
            _ => {
                if let Some(text) = &k.key_char {
                    if !text.chars().any(char::is_control) && self.change(range, text) {
                        if text == "," || text == "(" {
                            self.show_parameters(cx);
                        }
                        self.queue_completion(&prior, false, cx);
                    }
                }
                return;
            }
        }
        self.edit.anchor = if m.shift {
            Some(self.edit.anchor.unwrap_or(old))
        } else {
            None
        };
        self.reveal_caret();
    }
}

// shortcut: line-local lexical colors, use Roslyn spans for multiline and semantic coloring.
fn colorize(body: &str, highlights: &mut Vec<(Range<usize>, HighlightStyle)>) {
    let overlay = highlights.first().map(|(range, _)| range.clone());
    let mut i = 0;
    while i < body.len() {
        let start = i;
        let rest = &body[i..];
        let first = rest.chars().next().unwrap();
        let color = if rest.starts_with("//") {
            i = body.len();
            0x8ba892
        } else if matches!(first, '"' | '\'') {
            i += 1;
            let mut escaped = false;
            for c in rest[1..].chars() {
                i += c.len_utf8();
                if !escaped && c == first {
                    break;
                }
                escaped = !escaped && c == '\\';
            }
            0xe6b790
        } else if first.is_alphanumeric() || first == '_' {
            i += rest
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            match &body[start..i] {
                "Awake"
                | "Start"
                | "Update"
                | "FixedUpdate"
                | "LateUpdate"
                | "OnEnable"
                | "OnDisable"
                | "OnDestroy"
                | "OnValidate"
                | "SerializeField"
                | "MonoBehaviour"
                | "ScriptableObject"
                | "FormerlySerializedAs" => 0xf0ca76,
                "void" | "class" | "enum" | "struct" | "interface" | "record" | "using"
                | "namespace" | "public" | "protected" | "internal" | "private" | "const"
                | "static" | "async" | "await" | "string" | "int" | "float" | "double" | "var"
                | "bool" | "new" | "function" | "override" | "virtual" | "sealed" | "abstract"
                | "readonly" | "this" | "null" | "true" | "false" | "ref" | "out" | "partial"
                | "base" | "is" | "as" | "in" => 0x91bafd,
                "return" | "if" | "else" | "for" | "foreach" | "while" | "break" | "continue"
                | "switch" | "case" | "default" | "try" | "catch" | "throw" | "yield" => 0xd5a2ef,
                _ if first.is_ascii_digit() => 0xafcf96,
                _ if body[i..].trim_start().starts_with('(') => 0xdcdcae,
                _ if first.is_uppercase() => 0x73d5c4,
                _ => continue,
            }
        } else {
            i += first.len_utf8();
            continue;
        };
        let mut paint = |range: Range<usize>| {
            if !range.is_empty() {
                highlights.push((
                    range,
                    HighlightStyle {
                        color: Some(rgb(color).into()),
                        ..Default::default()
                    },
                ));
            }
        };
        if let Some(sel) = &overlay {
            paint(start..i.min(sel.start));
            paint(start.max(sel.end)..i);
        } else {
            paint(start..i);
        }
    }
    if overlay.is_some() {
        highlights.sort_unstable_by_key(|(range, _)| range.start);
    }
}

pub fn editor(view: &Native, cx: &mut Context<Native>) -> impl IntoElement + use<> {
    let tabs = crate::codeview::tabs(view, cx);
    let source = view.document_kind().is_none() || view.edit.source;
    let mut bar = div()
        .id("editor-toolbar")
        .overflow_x_scroll()
        .flex()
        .items_center()
        .flex_shrink_0()
        .h(px(32.))
        .bg(rgb(0x1b2027))
        .text_size(px(12.));
    if let Some((id, name)) = &view.edit.tree_file {
        bar = bar.child(div().text_color(rgb(0xe5bd82)).child(format!(
            "#{id} · Çalışma kopyası · {name} {}",
            if view.code != view.original {
                "●"
            } else {
                ""
            }
        )));
    }
    let read_only = view.edit.preview.as_deref().or_else(|| {
        view.file
            .eq_ignore_ascii_case("AGENTS.md")
            .then_some("AGENTS.md · Salt okunur")
    });
    if let Some(label) = read_only {
        bar = bar
            .child(
                div()
                    .px_2()
                    .text_color(rgb(0xe5bd82))
                    .child(label.to_owned()),
            )
            .child(crate::codeview::controls(view, source, cx));
    }
    for (label, op) in [
        ("Kaydet", "save"),
        ("Roslyn", "diagnostics"),
        ("Düzelt", "fixes"),
        ("Yapı", "structure"),
        ("Parametre", "parameters"),
        ("Biçim", "format"),
        ("Tamamla", "complete"),
        ("Tanım", "definition"),
        ("Kullanımlar", "references"),
        ("Adlandır", "rename"),
    ] {
        if read_only.is_some() || op != "save" && !view.file.ends_with(".cs") {
            continue;
        }
        bar = bar.child(
            div()
                .id(op)
                .flex_none()
                .whitespace_nowrap()
                .px_2()
                .py_1()
                .cursor_pointer()
                .text_color(rgb(0xaddcd5))
                .hover(|s| s.bg(rgb(0x31404c)))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.run_editor(op, cx);
                    cx.notify()
                })),
        );
        if op == "save" {
            bar = bar.child(crate::codeview::controls(view, source, cx));
        }
    }
    if let Some(kind) = view.document_kind() {
        bar = bar.child(
            crate::button(
                "source-mode",
                if view.edit.source {
                    kind.label()
                } else {
                    "Kaynak"
                },
                false,
            )
            .on_click(cx.listener(|s, _, _, cx| {
                s.edit.source = !s.edit.source;
                s.edit.field = None;
                s.edit.anchor = None;
                if s.edit.source {
                    s.reveal_caret();
                }
                s.focus_editor(cx);
            })),
        );
        if view.foreign_document() {
            bar = bar.child(
                div()
                    .px_2()
                    .text_color(rgb(0xe5bd82))
                    .child(view.edit.owner.clone().unwrap()),
            );
        }
        if !view.edit.source {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(0x13171c))
                .overflow_hidden()
                .child(tabs)
                .child(bar)
                .child(reader::panel(view, kind, cx));
        }
    }
    let offsets = starts(&view.code);
    let mut marks = std::collections::BTreeMap::<usize, Value>::new();
    if let Some(issues) = view.diagnostics["issues"].as_array() {
        for issue in issues {
            let Some(n) = issue["line"].as_u64().and_then(|v| v.checked_sub(1)) else {
                continue;
            };
            let n = n as usize;
            if n < offsets.len() && (issue["severity"] == "Error" || !marks.contains_key(&n)) {
                marks.insert(n, issue.clone());
            }
        }
    }
    let active_line = offsets
        .partition_point(|v| *v <= view.caret)
        .saturating_sub(1);
    let hint = marks.get(&active_line).map(|item| {
        format!(
            "Alt+Enter   ·   {}   {}",
            item["id"].as_str().unwrap_or(""),
            item["message"].as_str().unwrap_or("")
        )
    });

    let completion = view.edit.result["items"]
        .as_array()
        .filter(|items| !items.is_empty() && view.editor_focus);
    let popup = completion.map(|items| {
        let handle = view.edit.scroll.0.borrow().base_handle.clone();
        let bounds = handle.bounds().size;
        let width = f32::from(bounds.width).max(130.);
        let height = f32::from(bounds.height).max(70.);
        let font = view.codeview.font();
        let line_h = (font * 1.5).ceil();
        let col = view.code[offsets[active_line]..view.caret]
            .replace('\t', "    ")
            .chars()
            .count();
        let y = active_line as f32 * line_h + f32::from(handle.offset().y);
        let x = view.codeview.gutter() + col as f32 * font * 0.55 + f32::from(handle.offset().x);
        let below = height - y - line_h;
        let above = y > below && below < 170.;
        let visible = (((if above { y } else { below }) - 24.) / 23.)
            .floor()
            .clamp(1., 7.) as usize;
        let n = items.len().min(visible);
        let bar_h = n as f32 * 23. + 24.;
        let bar_w = (width - 4.).min(468.);
        let selected = view.edit.selected.min(items.len() - 1);
        let start = selected.saturating_sub(n / 2).min(items.len() - n);
        let mut list = div()
            .id("completions")
            .absolute()
            .occlude()
            .overflow_hidden()
            .left(px(x.clamp(0., width - bar_w)))
            .top(px(
                (if above { y - bar_h } else { y + line_h }).clamp(0., (height - bar_h).max(0.))
            ))
            .w(px(bar_w))
            .h(px(bar_h))
            .bg(rgb(0x202830))
            .border_1()
            .border_color(rgb(0x43535a))
            .text_size(px(12.))
            .on_scroll(cx.listener(|s, ev: &gpui::ScrollEvent, _, cx| {
                cx.stop_propagation();
                let delta = f32::from(ev.delta.pixel_delta(px(23.)).y);
                let last = s.result_rows().len().saturating_sub(1);
                if delta > 0. {
                    s.edit.selected = s.edit.selected.saturating_sub(1);
                } else if delta < 0. {
                    s.edit.selected = (s.edit.selected + 1).min(last);
                }
                cx.notify();
            }))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation());
        for (i, item) in items.iter().enumerate().skip(start).take(n) {
            let label = item.as_str().unwrap_or("").to_owned();
            let detail = view.edit.result["details"][i]
                .as_str()
                .unwrap_or("")
                .to_owned();
            list = list.child(
                div()
                    .id(("suggestion", i))
                    .flex()
                    .h(px(23.))
                    .items_center()
                    .gap_2()
                    .px_2()
                    .bg(rgb(if i == selected { 0x30544e } else { 0x202830 }))
                    .hover(|d| d.bg(rgb(0x35464c)))
                    .cursor_pointer()
                    .child(div().flex_none().text_color(rgb(0xa4ebd4)).child(label))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(0xabbcc8))
                            .child(detail),
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        cx.stop_propagation();
                        s.accept_result(i, cx);
                        cx.notify();
                    })),
            );
        }
        list.child(
            div()
                .h(px(22.))
                .px_2()
                .truncate()
                .text_color(rgb(0x9aaeb7))
                .child(format!(
                    "{} / {}   ↑ ↓   Enter veya Tab   ·   Esc",
                    selected + 1,
                    items.len()
                )),
        )
    });
    let widest = (0..offsets.len()).max_by_key(|&i| {
        line(&view.code, &offsets, i)
            .chars()
            .map(|c| if c == '\t' { 4 } else { 1 })
            .sum::<usize>()
    });
    let code = uniform_list(
        "source-lines",
        offsets.len(),
        cx.processor(move |this, range: Range<usize>, _, cx| {
            range
                .map(|i| {
                    let text = line(&this.code, &offsets, i);
                    let mark = marks.get(&i);
                    let begin = offsets[i];
                    let end = begin + text.len();
                    let active = this.caret >= begin && this.caret <= end;
                    let mut body = text.replace('\t', "    ");
                    let mut highlights = Vec::new();
                    if let Some(sel) = selected_on_row(this.selection(), begin, end) {
                        let from = text[..sel.start].replace('\t', "    ").len();
                        let to = text[..sel.end].replace('\t', "    ").len();
                        highlights.push((
                            from..to,
                            HighlightStyle {
                                background_color: Some(rgb(0x31507b).into()),
                                ..Default::default()
                            },
                        ));
                    } else if active && this.editor_focus {
                        let cursor = text[..this.caret - begin].replace('\t', "    ").len();
                        if cursor == body.len() {
                            body.push(' ');
                        }
                        highlights.push((
                            cursor..body.ceil_char_boundary(cursor + 1),
                            HighlightStyle {
                                background_color: Some(rgb(0x98e0c8).into()),
                                color: Some(rgb(0x12161b).into()),
                                ..Default::default()
                            },
                        ));
                    }
                    colorize(&body, &mut highlights);
                    if body.is_empty() {
                        body.push(' ');
                    }
                    let styled = StyledText::new(body).with_highlights(highlights);
                    let layout = styled.layout().clone();
                    let hit = move |s: &Native, x: gpui::Pixels| {
                        let row = s.code.get(begin..end)?;
                        let x = x - layout.bounds().origin.x;
                        let idx = layout
                            .line_layouts()
                            .first()
                            .map_or(0, |l| l.unwrapped_layout.closest_index_for_x(x));
                        Some(begin + source_byte(row, idx))
                    };
                    let drag_hit = hit.clone();
                    let font = this.codeview.font();
                    let row_height = (font * 1.5).ceil();
                    div()
                        .id(("code-row", i))
                        .flex()
                        .whitespace_nowrap()
                        .h(px(row_height))
                        .line_height(px(row_height))
                        .font_family("Consolas")
                        .text_size(px(font))
                        .cursor_text()
                        .text_color(rgb(if text.trim_start().starts_with("//") {
                            0x8ba892
                        } else {
                            0xd2dce5
                        }))
                        .bg(rgb(if active { 0x202930 } else { 0x13171c }))
                        .child(
                            div()
                                .w(px(this.codeview.gutter()))
                                .flex_shrink_0()
                                .text_color(rgb(match mark {
                                    Some(item) if item["severity"] == "Error" => 0xff8984,
                                    Some(_) => 0xffc66b,
                                    None => 0x8495a7,
                                }))
                                .when(this.codeview.line_numbers, |d| {
                                    d.child(if mark.is_some() {
                                        format!("!{:>4}", i + 1)
                                    } else {
                                        format!("{:>5}", i + 1)
                                    })
                                })
                                .when(!this.codeview.line_numbers && mark.is_some(), |d| {
                                    d.child("!")
                                })
                                .when(mark.is_some(), |d| {
                                    d.cursor_pointer().on_mouse_down(
                                        gpui::MouseButton::Left,
                                        cx.listener(move |s, _, _, cx| {
                                            cx.stop_propagation();
                                            s.caret = begin;
                                            s.edit.anchor = None;
                                            s.run_editor("fixes", cx);
                                            cx.notify();
                                        }),
                                    )
                                }),
                        )
                        .child(styled)
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |s, ev: &gpui::MouseDownEvent, w, cx| {
                                cx.stop_propagation();
                                if let Some(pos) = hit(s, ev.position.x) {
                                    if !s.detached.contains_key(&crate::tools_dock::IDE) {
                                        w.focus(&s.focus, cx);
                                    }
                                    s.edit.anchor = ev
                                        .modifiers
                                        .shift
                                        .then_some(s.edit.anchor.unwrap_or(s.caret));
                                    s.caret = pos;
                                    s.edit.scopes.clear();
                                    s.focus_editor(cx);
                                    s.reset_results();
                                    s.edit.selecting = !ev.modifiers.control;
                                    if ev.modifiers.control {
                                        s.run_editor("definition", cx)
                                    }
                                    cx.notify();
                                }
                            }),
                        )
                        .on_mouse_move(cx.listener(move |s, ev: &gpui::MouseMoveEvent, _, cx| {
                            if s.edit.selecting
                                && ev.pressed_button == Some(gpui::MouseButton::Left)
                                && let Some(pos) = drag_hit(s, ev.position.x)
                                && pos != s.caret
                            {
                                s.edit.anchor.get_or_insert(s.caret);
                                s.caret = pos;
                                cx.notify();
                            }
                        }))
                })
                .collect::<Vec<_>>()
        }),
    )
    .track_scroll(&view.edit.scroll)
    .with_width_from_item(widest)
    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
    .flex_1()
    .min_h(px(0.));
    let mut result = div()
        .size_full()
        .flex()
        .flex_col()
        .bg(rgb(0x13171c))
        .overflow_hidden()
        .child(tabs)
        .child(bar)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .cursor_text()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|s, ev: &gpui::MouseDownEvent, w, cx| {
                        if !s.detached.contains_key(&crate::tools_dock::IDE) {
                            w.focus(&s.focus, cx);
                        }
                        s.focus_editor(cx);
                        s.reset_results();
                        s.edit.anchor = ev
                            .modifiers
                            .shift
                            .then_some(s.edit.anchor.unwrap_or(s.caret));
                        s.edit.scopes.clear();
                        let handle = s.edit.scroll.0.borrow().base_handle.clone();
                        let y = ev.position.y - handle.bounds().origin.y - handle.offset().y;
                        let row = (y / px((s.codeview.font() * 1.5).ceil())).floor() as usize;
                        let offsets = starts(&s.code);
                        s.caret = offsets.get(row).map_or(s.code.len(), |start| {
                            start + line(&s.code, &offsets, row).len()
                        });
                        s.edit.selecting = true;
                        s.reveal_caret();
                    }),
                )
                .on_mouse_up(
                    gpui::MouseButton::Left,
                    cx.listener(|s, _, _, _| s.edit.selecting = false),
                )
                .on_mouse_up_out(
                    gpui::MouseButton::Left,
                    cx.listener(|s, _, _, _| s.edit.selecting = false),
                )
                .relative()
                .child(code)
                .children(popup),
        );
    if let Some(sig) = &view.edit.signature {
        result = result.child(
            div()
                .h(px(24.))
                .flex_none()
                .px_2()
                .truncate()
                .text_color(rgb(0x9cdccf))
                .child(sig.clone()),
        );
    } else if let Some(hint) = hint
        && view.edit.rename.is_none()
        && view.result_rows().is_empty()
    {
        result = result.child(
            div()
                .id("line-fixes")
                .h(px(24.))
                .flex_none()
                .px_2()
                .truncate()
                .cursor_pointer()
                .bg(rgb(0x25272a))
                .text_color(rgb(0xf4c57b))
                .child(hint)
                .on_click(cx.listener(|s, _, _, cx| {
                    s.run_editor("fixes", cx);
                    cx.notify();
                })),
        );
    }
    if let Some(name) = &view.edit.rename {
        result = result.child(
            div()
                .px_2()
                .py_1()
                .text_color(rgb(0x91dfbf))
                .child(format!("Yeni ad: {name}▏  ·  Enter önizle   Esc vazgeç")),
        );
    }
    if !view.edit.result["items"].is_array() && !view.result_rows().is_empty() {
        let preview = view.edit.result["buffer"].is_string();
        if preview {
            result = result.child(div().px_2().text_color(rgb(0xfbc184)).child(format!(
                "{} → {} · Enter uygula · Esc iptal",
                view.edit.result["oldName"], view.edit.result["newName"]
            )));
        }
        for (i, row) in view
            .result_rows()
            .iter()
            .enumerate()
            .skip(view.edit.selected.saturating_sub(2))
            .take(4)
        {
            let label = if let Some(item) = row.as_str() {
                item.to_owned()
            } else {
                format!(
                    "{}  {}:{}  {}",
                    row["id"]
                        .as_str()
                        .or_else(|| row["file"].as_str().filter(|f| *f != view.file))
                        .unwrap_or(""),
                    row["line"],
                    row["column"],
                    row["message"]
                        .as_str()
                        .or_else(|| row["text"].as_str())
                        .unwrap_or("")
                )
            };
            result = result.child(
                div()
                    .id(("code-result", i))
                    .h(px(22.))
                    .flex_shrink_0()
                    .px_2()
                    .overflow_hidden()
                    .text_size(px(12.))
                    .bg(rgb(if view.edit.selected == i {
                        0x294343
                    } else {
                        0x1b2027
                    }))
                    .text_color(rgb(if row["replacement"].is_string() {
                        0x91dfbf
                    } else {
                        0xd6e6e2
                    }))
                    .cursor_pointer()
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !preview {
                            this.accept_result(i, cx)
                        }
                        cx.notify()
                    })),
            );
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn caret_inside_text_is_not_an_empty_highlight() {
        assert_eq!(selected_on_row(7..7, 4, 10), None);
        assert_eq!(selected_on_row(0..2, 4, 10), None);
        assert_eq!(selected_on_row(0..7, 4, 10), Some(0..3));
        assert_eq!(selected_on_row(7..19, 4, 10), Some(3..6));
    }
    #[test]
    fn rider_line_actions_keep_unicode_and_endings() {
        let apply = |src: &str, selected, key: &str| {
            let (range, text, after) = line_edit(src, selected, key).unwrap();
            let mut copy = src.to_owned();
            copy.replace_range(range, &text);
            assert!(copy.get(after.clone()).is_some());
            (copy, after)
        };
        let code = "ş\r\n\t🎯\r\nc";
        assert_eq!(apply(code, 2..2, "d"), ("ş\r\nş\r\n\t🎯\r\nc".into(), 6..6));
        assert_eq!(apply(code, 5..9, "d"), ("ş\r\n\t🎯🎯\r\nc".into(), 9..13));
        let (changed, selection) = apply(code, 0..11, "/");
        assert_eq!(changed, "//ş\r\n\t//🎯\r\nc");
        assert_eq!(apply(&changed, selection, "/"), (code.into(), 0..11));
        let (moved, selection) = apply(code, 4..11, "up");
        assert_eq!(moved, "\t🎯\r\nş\r\nc");
        assert_eq!(apply(&moved, selection, "down"), (code.into(), 4..11));
        assert_eq!(apply(code, 0..11, "down"), ("c\r\nş\r\n\t🎯".into(), 3..12));
        assert!(line_edit(code, 0..0, "up").is_none());
        assert!(line_edit(code, 12..12, "down").is_none());
    }
    #[test]
    fn selection_uses_roslyn_units_and_plain_text_fallback() {
        let code = "🎯 Go()";
        let spans = json!([{"start":3, "end":5}, {"start":3, "end":7}]);
        assert_eq!(larger_scope(code, 6..6, &spans), Some(5..7));
        assert_eq!(larger_scope(code, 5..7, &spans), Some(5..9));
        assert_eq!(larger_scope(code, 6..6, &Value::Null), Some(5..7));
    }
    #[test]
    fn unity_tokens_do_not_overlap_cursor_or_comments() {
        let body = "void Update() { var ş = \"//\"; } // Start";
        let mut runs = vec![(6..7, HighlightStyle::default())];
        colorize(body, &mut runs);
        assert!(runs.windows(2).all(|w| w[0].0.end <= w[1].0.start));
        let tokens = runs
            .iter()
            .map(|(r, _)| &body[r.clone()])
            .collect::<Vec<_>>();
        assert_eq!(
            tokens,
            ["void", "U", "p", "date", "var", "\"//\"", "// Start"]
        );
    }
    #[test]
    fn expanded_tab_hit_testing_uses_utf8_bytes() {
        let text = "ş\t🎯a";
        assert_eq!(source_byte(text, 2), 2);
        assert_eq!(source_byte(text, 4), 3);
        assert_eq!(source_byte(text, 6), 3);
        assert_eq!(source_byte(text, 10), 7);
        assert_eq!(source_byte(text, 80), text.len());
    }
    #[test]
    fn offsets_match_roslyn() {
        assert_eq!(to_byte("ış🎯x", 4), "ış🎯".len());
        assert_eq!(at_column("\tış🎯x", 7), "\tış🎯".len());
        let src = "a\r\nb\n";
        assert_eq!(line(src, &starts(src), 0), "a");
        assert_eq!(line(src, &starts(src), 2), "");
    }
}

fn completion_trigger(left: &str) -> bool {
    if crate::completions::type_context(
        left.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_'),
    ) {
        return true;
    }
    if let Some(receiver) = left.strip_suffix('.') {
        return receiver
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_ascii_digit() && c != '.');
    }
    let mut chars = left.chars().rev();
    let Some(last) = chars.next() else {
        return false;
    };
    if !last.is_alphanumeric() && last != '_' {
        return false;
    }
    match chars.next() {
        Some('.') => true,
        Some(c) if c.is_alphanumeric() || c == '_' => !last.is_ascii_digit() || !c.is_ascii_digit(),
        _ => false,
    }
}
fn completion_text(code: &str, start: usize, template: &str) -> (String, usize) {
    let prefix = code[..start].rsplit('\n').next().unwrap_or("");
    let indent = &prefix[..prefix.len() - prefix.trim_start_matches([' ', '\t']).len()];
    let newline = if code.contains("\r\n") { "\r\n" } else { "\n" };
    let template = if indent.starts_with('\t') {
        template.replace("\n    ", "\n\t")
    } else {
        template.to_owned()
    };
    let mut text = template.replace('\n', &format!("{newline}{indent}"));
    let offset = text.find("$0").unwrap_or(text.len());
    if offset < text.len() {
        text.replace_range(offset..offset + 2, "");
    }
    (text, start + offset)
}
#[test]
fn unity_completion_context() {
    for value in [
        "new ",
        "new v",
        "new vector3",
        "GetComponent<",
        "GetComponent<r",
        "get.",
        "GetC",
        "gameObject.",
        "transform.p",
        "öğ",
    ] {
        assert!(completion_trigger(value));
    }
    for value in ["", "x", "3.", "12", "foo;"] {
        assert!(!completion_trigger(value));
    }
    assert_eq!(
        completion_text("\tAw", 1, "Awake()\n{\n    $0\n}").0,
        "Awake()\n\t{\n\t\t\n\t}"
    );
    let code = "İ\r\n    Aw";
    let (text, pos) = completion_text(code, 8, "void Awake()\n{\n    $0\n}");
    assert_eq!(text, "void Awake()\r\n    {\r\n        \r\n    }");
    assert_eq!(&text[pos - 8..], "\r\n    }");
}
