use crate::{Native, backend, button, panels::Dock, tools_dock};
use gpui::{Context, div, prelude::*};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

const FILE: &str = ".local/terminal-layouts.json";
type Slots = BTreeMap<String, [Option<Layout>; 3]>;

#[derive(Default)]
pub struct Layouts {
    open: bool,
    pending: Option<(String, usize, usize)>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
struct Identity {
    project: String,
    cli: String,
    ordinal: usize,
}

#[derive(Serialize, Deserialize)]
struct Layout {
    dock: Dock,
    sessions: BTreeMap<u64, Identity>,
    active: Option<u64>,
    #[serde(default)]
    tool_focus: Option<u64>,
}

// Session IDs are process-local. Only use them as links inside the stored tree.
fn identities(v: &Native) -> BTreeMap<u64, Identity> {
    let mut counts = BTreeMap::new();
    let mut result = BTreeMap::new();
    for session in v.sessions.iter().filter(|s| !s.ended) {
        let project = v.projects[session.project]["id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let cli = session
            .name
            .rsplit_once("  #")
            .and_then(|(s, _)| s.split_once("  /  "))
            .map_or("Terminal", |(_, cli)| cli)
            .to_owned();
        let count = counts
            .entry((project.clone(), cli.clone()))
            .or_insert(0usize);
        result.insert(
            session.id,
            Identity {
                project,
                cli,
                ordinal: *count,
            },
        );
        *count += 1;
    }
    result
}

impl Layout {
    fn validate(&self) -> Result<(), String> {
        let mut ids: BTreeSet<_> = self.sessions.keys().copied().collect();
        if ids.iter().any(|&id| tools_dock::name(id).is_some())
            || self.active.is_some_and(|id| !ids.contains(&id))
            || self.sessions.values().collect::<BTreeSet<_>>().len() != ids.len()
            || self
                .sessions
                .values()
                .any(|s| s.project.is_empty() || s.cli.is_empty() || s.ordinal >= ids.len())
        {
            return Err("Geçersiz terminal düzeni".into());
        }
        ids.extend(tools_dock::IDS);
        if !self.dock.layout_matches(&mut ids)
            || ids.iter().any(|&id| tools_dock::name(id).is_none())
        {
            return Err("Geçersiz panel düzeni".into());
        }
        Ok(())
    }

    fn mapping(&self, live: &BTreeMap<u64, Identity>) -> BTreeMap<u64, u64> {
        let current: BTreeMap<_, _> = live.iter().map(|(&id, key)| (key, id)).collect();
        self.sessions
            .iter()
            .filter_map(|(&old, key)| current.get(key).map(|&id| (old, id)))
            .collect()
    }

    fn restore(&self, map: &BTreeMap<u64, u64>, all: impl Iterator<Item = u64>) -> Dock {
        let mut dock = remap_dock(&self.dock, map.clone());
        let matched: BTreeSet<_> = map.values().copied().collect();
        for id in all.filter(|id| !matched.contains(id)) {
            dock.append_extra(id);
        }
        dock
    }
}

// Tool IDs are stable across launches and never count toward missing terminals.
pub(super) fn remap_dock(dock: &Dock, mut map: BTreeMap<u64, u64>) -> Dock {
    map.extend(tools_dock::IDS.map(|id| (id, id)));
    dock.remapped(&map)
}

fn read() -> Result<(String, Slots), String> {
    let text = match fs::read_to_string(FILE) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.to_string()),
    };
    let slots = if text.is_empty() {
        Slots::new()
    } else {
        serde_json::from_str(&text).map_err(|e| e.to_string())?
    };
    Ok((text, slots))
}

fn save(v: &Native, i: usize) -> Result<String, String> {
    let sessions = identities(v);
    let dock = remap_dock(&v.dock, sessions.keys().map(|&id| (id, id)).collect());
    if dock.groups().is_empty() {
        return Err("Açık terminal veya panel yok".into());
    }
    let active = v.sessions.get(v.active).filter(|s| !s.ended).map(|s| s.id);
    let layout = Layout {
        sessions,
        dock,
        active,
        tool_focus: v.tool_focus,
    };
    layout.validate()?;
    let (original, mut slots) = read()?;
    slots.entry(v.project()).or_default()[i] = Some(layout);
    let body = serde_json::to_string(&slots).map_err(|e| e.to_string())?;
    fs::create_dir_all(".local").map_err(|e| e.to_string())?;
    let path = Path::new(FILE);
    if !path.exists() {
        fs::File::create_new(path).map_err(|e| e.to_string())?;
    }
    backend::save(path, &original, &body).map_err(|e| e.to_string())?;
    Ok(format!("Düzen {} kaydedildi", i + 1))
}

