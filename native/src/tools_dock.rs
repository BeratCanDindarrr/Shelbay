use super::*;
use gpui::AnyElement;

// PTY ids are incrementing counters. Keep tool ids stable across snapshots.
pub const IDE: u64 = u64::MAX;
pub const GAME: u64 = IDE - 1;
pub const CONSOLE: u64 = IDE - 2;
pub const PROJECT: u64 = IDE - 3;
pub const CHANGES: u64 = IDE - 4;
pub const DOCTOR: u64 = IDE - 5;
pub const METER: u64 = IDE - 6;
pub const INBOX: u64 = IDE - 7;
pub const JOBS: u64 = IDE - 8;
pub const IDS: [u64; 9 + unity_panels::NAMES.len()] = {
    let mut ids = [0; 9 + unity_panels::NAMES.len()];
    let mut i = 0;
    while i < ids.len() {
        ids[i] = IDE - i as u64;
        i += 1;
    }
    ids
};
pub fn name(id: u64) -> Option<&'static str> {
    Some(match id {
        IDE => "IDE",
        GAME => "Önizleme",
        CONSOLE => "Console",
        PROJECT => "Project",
        CHANGES => "Changes",
        DOCTOR => "Doctor",
        METER => "Kullanım",
        INBOX => "İzinler",
        JOBS => "Ajanlara yaz",
        _ => unity_panels::NAMES[unity_panels::index(id)?],
    })
}
pub fn body(v: &Native, id: u64, w: &mut Window, cx: &mut Context<Native>) -> AnyElement {
    let content = match id {
        IDE => editor::editor(v, cx).into_any_element(),
        GAME => div()
            .size_full()
            .flex()
            .flex_col()
            .when(!v.dock.visible(CONSOLE), |d| {
                d.child(console::toolbar(v, cx))
            })
            .child(div().flex_1().min_h_0().child(game::panel(v, cx)))
            .into_any_element(),
        CONSOLE => console::panel(v, cx).into_any_element(),
        PROJECT => project::panel(v, w, cx).into_any_element(),
        CHANGES => changes::panel(v, cx),
        DOCTOR => doctor::panel(v, cx),
        METER => meter::meter(v, cx).into_any_element(),
        INBOX => inbox::panel(v, cx),
        JOBS => jobs::panel(v, cx),
        _ => unity_panels::body(v, id, cx),
    };
    div()
        .size_full()
        .overflow_hidden()
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(move |s, _, _, cx| {
                s.tool_focus = Some(id);
                s.editor_focus = id == IDE;
                cx.notify();
            }),
        )
        .child(content)
        .into_any_element()
}

fn unity_tab(id: u64) -> bool {
    matches!(id, GAME | CONSOLE) || unity_panels::index(id).is_some()
}

fn insert(dock: &mut panels::Dock, id: u64, anchor: Option<u64>, side: codeview::Side) {
    dock.add(id, anchor);
    if let Some(target) = anchor {
        // Removing the newly inserted tab would otherwise select its next sibling.
        dock.select(target);
        if id == IDE {
            side.dock(dock, target);
        } else {
            dock.split(id, target, !unity_tab(id), false);
        }
    }
}

