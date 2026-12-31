use super::*;
use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::Read,
    os::windows::fs::MetadataExt,
};

#[derive(Clone, Copy, PartialEq, Debug)]
enum After {
    Pending(u64),
    Session(u64),
}

struct Pending {
    id: u64,
    task: Draft,
    title: String,
    after: Option<After>,
    profile: Value,
    versions: Option<Arc<Versions>>,
    since: Instant,
    reason: String,
    failure: Option<String>,
}

#[derive(Default)]
pub(crate) struct Queue {
    next: u64,
    last_tick: u64,
    items: Vec<Pending>,
    paused: bool,
    inspected: Option<u64>,
    events: std::collections::VecDeque<(usize, String)>,
    dismissed: std::collections::BTreeMap<u64, u64>,
    pub(crate) starting: Option<u64>,
}
impl Queue {
    pub(crate) fn agent_status(&self, id: u64) -> Value {
        match self.items.iter().find(|p| p.id == id) {
            Some(p) => {
                json!({"queue":id,"reason":p.failure.as_ref().unwrap_or(&p.reason),"failed":p.failure.is_some()})
            }
            None => json!({"queue":id,"reason":"Sıradan çıkarıldı","failed":true}),
        }
    }
    pub(crate) fn record(&mut self, project: usize, text: String) {
        if self.events.len() >= 100 {
            self.events.pop_front();
        }
        self.events.push_back((project, text));
    }
    pub(crate) fn log(&self, project: usize) -> impl Iterator<Item = &String> {
        self.events
            .iter()
            .rev()
            .filter(move |(i, _)| *i == project)
            .map(|(_, e)| e)
    }
    pub(crate) fn empty(&self) -> bool {
        self.items.is_empty()
    }
    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }
    fn remove(&mut self, id: u64) -> Option<Pending> {
        let i = self.items.iter().position(|p| p.id == id)?;
        if self.inspected == Some(id) {
            self.inspected = None;
        }
        Some(self.items.remove(i))
    }
    fn blocked(&self, p: &Pending, profile: &Value) -> Option<String> {
        if let Some(e) = &p.failure {
            return Some(e.clone());
        }
        if self.paused {
            return Some("Duraklatıldı".into());
        }
        if p.profile != *profile {
            return Some("Profil değişti · Düzenle".into());
        }
        if let Some(After::Pending(id)) = p.after {
            return Some(
                match self
                    .items
                    .iter()
                    .find(|q| q.id == id && q.task.project == p.task.project)
                {
                    Some(_) if id >= p.id => "Geçersiz bağımlılık".into(),
                    Some(q) if q.failure.is_some() => format!("S{id} başlatılamadı"),
                    Some(_) => format!("Sıra {id} bekleniyor"),
                    None => format!("S{id} kaldırıldı"),
                },
            );
        }
        None
    }
    pub(super) fn snapshot(&self, id: u64) -> Option<Arc<Versions>> {
        self.items.iter().find(|p| p.id == id)?.versions.clone()
    }
    pub(super) fn prerequisite(&self, id: u64) -> Option<u64> {
        match self.items.iter().find(|p| p.id == id)?.after {
            Some(After::Session(session)) => Some(session),
            _ => None,
        }
    }
    pub(super) fn started(&mut self, id: u64, session: u64) {
        if self.remove(id).is_none() {
            return;
        }
        for p in &mut self.items {
            if p.after == Some(After::Pending(id)) {
                p.after = Some(After::Session(session));
            }
        }
    }
    pub(super) fn fail(&mut self, id: Option<u64>, error: String) {
        if let Some(p) = self.items.iter_mut().find(|p| Some(p.id) == id) {
            p.failure = Some(error);
        }
    }
}

#[derive(Debug, PartialEq)]
pub(super) struct Versions {
    keys: Vec<String>,
    head: Option<String>,
    files: u64,
}

