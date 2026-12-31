use crate::{
    Native,
    selection::{Drag, Selection},
    tools_dock, unity_panels,
};
use gpui::{
    AnyElement, ClickEvent, Context, CursorStyle, DragMoveEvent, FontStyle, FontWeight,
    HighlightStyle, ScrollEvent, StyledText, UnderlineStyle, Window, div, prelude::*, px, relative,
    rgb,
};
use vt100::Color;

const FG: u32 = 0xdce3eb;
const ACCENT: u32 = 0x8fe1bf;
const DIVIDER: f32 = 6.;

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct Dock {
    tabs: Vec<u64>,
    active: Option<u64>,
    branch: Option<Box<Branch>>,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Branch {
    key: u64,
    vertical: bool,
    ratio: f32,
    first: Dock,
    second: Dock,
}
impl Dock {
    pub fn visible(&self, id: u64) -> bool {
        self.active == Some(id)
            || self
                .branch
                .as_ref()
                .is_some_and(|b| b.first.visible(id) || b.second.visible(id))
    }
    fn next_split_key() -> u64 {
        static KEY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        KEY.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }
    pub fn layout_matches(&self, ids: &mut std::collections::BTreeSet<u64>) -> bool {
        if let Some(b) = &self.branch {
            self.tabs.is_empty()
                && self.active.is_none()
                && (0.15..=0.85).contains(&b.ratio)
                && b.first.layout_matches(ids)
                && b.second.layout_matches(ids)
        } else {
            self.active.is_some_and(|id| self.tabs.contains(&id))
                && self.tabs.iter().all(|id| ids.remove(id))
        }
    }
    pub fn remapped(&self, ids: &std::collections::BTreeMap<u64, u64>) -> Dock {
        if let Some(b) = &self.branch {
            let first = b.first.remapped(ids);
            let second = b.second.remapped(ids);
            if first.first().is_none() {
                return second;
            }
            if second.first().is_none() {
                return first;
            }
            return Dock {
                branch: Some(Box::new(Branch {
                    key: Self::next_split_key(),
                    ratio: b.ratio,
                    vertical: b.vertical,
                    first,
                    second,
                })),
                ..Default::default()
            };
        }
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .filter_map(|id| ids.get(id).copied())
            .collect();
        let active = self
            .active
            .and_then(|id| ids.get(&id).copied())
            .or_else(|| tabs.first().copied());
        Dock {
            tabs,
            active,
            branch: None,
        }
    }
    pub fn append_extra(&mut self, id: u64) {
        if let Some(b) = &mut self.branch {
            b.first.append_extra(id);
        } else {
            self.tabs.push(id);
            self.active.get_or_insert(id);
        }
    }
    fn first(&self) -> Option<u64> {
        match &self.branch {
            Some(b) => b.first.first(),
            None => self.tabs.first().copied(),
        }
    }
    fn leaf(&mut self, id: u64) -> Option<&mut Dock> {
        if self.tabs.contains(&id) {
            return Some(self);
        }
        let b = self.branch.as_mut()?;
        b.first.leaf(id).or_else(|| b.second.leaf(id))
    }
    pub fn groups(&self) -> Vec<Vec<u64>> {
        if let Some(b) = &self.branch {
            let mut groups = b.first.groups();
            groups.extend(b.second.groups());
            groups
        } else if self.tabs.is_empty() {
            Vec::new()
        } else {
            vec![self.tabs.clone()]
        }
    }
    pub fn select(&mut self, id: u64) {
        if let Some(leaf) = self.leaf(id) {
            leaf.active = Some(id);
        }
    }
    pub fn add(&mut self, id: u64, after: Option<u64>) {
        if self.leaf(id).is_some() {
            self.select(id);
            return;
        }
        if let Some(leaf) = after.and_then(|target| self.leaf(target)) {
            let i = leaf.tabs.iter().position(|&t| Some(t) == after).unwrap();
            leaf.tabs.insert(i + 1, id);
            leaf.active = Some(id);
        } else if let Some(b) = self.branch.as_mut() {
            b.first.add(id, None);
        } else {
            self.tabs.push(id);
            self.active = Some(id);
        }
    }
    pub fn remove(&mut self, id: u64) {
        if let Some(b) = self.branch.as_mut() {
            b.first.remove(id);
            b.second.remove(id);
            if b.first.first().is_none() {
                *self = std::mem::take(&mut b.second);
            } else if b.second.first().is_none() {
                *self = std::mem::take(&mut b.first);
            }
        } else if let Some(i) = self.tabs.iter().position(|&t| t == id) {
            self.tabs.remove(i);
            if self.active == Some(id) {
                self.active = self.tabs.get(i).or(self.tabs.last()).copied();
            }
        }
    }
    pub fn reorder(&mut self, id: u64, right: bool) {
        if let Some(group) = self.leaf(id) {
            let i = group.tabs.iter().position(|&t| t == id).unwrap();
            let j = if right {
                (i + 1).min(group.tabs.len() - 1)
            } else {
                i.saturating_sub(1)
            };
            group.tabs.swap(i, j);
        }
    }
    pub fn join(&mut self, id: u64, target: u64) {
        if id == target || self.leaf(id).is_none() {
            return;
        }
        let Some(group) = self.leaf(target) else {
            return;
        };
        if let Some(i) = group.tabs.iter().position(|&t| t == id) {
            let j = group.tabs.iter().position(|&t| t == target).unwrap();
            group.tabs.remove(i);
            group.tabs.insert(j, id);
            group.active = Some(id);
            return;
        }
        self.remove(id);
        self.add(id, Some(target));
    }
    pub fn split(&mut self, id: u64, target: u64, vertical: bool, before: bool) {
        if self.leaf(id).is_none() || self.leaf(target).is_none() {
            return;
        }
        let anchor = if id == target {
            let Some(other) = self
                .leaf(id)
                .and_then(|l| l.tabs.iter().copied().find(|&x| x != id))
            else {
                return;
            };
            other
        } else {
            target
        };
        self.remove(id);
        let leaf = self.leaf(anchor).unwrap();
        let mut first = std::mem::take(leaf);
        let mut second = Dock::default();
        second.add(id, None);
        if before {
            std::mem::swap(&mut first, &mut second);
        }
        let key = Self::next_split_key();
        leaf.branch = Some(Box::new(Branch {
            key,
            vertical,
            ratio: if id == tools_dock::IDE {
                if before { 0.60 } else { 0.40 }
            } else {
                0.5
            },
            first,
            second,
        }));
    }
    fn set_split(&mut self, key: u64, ratio: f32) {
        if let Some(b) = self.branch.as_mut() {
            if b.key == key {
                b.ratio = ratio.clamp(0.15, 0.85)
            } else {
                b.first.set_split(key, ratio);
                b.second.set_split(key, ratio);
            }
        }
    }
    pub(super) fn size(&self, id: u64, w: f32, h: f32) -> Option<(f32, f32)> {
        let Some(b) = &self.branch else {
            return self.tabs.contains(&id).then_some((w, h));
        };
        let r = b.ratio;
        if b.vertical {
            b.first
                .size(id, w, h * r)
                .or_else(|| b.second.size(id, w, h * (1. - r) - DIVIDER))
        } else {
            b.first
                .size(id, w * r, h)
                .or_else(|| b.second.size(id, w * (1. - r) - DIVIDER, h))
        }
    }
}
pub(super) fn tree(view: &Native) -> std::borrow::Cow<'_, Dock> {
    if !view.detached.is_empty() {
        let mut copy = view.dock.clone();
        for id in view.detached.keys() {
            copy.remove(*id);
        }
        std::borrow::Cow::Owned(copy)
    } else {
        std::borrow::Cow::Borrowed(&view.dock)
    }
}
pub fn dimensions(view: &Native, index: usize, width: f32, height: f32) -> (u16, u16) {
    let id = view.sessions[index].id;
    let (width, height) = view
        .detached
        .get(&id)
        .copied()
        .or_else(|| tree(view).size(id, width, height))
        .unwrap_or((width, height));
    // Header, edge padding and border must match the GPUI surface.
    (
        ((height - 46. - crate::questions::height(&view.sessions[index], width, height))
            / view.theme.current.line_height())
        .max(2.) as u16,
        ((width - 18.) / view.theme.current.advance()).max(4.) as u16,
    )
}

