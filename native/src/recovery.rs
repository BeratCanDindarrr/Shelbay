use crate::{Native, changes::Entry, jobs::Draft};
use gpui::Context;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Read, Write},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
};

const DIR: &str = ".local/recovery";
const MAX: usize = 2 * 1024 * 1024;
const DISK_MAX: usize = MAX + 4096;
const PROTECTED: &[u8] = b"Shelbay-DPAPI-1\0";

struct Saved {
    disk: Vec<u8>,
    plain: Vec<u8>,
}

#[derive(Default)]
pub struct Recovery {
    saved: BTreeMap<String, Saved>,
    last: Option<Instant>,
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    version: u8,
    project: String,
    drafts: Vec<Draft>,
    entries: Vec<Entry>,
}

pub(crate) fn local(dir: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
        return Err(io::Error::other("Kurtarma klasörü geçersiz"));
    }
    Ok(())
}

fn file_path(project: &str) -> PathBuf {
    let mut h = DefaultHasher::new();
    project.hash(&mut h);
    Path::new(DIR).join(format!("{:016x}.json", h.finish()))
}

fn dpapi(bytes: &[u8], protect: bool) -> io::Result<Vec<u8>> {
    use std::ptr::{null, null_mut};
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes
            .len()
            .try_into()
            .map_err(|_| io::Error::other("Kayıt çok büyük"))?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // DPAPI borrows the input for this call and owns the output until LocalFree.
    unsafe {
        let ok = if protect {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if output.pbData.is_null() {
            return Err(io::Error::other("Boş Windows kurtarma kaydı"));
        }
        let result = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Ok(result)
    }
}

fn encode(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut disk = PROTECTED.to_vec();
    disk.extend(dpapi(bytes, true)?);
    if disk.len() > DISK_MAX {
        return Err(io::Error::other("Kurtarma kaydı çok büyük"));
    }
    Ok(disk)
}

fn persist(
    path: &Path,
    previous: Option<&Saved>,
    next: Option<Vec<u8>>,
) -> io::Result<Option<Saved>> {
    let next = next
        .map(|plain| encode(&plain).map(|disk| Saved { disk, plain }))
        .transpose()?;
    replace(
        path,
        previous.map(|v| v.disk.as_slice()),
        next.as_ref().map(|v| v.disk.as_slice()),
    )?;
    Ok(next)
}

fn decode(disk: &[u8]) -> io::Result<Vec<u8>> {
    let plain = match disk.strip_prefix(PROTECTED) {
        Some(bytes) => dpapi(bytes, false)?,
        None => disk.to_vec(), // Legacy JSON is upgraded only after parsing and checking the project.
    };
    if plain.len() > MAX {
        return Err(io::Error::other("Kurtarma kaydı çok büyük"));
    }
    Ok(plain)
}

fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !meta.is_file() || meta.file_attributes() & 0x400 != 0 || meta.len() > DISK_MAX as u64 {
        return Err(io::Error::other("Geçersiz kurtarma kaydı"));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take((DISK_MAX + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > DISK_MAX {
        return Err(io::Error::other("Kurtarma kaydı çok büyük"));
    }
    Ok(Some(bytes))
}

fn replace(path: &Path, previous: Option<&[u8]>, next: Option<&[u8]>) -> io::Result<()> {
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    lock.try_lock()
        .map_err(|_| io::Error::other("Başka bir pencere kayıt yapıyor"))?;
    if read(path)?.as_deref() != previous {
        return Err(io::Error::other("Başka bir pencerenin kaydı korundu"));
    }
    let Some(next) = next else {
        return fs::remove_file(path);
    };
    let tmp = path.with_extension(format!("{}-{}.tmp", std::process::id(), stamp()));
    let mut out = File::create_new(&tmp)?;
    let result = out.write_all(next).and_then(|_| out.sync_all());
    drop(out);
    let result = result.and_then(|_| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn parse(raw: &[u8], root: &str) -> Result<Snapshot, String> {
    let s: Snapshot = serde_json::from_slice(raw).map_err(|_| "Yerel kayıt okunamadı")?;
    if s.version != 1 || s.project != root || s.drafts.iter().any(|d| d.project != root) {
        return Err("Kayıt sürümü veya proje eşleşmedi".into());
    }
    for e in &s.entries {
        let tree = Path::new(&e.tree);
        if e.project != root
            || e.applied.is_some()
            || tree.parent() != Path::new(root).parent()
            || !tree
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(".newterminal-"))
            || !matches!(e.base.len(), 40 | 64)
            || !e.base.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Err("Geçersiz çalışma alanı kaydı".into());
        }
    }
    Ok(s)
}

impl Native {
    fn recovery_data(&self, root: &str) -> Result<Vec<u8>, String> {
        let drafts = self
            .jobs
            .drafts
            .iter()
            .filter(|d| d.project == root)
            .cloned()
            .map(|mut d| {
                d.parent = 0;
                d.release_images();
                d
            })
            .collect();
        let entries = self
            .changes
            .entries
            .iter()
            .filter(|e| e.project == root)
            .map(|e| {
                // Never persist applied reports, which contain source diffs and binary snapshots.
                let mut label = e.label.clone();
                if e.applied.is_some() && !label.ends_with(" · Uygulandı") {
                    label.push_str(" · Uygulandı");
                }
                Entry {
                    project: e.project.clone(),
                    tree: e.tree.clone(),
                    id: e.id,
                    label,
                    base: e.base.clone(),
                    scope: e.scope.clone(),
                    applied: None,
                }
            })
            .collect();
        let bytes = serde_json::to_vec(&Snapshot {
            version: 1,
            project: root.into(),
            drafts,
            entries,
        })
        .map_err(|e| e.to_string())?;
        if bytes.len() > MAX {
            return Err("Yerel kayıt 2 MiB sınırını aştı".into());
        }
        Ok(bytes)
    }

    pub fn load_recovery(&mut self, restoring: bool) {
        if std::env::args().any(|a| matches!(a.as_str(), "--verify" | "--bridge-test"))
            || local(Path::new(".local")).is_err()
            || local(Path::new(DIR)).is_err()
        {
            return;
        }
        let projects: Vec<_> = self
            .projects
            .iter()
            .filter_map(|p| p["id"].as_str().map(str::to_owned))
            .collect();
        for root in projects {
            if self.recovery.saved.contains_key(&root) {
                continue;
            }
            let disk = match read(&file_path(&root)) {
                Ok(Some(v)) => v,
                Ok(None) => continue,
                Err(e) => {
                    self.status = e.to_string();
                    continue;
                }
            };
            let plain = match decode(&disk) {
                Ok(data) => data,
                Err(e) => {
                    self.status = format!("Windows kurtarma kaydını açamadı · {e}");
                    continue;
                }
            };
            let snapshot = match parse(&plain, &root) {
                Ok(s) => s,
                Err(e) => {
                    self.status = e;
                    continue;
                }
            };
            if restoring {
                // A different window may have saved since the hot-reload handoff.
                if self.recovery_data(&root).as_ref().ok() != Some(&plain) {
                    self.status = "Yerel kayıt farklı · Otomatik kayıt durdu".into();
                    continue;
                }
            } else {
                for mut d in snapshot.drafts {
                    d.parent = 0;
                    self.jobs.drafts.push(d);
                }
                for mut e in snapshot.entries {
                    self.seq += 1;
                    e.id = self.seq;
                    self.changes.entries.push(e);
                }
            }
            self.recovery.saved.insert(root, Saved { disk, plain });
        }
    }
    pub fn recovery_enabled(&self) -> bool {
        self.recovery.saved.contains_key(&self.project())
    }
    pub fn toggle_recovery(&mut self, cx: &mut Context<Self>) {
        let root = self.project();
        let off = self.recovery_enabled();
        self.status = match self.save_recovery(&root, off) {
            Ok(()) if off => "Yerel kayıt kapalı · Bu projenin kurtarma kaydı kaldırıldı".into(),
            Ok(()) => {
                "Yerel kayıt açık · Windows kullanıcısı için şifreli · Geri alma verisi saklanmaz"
                    .into()
            }
            Err(e) => format!("Yerel kayıt · {e}"),
        };
        cx.notify();
    }
    fn save_recovery(&mut self, root: &str, off: bool) -> Result<(), String> {
        let next = if off {
            None
        } else {
            Some(self.recovery_data(root)?)
        };
        let previous = self.recovery.saved.get(root);
        if previous
            .is_some_and(|old| old.disk.starts_with(PROTECTED) && next.as_ref() == Some(&old.plain))
        {
            return Ok(());
        }
        let io = |e: io::Error| e.to_string();
        fs::create_dir_all(".local").map_err(io)?;
        local(Path::new(".local")).map_err(io)?;
        fs::create_dir_all(DIR).map_err(io)?;
        local(Path::new(DIR)).map_err(io)?;
        let next = persist(&file_path(root), previous, next)
            .map_err(|e| format!("Windows korumalı kayıt güncellenemedi · {e}"))?;
        if let Some(saved) = next {
            self.recovery.saved.insert(root.into(), saved);
        } else {
            self.recovery.saved.remove(root);
        }
        Ok(())
    }
    pub fn autosave(&mut self, force: bool) {
        if self.recovery.saved.is_empty()
            || (!force
                && (self.waiting
                    || self
                        .recovery
                        .last
                        .is_some_and(|t| t.elapsed() < Duration::from_secs(2))))
        {
            return;
        }
        self.recovery.last = Some(Instant::now());
        let projects: Vec<_> = self.recovery.saved.keys().cloned().collect();
        for root in projects {
            if let Err(e) = self.save_recovery(&root, false) {
                self.status = format!("Yerel kayıt yapılamadı · {e}");
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn probe_restart(v: &mut Native, cx: &mut Context<Native>) {
    let root = v.project();
    assert!(Path::new(&root).ends_with("ShelbayFixture"));
    let drafts = std::mem::take(&mut v.jobs.drafts);
    let data = serde_json::json!({"project":root,"parent":123,"fields":["probe-ok","probe","",""],"cli":"Ollama","role":"review","isolated":false});
    let legacy = serde_json::json!({"version":1, "project":root, "drafts":[data], "entries":[]});
    fs::create_dir_all(DIR).unwrap();
    replace(&file_path(&root), None, Some(legacy.to_string().as_bytes())).unwrap();
    assert!(!v.recovery_enabled());
    v.load_recovery(false);
    v.load_recovery(false);
    v.pump_jobs(cx);
    assert!(v.recovery_enabled() && !v.jobs.open && !v.jobs.busy);
    assert!(v.jobs.queue.empty() && v.jobs.queue.starting.is_none());
    assert_eq!(v.jobs.drafts.len(), 1);
    assert_eq!(v.jobs.drafts[0].fields[0], "probe-ok");
    assert_eq!(v.jobs.drafts[0].parent, 0);
    v.toggle_recovery(cx);
    assert!(!v.recovery_enabled() && !file_path(&root).exists());
    v.jobs.drafts = drafts;
}

fn stamp() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

pub fn install_panic_log() {
    std::panic::set_hook(Box::new(|info| {
        if fs::create_dir_all(".local").is_err() || local(Path::new(".local")).is_err() {
            return;
        }
        let now = stamp();
        if let Ok(mut f) =
            File::create_new(format!(".local/panic-{now}-{}.log", std::process::id()))
        {
            let line = info.location().map(|l| l.line()).unwrap_or_default();
            let _ = writeln!(
                f,
                "newTerminal {} · unix_ns={now} · {}:{line}\n{}",
                env!("CARGO_PKG_VERSION"),
                info.location().map_or("?", |l| l.file()),
                std::backtrace::Backtrace::force_capture()
            );
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    fn remove_empty_dir(path: &Path) {
        // Windows can report a directory nonempty while a deleted file still has a reader.
        for _ in 0..10 {
            match fs::remove_dir(path) {
                Ok(()) => return,
                Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                Err(e) => panic!("{e}"),
            }
        }
        fs::remove_dir(path).unwrap();
    }
    #[test]
    fn legacy_snapshot_upgrades_or_stays_intact_without_a_windows_user_profile() {
        let root = std::env::temp_dir().join(format!("shelbay-dpapi-{}", stamp()));
        fs::create_dir(&root).unwrap();
        let path = root.join("project.json");
        let data=br#"{"version":1,"project":"demo","drafts":[{"project":"demo","parent":0,"cli":"Codex","role":"review","isolated":false,"fields":["sensitive-text","","",""]}],"entries":[]}"#;
        replace(&path, None, Some(data)).unwrap();
        let old = read(&path).unwrap().unwrap();
        let plain = decode(&old).unwrap();
        assert_eq!(
            parse(&plain, "demo").unwrap().drafts[0].fields[0],
            "sensitive-text"
        );
        let previous = Saved {
            disk: old,
            plain: plain.clone(),
        };
        let saved = match persist(&path, Some(&previous), Some(plain.clone())) {
            Ok(Some(saved)) => {
                assert!(saved.disk.starts_with(PROTECTED));
                assert!(
                    !saved
                        .disk
                        .windows(b"sensitive-text".len())
                        .any(|s| s == b"sensitive-text")
                );
                assert_eq!(decode(&read(&path).unwrap().unwrap()).unwrap(), plain);
                saved
            }
            // Windows sandbox accounts may not have a loaded DPAPI user profile.
            Err(e) if e.raw_os_error() == Some(2) => {
                assert_eq!(dpapi(&plain, true).unwrap_err().raw_os_error(), Some(2));
                assert_eq!(read(&path).unwrap().unwrap(), data);
                assert!(persist(&root.join("new.json"), None, Some(plain)).is_err());
                assert!(!root.join("new.json").exists());
                previous
            }
            Err(e) => panic!("{e}"),
            Ok(None) => panic!("Snapshot removed"),
        };
        let bad = [PROTECTED, b"invalid"].concat();
        fs::write(&path, &bad).unwrap();
        assert!(decode(&read(&path).unwrap().unwrap()).is_err());
        assert!(persist(&path, Some(&saved), None).is_err());
        assert_eq!(fs::read(&path).unwrap(), bad);
        fs::remove_file(path).unwrap();
        fs::remove_file(root.join("project.lock")).unwrap();
        remove_empty_dir(&root);
    }
    #[test]
    fn project_mismatch_fails_closed() {
        let raw = br#"{"version":1,"project":"one","drafts":[],"entries":[]}"#;
        assert!(parse(raw, "one").is_ok());
        assert!(parse(raw, "two").is_err());
        assert_ne!(file_path("one"), file_path("two"));
    }
    #[test]
    fn stale_writer_cannot_overwrite_or_delete() {
        let dir = std::env::temp_dir().join(format!("newterminal-recovery-{}", stamp()));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("test.json");
        replace(&file, None, Some(b"a")).unwrap();
        replace(&file, Some(b"a"), Some(b"b")).unwrap();
        assert!(replace(&file, Some(b"a"), Some(b"x")).is_err());
        assert!(replace(&file, Some(b"a"), None).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"b");
        replace(&file, Some(b"b"), None).unwrap();
        fs::remove_file(file.with_extension("lock")).unwrap();
        remove_empty_dir(&dir);
    }
}