fn fingerprint(path: &Path, hash: &mut DefaultHasher, bytes: &mut [u8]) -> std::io::Result<()> {
    path.hash(hash);
    let m = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            false.hash(hash);
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    if m.file_attributes() & 0x400 != 0 {
        return Err(std::io::Error::other(format!(
            "Bağlantı izlenemez · {}",
            path.display()
        )));
    }
    true.hash(hash);
    m.is_dir().hash(hash);
    if m.is_dir() {
        let mut paths = fs::read_dir(path)?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<Result<Vec<_>, _>>()?;
        paths.sort_unstable();
        for child in paths {
            if !child
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case(".git") || n.eq_ignore_ascii_case(".tools"))
            {
                fingerprint(&child, hash, bytes)?;
            }
        }
    } else {
        m.len().hash(hash);
        m.modified()?.hash(hash);
        let mut file = fs::File::open(path)?;
        loop {
            let n = file.read(bytes)?;
            if n == 0 {
                break;
            }
            hash.write(&bytes[..n]);
        }
    }
    Ok(())
}

pub(super) fn versions(d: &Draft) -> Result<Versions, String> {
    let root = Path::new(&d.project);
    let keys = guard::reserve(root, &d.fields[2], 0, &[])?;
    let mut hash = DefaultHasher::new();
    let mut bytes = vec![0; 65536];
    for name in d.fields[2]
        .split([',', '\n'])
        .map(str::trim)
        .filter(|f| !f.is_empty())
    {
        let asset = if Path::new(name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("meta"))
        {
            &name[..name.len() - 5]
        } else {
            name
        };
        for sibling in [asset.to_owned(), format!("{asset}.meta")] {
            fingerprint(&root.join(sibling), &mut hash, &mut bytes).map_err(|e| e.to_string())?;
        }
    }
    let head = if root.join(".git").try_exists().map_err(|e| e.to_string())? {
        let bytes = review::git(root, &["rev-parse", "--verify", "HEAD"])?;
        Some(String::from_utf8_lossy(&bytes).trim().to_owned())
    } else {
        None
    };
    Ok(Versions {
        keys,
        head,
        files: hash.finish(),
    })
}

impl Versions {
    pub(super) fn verify(&self, task: &Draft, base: &str) -> Result<(), String> {
        let now = versions(task)?;
        if self.head != now.head || !base.is_empty() && self.head.as_deref() != Some(base) {
            return Err("Git başlangıç sürümü değişti · Düzenle".into());
        }
        if *self != now {
            return Err("Dosya değişti · Düzenle".into());
        }
        Ok(())
    }
}

fn dependency(
    ended: bool,
    code: Option<i32>,
    isolated: bool,
    applied: bool,
) -> Option<&'static str> {
    if !ended {
        Some("Önceki iş çalışıyor")
    } else if code != Some(0) {
        Some("Önceki iş başarısız veya belirsiz")
    } else if isolated && !applied {
        Some("Changes · Uygulama bekliyor")
    } else {
        None
    }
}

fn capacity(
    task: &Draft,
    keys: &[String],
    live: usize,
    active: &[(u64, Vec<String>)],
) -> Option<String> {
    if live >= 2 {
        return Some("Kapasite dolu".into());
    }
    if !task.isolated && task.role != "main" && task.cli != "ComfyUI" {
        return guard::check_reservation(keys, 0, active).err();
    }
    None
}

