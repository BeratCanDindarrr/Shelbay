use super::*;
use gpui::{Entity, InputEvent, MouseButton, MouseUpEvent, Pixels, Point, size};

struct Popup {
    owner: Entity<Native>,
    focus: FocusHandle,
    id: u64,
}

impl Native {
    pub(super) fn prefer_docked(&mut self) {
        if self
            .sessions
            .get(self.active)
            .is_some_and(|s| self.detached.contains_key(&s.id))
            && let Some(i) = self
                .sessions
                .iter()
                .position(|s| !self.detached.contains_key(&s.id))
        {
            self.active = i;
            self.dock.select(self.sessions[i].id);
        }
    }
    pub(super) fn detach(&mut self, id: u64, origin: Point<Pixels>, cx: &mut Context<Self>) {
        if unity_panels::index(id).is_some() {
            self.unity_panels.menu = false;
            self.unity_panels.target = None;
            if self.unity_panels.open.insert(id) {
                self.sync_tools(cx);
            }
        }
        let tool = tools_dock::name(id);
        let Some(title) = tool.map(str::to_owned).or_else(|| {
            self.sessions
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.name.clone())
        }) else {
            return;
        };
        if self.detached.contains_key(&id) {
            return;
        }
        let owner = cx.entity();
        let bounds = Bounds::new(origin, size(px(780.), px(490.)));
        let result = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |window, cx| {
                window.set_window_title(&title);
                if unity_panels::index(id).is_some() {
                    unity_panels::register(window);
                }
                let weak = owner.downgrade();
                window.on_window_should_close(cx, move |w, cx| {
                    weak.update(cx, |s, cx| {
                        if tool.is_some() {
                            s.select_tool(id, cx);
                        } else if let Some(i) = s.sessions.iter().position(|t| t.id == id) {
                            s.close_term(i, cx);
                        }
                        !s.detached.contains_key(&id) && !unity_panels::attached(w)
                    })
                    .unwrap_or(true)
                });
                cx.new(|cx| {
                    let focus = cx.focus_handle();
                    window.focus(&focus, cx);
                    let mut last = None;
                    cx.observe_in(&owner, window, move |_, model, w, cx| {
                        if !model.read(cx).detached.contains_key(&id) {
                            unity_panels::remove_popup(w, cx);
                        } else if tool.is_some() {
                            cx.notify();
                        } else {
                            let v = model.read(cx);
                            let next = v.sessions.iter().find(|s| s.id == id).map(|s| {
                                (
                                    s.frame_key(s.selection.is_none(), v.theme.current),
                                    s.alert,
                                    s.ask.revision,
                                    s.ended,
                                    s.viewport.copied,
                                    s.blocks.badge(&s.shell),
                                    s.blocks.rev,
                                    s.blocks.open,
                                    v.ctrl_links,
                                )
                            });
                            if last != next {
                                last = next;
                                cx.notify();
                            }
                        }
                    })
                    .detach();
                    Popup { owner, focus, id }
                })
            },
        );
        self.detached.insert(id, (780., 490.));
        if unity_panels::index(id).is_some() {
            self.restore_terminal_tab(id);
        }
        if self.tool_focus == Some(id) {
            self.tool_focus = None;
        }
        if id == tools_dock::IDE {
            self.codeview.maximized = false;
            self.editor_focus = false;
        }
        if tool.is_none() {
            self.prefer_docked();
        }
        self.status = if unity_panels::index(id).is_some() {
            "Ana pencereye dönmek için ayrı pencereyi kapat veya Unity menüsünden görünümü seç."
        } else {
            "Sekmeyi ana pencereye sürükle veya geri getir düğmesine tıkla"
        }
        .into();
        self.resize(cx);
        cx.spawn(async move |this, cx| {
            if let Err(e) = result.await {
                let _ = this.update(cx, |s, cx| {
                    s.detached.remove(&id);
                    s.status = e.to_string();
                    s.resize(cx);
                });
            }
        })
        .detach();
    }
}

pub(super) fn inside(w: &Window, point: Point<Pixels>) -> bool {
    Bounds::new(gpui::point(px(0.), px(0.)), w.viewport_size()).contains(&point)
}
fn relative_position(from: &Window, to: &Window, p: Point<Pixels>) -> Point<Pixels> {
    let screen = from.bounds().origin + p;
    let scale = from.scale_factor() / to.scale_factor();
    gpui::point(screen.x * scale, screen.y * scale) - to.bounds().origin
}

