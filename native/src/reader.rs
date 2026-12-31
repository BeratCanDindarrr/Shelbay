use super::*;
use crate::backend::{UnityFields, unity_editable};
use gpui::{FontWeight, Keystroke};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Markdown,
    Unity,
}
impl Kind {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Markdown => "Okuma",
            Self::Unity => "Alanlar",
        }
    }
}
pub(crate) fn document(file: &str) -> Option<Kind> {
    match std::path::Path::new(file)
        .extension()?
        .to_str()?
        .to_ascii_lowercase()
        .as_str()
    {
        "md" | "markdown" => Some(Kind::Markdown),
        "asset" | "so" => Some(Kind::Unity),
        _ => None,
    }
}

impl Native {
    pub(super) fn document_kind(&self) -> Option<Kind> {
        document(self.edit.tree_file.as_ref().map_or(&self.file, |(_, n)| n))
    }
    pub(super) fn reader_key(&mut self, k: &Keystroke, cx: &mut Context<Self>) -> bool {
        if self.edit.source || self.document_kind().is_none() {
            return false;
        }
        let m = k.modifiers;
        let key = k.key.as_str();
        if m.alt && m.shift && !m.control && matches!(key, "up" | "down") {
            self.edit.source = true;
            self.edit.field = None;
            return false;
        }
        if m.alt && !m.control && matches!(key, "left" | "right" | "up" | "down")
            || key == "f11"
            || m.control
                && !m.alt
                && matches!(
                    key,
                    "s" | "z" | "y" | "f4" | "+" | "=" | "-" | "0" | "add" | "subtract"
                )
        {
            if matches!(key, "z" | "y") {
                self.edit.field = None;
            }
            return false;
        }
        let Some(start) = self.edit.field else {
            return key != "escape";
        };
        let Some(tail) = self.code.get(start..) else {
            self.edit.field = None;
            return true;
        };
        let end = start + tail.split(['\r', '\n']).next().unwrap().len();
        let selection = self.selection();
        if selection.start < start || selection.end > end {
            self.edit.field = None;
            return true;
        }
        if m.control && key == "a" {
            self.edit.anchor = Some(start);
            self.caret = end;
            return true;
        }
        if m.control && key == "c" {
            cx.write_to_clipboard(ClipboardItem::new_string(self.code[selection].to_owned()));
            return true;
        }
        let mut span = selection;
        let prev = self
            .code
            .floor_char_boundary(self.caret.saturating_sub(1))
            .max(start);
        let next = self.code.ceil_char_boundary((self.caret + 1).min(end));
        let text = match key {
            "escape" | "enter" => {
                self.edit.field = None;
                self.edit.anchor = None;
                return true;
            }
            "left" | "right" | "home" | "end" => {
                self.caret = match key {
                    "left" => prev,
                    "right" => next,
                    "home" => start,
                    _ => end,
                };
                self.edit.anchor = None;
                return true;
            }
            "backspace" => {
                if span.is_empty() {
                    span.start = prev;
                }
                String::new()
            }
            "delete" => {
                if span.is_empty() {
                    span.end = next;
                }
                String::new()
            }
            "v" if m.control => {
                let Some(s) = cx.read_from_clipboard().and_then(|c| c.text()) else {
                    return true;
                };
                s
            }
            _ if m.control => return true,
            "space" => " ".into(),
            _ => {
                let Some(s) = k.key_char.clone().filter(|s| !s.is_empty()) else {
                    return true;
                };
                s
            }
        };
        if !text.chars().any(char::is_control) {
            self.change(span, &text);
        }
        true
    }
    fn select_field(&mut self, offset: usize, value_len: usize, cx: &mut Context<Self>) {
        if self.code.get(offset..offset + value_len).is_none() {
            return;
        }
        self.edit.field = Some(offset);
        self.edit.anchor = Some(offset);
        self.caret = offset + value_len;
        self.focus_editor(cx);
    }
    fn toggle_task(&mut self, index: usize, cx: &mut Context<Self>) {
        let value = match self.code.as_bytes().get(index) {
            Some(b' ') => "x",
            Some(b'x' | b'X') => " ",
            _ => return,
        };
        self.change(index..index + 1, value);
        self.focus_editor(cx);
    }
}

fn field_path(groups: &UnityFields, key: &str) -> String {
    let mut path = groups
        .parents()
        .map(|(name, index)| {
            let label = field_label(name);
            if index == 0 {
                label
            } else {
                format!("{label} [{}]", index - 1)
            }
        })
        .collect::<Vec<_>>();
    if !key.is_empty() {
        path.push(field_label(key));
    }
    path.join(" › ")
}