impl Native {
    pub(crate) fn agent_review(
        &mut self,
        cli: &str,
        task: String,
        estimate: Option<f64>,
        cx: &mut Context<Self>,
    ) -> Result<u64, String> {
        self.queue_review(cli, task, estimate, false, cx)
    }
    pub(crate) fn queue_review(
        &mut self,
        cli: &str,
        task: String,
        estimate: Option<f64>,
        cross_review: bool,
        cx: &mut Context<Self>,
    ) -> Result<u64, String> {
        let mut d = Draft::new(self.project(), &self.profile);
        d.target(cli, &self.profile);
        d.cross_review = cross_review;
        d.fields[0] = task;
        if let Some(n) = estimate {
            if !n.is_finite() || n < 0. {
                return Err("Geçersiz USD tahmini".into());
            }
            d.fields[3] = n.to_string();
        }
        let previous = self.jobs.queue.next;
        self.enqueue_task(d, None, cx);
        if previous == self.jobs.queue.next {
            return Err(self.jobs.note.clone());
        }
        Ok(self.jobs.queue.next)
    }
    fn enqueue(&mut self, after: Option<After>, cx: &mut Context<Self>) {
        if self.jobs.busy || self.waiting {
            return;
        }
        let Some(d) = self.jobs.drafts.get(self.jobs.current).cloned() else {
            return;
        };
        let previous = self.jobs.queue.next;
        self.enqueue_task(d, after, cx);
        if previous == self.jobs.queue.next {
            return;
        }
        let active = &mut self.jobs.drafts[self.jobs.current];
        for i in [0, 2, 3] {
            active.fields[i].clear();
        }
        active.pictures.clear();
        active.parent = 0;
        self.jobs.caret = None;
        self.jobs.field = 0;
    }
    fn enqueue_task(&mut self, d: Draft, after: Option<After>, cx: &mut Context<Self>) {
        if d.project != self.project() || d.fields[0].trim().is_empty() {
            self.jobs.note = "Görev metni gerekli".into();
            cx.notify();
            return;
        }
        let first = self.jobs.queue.next + 1;
        let since = Instant::now();
        for task in d.batch() {
            let queue = &mut self.jobs.queue;
            queue.next += 1;
            queue.record(
                self.index,
                format!("S{} · {} · Sıraya alındı", queue.next, task.cli),
            );
            let title = sharing::mask(&task.fields[0]).chars().take(25).collect();
            queue.items.push(Pending {
                id: queue.next,
                title,
                task,
                after,
                profile: self.profile.clone(),
                versions: None,
                since,
                reason: "Sırada".into(),
                failure: None,
            });
        }
        let last = self.jobs.queue.next;
        let snapshot = cx
            .background_executor()
            .spawn(async move { versions(&d).map(Arc::new) });
        cx.spawn(async move |this, cx| {
            let result = snapshot.await;
            let _ = this.update(cx, |s, cx| {
                for p in s
                    .jobs
                    .queue
                    .items
                    .iter_mut()
                    .filter(|p| (first..=last).contains(&p.id))
                {
                    match &result {
                        Ok(v) => p.versions = Some(v.clone()),
                        Err(e) => p.failure = Some(e.clone()),
                    }
                }
                cx.notify();
            });
        })
        .detach();
        self.jobs.note = "Sıraya alındı · Bu proje açıkken uygun işler başlar".into();
        cx.notify();
    }
    fn wait_reason(&self, p: &Pending) -> Option<String> {
        if let Some(reason) = self.jobs.queue.blocked(p, &self.profile) {
            return Some(reason);
        }
        let Some(snapshot) = &p.versions else {
            return Some("Dosyalar kontrol ediliyor".into());
        };
        if let Some(After::Session(id)) = p.after {
            let Some(s) = self
                .sessions
                .iter()
                .find(|s| s.id == id && s.project == self.index)
            else {
                return Some(format!("#{id} kapatıldı"));
            };
            let applied = self.changes.entries.iter().any(|e| {
                e.id == id
                    && e.project == p.task.project
                    && e.tree == s.job.tree
                    && e.applied.is_some()
            });
            if let Some(r) = dependency(s.ended, s.shell.code, !s.job.tree.is_empty(), applied) {
                return Some(format!("#{id} · {r}"));
            }
            if s.job.cli == "ComfyUI" {
                return Some("Görsel sonucunu doğrula · Düzenle".into());
            }
            if !s.job.tree.is_empty() && p.task.isolated {
                return Some("Yeni HEAD için yeniden incele".into());
            }
        }
        let live = self.sessions.iter().filter(|t| !t.ended && t.job.managed());
        let active = live
            .clone()
            .filter(|s| s.project == self.index && s.job.tree.is_empty() && !s.job.files.is_empty())
            .map(|s| (s.id, s.job.files.clone()))
            .collect::<Vec<_>>();
        capacity(&p.task, &snapshot.keys, live.count(), &active)
    }
    pub(super) fn queue_ready(&self, id: u64) -> bool {
        self.jobs.queue.items.iter().any(|p| {
            p.id == id && p.task.project == self.project() && self.wait_reason(p).is_none()
        })
    }
    pub(crate) fn pump_jobs(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.jobs.queue.inspected
            && self.jobs.queue.last_tick != self.clock_second
        {
            self.jobs.queue.last_tick = self.clock_second;
            if self
                .jobs
                .queue
                .items
                .iter()
                .any(|p| p.id == id && p.task.project == self.project())
            {
                cx.notify();
            } else {
                self.jobs.queue.inspected = None;
            }
        }
        if self.jobs.queue.empty()
            || self.jobs.queue.starting.is_some()
            || self.jobs.busy
            || self.waiting
            || self.changes.busy
            || self.sharing.is_some()
        {
            return;
        }
        let project = self.project();
        for i in 0..self.jobs.queue.items.len() {
            let p = &self.jobs.queue.items[i];
            if p.task.project != project {
                continue;
            }
            if p.failure.is_some() {
                continue;
            }
            if let Some(reason) = self.wait_reason(p) {
                if p.reason != reason {
                    self.jobs.queue.items[i].reason = reason;
                    cx.notify();
                }
            } else {
                self.dispatch(p.task.clone(), Some(p.id), cx);
                break;
            }
        }
    }
    pub(crate) fn retry_job(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(d) = self
            .sessions
            .iter()
            .find(|s| s.id == id && s.project == self.index)
            .and_then(|s| s.job.retry.clone())
        {
            self.show_draft(d, cx);
        }
    }
    pub(crate) fn view_output(&mut self, id: u64, file: String, cx: &mut Context<Self>) {
        if let Err(e) = self.open_link(id, links::output_target(file), cx) {
            self.status = e;
        }
        cx.notify();
    }
    pub(crate) fn job_event(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) else {
            return;
        };
        if s.job.cli.is_empty() {
            return;
        }
        self.jobs.queue.record(
            s.project,
            format!(
                "#{id} · {} · {}",
                s.job.cli,
                if s.job.stopping {
                    "İptal edildi".into()
                } else {
                    match s.shell.code {
                        Some(0) => "Tamamlandı".into(),
                        Some(n) => format!("Çıkış kodu {n}"),
                        None => "Sonuç belirsiz".into(),
                    }
                }
            ),
        );
        let files = links::outputs(s.blocks.last_output());
        if !files.is_empty() {
            s.job.outputs = files;
        }
        let auto = s.job.outputs.first().cloned().filter(|file| {
            links::in_app(file)
                && s.project == self.index
                && s.shell.code == Some(0)
                && s.selection.is_none()
                && !s.ask.visible()
        });
        if let Some(file) = auto
            && !(self.editor_open && self.edit.owner.is_some())
            && !self.editor_focus
            && !self.waiting
            && self.tool_focus.is_none()
            && self.sharing.is_none()
            && !self.palette.open
            && !self.finder
            && !self.changes.busy
            && self.original == self.code
            && !self.browser.dirty()
            && !self.jobs.busy
            && !cx.has_active_drag()
            && !self.detached.contains_key(&id)
            && !self
                .last_input
                .is_some_and(|t| t.elapsed() < Duration::from_millis(1800))
            && self.sessions.get(self.active).is_some_and(|t| t.id == id)
        {
            self.view_output(id, file, cx);
        }
        cx.notify();
    }
}