fn color(value: Color, default: u32) -> u32 {
    const ANSI: [u32; 16] = [
        0x15191e, 0xe57373, 0x79c897, 0xe5c07b, 0x70a5eb, 0xb48ad8, 0x57c6cc, 0xd7dae0, 0x7e8796,
        0xff9595, 0xa9ebba, 0xffdf93, 0x9ec5ff, 0xe6b3ff, 0x90e6ed, 0xffffff,
    ];
    match value {
        Color::Default => default,
        Color::Rgb(r, g, b) => u32::from_be_bytes([0, r, g, b]),
        Color::Idx(n @ 0..=15) => ANSI[n as usize],
        Color::Idx(n @ 16..=231) => {
            let i = n - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            u32::from_be_bytes([0, level(i / 36), level(i / 6 % 6), level(i % 6)])
        }
        Color::Idx(n) => (8 + u32::from(n - 232) * 10) * 0x010101,
    }
}

#[derive(PartialEq)]
pub struct FrameKey {
    links: bool,
    generation: u64,
    offset: usize,
    selected: bool,
    theme: crate::theme::Palette,
    size: (u16, u16),
    selection: Option<(usize, usize, bool, Option<(usize, usize)>, String)>,
}
impl crate::Session {
    pub fn frame_key(&self, selected: bool, theme: crate::theme::Palette) -> FrameKey {
        let review = self.selection.as_ref();
        let screen = review.map_or_else(|| self.screen.screen(), |s| &s.screen);
        FrameKey {
            links: false,
            generation: self.generation,
            offset: screen.scrollback(),
            selected,
            theme,
            size: screen.size(),
            selection: review.map(Selection::fingerprint),
        }
    }
}
struct Frame {
    key: FrameKey,
    text: gpui::SharedString,
    spans: Vec<(std::ops::Range<usize>, HighlightStyle)>,
}
#[derive(Default)]
pub struct Cache(std::cell::RefCell<Option<Frame>>);
fn terminal_text(
    session: &crate::Session,
    ctrl: bool,
    screen: &vt100::Screen,
    review: Option<&Selection>,
    selected: bool,
    theme: crate::theme::Palette,
) -> StyledText {
    let mut key = session.frame_key(selected, theme);
    key.links = ctrl;
    if let Some(f) = session.cache.0.borrow().as_ref().filter(|f| f.key == key) {
        return StyledText::new(f.text.clone()).with_highlights(f.spans.iter().cloned());
    }
    let (rows, cols) = screen.size();
    let cursor = (selected && !screen.hide_cursor() && screen.scrollback() == 0)
        .then(|| screen.cursor_position());
    let mut text = String::with_capacity(rows as usize * (cols as usize + 1));
    let mut spans = Vec::new();
    let mut current = HighlightStyle::default();
    let mut start = 0;
    let links = crate::links::visible(screen, ctrl);
    for y in 0..rows {
        if y > 0 {
            text.push('\n');
        }
        let start_of_line = text.len();
        let highlight = review.map_or(0..0, |s| s.highlight(y as usize));
        for x in 0..cols {
            let Some(cell) = screen.cell(y, x) else {
                continue;
            };
            if cell.is_wide_continuation() {
                continue;
            }
            let mut fg = color(cell.fgcolor(), theme.foreground);
            let mut bg = color(cell.bgcolor(), theme.background);
            if cell.inverse() {
                std::mem::swap(&mut fg, &mut bg);
            }
            if highlight.contains(&(text.len() - start_of_line)) {
                fg = 0xf0fff9;
                bg = 0x275749;
            } else if cursor == Some((y, x)) {
                fg = theme.background;
                bg = theme.cursor;
            }
            let style = HighlightStyle {
                color: (fg != theme.foreground).then(|| rgb(fg).into()),
                background_color: (bg != theme.background).then(|| rgb(bg).into()),
                font_weight: cell.bold().then_some(FontWeight::BOLD),
                font_style: cell.italic().then_some(FontStyle::Italic),
                underline: (cell.underline()
                    || links.contains(y as usize, text.len() - start_of_line))
                .then(|| UnderlineStyle {
                    thickness: px(1.),
                    ..Default::default()
                }),
                fade_out: cell.dim().then_some(0.4),
                ..Default::default()
            };
            if style != current {
                if current != HighlightStyle::default() {
                    spans.push((start..text.len(), current));
                }
                current = style;
                start = text.len();
            }
            if cell.contents().is_empty() {
                text.push(' ')
            } else {
                text.push_str(cell.contents())
            }
        }
    }
    if current != HighlightStyle::default() {
        spans.push((start..text.len(), current));
    }
    let text = gpui::SharedString::from(text);
    let styled = StyledText::new(text.clone()).with_highlights(spans.iter().cloned());
    session.cache.0.replace(Some(Frame { key, text, spans }));
    styled
}