fn field_label(key: &str) -> String {
    let mut label = String::new();
    let mut lower = false;
    for c in key.chars() {
        if c == '_' || lower && c.is_uppercase() {
            label.push(' ');
        }
        if c != '_' {
            if label.is_empty() || label.ends_with(' ') {
                label.extend(c.to_uppercase());
            } else {
                label.push(c);
            }
        }
        lower = c.is_lowercase() || c.is_numeric();
    }
    if label.trim().is_empty() {
        key.to_owned()
    } else {
        label
    }
}

fn task(line: &str) -> Option<(usize, bool)> {
    let s = line.trim_start();
    let offset = line.len() - s.len();
    let marker = s.strip_prefix("- ").or_else(|| s.strip_prefix("* "))?;
    if marker.starts_with("[ ] ") {
        Some((offset + 3, false))
    } else if marker.starts_with("[x] ") || marker.starts_with("[X] ") {
        Some((offset + 3, true))
    } else {
        None
    }
}

pub(super) fn panel(v: &Native, kind: Kind, cx: &mut Context<Native>) -> impl IntoElement + use<> {
    let font = v.codeview.font();
    let mut body = div()
        .max_w(px(font * 43.))
        .w_full()
        .px_4()
        .py_3()
        .text_size(px(font))
        .line_height(px(font * 1.55))
        .text_color(rgb(0xd3dce4));
    let mut at = 0;
    let mut fence = None;
    let mut fields = 0;
    let mut originals = v.original.lines();
    let mut groups = UnityFields::default();
    for (i, raw) in v.code.split_inclusive('\n').enumerate().take(2001) {
        if i == 2000 {
            body = body.child("Belgenin devamı için Kaynak görünümüne geç.");
            break;
        }
        let start = at;
        at += raw.len();
        let line = raw.trim_end_matches(['\n', '\r']);
        if kind == Kind::Unity {
            let original = originals.next().unwrap_or_default();
            if let Some(name) = line.strip_prefix("  m_Name: ") {
                body = body.child(
                    div()
                        .py_2()
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(0x9de1c4))
                        .child(format!("Inspector  ·  {name}")),
                );
            }
            let Some((key, old)) = groups.next(original) else {
                continue;
            };
            let Some(value) = line.strip_prefix(&original[..original.len() - old.len()]) else {
                continue;
            };
            fields += 1;
            let offset = start + line.len() - value.len();
            let value_len = value.len();
            let active =
                v.edit.field == Some(offset) && (offset..=offset + value_len).contains(&v.caret);
            let editable = unity_editable(old, old);
            let mut shown = value.to_owned();
            if active && v.selection().is_empty() {
                shown.insert(v.caret - offset, '│');
            }
            let mut row = div()
                .id(("field", start))
                .flex()
                .items_center()
                .gap_2()
                .py(px(2.))
                .child(
                    div()
                        .w(gpui::relative(0.43))
                        .flex_none()
                        .text_color(rgb(if active { 0x91ebc3 } else { 0xc3d3df }))
                        .child(field_path(&groups, key)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(if active {
                            0x8fe1bf
                        } else if value != old && !unity_editable(old, value) {
                            0xf68b83
                        } else if value != old {
                            0xe4bd77
                        } else {
                            0x344049
                        }))
                        .bg(rgb(if active { 0x28534e } else { 0x212a33 }))
                        .child(if editable {
                            shown
                        } else {
                            format!("Salt okunur · {shown}")
                        }),
                );
            if editable {
                row = row.cursor_text().on_click(cx.listener(move |s, _, _, cx| {
                    s.select_field(offset, value_len, cx);
                }));
            }
            body = body.child(row);
            continue;
        }
        let line = line.trim_start_matches('\u{feff}');
        let trimmed = line.trim_start();
        if let Some(marker) = ["```", "~~~"].into_iter().find(|m| trimmed.starts_with(m)) {
            if fence == Some(marker) {
                fence = None;
                continue;
            }
            if fence.is_none() {
                fence = Some(marker);
                continue;
            }
        }
        if fence.is_some() || line.starts_with("    ") {
            body = body.child(
                div()
                    .bg(rgb(0x1d2830))
                    .px_2()
                    .text_color(rgb(0xb5dcce))
                    .child(line.to_owned()),
            );
        } else if line.trim().is_empty() {
            body = body.child(div().h(px(font * 0.62)));
        } else if let Some((hash, title)) = line.split_once(' ')
            && (1..=6).contains(&hash.len())
            && hash.bytes().all(|b| b == b'#')
        {
            let size = font
                * match hash.len() {
                    1 => 1.65,
                    2 => 1.3,
                    _ => 1.1,
                };
            body = body.child(
                div()
                    .pt_2()
                    .pb_1()
                    .text_size(px(size))
                    .line_height(px(size * 1.4))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(0x9de1c4))
                    .child(title.to_owned()),
            );
        } else if let Some((pos, done)) = task(line) {
            let index = start + pos;
            body = body.child(
                div()
                    .flex()
                    .gap_2()
                    .py_1()
                    .child(
                        crate::button(("task", index), if done { "✓" } else { "☐" }, done)
                            .flex_none()
                            .on_click(cx.listener(move |s, e: &gpui::ClickEvent, _, cx| {
                                if e.click_count() == 1 {
                                    s.toggle_task(index, cx);
                                }
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(rgb(if done { 0x99aba8 } else { 0xe1e7ec }))
                            .child(inline(&line[pos + 3..])),
                    ),
            );
        } else {
            body = body.child(div().child(inline(line)));
        }
    }
    if kind == Kind::Unity {
        body = body.child(div().py_2().text_color(rgb(0xaab9c7)).child(format!(
            "{fields} alan · Referanslar salt okunur · Tüm YAML için Kaynak"
        )));
    }
    div()
        .id("document-body")
        .overflow_y_scroll()
        .flex_1()
        .min_h_0()
        .child(body)
}

fn inline(line: &str) -> StyledText {
    let mut text = String::new();
    let mut spans = vec![];
    let mut rest = line;
    while let Some(i) = rest.find(['*', '`']) {
        text.push_str(&rest[..i]);
        rest = &rest[i..];
        let token = if rest.starts_with("**") {
            "**"
        } else if rest.starts_with('`') {
            "`"
        } else {
            text.push('*');
            rest = &rest[1..];
            continue;
        };
        let Some((part, tail)) = rest[token.len()..].split_once(token) else {
            break;
        };
        let start = text.len();
        text.push_str(part);
        if !part.is_empty() {
            spans.push((
                start..text.len(),
                HighlightStyle {
                    font_weight: (token == "**").then_some(FontWeight::BOLD),
                    color: Some(rgb(if token == "**" { 0xe8cf9b } else { 0x90cce6 }).into()),
                    ..Default::default()
                },
            ));
        }
        rest = tail;
    }
    text.push_str(rest);
    StyledText::new(text).with_highlights(spans)
}

#[test]
fn tasks_and_unity_fields() {
    assert_eq!(
        field_label("horizontalSensitivityMultiplier"),
        "Horizontal Sensitivity Multiplier"
    );
    assert_eq!(field_label("player_HP"), "Player HP");
    assert_eq!(task("- [ ] Özet"), Some((3, false)));
    assert_eq!(task("  * [X] tamam"), Some((5, true)));
    assert_eq!(task("a [x] b"), None);
    let mut groups = UnityFields::default();
    assert_eq!(groups.next("  speed: 3"), Some(("speed", "3")));
    for row in [
        "  m_Script: 1",
        "    nested: 1",
        "  - array: 1",
        "%YAML 1.1",
    ] {
        assert!(groups.next(row).is_none());
    }
    groups.next("  layers:");
    groups.next("  - name: A");
    assert_eq!(groups.next("    speed: 3"), Some(("speed", "3")));
    assert_eq!(field_path(&groups, "speed"), "Layers [0] › Speed");
    groups.next("  - name: B");
    assert_eq!(field_path(&groups, "name"), "Layers [1] › Name");
}
#[cfg(test)]
impl Native {
    pub(crate) fn reader_probe(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        use crate::parallel::key;
        self.open_file("TODO.md", cx);
        assert!(!self.edit.source);
        self.code = "- [ ] **Özet**".into();
        self.toggle_task(3, cx);
        assert_eq!(self.code, "- [x] **Özet**");
        self.edit_key(&key("z", true, false), w, cx);
        assert_eq!(self.code, "- [ ] **Özet**");
        self.code = self.original.clone();
        self.open_file("test.asset", cx);
        let pos = self.code.find("speed: 3").unwrap() + 7;
        self.select_field(pos, 1, cx);
        self.edit_key(&key("4", false, false), w, cx);
        self.edit_key(&key("s", true, false), w, cx);
        assert_eq!(self.original, self.code);
        assert!(
            std::fs::read_to_string("test.asset")
                .unwrap()
                .contains("speed: 4")
        );
        self.edit_key(&key("z", true, false), w, cx);
        self.run_editor("save", cx);
        assert!(self.original.contains("speed: 3"));
        self.close_code_tab("test.asset", cx);
    }
}