impl Render for Popup {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let id = self.id;
        let sz = w.viewport_size();
        let area = (f32::from(sz.width), f32::from(sz.height));
        let body = self.owner.update(cx, |s, cx| {
            if let Some(name) = tools_dock::name(id) {
                if let Some(a) = s.detached.get_mut(&id) {
                    *a = area;
                }
                return div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .bg(rgb(0x101417))
                    .text_color(rgb(0xdde2e8))
                    .text_size(px(13.))
                    .when(unity_panels::index(id).is_none(), |d| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .h(px(30.))
                                .flex_none()
                                .bg(rgb(0x1a2125))
                                .child(
                                    div()
                                        .id("tool-title")
                                        .px_2()
                                        .py_1()
                                        .flex_1()
                                        .cursor_move()
                                        .child(name)
                                        .on_drag(panels::Tab(id, name.into()), |item, _, _, cx| {
                                            cx.new(|_| item.clone())
                                        }),
                                )
                                .child(button("tool-return", "Ana pencereye dön", false).on_click(
                                    cx.listener(move |s, _, _, cx| s.select_tool(id, cx)),
                                )),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .overflow_hidden()
                            .child(tools_dock::body(s, id, w, cx)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px_2()
                            .text_size(px(12.))
                            .truncate()
                            .child(s.status.clone()),
                    )
                    .when(
                        s.waiting || s.changes.busy || s.jobs.busy || s.sharing.is_some(),
                        |d| d.relative().child(div().absolute().inset_0().occlude()),
                    )
                    .into_any_element();
            }
            let Some(i) = s.sessions.iter().position(|t| t.id == id) else {
                return div().into_any_element();
            };
            if let Some(a) = s.detached.get_mut(&id)
                && *a != area
            {
                *a = area;
                s.resize(cx);
            }
            panels::terminal(s, i, &[id], cx)
        });
        div()
            .size_full()
            .track_focus(&self.focus)
            .on_mouse_down(MouseButton::Left, |_, w, _| unity_panels::focus_shell(w))
            .font_family("Segoe UI")
            .on_drag_move(
                cx.listener(move |p, e: &gpui::DragMoveEvent<panels::Tab>, w, cx| {
                    if e.drag(cx).0 != id || inside(w, e.event.position) {
                        return;
                    }
                    let main = p.owner.read(cx).main_window;
                    let mut event = e.event.clone();
                    let _ = main.update(cx, |_, target, cx| {
                        event.position = relative_position(w, target, event.position);
                        if inside(target, event.position) {
                            target.dispatch_event(event.to_platform_input(), cx);
                        }
                    });
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |p, e: &MouseUpEvent, w, cx| {
                    if !cx.has_active_drag() {
                        return;
                    }
                    let main = p.owner.read(cx).main_window;
                    let mut event = e.clone();
                    let _ = main.update(cx, |_, target, cx| {
                        event.position = relative_position(w, target, event.position);
                        if !inside(target, event.position) {
                            return;
                        }
                        // Windows captures the release in the popup. Route it through the main pane's drop zones.
                        target.dispatch_event(event.to_platform_input(), cx);
                        if p.owner.read(cx).detached.contains_key(&id) {
                            p.owner.update(cx, |s, cx| {
                                if tools_dock::name(id).is_some() {
                                    s.select_tool(id, cx);
                                } else if let Some(i) = s.sessions.iter().position(|t| t.id == id) {
                                    s.select(i, cx);
                                }
                            });
                        }
                    });
                }),
            )
            .on_modifiers_changed(cx.listener(|p, e: &gpui::ModifiersChangedEvent, _, cx| {
                p.owner.update(cx, |s, cx| {
                    if s.ctrl_links != e.modifiers.control {
                        s.ctrl_links = e.modifiers.control;
                        cx.notify()
                    }
                })
            }))
            .on_key_down(cx.listener(move |p, e: &KeyDownEvent, w, cx| {
                p.owner.update(cx, |s, cx| {
                    if let Some(i) = s.sessions.iter().position(|t| t.id == id) {
                        s.shell_key(i, e, cx);
                    } else if s.detached.contains_key(&id)
                        && !s.waiting
                        && !s.changes.busy
                        && !s.jobs.busy
                        && s.sharing.is_none()
                    {
                        let translated = altgr_text(e);
                        let e = translated.as_ref().unwrap_or(e);
                        s.last_input = Some(Instant::now());
                        if id == tools_dock::IDE {
                            s.editor_focus = true;
                            s.edit_key(e, w, cx);
                        } else if id == tools_dock::PROJECT {
                            s.asset_key(&e.keystroke, cx);
                        } else if id == tools_dock::JOBS && s.jobs.open {
                            s.job_key(&e.keystroke, cx);
                        }
                    }
                })
            }))
            .child(body)
    }
}