#[derive(Clone)]
pub struct Tab(pub u64, pub String);
impl Render for Tab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .bg(rgb(0x254238))
            .text_color(rgb(ACCENT))
            .text_sm()
            .px_3()
            .py_1()
            .rounded_sm()
            .child(self.1.clone())
    }
}

struct SplitDrag(u64);
pub(super) struct Divider;
impl Render for Divider {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

fn split(
    branch: &Branch,
    first: AnyElement,
    second: AnyElement,
    cx: &mut Context<Native>,
) -> AnyElement {
    let vertical = branch.vertical;
    let key = branch.key;
    let ratio = branch.ratio;
    let divider = div()
        .id(("terminal-divider", key))
        .bg(rgb(0x283038))
        .flex_none()
        .when(vertical, |d| {
            d.h(px(DIVIDER)).w_full().cursor(CursorStyle::ResizeRow)
        })
        .when(!vertical, |d| {
            d.w(px(DIVIDER)).h_full().cursor(CursorStyle::ResizeColumn)
        })
        .hover(|d| d.bg(rgb(ACCENT)))
        .on_drag(SplitDrag(key), |_, _, _, cx| cx.new(|_| Divider))
        .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
            if ev.click_count() == 2 {
                this.dock.set_split(key, 0.5);
                this.resize(cx);
                cx.notify();
            }
        }));
    div()
        .size_full()
        .flex()
        .overflow_hidden()
        .when(vertical, |d| d.flex_col())
        .on_drag_move(
            cx.listener(move |this, ev: &DragMoveEvent<SplitDrag>, w, cx| {
                if ev.drag(cx).0 != key {
                    return;
                }
                if !this.unity_panels.open.is_empty() {
                    this.unity_panels.begin_move(w);
                }
                let pos = ev.event.position - ev.bounds.origin;
                let ratio = if vertical {
                    pos.y / ev.bounds.size.height
                } else {
                    pos.x / ev.bounds.size.width
                };
                if ratio.is_finite() {
                    this.dock.set_split(key, ratio);
                    this.resize(cx);
                    cx.notify();
                }
            }),
        )
        .child(
            div()
                .flex_none()
                .overflow_hidden()
                .when(vertical, |d| d.w_full().h(relative(ratio)))
                .when(!vertical, |d| d.h_full().w(relative(ratio)))
                .child(first),
        )
        .child(divider)
        .child(
            div()
                .min_w_0()
                .min_h_0()
                .flex_1()
                .overflow_hidden()
                .child(second),
        )
        .into_any_element()
}