fn failed_command(t: &Session, project: usize) -> bool {
    t.project == project
        && t.shell.integrated
        && !t.shell.running
        && t.shell.code.is_some_and(|c| c != 0)
        && t.blocks.failed()
}

pub fn activity(s: &Native, cx: &mut Context<Native>) -> gpui::Div {
    let q = &s.jobs.queue;
    let live = s
        .sessions
        .iter()
        .filter(|t| t.project == s.index && !t.ended && !t.job.cli.is_empty())
        .count();
    let mut panel = div().flex().flex_col().gap_1().text_size(px(12.));
    let root = s.project();
    if let Some((id, rev)) = s
        .sessions
        .iter()
        .rev()
        .find(|t| failed_command(t, s.index) && q.dismissed.get(&t.id) != Some(&t.blocks.rev))
        .map(|t| (t.id, t.blocks.rev))
    {
        panel = panel.child(
            button(
                "suggest-command",
                format!("#{id} · Hatayı incele → Taslak"),
                true,
            )
            .on_click(cx.listener(move |v, _, _, cx| {
                if let Some(text) = v
                    .sessions
                    .iter()
                    .find(|t| t.id == id && t.blocks.rev == rev && failed_command(t, v.index))
                    .and_then(|t| t.blocks.failure())
                {
                    v.jobs.queue.dismissed.insert(id, rev);
                    v.share(text, true, cx);
                }
            })),
        );
    }
    let count = q.items.iter().filter(|p| p.task.project == root).count();
    if count + live > 0 {
        panel = panel.child(
            button(
                "pause-queue",
                format!(
                    "{live} aktif · {count} sırada · {}",
                    if q.paused { "Sürdür" } else { "Duraklat" }
                ),
                q.paused,
            )
            .on_click(cx.listener(|s, _, _, cx| {
                s.jobs.queue.paused = !s.jobs.queue.paused;
                cx.notify();
            })),
        );
    }
    for p in q.items.iter().filter(|p| p.task.project == root) {
        let id = p.id;
        let reason = if q.starting == Some(id) {
            "Hazırlanıyor"
        } else {
            p.failure.as_ref().unwrap_or(&p.reason)
        };
        panel =
            panel.child(
                div()
                    .child(
                        button(
                            ("queue-info", id),
                            format!("S{id} · {} · {}", p.task.cli, p.title),
                            q.inspected == Some(id),
                        )
                        .on_click(cx.listener(move |s, _, _, cx| {
                            let v = &mut s.jobs.queue.inspected;
                            *v = (*v != Some(id)).then_some(id);
                            cx.notify();
                        })),
                    )
                    .when(s.agent_view && p.task.parent != 0, |d| d.child(format!("Üst ajan #{}", p.task.parent)))
                    .when(s.agent_view, |d| match p.after {
                        Some(After::Session(n)) => d.child(format!("Ön koşul #{n}")),
                        Some(After::Pending(n)) => d.child(format!("Ön koşul S{n}")),
                        None => d,
                    })
                    .when(q.inspected == Some(id), |d| {
                        d.child(format!(
                            "{} · {} · {}\nBekleme  {} sn\nProje  {}\nÇalışma dizini  {}\nKapsam  {}\nTahmin  {} USD",
                            p.task.role,
                            p.task.fields[1],
                            if p.task.isolated { "Git" } else { "Proje" },
                            p.since.elapsed().as_secs(),
                            p.task.project,
                            if p.task.isolated {"Başlangıçta ayrı Git kopyası"} else {&p.task.project},
                            if p.task.fields[2].is_empty() {
                                "Proje"
                            } else {
                                &p.task.fields[2]
                            },
                            if p.task.fields[3].is_empty() {
                                "—"
                            } else {
                                &p.task.fields[3]
                            }
                        ))
                    })
                    .child(div().text_color(rgb(0xedbf85)).child(reason.to_owned()))
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(button(("edit-queued", id), "Düzenle", false).on_click(
                                cx.listener(move |s, _, _, cx| {
                                    if let Some(p)=s.jobs.queue.remove(id) {
                                        s.show_draft(p.task, cx);
                                        s.jobs.note =
                                            "Sıradan çıkarıldı · Bağımlılığı yeniden seç".into();
                                    }
                                }),
                            ))
                            .child(button(("cancel-queued", id), "Çıkar", false).on_click(
                                cx.listener(move |s, _, _, cx| {
                                    if s.jobs.queue.remove(id).is_some(){
                                        s.jobs.queue.record(s.index,format!("S{id} · Sıradan çıkarıldı"));
                                    }
                                    cx.notify();
                                }),
                            )),
                    ),
            );
    }
    panel
}