fn recall(
    v: &mut Native,
    i: usize,
    fill: Option<usize>,
    cx: &mut Context<Native>,
) -> Result<String, String> {
    let project = v.project();
    let (_, slots) = read()?;
    let layout = slots
        .get(&project)
        .and_then(|a| a[i].as_ref())
        .ok_or("Bu düzen boş")?;
    layout.validate()?;
    let mut map = layout.mapping(&identities(v));
    let missing: Vec<_> = layout
        .sessions
        .iter()
        .filter_map(|(&old, key)| {
            (key.project == project && !map.contains_key(&old)).then_some(old)
        })
        .collect();
    if let Some(n) = fill {
        if v.commands["PowerShell"].is_null() && v.profile["cli"]["PowerShell"].is_string() {
            return Err("Özel PowerShell komutu bu işlemde çalıştırılamaz".into());
        }
        if n != missing.len() || !(1..=8).contains(&n) || v.task.is_some() || v.finder {
            return Err("Oturumlar değişti veya görev açık. Düzeni tekrar yükleyin.".into());
        }
        for old in missing {
            let before = v.sessions.len();
            v.start("PowerShell", cx);
            if v.sessions.len() == before {
                return Err(v.status.clone());
            }
            map.insert(old, v.seq);
        }
    } else if !missing.is_empty() && missing.len() <= 8 {
        v.layouts.pending = Some((project, i, missing.len()));
    }
    if !map.is_empty() || tools_dock::IDS.iter().any(|&id| layout.dock.visible(id)) {
        let restored = layout.restore(&map, v.sessions.iter().map(|s| s.id));
        let panels = restored
            .groups()
            .into_iter()
            .flatten()
            .collect::<BTreeSet<_>>();
        use tools_dock::*;
        if panels.contains(&IDE) && !v.editor_open && !v.file.is_empty() {
            v.editor_open = true;
        }
        if panels.contains(&PROJECT) && !v.project_open {
            v.toggle_project(cx);
        }
        if v.projects[v.index]["kind"] == "Unity" {
            v.game_open |= panels.contains(&GAME);
            v.unity_panels.restore(panels.iter().copied());
            v.console_open |= panels.contains(&CONSOLE);
        }
        if panels.contains(&CHANGES) && !v.changes.open {
            v.toggle_changes(cx);
        }
        if panels.contains(&DOCTOR) && !v.doctor.open {
            v.toggle_doctor(cx);
        }
        if panels.contains(&METER) && !v.show_meter {
            v.show_usage(cx);
        }
        if panels.contains(&JOBS) && !v.jobs.open {
            v.open_jobs(cx);
        }
        v.inbox |= panels.contains(&INBOX);
        v.codeview.maximized = false;
        v.dock = restored;
        let target = layout.active.and_then(|id| map.get(&id)).copied();
        if let Some(pos) = v.sessions.iter().position(|s| {
            Some(s.id) == target && s.project == v.index && !v.detached.contains_key(&s.id)
        }) {
            v.active = pos;
        }
        v.sync_tools(cx);
        v.tool_focus = layout.tool_focus.filter(|&id| {
            tools_dock::name(id).is_some() && v.dock.visible(id) && !v.detached.contains_key(&id)
        });
        v.editor_focus = v.tool_focus == Some(tools_dock::IDE);
        v.resize(cx);
    }
    Ok(format!(
        "Düzen {} · {} eşleşti · {} eksik",
        i + 1,
        map.len(),
        layout.sessions.len() - map.len()
    ))
}

pub fn recall_slot(v: &mut Native, i: usize, cx: &mut Context<Native>) {
    v.layouts.pending = None;
    v.status = recall(v, i, None, cx).unwrap_or_else(|e| e);
    if v.layouts.pending.is_some() {
        v.layouts.open = true;
        v.sidebar = true;
    }
    cx.notify();
}

