use super::*;
use gpui::{prelude::*, rgb};
use std::{
    fs,
    os::windows::fs::MetadataExt,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};
static SAFE: AtomicBool = AtomicBool::new(false);
pub fn safe_mode() -> bool {
    SAFE.load(Ordering::Relaxed)
}
const BOOT: &str = ".local/starting";
pub struct Boot(Option<fs::File>);
impl Boot {
    pub fn start() -> Self {
        let explicit = std::env::args().any(|a| a == "--safe-mode");
        SAFE.store(explicit, Ordering::Relaxed);
        if std::env::args().any(|a| matches!(a.as_str(), "--client" | "--bridge-test" | "--verify"))
        {
            return Self(None);
        }
        let _ = fs::create_dir_all(".local");
        let Ok(mut file) = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(BOOT)
        else {
            return Self(None);
        };
        if file.try_lock().is_err() {
            return Self(None);
        }
        use std::io::{Read, Seek, Write};
        let mut s = String::new();
        let _ = (&mut file).take(128).read_to_string(&mut s);
        let count = previous(&s);
        SAFE.store(explicit || count >= 2, Ordering::Relaxed);
        let _ = file.rewind();
        let _ = file.set_len(0);
        let _ = write!(file, "{} {}", env!("CARGO_PKG_VERSION"), count + 1);
        Self(Some(file))
    }
}
fn previous(s: &str) -> u32 {
    s.split_once(' ')
        .filter(|(v, _)| *v == env!("CARGO_PKG_VERSION"))
        .and_then(|(_, n)| n.parse::<u32>().ok())
        .unwrap_or(0)
        .min(2)
}
impl Drop for Boot {
    fn drop(&mut self) {
        if !std::thread::panicking()
            && let Some(f) = &self.0
        {
            let _ = f.set_len(0);
        }
    }
}
#[derive(Default)]
pub struct State {
    pub open: bool,
    pub queue: (usize, usize),
    pub started: [Option<Instant>; 5],
    pub elapsed: [Option<Duration>; 5],
    pub profile_error: String,
    last: Option<Instant>,
    checking: bool,
    items: Vec<Item>,
    confirm: Option<(usize, Instant)>,
    message: String,
    scan: u64,
}
#[derive(Clone)]
struct Item {
    path: PathBuf,
    base: Option<String>,
}
fn dead(pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, GetLastError},
        System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    if pid == 0 {
        return false;
    }
    // Access denied is not evidence of an exited owner.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return GetLastError() == ERROR_INVALID_PARAMETER;
        }
        CloseHandle(process);
        false
    }
}
fn dev_pid(name: &str) -> Option<u32> {
    let (pid, n) = name
        .strip_prefix(".newTerminal-")?
        .strip_suffix(".exe")?
        .split_once('-')?;
    n.parse::<u64>().ok()?;
    pid.parse().ok()
}
fn retired(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .and_then(dev_pid)
        .is_some_and(dead)
        && fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.file_attributes() & 0x400 == 0)
}
fn inspect(root: &Path, known: &[String]) -> Vec<Item> {
    let mut items = Vec::new();
    if let Ok(entries) = fs::read_dir(".") {
        for e in entries.flatten() {
            if retired(&e.path()) {
                items.push(Item {
                    path: e.path(),
                    base: None,
                })
            }
        }
    }
    if !root.join(".git").is_dir() {
        return items;
    }
    if let Ok(dir) = fs::read_dir(root.join(".git/worktrees")) {
        for e in dir.flatten() {
            let marker = e.path().join("newterminal-owner");
            if !fs::symlink_metadata(&marker)
                .is_ok_and(|m| m.is_file() && m.len() < 65536 && m.file_attributes() & 0x400 == 0)
            {
                continue;
            }
            let Ok(data) = fs::read_to_string(marker) else {
                continue;
            };
            let mut lines = data.lines();
            let (Some(project), Some(path), Some(base)) =
                (lines.next(), lines.next(), lines.next())
            else {
                continue;
            };
            if root.canonicalize().ok().as_deref() != Some(Path::new(project)) {
                continue;
            }
            let Some(name) = Path::new(path).file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Some(pid) = name
                .strip_prefix(".newterminal-")
                .and_then(|n| n.split('-').next()?.parse().ok())
            else {
                continue;
            };
            if !dead(pid) {
                continue;
            }
            let Some(parent) = root.parent() else {
                continue;
            };
            let tree = parent.join(name);
            if known.iter().any(|p| Path::new(p) == tree)
                || tree.canonicalize().ok().as_deref() != Some(Path::new(path))
            {
                continue;
            }
            items.push(Item {
                path: tree,
                base: Some(base.to_owned()),
            })
        }
    }
    items
}
const LABELS: [&str; 5] = [
    "Roslyn",
    "Dosya dizini",
    "Kullanım",
    "ComfyUI",
    "Klasör seçici",
];
impl Native {
    pub fn toggle_doctor(&mut self, cx: &mut Context<Self>) {
        self.palette = Default::default();
        if self.reveal_tool(crate::tools_dock::DOCTOR, cx) {
            return;
        }
        self.doctor.open = !self.doctor.open;
        if self.doctor.open {
            self.codeview.maximized = false;
            self.doctor.items.clear();
            self.doctor.confirm = None;
            self.doctor.message = "Çalışma alanları taranıyor…".into();
            let root = self.project();
            let known = self
                .changes
                .entries
                .iter()
                .map(|e| e.tree.clone())
                .collect::<Vec<_>>();
            self.doctor.scan += 1;
            let scan = self.doctor.scan;
            let task = cx
                .background_executor()
                .spawn(async move { inspect(Path::new(&root), &known) });
            cx.spawn(async move |this, cx| {
                let items = task.await;
                let _ = this.update(cx, |s, cx| {
                    if scan != s.doctor.scan {
                        return;
                    }
                    s.doctor.message =
                        format!("{} eski dosya veya kayıt dışı çalışma kopyası", items.len());
                    s.doctor.items = items;
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }
    fn remove_retired(&mut self, i: usize, cx: &mut Context<Self>) {
        if !self
            .doctor
            .confirm
            .take()
            .is_some_and(|(n, t)| i == n && t.elapsed() < Duration::from_secs(10))
        {
            self.doctor.confirm = Some((i, Instant::now()));
            self.doctor.message =
                "Yalnız seçtiğin öğeyi kaldırmak için 10 saniye içinde tekrar tıkla".into();
            cx.notify();
            return;
        }
        let Some(item) = self.doctor.items.get(i).cloned() else {
            return;
        };
        let root = self.project();
        let scan = self.doctor.scan;
        self.doctor.items.remove(i);
        self.doctor.message = "Sahiplik ve dosyalar kontrol ediliyor…".into();
        let task = cx.background_executor().spawn(async move {
            if let Some(base) = item.base {
                let pid = item
                    .path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|n| {
                        n.strip_prefix(".newterminal-")?
                            .split('-')
                            .next()?
                            .parse()
                            .ok()
                    });
                if !pid.is_some_and(dead) {
                    return Err("Kopya kullanımda olabilir".into());
                }
                guard::cleanup(Path::new(&root), &item.path, &base)
            } else if retired(&item.path) {
                fs::remove_file(item.path).map_err(|e| e.to_string())
            } else {
                Err("Dosya artık uygun değil".into())
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |v, cx| {
                if v.doctor.scan == scan {
                    v.doctor.message = result.err().unwrap_or_else(|| "Kaldırıldı".into());
                    cx.notify()
                }
            });
        })
        .detach();
    }
    pub fn poll_doctor(&mut self, cx: &mut Context<Self>) {
        let d = &mut self.doctor;
        if d.last
            .is_some_and(|t| t.elapsed() < Duration::from_millis(500))
        {
            return;
        }
        d.last = Some(Instant::now());
        if d.open {
            cx.notify()
        }
        if let Some(i) = d
            .started
            .iter()
            .position(|t| t.is_some_and(|t| t.elapsed() > Duration::from_secs(5)))
        {
            let msg = format!("{} bekleniyor · Doctor", LABELS[i]);
            if self.status != msg {
                self.status = msg;
                cx.notify()
            }
        }
        if !self.finder
            || self.code_search.active()
            || self.task.is_some()
            || d.checking
            || d.started[1].is_some()
        {
            return;
        }
        d.checking = true;
        let root = self.project();
        let b = self.backend.clone();
        let send = self.sender.clone();
        let task = cx.background_executor().spawn(async move {
            b.call("files_changed", json!([root]), send).ok() == Some(json!(true))
        });
        cx.spawn(async move |this, cx| {
            let changed = task.await;
            let _ = this.update(cx, |v, cx| {
                v.doctor.checking = false;
                if changed && v.finder && !v.code_search.active() && v.task.is_none() {
                    v.refresh_files(cx)
                }
            });
        })
        .detach();
    }
}
pub fn panel(v: &Native, cx: &mut Context<Native>) -> gpui::AnyElement {
    let d = &v.doctor;
    let mut body = div()
        .id("health")
        .size_full()
        .overflow_y_scroll()
        .p_3()
        .flex()
        .flex_col()
        .gap_2()
        .text_color(rgb(0xc3d3da))
        .child(
            div()
                .flex()
                .gap_2()
                .child(
                    button("exit-doctor", "Kapat   Esc", true)
                        .on_click(cx.listener(|v, _, _, cx| v.toggle_doctor(cx))),
                )
                .child(format!(
                    "Doctor · {}{}",
                    v.project(),
                    if safe_mode() { " · Güvenli mod" } else { "" }
                )),
        )
        .child(format!(
            "{} açık PTY    ·    {} KiB bekliyor    ·    Oturum başına tepe {} / 512 KiB",
            v.sessions.iter().filter(|s| !s.ended).count(),
            d.queue.0.div_ceil(1024),
            d.queue.1.div_ceil(1024)
        ))
        .child(v.console.doctor())
        .child(if d.profile_error.is_empty() {
            "Profil · Geçerli".to_owned()
        } else {
            format!("Profil · {}", d.profile_error)
        });
    for (i, label) in LABELS.iter().enumerate() {
        let ms = if let Some(t) = d.started[i] {
            format!("{} sn sürüyor", t.elapsed().as_secs())
        } else {
            d.elapsed[i].map_or("—".to_string(), |t| format!("{} ms", t.as_millis()))
        };
        let mut row = div().flex().gap_2().child(format!("{label} · {ms}"));
        if i <= 2 && d.started[i].is_some() {
            row = row.child(button(("stop-read", i), "Sonucu iptal et", false).on_click(
                cx.listener(move |v, _, _, cx| {
                    v.pending_io[i] += 1;
                    v.doctor.started[i] = None;
                    if i == 0 {
                        backend::roslyn::supersede(v.pending_io[i])
                    }
                    v.status = "Bekleyen sonuç iptal edildi".into();
                    cx.notify()
                }),
            ))
        }
        body = body.child(row);
    }
    body = body.child(d.message.clone());
    for (i, item) in d.items.iter().enumerate() {
        body = body.child(
            div()
                .flex()
                .gap_2()
                .child(
                    button(
                        ("remove-retired", i),
                        if d.confirm.is_some_and(|(n, _)| n == i) {
                            "Onayla"
                        } else {
                            "Kaldır"
                        },
                        false,
                    )
                    .on_click(cx.listener(move |v, _, _, cx| v.remove_retired(i, cx))),
                )
                .child(item.path.display().to_string()),
        );
    }
    body.into_any_element()
}
#[test]
fn cleanup_names_and_boot_count() {
    assert_eq!(dev_pid(".newTerminal-25-3.exe"), Some(25));
    for n in [
        "Shelbay.exe",
        ".newTerminal-Dev-1.exe",
        ".newTerminal-25-other.exe",
    ] {
        assert!(dev_pid(n).is_none())
    }
    assert!(!dead(std::process::id()));
    assert_eq!(previous("old 1"), 0);
    assert_eq!(previous(&format!("{} 2", env!("CARGO_PKG_VERSION"))), 2);
}