impl Native {
    fn is_open(&self, id: u64) -> bool {
        match id {
            IDE => self.editor_open,
            GAME => self.game_open,
            CONSOLE => self.console_open,
            PROJECT => self.project_open,
            CHANGES => self.changes.open,
            DOCTOR => self.doctor.open,
            METER => self.show_meter,
            INBOX => self.inbox,
            JOBS => self.jobs.open,
            _ => self.unity_panels.open.contains(&id),
        }
    }
    pub fn sync_tools(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        for id in IDS {
            let has = self.dock.size(id, 1., 1.).is_some();
            if !self.is_open(id) {
                if has {
                    self.dock.remove(id);
                    changed = true;
                }
                if self.detached.remove(&id).is_some() {
                    changed = true;
                }
                if self.tool_focus == Some(id) {
                    self.tool_focus = None;
                    self.editor_focus = false;
                }
            } else if !has {
                let target = self
                    .tool_focus
                    .filter(|&i| {
                        unity_tab(id) && self.dock.visible(i) && !self.detached.contains_key(&i)
                    })
                    .or_else(|| {
                        self.sessions
                            .get(self.active)
                            .map(|s| s.id)
                            .filter(|i| !self.detached.contains_key(i))
                    })
                    .or_else(|| {
                        self.dock
                            .groups()
                            .into_iter()
                            .flatten()
                            .find(|i| !self.detached.contains_key(i))
                    });
                let peer = IDS.into_iter().find(|&i| {
                    i != id
                        && i != IDE
                        && !unity_tab(i)
                        && !self.detached.contains_key(&i)
                        && self.dock.size(i, 1., 1.).is_some()
                });
                if !unity_tab(id)
                    && id != IDE
                    && id != JOBS
                    && let Some(other) = peer
                {
                    self.dock.add(id, Some(other));
                } else {
                    insert(&mut self.dock, id, target, self.codeview.side);
                }
                if unity_panels::index(id).is_none() {
                    self.tool_focus = Some(id);
                    self.editor_focus = id == IDE;
                }
                self.codeview.maximized &= id == IDE;
                changed = true;
            }
        }
        if changed {
            self.resize(cx);
        }
    }
    pub fn select_tool(&mut self, id: u64, cx: &mut Context<Self>) {
        if !self.is_open(id) {
            return;
        }
        self.detached.remove(&id);
        self.dock.select(id);
        self.codeview.maximized = false;
        if unity_panels::index(id).is_some() {
            self.tool_focus = self
                .tool_focus
                .filter(|&i| self.dock.visible(i) && unity_panels::index(i).is_none());
        } else {
            self.tool_focus = Some(id);
        }
        self.editor_focus = self.tool_focus == Some(IDE);
        self.finder = false;
        self.resize(cx);
    }
    pub fn reveal_tool(&mut self, id: u64, cx: &mut Context<Self>) -> bool {
        if self.is_open(id) && (self.detached.contains_key(&id) || !self.dock.visible(id)) {
            self.select_tool(id, cx);
            return true;
        }
        false
    }
    pub(super) fn restore_terminal_tab(&mut self, id: u64) {
        if self.dock.visible(id)
            && let Some(t) = self.sessions.get(self.active)
            && !self.detached.contains_key(&t.id)
            && self
                .dock
                .groups()
                .iter()
                .any(|g| g.contains(&id) && g.contains(&t.id))
        {
            self.dock.select(t.id);
        }
    }
    pub fn close_tool(&mut self, id: u64, cx: &mut Context<Self>) {
        match id {
            IDE => self.hide_editor(cx),
            GAME => self.game_open = false,
            _ if unity_panels::index(id).is_some() => {
                self.restore_terminal_tab(id);
                self.unity_panels.open.remove(&id);
            }
            PROJECT => {
                if self.asset_blocked(cx) {
                    return;
                }
                self.project_open = false;
            }
            CHANGES if !self.changes.busy => self.changes.open = false,
            CONSOLE => self.console_open = false,
            DOCTOR => self.doctor.open = false,
            METER => self.show_meter = false,
            INBOX => self.inbox = false,
            JOBS if !self.jobs.busy => self.jobs.open = false,
            _ => return,
        }
        self.sync_tools(cx);
        cx.notify();
    }
}

#[test]
fn opening_inspector_does_not_switch_the_visible_agent() {
    for tool in [IDE, PROJECT, GAME, CONSOLE, JOBS - 1, JOBS - 4] {
        let mut d = panels::Dock::default();
        d.add(1, None);
        d.add(2, Some(1));
        d.select(1);
        insert(&mut d, tool, Some(1), codeview::Side::Top);
        assert!(d.visible(tool) && d.visible(1) && !d.visible(2));
    }
}

#[test]
fn mixed_tools_and_terminals() {
    let mut d = panels::Dock::default();
    d.add(1, None);
    insert(&mut d, IDE, Some(1), codeview::Side::Left);
    assert!(d.visible(1) && d.visible(IDE));
    assert_eq!(d.size(IDE, 1000., 600.), Some((600., 600.)));
    d.join(IDE, 1);
    assert!(d.visible(IDE) && !d.visible(1));
    d.split(1, IDE, true, false);
    for id in IDS[1..].iter().copied() {
        d.add(id, Some(1));
    }
    for id in IDS {
        d.remove(id);
    }
    assert_eq!(d.groups(), vec![vec![1]]);
}