fn close_tab(id: u64, cx: &mut Context<Native>) -> AnyElement {
    div()
        .id(("close", id))
        .flex_none()
        .px_2()
        .py_1()
        .cursor_pointer()
        .text_color(rgb(0xa3abba))
        .hover(|d| d.text_color(rgb(0xff9d99)))
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            if tools_dock::name(id).is_some() {
                this.close_tool(id, cx);
            } else if let Some(index) = this.sessions.iter().position(|s| s.id == id) {
                this.close_term(index, cx);
            }
        }))
        .child("×")
        .into_any_element()
}

pub(super) fn terminal(
    view: &Native,
    index: usize,
    tabs: &[u64],
    cx: &mut Context<Native>,
) -> AnyElement {
    let theme = view.theme.current;
    let session = &view.sessions[index];
    let id = session.id;
    let detached = view.detached.contains_key(&id);
    let selected = detached || (view.active == index && view.tool_focus.is_none());
    let review = session.selection.as_ref();
    let screen = review.map_or_else(|| session.screen.screen(), |s| &s.screen);
    let handle = gpui::ScrollHandle::new();
    let text = terminal_text(
        session,
        view.ctrl_links,
        screen,
        review,
        review.is_none() && (detached || (selected && !view.editor_focus)),
        theme,
    );
    let layout = text.layout().clone();
    let scroll_layout = layout.clone();
    let history = session.history();
    let top = history.saturating_sub(screen.scrollback());
    let rows = screen.size().0 as usize;
    let thumb = (rows as f32 / (history + rows) as f32).clamp(0.055, 0.95);
    let thumb_y = (1. - thumb) * top as f32 / history.max(1) as f32;
    let bounds = handle.clone();
    let point = move |p: gpui::Point<gpui::Pixels>| {
        let pos = p - layout.bounds().origin;
        let row = ((pos.y / px(theme.line_height())) as usize).min(rows.saturating_sub(1));
        let byte = layout
            .line_layouts()
            .get(row)
            .map_or(0, |l| l.unwrapped_layout.closest_index_for_x(pos.x));
        (top + row, byte)
    };
    let y = move |p: gpui::Pixels| {
        ((p - bounds.bounds().origin.y) / bounds.bounds().size.height.max(px(1.))).clamp(0., 1.)
    };
    let scroll_to = move |s: &mut crate::Session, dy: f32| {
        let t = (dy / (1. - thumb)).clamp(0., 1.);
        s.shown_mut()
            .set_scrollback(((1. - t) * history as f32).round() as usize);
    };
    let clicked = point.clone();
    let down_point = point.clone();
    let down_y = y.clone();
    let down_handle = handle.clone();
    let drag = move |s: &mut crate::Session, p: gpui::Point<gpui::Pixels>| match s.viewport.drag {
        Some(Drag::Text(start)) => s.drag_text(start, point(p)),
        Some(Drag::Bar(delta)) => scroll_to(s, y(p.y) - delta),
        None => return,
    };
    let finish = drag.clone();
    let badge = session.blocks.badge(&session.shell);
    let tab = tabbar(view, tabs, id, cx);
    let header =
        div()
            .flex()
            .items_center()
            .bg(rgb(if selected { 0x20312d } else { 0x1c2329 }))
            .h(px(32.))
            .flex_none()
            .text_size(px(13.))
            .child(tab)
            .when(review.is_none() && session.blocks.available(), |d| {
                d.child(
                    crate::button(
                        ("blocks-toggle", id),
                        if session.blocks.open { "Canlı" } else { "≡" },
                        session.blocks.open,
                    )
                    .on_click(cx.listener(move |v, _, _, cx| {
                        cx.stop_propagation();
                        v.toggle_blocks(id, cx)
                    })),
                )
            })
            .when(!badge.is_empty() && review.is_none(), |d| {
                d.child(
                    div()
                        .flex_none()
                        .px_1()
                        .text_color(rgb(if session.shell.code.is_some_and(|n| n != 0) {
                            0xe9a780
                        } else {
                            theme.accent
                        }))
                        .child(badge),
                )
            })
            .when(session.viewport.copied && review.is_none(), |d| {
                d.child(
                    div()
                        .px_1()
                        .text_color(rgb(theme.accent))
                        .child("Kopyalandı"),
                )
            })
            .when(crate::jobs::can_import(session) && !detached, |d| {
                d.child(
                    crate::button(("plan", id), "Planı al", true).on_click(cx.listener(
                        move |s, _, _, cx| {
                            cx.stop_propagation();
                            s.import_plan(id, cx);
                        },
                    )),
                )
            })
            .when(review.is_none() && !detached && selected, |d| {
                d.child(
                    crate::button(("prompt", id), "Ajan  Ctrl+Shift+J", view.jobs.open).on_click(
                        cx.listener(move |s, _, _, cx| {
                            cx.stop_propagation();
                            s.open_jobs(cx);
                        }),
                    ),
                )
            })
            .when(
                review.is_some_and(|sel| sel.command().is_some()) && !session.ended,
                |d| {
                    d.child(crate::button(("draft", id), "Taslağa al", false).on_click(
                        cx.listener(move |s, _, _, cx| {
                            cx.stop_propagation();
                            s.draft_command(index, cx);
                        }),
                    ))
                },
            )
            .when(review.is_some_and(|sel| !sel.searching()), |d| {
                d.child(
                    crate::button(("to-job", id), "Ajanlara yaz", false).on_click(cx.listener(
                        move |s, _, _, cx| {
                            cx.stop_propagation();
                            s.selected_job(index, cx);
                        },
                    )),
                )
            })
            .when_some(review, |d, sel| {
                d.child(
                    div()
                        .flex_none()
                        .px_1()
                        .text_color(rgb(theme.accent))
                        .max_w(px(340.))
                        .truncate()
                        .child(sel.label()),
                )
            })
            .when(detached, |d| {
                d.child(
                    crate::button("return-tab", "↙ Ana pencereye dön", false).on_click(
                        cx.listener(move |s, _, _, cx| {
                            cx.stop_propagation();
                            s.select(index, cx);
                        }),
                    ),
                )
            })
            .when(screen.scrollback() > 0, |d| {
                d.child(
                    div()
                        .id(("jump", id))
                        .cursor_pointer()
                        .text_color(rgb(theme.accent))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(session) = this.sessions.get_mut(index) {
                                session.jump_bottom();
                                cx.notify();
                            }
                        }))
                        .child(format!("↓ {} satır", screen.scrollback())),
                )
            });
    div()
        .id(("terminal", id))
        .on_drop(cx.listener(move |s, paths: &gpui::ExternalPaths, _, cx| {
            s.drop_files(Some(id), paths, cx)
        }))
        .when(!selected, |d| d.opacity(0.82))
        .size_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .border_1()
        .border_color(rgb(if selected { 0x4d796a } else { 0x30383e }))
        .bg(rgb(view.theme.current.background))
        .text_color(rgb(theme.foreground))
        .on_click(cx.listener(move |this, e: &gpui::ClickEvent, _, cx| {
            if e.modifiers().control
                && !e.modifiers().shift
                && this
                    .sessions
                    .get(index)
                    .is_some_and(|s| s.id == id && !s.blocks.open)
                && this.follow_link(id, clicked(e.position()), top, cx)
            {
                return;
            }
            if detached || this.sessions.get(index).is_none_or(|s| s.id != id) {
                return;
            }
            this.select(index, cx);
            this.focus_terminal(cx);
        }))
        .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _, cx| {
            cx.stop_propagation();
            let rows = ev.delta.pixel_delta(px(theme.line_height())).y / px(theme.line_height());
            let pos = ev.position - scroll_layout.bounds().origin;
            let col = ((pos.x / px(theme.advance())).floor().max(0.) as u16).saturating_add(1);
            let row = ((pos.y / px(theme.line_height())).floor().max(0.) as u16).saturating_add(1);
            if let Some(session) = this.sessions.iter_mut().find(|s| s.id == id) {
                if let Some(seq) = session.wheel(rows, col, row, ev.modifiers.shift) {
                    if let Err(e) = this.call("input", serde_json::json!([id, seq])) {
                        this.status = e;
                    }
                }
                cx.notify();
            }
        }))
        .child(header)
        .when(
            !session.blocks.open
                && screen.scrollback() > 0
                && review.is_none()
                && session.blocks.available(),
            |d| d.child(crate::blocks::sticky(session, cx)),
        )
        .when(session.blocks.open, |d| {
            d.child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(crate::blocks::list(session, cx))
                    .when(!detached && cx.has_active_drag(), |body| {
                        body.child(drop_zones(id, cx))
                    }),
            )
        })
        .when(!session.blocks.open, |d| {
            d.child(
                div()
                    .id(("terminal-body", id))
                    .track_scroll(&handle)
                    .relative()
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
                            if !detached
                                && (!selected || this.editor_focus || this.tool_focus.is_some())
                            {
                                this.select(index, cx);
                            }
                            if let Some(s) = this.sessions.iter_mut().find(|s| s.id == id) {
                                s.ask.blur();
                                if history > 0
                                    && e.position.x >= down_handle.bounds().right() - px(9.)
                                {
                                    let f = down_y(e.position.y);
                                    let grab = if (thumb_y..=thumb_y + thumb).contains(&f) {
                                        f - thumb_y
                                    } else {
                                        thumb / 2.
                                    };
                                    s.viewport.drag = Some(Drag::Bar(grab));
                                    scroll_to(s, f - grab);
                                } else {
                                    if e.modifiers.control
                                        && !e.modifiers.shift
                                        && crate::links::hit(s, down_point(e.position), top)
                                            .is_some()
                                    {
                                        return;
                                    }
                                    s.start_text(
                                        down_point(e.position),
                                        e.modifiers.control || e.click_count >= 2,
                                        e.modifiers.shift,
                                    );
                                }
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_move(cx.listener(move |this, e: &gpui::MouseMoveEvent, _, cx| {
                        if e.pressed_button == Some(gpui::MouseButton::Left)
                            && let Some(s) = this
                                .sessions
                                .iter_mut()
                                .find(|s| s.id == id && s.viewport.drag.is_some())
                        {
                            drag(s, e.position);
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, e: &gpui::MouseUpEvent, _, cx| {
                            if let Some(s) = this
                                .sessions
                                .iter_mut()
                                .find(|s| s.id == id && s.viewport.drag.is_some())
                            {
                                finish(s, e.position);
                                s.viewport.drag = None;
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_up_out(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(s) = this
                                .sessions
                                .iter_mut()
                                .find(|s| s.id == id && s.viewport.drag.is_some())
                            {
                                s.viewport.drag = None;
                                cx.notify();
                            }
                        }),
                    )
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .px(px(8.))
                    .py(px(6.))
                    .font_family("Consolas")
                    .text_size(px(theme.font_size))
                    .line_height(px(theme.line_height()))
                    .whitespace_nowrap()
                    .child(text)
                    .when(history > 0, |body| {
                        body.child(
                            div()
                                .absolute()
                                .top(relative(thumb_y))
                                .right(px(1.))
                                .h(relative(thumb))
                                .w(px(7.))
                                .cursor_pointer()
                                .rounded_sm()
                                .bg(rgb(if screen.scrollback() > 0 {
                                    0x69968c
                                } else {
                                    0x425157
                                })),
                        )
                    })
                    .when(!detached && cx.has_active_drag(), |body| {
                        body.child(drop_zones(id, cx))
                    }),
            )
        })
        .when(session.ask.visible(), |d| {
            let (width, height) = view
                .detached
                .get(&id)
                .copied()
                .or_else(|| tree(view).size(id, view.area.0, view.area.1))
                .unwrap_or(view.area);
            d.child(
                div()
                    .flex_none()
                    .h(px(crate::questions::height(session, width, height)))
                    .child(crate::questions::panel(session, width, cx)),
            )
        })
        .into_any_element()
}

fn drop_zones(id: u64, cx: &mut Context<Native>) -> gpui::Div {
    let mut overlay = div().absolute().inset_0().overflow_hidden();
    // Left, right, top, bottom and center stay distinct even on small panes.
    for (edge, (x, y, w, h, label)) in [
        (0.25, 0.25, 0.5, 0.5, "Sekme"),
        (0., 0., 0.25, 1., "Sol"),
        (0.75, 0., 0.25, 1., "Sağ"),
        (0.25, 0., 0.5, 0.25, "Üst"),
        (0.25, 0.75, 0.5, 0.25, "Alt"),
    ]
    .into_iter()
    .enumerate()
    {
        overlay = overlay.child(
            div()
                .absolute()
                .left(relative(x))
                .top(relative(y))
                .w(relative(w))
                .h(relative(h))
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(gpui::rgba(0))
                .drag_over::<Tab>(|s, _, _, _| s.bg(gpui::rgba(0x27514bce)).text_color(rgb(ACCENT)))
                .on_drop(cx.listener(move |this, from: &Tab, _, cx| {
                    cx.stop_propagation();
                    dropped(this, from.0, id, edge, cx)
                }))
                .child(label),
        );
    }
    overlay
}

pub(super) fn dropped(
    this: &mut Native,
    id: u64,
    target: u64,
    edge: usize,
    cx: &mut Context<Native>,
) {
    if unity_panels::index(id).is_some() {
        this.unity_panels.menu = false;
        this.unity_panels.target = None;
        if this.unity_panels.open.insert(id) {
            this.dock.add(id, Some(target));
        }
    } else if tools_dock::name(id).is_some() {
        this.select_tool(id, cx);
    } else {
        let Some(i) = this.sessions.iter().position(|s| s.id == id) else {
            return;
        };
        this.select(i, cx);
        if this.active != i || this.detached.contains_key(&id) {
            return;
        }
    }
    if edge == 0 {
        this.dock.join(id, target);
    } else {
        if unity_panels::index(id).is_some() {
            this.dock.select(target);
        }
        this.dock
            .split(id, target, edge >= 3, edge == 1 || edge == 3);
    }
    if unity_panels::index(id).is_some() {
        this.select_tool(id, cx);
    } else {
        this.resize(cx);
    }
}
fn tabbar(view: &Native, tabs: &[u64], active: u64, cx: &mut Context<Native>) -> AnyElement {
    let mut bar = div()
        .id(("bar", active))
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .overflow_x_scroll();
    for &id in tabs {
        let (name, alert, ended) = if let Some(title) = tools_dock::name(id) {
            (title.to_owned(), false, false)
        } else if let Some(session) = view.sessions.iter().find(|s| s.id == id) {
            (session.name.clone(), session.alert, session.ended)
        } else {
            continue;
        };
        let status = if alert {
            "! "
        } else if view.sessions.iter().any(|s| s.id == id && s.ask.visible()) {
            "? "
        } else if ended {
            "○ "
        } else {
            ""
        };
        let label = match name.split_once("  /  ") {
            Some((project, tool)) if tabs.len() > 1 => format!("{status}{tool} · {project}"),
            _ => format!("{status}{name}"),
        };
        bar = bar.child(
            div()
                .id(("pane-tab", id))
                .flex()
                .items_center()
                .min_w(px(84.))
                .pr_2()
                .max_w(px(245.))
                .overflow_hidden()
                .cursor_move()
                .text_color(rgb(if alert {
                    0xffc884
                } else if id == active {
                    view.theme.current.accent
                } else {
                    FG
                }))
                .bg(rgb(if id == active { 0x2b4540 } else { 0x1a2125 }))
                .hover(|s| s.bg(rgb(0x364345)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if tools_dock::name(id).is_some() {
                        this.select_tool(id, cx);
                    } else if !this.detached.contains_key(&id)
                        && let Some(i) = this.sessions.iter().position(|s| s.id == id)
                    {
                        this.select(i, cx);
                    }
                }))
                .on_drag(Tab(id, name), |item, _, _, cx| cx.new(|_| item.clone()))
                .drag_over::<Tab>(|s, _, _, _| s.bg(rgb(0x46665c)))
                .on_drop(cx.listener(move |this, from: &Tab, _, cx| {
                    cx.stop_propagation();
                    dropped(this, from.0, id, 0, cx)
                }))
                .child(close_tab(id, cx))
                .child(div().min_w_0().truncate().child(label)),
        );
    }
    bar.into_any_element()
}
fn base(view: &Native, node: &Dock, w: &mut Window, cx: &mut Context<Native>) -> AnyElement {
    if let Some(b) = &node.branch {
        let first = base(view, &b.first, w, cx);
        let second = base(view, &b.second, w, cx);
        return split(b, first, second, cx);
    }
    let content = pane(view, node, w, cx);
    let Some(id) = node.active else {
        return content;
    };
    if view.projects[view.index]["kind"] != "Unity" && view.unity_panels.open.is_empty() {
        return content;
    }
    let bounds = gpui::ScrollHandle::new();
    let native = unity_panels::index(id).is_some();
    div()
        .id(("unity-target", id))
        .track_scroll(&bounds)
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .on_mouse_down(
            gpui::MouseButton::Right,
            cx.listener(move |s, ev: &gpui::MouseDownEvent, _, cx| {
                let area = bounds.bounds();
                let point = ev.position - area.origin;
                s.unity_panels.menu_position = gpui::point(
                    point.x.min(area.size.width - px(312.)).max(px(0.)),
                    point.y.min(area.size.height - px(154.)).max(px(0.)),
                );
                s.unity_panels.menu = false;
                s.unity_panels.target = Some(id);
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .child(div().flex_1().min_h_0().overflow_hidden().child(content))
        .when(view.unity_panels.target == Some(id), |d| {
            let point = view.unity_panels.menu_position;
            d.child(
                div()
                    .flex_none()
                    .occlude()
                    .when(!native, |m| {
                        m.absolute()
                            .left(point.x)
                            .top(point.y)
                            .w(px(312.))
                            .max_w_full()
                            .shadow_lg()
                    })
                    .child(unity_panels::menu(view, cx))
                    .on_mouse_down_out(cx.listener(|s, _, _, cx| {
                        s.unity_panels.target = None;
                        cx.notify();
                    })),
            )
        })
        .into_any_element()
}
fn pane(view: &Native, node: &Dock, w: &mut Window, cx: &mut Context<Native>) -> AnyElement {
    if let Some(id) = node.active.filter(|id| tools_dock::name(*id).is_some()) {
        return div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .when_some(unity_panels::index(id), |d, i| {
                d.child(
                    div()
                        .id(("unity-grip", i))
                        .h(px(10.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_move()
                        .bg(rgb(0x1c2329))
                        .hover(|s| s.bg(rgb(0x36534e)))
                        .child(div().w(px(46.)).h(px(3.)).rounded_sm().bg(rgb(0x839a99)))
                        .on_drag(Tab(id, unity_panels::NAMES[i].into()), |tab, _, _, cx| {
                            cx.new(|_| tab.clone())
                        }),
                )
            })
            .when(unity_panels::index(id).is_none(), |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .flex_none()
                        .h(px(32.))
                        .bg(rgb(if view.tool_focus == Some(id) {
                            0x20312d
                        } else {
                            0x1c2329
                        }))
                        .child(tabbar(view, &node.tabs, id, cx)),
                )
            })
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .child(tools_dock::body(view, id, w, cx))
                    .when(cx.has_active_drag(), |body| body.child(drop_zones(id, cx))),
            )
            .into_any_element();
    }
    if let Some(index) = view.sessions.iter().position(|s| Some(s.id) == node.active) {
        return terminal(view, index, &node.tabs, cx);
    }
    div()
        .size_full()
        .bg(rgb(view.theme.current.background))
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .text_color(rgb(0x98a8b5))
        .child(if view.sessions.is_empty() {
            "Bir terminal açın"
        } else {
            "Terminal ayrı pencerede · Geri almak için soldaki oturuma tıkla"
        })
        .into_any_element()
}
pub fn panels(view: &Native, w: &mut Window, cx: &mut Context<Native>) -> impl IntoElement + use<> {
    base(view, &tree(view), w, cx)
}

#[test]
fn tool_tabs_can_move_and_close_without_losing_terminals() {
    let tool = tools_dock::IDE;
    let mut dock = Dock::default();
    dock.add(1, None);
    dock.add(2, Some(1));
    dock.add(tool, Some(2));
    dock.split(tool, tool, false, true);
    assert_eq!(dock.groups(), vec![vec![tool], vec![1, 2]]);
    assert!(dock.visible(tool) && dock.visible(2));
    dock.join(1, tool);
    dock.select(tool);
    assert!(!dock.visible(1));
    dock.remove(tool);
    assert!(dock.visible(1) && dock.visible(2));
    assert_eq!(dock.groups(), vec![vec![1], vec![2]]);
}

#[test]
fn recursive_dock() {
    let mut tree = Dock::default();
    for i in 1..=4 {
        tree.add(i, None);
    }
    tree.split(4, 1, false, false);
    tree.split(3, 2, true, true);
    assert_eq!(tree.groups(), vec![vec![3], vec![1, 2], vec![4]]);
    assert_eq!(tree.size(1, 1000., 600.), Some((500., 294.)));
    let key = tree
        .branch
        .as_ref()
        .unwrap()
        .first
        .branch
        .as_ref()
        .unwrap()
        .key;
    tree.set_split(key, 0.25);
    assert_eq!(tree.size(1, 1000., 600.), Some((500., 444.)));
    tree.select(1);
    assert_eq!(tree.leaf(2).unwrap().active, Some(1));
    tree.join(4, 3);
    assert_eq!(tree.groups(), vec![vec![3, 4], vec![1, 2]]);
    tree.join(2, 1);
    assert_eq!(tree.groups(), vec![vec![3, 4], vec![2, 1]]);
    tree.reorder(4, false);
    tree.remove(2);
    tree.remove(1);
    assert_eq!(tree.groups(), vec![vec![4, 3]]);
    tree.split(3, 3, false, false);
    assert_eq!(tree.groups(), vec![vec![4], vec![3]]);
    tree.remove(4);
    tree.remove(3);
    assert!(tree.groups().is_empty());
}

#[test]
fn terminal_colors() {
    assert_eq!(color(Color::Idx(16), 0), 0);
    assert_eq!(color(Color::Idx(231), 0), 0xffffff);
    assert_eq!(color(Color::Idx(255), 0), 0xeeeeee);
    assert_eq!(color(Color::Rgb(7, 8, 9), 0), 0x070809);
}