pub fn controls(view: &Native, cx: &mut Context<Native>) -> impl IntoElement + use<> {
    let open = view.layouts.open;
    let mut panel = div().flex().flex_col().gap_1().flex_shrink_0().child(
        button(
            "layouts",
            if open { "− Düzenler" } else { "+ Düzenler" },
            open,
        )
        .on_click(cx.listener(|v, _, _, cx| {
            v.layouts.open = !v.layouts.open;
            cx.notify();
        })),
    );
    if open {
        for i in 0..3usize {
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        button(("layout-load", i), format!("{}  Yükle", i + 1), false).on_click(
                            cx.listener(move |v, _, _, cx| {
                                recall_slot(v, i, cx);
                            }),
                        ),
                    )
                    .child(
                        button(("layout-save", i), "Kaydet", false).on_click(cx.listener(
                            move |v, _, _, cx| {
                                v.layouts.pending = None;
                                v.status = save(v, i).unwrap_or_else(|e| e);
                                cx.notify();
                            },
                        )),
                    ),
            );
        }
        if let Some((project, i, count)) = &view.layouts.pending
            && *project == view.project()
        {
            let (i, n) = (*i, *count);
            panel = panel.child(
                button("layout-fill", format!("+ {n} PowerShell aç"), false).on_click(cx.listener(
                    move |v, _, _, cx| {
                        v.layouts.pending = None;
                        v.status = recall(v, i, Some(n), cx).unwrap_or_else(|e| e);
                        cx.notify();
                    },
                )),
            );
        }
    }
    panel
}

#[cfg(test)]
mod tests {
    use super::*;
    fn identity(project: &str, ordinal: usize) -> Identity {
        Identity {
            project: project.into(),
            cli: "Gemini".into(),
            ordinal,
        }
    }
    fn sample() -> Layout {
        let mut dock = Dock::default();
        for id in 1..=3 {
            dock.add(id, None)
        }
        dock.split(3, 1, true, false);
        Layout {
            sessions: BTreeMap::from([
                (1, identity("A", 0)),
                (2, identity("A", 1)),
                (3, identity("B", 0)),
            ]),
            dock,
            active: Some(2),
            tool_focus: None,
        }
    }
    #[test]
    fn panel_ids_survive_terminal_remap() {
        let mut l = sample();
        let [ide, game, ..] = tools_dock::IDS;
        l.dock.add(ide, Some(1));
        l.dock.add(game, Some(3));
        l.dock.split(game, 3, false, true);
        let l: Layout = serde_json::from_str(&serde_json::to_string(&l).unwrap()).unwrap();
        l.validate().unwrap();
        let live = BTreeMap::from([(9, identity("A", 0))]);
        let map = l.mapping(&live);
        assert_eq!(map.len(), 1);
        let dock = l.restore(&map, live.keys().copied());
        assert!(dock.visible(ide) && dock.visible(game));
        assert_eq!(dock.groups(), vec![vec![9, ide], vec![game]]);
        let mut panel_only = Layout {
            dock: l.restore(&BTreeMap::new(), std::iter::empty()),
            sessions: BTreeMap::new(),
            active: None,
            tool_focus: Some(ide),
        };
        panel_only.validate().unwrap();
        panel_only.sessions.insert(ide, identity("A", 0));
        assert!(panel_only.validate().is_err());
    }

    #[test]
    fn remap_projects_ordinals_and_extras() {
        let l = sample();
        l.validate().unwrap();
        let live = BTreeMap::from([
            (1, identity("B", 0)),
            (5, identity("A", 1)),
            (3, identity("A", 0)),
            (8, identity("C", 0)),
        ]);
        let map = l.mapping(&live);
        let dock = l.restore(&map, live.keys().copied());
        assert_eq!(dock.groups(), vec![vec![3, 5, 8], vec![1]]);
        assert_eq!(
            serde_json::to_value(&dock).unwrap()["branch"]["first"]["active"],
            5
        );
    }
    #[test]
    fn absent_splits_collapse() {
        let l = sample();
        let map = l.mapping(&BTreeMap::from([(9, identity("A", 0))]));
        assert_eq!(
            l.restore(&map, [9, 10].into_iter()).groups(),
            vec![vec![9, 10]]
        );
    }
    #[test]
    fn reject_broken_layout() {
        let mut l = sample();
        l.sessions.insert(2, identity("A", 0));
        assert!(l.validate().is_err());
        let mut doc = serde_json::to_value(sample()).unwrap();
        doc["dock"]["branch"]["ratio"] = serde_json::json!(1.25);
        assert!(
            serde_json::from_value::<Layout>(doc)
                .unwrap()
                .validate()
                .is_err()
        );
    }
}
