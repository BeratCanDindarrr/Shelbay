use super::*;
use std::collections::BTreeMap;

impl Session {
    pub(crate) fn agent_name(&self) -> Option<&str> {
        if self.job.managed() {
            return Some(&self.job.cli);
        }
        self.blocks
            .launch_name()
            .filter(|name| !self.shell.integrated && TARGETS.contains(name))
    }

    pub(crate) fn agent_status(&self) -> (&'static str, u32) {
        if self.alert {
            return ("İzin bekliyor", 0xf4c57b);
        }
        if self.ask.visible() {
            return ("Soru bekliyor", 0xf4c57b);
        }
        if self.job.stopping {
            return (if self.ended { "İptal" } else { "Kapanıyor" }, 0xabb7c2);
        }
        if self.shell.paused {
            return ("Bütçe sınırı", 0xf4c57b);
        }
        if self.ended {
            return match self.shell.code {
                Some(0) => ("Tamamlandı", 0x91dfbf),
                Some(_) => ("Hata", 0xff9d99),
                None => ("Kapandı", 0xabb7c2),
            };
        }
        (
            if self.job.managed() {
                "Çalışıyor"
            } else {
                "Açık"
            },
            0x91dfbf,
        )
    }
}

pub(crate) fn agent_rows(v: &Native) -> Vec<(u64, usize)> {
    ordered(
        v.sessions
            .iter()
            .filter(|s| s.project == v.index && s.agent_name().is_some())
            .map(|s| (s.id, s.job.parent))
            .collect(),
    )
}

fn ordered(parents: BTreeMap<u64, u64>) -> Vec<(u64, usize)> {
    let mut children = BTreeMap::<u64, Vec<u64>>::new();
    let mut stack = Vec::new();
    for (&id, &parent) in parents.iter().rev() {
        // A child always starts after its parent. Missing or invalid links become roots.
        if parent < id && parents.contains_key(&parent) {
            children.entry(parent).or_default().push(id);
        } else {
            stack.push((id, 0));
        }
    }
    let mut rows = Vec::with_capacity(parents.len());
    while let Some((id, depth)) = stack.pop() {
        rows.push((id, depth));
        if let Some(ids) = children.remove(&id) {
            stack.extend(ids.into_iter().map(|child| (child, depth + 1)));
        }
    }
    rows
}

#[test]
fn siblings_stay_with_parent_and_invalid_links_cannot_loop() {
    let parents = [
        (1, 0),
        (2, 0),
        (3, 1),
        (4, 1),
        (5, 3),
        (6, 99),
        (7, 8),
        (8, 7),
        (10, 9),
    ];
    assert_eq!(
        ordered(parents.into()),
        [
            (1, 0),
            (3, 1),
            (5, 2),
            (4, 1),
            (2, 0),
            (6, 0),
            (7, 0),
            (8, 1),
            (10, 0)
        ]
    );
}