pub(super) fn controls(s: &Native, cx: &mut Context<Native>) -> gpui::Div {
    let mut row = div().flex().flex_wrap().gap_1().child(
        button("enqueue", "Sıraya al", false)
            .on_click(cx.listener(|v, _, _, cx| v.enqueue(None, cx))),
    );
    if let Some(last) = s
        .jobs
        .queue
        .items
        .iter()
        .rev()
        .find(|p| p.task.project == s.project())
        .filter(|p| p.task.cli != "ComfyUI")
    {
        let id = last.id;
        row = row.child(
            button("after-queued", format!("S{id} başarılıysa"), false)
                .on_click(cx.listener(move |v, _, _, cx| v.enqueue(Some(After::Pending(id)), cx))),
        );
    }
    if let Some(t) = s
        .sessions
        .get(s.active)
        .filter(|t| !t.job.cli.is_empty() && t.project == s.index && t.job.cli != "ComfyUI")
    {
        let id = t.id;
        row = row.child(
            button("after-job", format!("#{id} başarılıysa"), false)
                .on_click(cx.listener(move |v, _, _, cx| v.enqueue(Some(After::Session(id)), cx))),
        );
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queued_parent_is_bound_only_to_its_own_session() {
        let mut q = Queue::default();
        for id in 1..=3 {
            q.items.push(Pending {
                id,
                title: String::new(),
                task: Draft::default(),
                after: if id == 1 {
                    None
                } else {
                    Some(After::Pending(id - 1))
                },
                profile: Value::Null,
                versions: None,
                since: Instant::now(),
                reason: String::new(),
                failure: None,
            });
        }
        q.starting = Some(1);
        q.paused = true;
        assert_eq!(
            q.blocked(&q.items[0], &Value::Null).as_deref(),
            Some("Duraklatıldı")
        );
        q.paused = false;
        assert_eq!(q.blocked(&q.items[0], &Value::Null), None);
        assert!(
            q.blocked(&q.items[0], &json!("new profile"))
                .unwrap()
                .contains("Profil")
        );
        q.items[0].after = Some(After::Pending(2));
        assert_eq!(
            q.blocked(&q.items[0], &Value::Null).as_deref(),
            Some("Geçersiz bağımlılık")
        );
        q.items[0].after = None;
        q.fail(Some(1), "error".into());
        assert!(
            q.blocked(&q.items[1], &Value::Null)
                .unwrap()
                .contains("başlatılamadı")
        );
        q.items[0].failure = None;
        assert_eq!(q.items[1].after, Some(After::Pending(1)));
        q.started(1, 44);
        assert_eq!(q.items[0].after, Some(After::Session(44)));
        assert_eq!(q.items[1].after, Some(After::Pending(2)));
        q.starting = Some(2);
        assert!(q.remove(2).is_some());
        assert!(q.remove(2).is_none());
        q.started(2, 55);
        assert!(
            q.blocked(&q.items[0], &Value::Null)
                .unwrap()
                .contains("kaldırıldı")
        );
        q.record(2, "visible".into());
        q.record(1, "other".into());
        assert_eq!(q.log(2).count(), 1);
    }
    #[test]
    fn queue_checks_file_and_unity_meta_changes() {
        let root = std::env::temp_dir().join(format!("shelbay-queue-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let mut d = Draft::new(root.to_str().unwrap().into(), &Value::Null);
        d.fields[2] = "data.asset".into();
        let before = versions(&d).unwrap();
        let path = root.join("data.asset.meta");
        std::fs::write(&path, "test").unwrap();
        assert_ne!(versions(&d).unwrap(), before);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
    #[test]
    fn two_slots_six_jobs_skip_locked_meta_then_resume_in_order() {
        let root = Path::new(".");
        let mut d = Draft::new(".".into(), &Value::Null);
        d.role = "build".into();
        let jobs = ["A.cs", "A.cs.meta", "B.cs", "A.cs", "C.cs", "D.cs"]
            .map(|name| guard::reserve(root, name, 0, &[]).unwrap());
        let mut waiting = vec![0, 1, 2, 3, 4, 5];
        let mut active = vec![];
        let mut started = vec![];
        for finished in [None, None, None, Some(1), Some(3), Some(2), Some(4)] {
            if let Some(id) = finished {
                active.retain(|(i, _)| *i != id);
            }
            if let Some(i) = waiting
                .iter()
                .position(|&i| capacity(&d, &jobs[i], active.len(), &active).is_none())
            {
                let idx = waiting.remove(i);
                active.push(((idx + 1) as u64, jobs[idx].clone()));
                started.push(idx + 1);
            }
            assert!(active.len() <= 2);
        }
        assert_eq!(started, [1, 3, 2, 5, 4, 6]);
    }
    #[test]
    fn folder_file_and_git_revision_require_review() {
        let root = std::env::temp_dir().join(format!("shelbay-version-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("assets")).unwrap();
        let path = root.join("assets/file.cs");
        fs::write(&path, "old").unwrap();
        let mut d = Draft::new(root.to_str().unwrap().into(), &Value::Null);
        d.fields[2] = "Assets".into();
        let before = versions(&d).unwrap();
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        fs::write(&path, "new").unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(time)
            .unwrap();
        assert!(before.verify(&d, "").unwrap_err().contains("Dosya"));
        review::git(&root, &["init", "-q"]).unwrap();
        let commit = [
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "--no-gpg-sign",
            "-qm",
            "test",
        ];
        review::git(&root, &commit).unwrap();
        let git_before = versions(&d).unwrap();
        git_before
            .verify(&d, git_before.head.as_ref().unwrap())
            .unwrap();
        review::git(&root, &commit).unwrap();
        assert!(git_before.verify(&d, "").unwrap_err().contains("Git"));
        d.isolated = true;
        let mut missing = d.clone();
        missing.project = root.join("assets").to_string_lossy().into_owned();
        let mut ready = vec![(Record::default(), Value::Null); 2];
        assert!(create_worktrees(&mut ready, &[d, missing], 1).is_err());
        let retained = &ready[0].0;
        assert!(Path::new(&retained.tree).join(".git").is_file());
        assert!(ready[1].0.tree.is_empty());
        guard::cleanup(&root, Path::new(&retained.tree), &retained.base).unwrap();
        let expected = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(root.file_name().unwrap());
        assert_eq!(root.canonicalize().unwrap(), expected);
        fs::remove_dir_all(expected).unwrap();
    }
    #[test]
    fn dependent_jobs_wait_for_success_and_application() {
        assert!(dependency(false, Some(0), false, false).is_some());
        assert!(dependency(true, Some(1), false, false).is_some());
        assert!(dependency(true, None, false, false).is_some());
        assert!(dependency(true, Some(0), true, false).is_some());
        assert_eq!(dependency(true, Some(0), true, true), None);
        assert_eq!(dependency(true, Some(0), false, false), None);
    }
}

#[cfg(test)]
pub(crate) async fn probe_dispatch(this: &gpui::WeakEntity<Native>, cx: &mut gpui::AsyncApp) {
    let prior = this
        .update(cx, |v, cx| {
            assert!(Path::new(&v.project()).ends_with("ShelbayFixture"));
            recovery::probe_restart(v, cx);
            let prior = (
                v.sessions.len(),
                v.profile.clone(),
                std::mem::take(&mut v.jobs),
            );
            let python = v.profile["cli"]["Ollama"].clone();
            v.profile["cli"]["Codex"] = python.clone();
            v.profile["roles"]["review"]["cli"] = json!(["Codex", "Ollama"]);
            // Occupy the second PTY ID so one real start succeeds and its peer fails.
            v.call(
                "start",
                json!([
                    v.seq + 2,
                    v.project(),
                    "Probe",
                    ["-I", "-u", "probe.py"],
                    python,
                    true,
                    true
                ]),
            )
            .unwrap();
            fs::write(
                "exec",
                "import sys\nsys.stdin.read()\nopen('once','x').close()",
            )
            .unwrap();
            let mut d = Draft::new(v.project(), &v.profile);
            d.target("Codex", &v.profile);
            d.extra.insert("Ollama".into(), "probe".into());
            d.fields[0] = "probe-ok".into();
            v.show_draft(d, cx);
            v.submit(cx);
            v.submit(cx);
            assert!(v.jobs.busy);
            prior
        })
        .unwrap();
    let start = Instant::now();
    while this
        .update(cx, |v, _| {
            v.jobs.busy || v.sessions[prior.0..].iter().any(|s| !s.ended)
        })
        .unwrap()
    {
        assert!(start.elapsed() < Duration::from_secs(10));
        cx.background_executor()
            .timer(Duration::from_millis(10))
            .await;
    }
    this.update(cx, |v, cx| {
        assert_eq!(v.sessions.len(), prior.0 + 1, "{}", v.status);
        assert!(Path::new("once").exists());
        assert_eq!(v.sessions[prior.0].shell.code, Some(0));
        v.seq += 1;
        v.call("stop", json!([v.seq])).unwrap();
        v.close_term(prior.0, cx);
        let retry = v
            .jobs
            .drafts
            .iter()
            .filter(|d| !d.fields[0].is_empty())
            .collect::<Vec<_>>();
        assert_eq!(retry.len(), 1);
        assert!(retry[0].cli == "Ollama" && retry[0].extra.is_empty());
        v.jobs.current = v
            .jobs
            .drafts
            .iter()
            .position(|d| !d.fields[0].is_empty())
            .unwrap();
        let root = PathBuf::from(v.project());
        assert!(!root.join(".git").exists());
        review::git(&root, &["init", "-q"]).unwrap();
        review::git(
            &root,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=probe@example.invalid",
                "commit",
                "--allow-empty",
                "--no-gpg-sign",
                "-qm",
                "probe",
            ],
        )
        .unwrap();
        v.jobs.drafts[v.jobs.current].fields[2] = "TODO.md".into();
        v.jobs.queue.paused = true;
        v.enqueue(None, cx);
        v.enqueue(None, cx);
        assert_eq!(v.jobs.queue.len(), 1);
    })
    .unwrap();
    while this
        .update(cx, |v, _| v.jobs.queue.items[0].versions.is_none())
        .unwrap()
    {
        assert!(start.elapsed() < Duration::from_secs(12));
        cx.background_executor()
            .timer(Duration::from_millis(10))
            .await;
    }
    for cancel in [false, true] {
        this.update(cx, |v, cx| {
            v.jobs.queue.paused = false;
            // A stopped process still owns its declared file until the PTY ends.
            let running = &mut v.sessions[1];
            let old = std::mem::take(&mut running.job);
            running.job = Record {
                cli: "Ollama".into(),
                stopping: true,
                files: vec!["todo.md".into()],
                ..Default::default()
            };
            assert!(v.wait_reason(&v.jobs.queue.items[0]).is_some());
            v.sessions[1].ended = true;
            assert!(v.wait_reason(&v.jobs.queue.items[0]).is_none());
            v.sessions[1].ended = false;
            v.sessions[1].job = old;
            v.jobs.queue.items[0].task.isolated = true;
            v.pump_jobs(cx);
            let id = v.jobs.queue.starting.unwrap();
            if cancel {
                v.jobs.queue.remove(id).unwrap();
            } else {
                v.jobs.queue.paused = true;
            }
        })
        .unwrap();
        while this
            .update(cx, |v, _| v.jobs.queue.starting.is_some())
            .unwrap()
        {
            assert!(start.elapsed() < Duration::from_secs(15));
            cx.background_executor()
                .timer(Duration::from_millis(10))
                .await;
        }
        this.update(cx, |v, _| {
            assert_eq!(v.sessions.len(), prior.0);
            assert_eq!(v.jobs.queue.empty(), cancel);
            let entry = v
                .changes
                .entries
                .pop()
                .expect("unstarted checkout should be visible");
            assert_eq!(entry.project, v.project());
            assert!(entry.label.contains("Başlatılmadı"));
            guard::cleanup(
                Path::new(&entry.project),
                Path::new(&entry.tree),
                &entry.base,
            )
            .unwrap();
            if !cancel {
                v.jobs.queue.items[0].task.isolated = false;
            }
        })
        .unwrap();
    }
    this.update(cx, |v, cx| {
        v.profile = prior.1;
        v.jobs = prior.2;
        v.sync_tools(cx);
        v.select(0, cx);
    })
    .unwrap();
}

#[cfg(test)]
impl Native {
    pub(crate) fn queue_probe(&mut self, task: &str, after_last: bool, cx: &mut Context<Self>) {
        let project = self.project();
        let after = after_last.then(|| {
            After::Pending(
                self.jobs
                    .queue
                    .items
                    .iter()
                    .rev()
                    .find(|p| p.task.project == project)
                    .expect("probe requires queued parent")
                    .id,
            )
        });
        let mut draft = Draft::new(project, &self.profile);
        draft.target("Ollama", &self.profile);
        draft.fields[0] = task.into();
        draft.fields[1] = "probe".into();
        self.jobs.current = self.jobs.drafts.len();
        self.jobs.drafts.push(draft);
        self.enqueue(after, cx);
    }
}
