use crate::{Native, button};
use gpui::{AnyElement, Context, div, prelude::*, px, rgb};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    #[default]
    Top,
    Bottom,
    Left,
    Right,
}

impl Side {
    pub fn dock(self, dock: &mut crate::panels::Dock, target: u64) {
        dock.split(
            crate::tools_dock::IDE,
            target,
            matches!(self, Self::Top | Self::Bottom),
            matches!(self, Self::Top | Self::Left),
        );
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct View {
    pub side: Side,
    pub maximized: bool,
    pub font_size: u8,
    pub line_numbers: bool,
}

impl Default for View {
    fn default() -> Self {
        Self {
            side: Side::Top,
            maximized: false,
            font_size: 14,
            line_numbers: true,
        }
    }
}

impl View {
    pub fn font(&self) -> f32 {
        self.font_size.clamp(10, 32) as f32
    }
    pub fn gutter(&self) -> f32 {
        if self.line_numbers {
            self.font() * 4.
        } else {
            8.
        }
    }
    fn zoom(&mut self, delta: i8) {
        self.font_size = if delta == 0 {
            Self::default().font_size
        } else {
            (self.font() as u8)
                .saturating_add_signed(delta)
                .clamp(10, 32)
        };
    }
}

impl Native {
    pub fn hide_editor(&mut self, cx: &mut Context<Self>) {
        self.editor_open = false;
        self.codeview.maximized = false;
        self.focus_terminal(cx);
    }
    pub fn place_editor(&mut self, side: Side, cx: &mut Context<Self>) {
        let ide = crate::tools_dock::IDE;
        let target = self
            .sessions
            .get(self.active)
            .map(|s| s.id)
            .filter(|id| !self.detached.contains_key(id))
            .or_else(|| {
                self.dock
                    .groups()
                    .into_iter()
                    .flatten()
                    .find(|id| *id != ide && !self.detached.contains_key(id))
            });
        let Some(target) = target else { return };
        self.codeview.side = side;
        side.dock(&mut self.dock, target);
        self.select_tool(ide, cx);
    }
    pub fn maximize_editor(&mut self, cx: &mut Context<Self>) {
        self.codeview.maximized = !self.codeview.maximized;
        self.focus_editor(cx);
    }
    pub fn zoom_editor(&mut self, delta: i8, cx: &mut Context<Self>) {
        self.codeview.zoom(delta);
        self.reveal_caret();
        self.focus_editor(cx);
    }
    pub fn close_code_tab(&mut self, file: &str, cx: &mut Context<Self>) {
        if self.file == file {
            if self.code != self.original {
                self.status = "Sekmeyi kapatmadan önce Ctrl+S ile kaydet".into();
                self.focus_editor(cx);
                return;
            }
            if let Some(next) = self
                .recent
                .iter()
                .find(|path| path.as_str() != file)
                .cloned()
            {
                self.open_file(&next, cx);
                if self.file != next {
                    return;
                }
            } else {
                self.file.clear();
                self.code.clear();
                self.original.clear();
                self.caret = 0;
                self.edit = Default::default();
                self.diagnostics = serde_json::Value::Null;
                self.hide_editor(cx);
            }
        }
        self.recent.retain(|path| path != file);
        cx.notify();
    }
}

pub fn tabs(view: &Native, cx: &mut Context<Native>) -> AnyElement {
    let mut tabs = div()
        .id("editor-tabs")
        .flex()
        .flex_1()
        .min_w_0()
        .overflow_x_scroll();
    for (i, path) in view.recent.iter().enumerate() {
        let file = path.clone();
        let closed = path.clone();
        let active = path == &view.file;
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let mark = if active && view.original != view.code {
            "● "
        } else {
            ""
        };
        tabs = tabs.child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .bg(rgb(if active { 0x273b37 } else { 0x13171c }))
                .text_color(rgb(if active { 0x9ce0c6 } else { 0xaabbcd }))
                .child(
                    div()
                        .id(("editor-tab", i))
                        .cursor_pointer()
                        .whitespace_nowrap()
                        .px_2()
                        .py_1()
                        .child(format!("{mark}{name}"))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if s.file == file {
                                s.focus_editor(cx)
                            } else {
                                s.open_file(&file, cx)
                            }
                        })),
                )
                .child(
                    div()
                        .id(("editor-close", i))
                        .cursor_pointer()
                        .px_1()
                        .py_1()
                        .hover(|d| d.bg(rgb(0x474f56)))
                        .child("×")
                        .on_click(cx.listener(move |s, _, _, cx| s.close_code_tab(&closed, cx))),
                ),
        );
    }
    div()
        .flex()
        .items_center()
        .flex_none()
        .h(px(29.))
        .text_size(px(12.))
        .bg(rgb(0x101417))
        .child(
            button("editor-plus", "+ Dosya", false)
                .flex_none()
                .on_click(cx.listener(|s, _, _, cx| s.find(cx))),
        )
        .child(tabs)
        .child(
            button(
                "editor-full",
                if view.codeview.maximized {
                    "Küçült"
                } else {
                    "Büyüt"
                },
                view.codeview.maximized,
            )
            .flex_none()
            .on_click(cx.listener(|s, _, _, cx| s.maximize_editor(cx))),
        )
        .child(
            button("hide-editor", "Gizle", false)
                .flex_none()
                .on_click(cx.listener(|s, _, _, cx| s.hide_editor(cx))),
        )
        .into_any_element()
}

pub fn controls(view: &Native, source: bool, cx: &mut Context<Native>) -> AnyElement {
    let mut bar = div().flex().flex_none().items_center().gap_1();
    for (id, label, delta) in [
        ("code-smaller", "−".to_owned(), -1),
        ("code-default", format!("{}", view.codeview.font()), 0),
        ("code-larger", "+".to_owned(), 1),
    ] {
        bar = bar.child(
            button(id, label, false)
                .on_click(cx.listener(move |s, _, _, cx| s.zoom_editor(delta, cx))),
        );
    }
    if !source {
        return bar.into_any_element();
    }
    bar.child(
        button("code-lines", "123", view.codeview.line_numbers).on_click(cx.listener(
            |s, _, _, cx| {
                s.codeview.line_numbers = !s.codeview.line_numbers;
                s.reveal_caret();
                s.focus_editor(cx);
            },
        )),
    )
    .into_any_element()
}

#[test]
fn view_settings_roundtrip_and_zoom_limits() {
    let mut v: View = serde_json::from_str(r#"{"side":"Right","font_size":254}"#).unwrap();
    assert_eq!(v.font(), 32.);
    assert!(v.line_numbers);
    v.zoom(-1);
    assert_eq!(v.font_size, 31);
    v.zoom(-100);
    assert_eq!(v.font_size, 10);
    v.zoom(0);
    assert_eq!(v.font_size, 14);
    let restored: View = serde_json::from_value(serde_json::to_value(v).unwrap()).unwrap();
    assert_eq!(restored.side, Side::Right);
}
