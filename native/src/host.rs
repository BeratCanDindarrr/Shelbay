//! Development supervisor. The host owns the PTYs until the final UI exits.
use crate::backend::{Backend, Sink};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, BufRead, BufReader, Write},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant, SystemTime},
};

const BUILD: &str = "native/target/debug/newterminal-native.exe";
const DEBOUNCE: Duration = Duration::from_millis(500);

fn sources() -> Vec<(PathBuf, SystemTime, u64)> {
    let mut files = vec![
        PathBuf::from("native/Cargo.toml"),
        PathBuf::from("native/build.rs"),
        PathBuf::from("native/shelbay.rc"),
        PathBuf::from("icons/shelbay.ico"),
        PathBuf::from("tools/Unity/Editor/NewTerminalGameView.cs"),
        PathBuf::from("src/backend.rs"),
        PathBuf::from("src/usage.rs"),
        PathBuf::from("src/roslyn.rs"),
        PathBuf::from("src/index.rs"),
        PathBuf::from("src/loopback.rs"),
    ];
    if let Ok(dir) = fs::read_dir("native/src") {
        files.extend(
            dir.flatten()
                .map(|entry| entry.path())
                .filter(|p| p.extension().is_some_and(|ext| ext == "rs")),
        );
    }
    files.sort();
    files
        .into_iter()
        .filter_map(|path| {
            let meta = path.metadata().ok()?;
            Some((path, meta.modified().ok()?, meta.len()))
        })
        .collect()
}

// Windows locks a running executable. Never run the watched Cargo artifact in place.
struct Generation(PathBuf);

impl Generation {
    fn copy(number: u64) -> io::Result<Self> {
        let path =
            env::current_dir()?.join(format!(".newTerminal-{}-{number}.exe", std::process::id()));
        let mut src = fs::File::open(BUILD)?;
        let mut dst = fs::File::create_new(&path)?;
        let file = Self(path);
        let copied = io::copy(&mut src, &mut dst);
        drop(dst);
        copied?;
        Ok(file)
    }
}

impl Drop for Generation {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

enum Control {
    Output,
    Disconnected,
    Request(u64, String, Value),
    Exit(u64),
    Built(io::Result<Generation>),
    Status(String),
}

fn build(number: u64) -> io::Result<Generation> {
    let result = Command::new("cargo")
        .creation_flags(0x08000000)
        .args([
            "build",
            "--offline",
            "--locked",
            "--manifest-path",
            "native/Cargo.toml",
            "--bin",
            "newterminal-native",
        ])
        .output()?;
    if !result.status.success() {
        let log = String::from_utf8_lossy(&result.stderr);
        let problem = log
            .lines()
            .find(|s| s.starts_with("error"))
            .or_else(|| log.lines().last())
            .unwrap_or("Cargo hata döndürdü");
        return Err(io::Error::other(
            problem.chars().take(220).collect::<String>(),
        ));
    }
    Generation::copy(number)
}

type Stamps = Vec<(PathBuf, SystemTime, u64)>;

// Poll metadata only. On a settled change, read only files whose stamps differ.
fn changed(
    before: &Stamps,
    now: &Stamps,
    cached: &mut BTreeMap<PathBuf, Vec<u8>>,
) -> io::Result<bool> {
    let mut updates = Vec::new();
    for stamp in now {
        let path = &stamp.0;
        if before
            .binary_search_by(|(name, _, _)| name.cmp(path))
            .ok()
            .is_some_and(|i| before[i] == *stamp)
        {
            continue;
        }
        let content = fs::read(path)?;
        if cached.get(path) != Some(&content) {
            updates.push((path.clone(), content));
        }
    }
    let different = !updates.is_empty() || cached.len() != now.len();
    if different {
        cached.retain(|path, _| now.binary_search_by(|(name, _, _)| name.cmp(path)).is_ok());
        cached.extend(updates);
    }
    Ok(different)
}

fn watch(tx: mpsc::Sender<Control>) {
    let mut previous = sources();
    let mut cache = BTreeMap::new();
    let mut settled = Vec::new();
    if changed(&settled, &previous, &mut cache).is_ok() {
        settled = previous.clone();
    }
    let mut dirty = None;
    let mut number = 0;
    loop {
        thread::sleep(Duration::from_millis(250));
        let current = sources();
        if current != previous {
            previous = current;
            dirty = Some(Instant::now());
        }
        if dirty.is_some_and(|t| t.elapsed() >= DEBOUNCE) {
            let Ok(different) = changed(&settled, &previous, &mut cache) else {
                dirty = Some(Instant::now());
                continue;
            };
            settled = previous.clone();
            dirty = None;
            if !different {
                continue;
            }
            number += 1;
            if tx
                .send(Control::Status("Değişiklikler derleniyor…".into()))
                .is_err()
            {
                break;
            }
            let result = build(number);
            if tx.send(Control::Built(result)).is_err() {
                break;
            }
        }
    }
}

struct Client {
    id: u64,
    child: Child,
    pipe: mpsc::SyncSender<Value>,
    started: Instant,
    // Keep the executable until its process has exited (Windows file lock).
    _file: Option<Generation>,
}
impl Client {
    fn send(&self, frame: Value) -> io::Result<()> {
        self.pipe
            .send(frame)
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "Arayüz bağlantısı kapandı"))
    }
    fn resume(&self, reason: &str) -> io::Result<()> {
        self.send(json!(["resume"]))?;
        self.send(json!(["status", format!("Önceki arayüz etkin · {reason}")]))
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

fn launch(
    id: u64,
    file: Option<Generation>,
    initial: Value,
    tx: mpsc::Sender<Control>,
) -> io::Result<Client> {
    let exe = env::current_exe()?;
    let path = file
        .as_ref()
        .map_or(exe.as_path(), |generation| generation.0.as_path());
    let mut child = Command::new(path)
        .args(["--client", "--managed"])
        .args(env::args().filter(|a| a == "--bridge-test"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let (pipe, frames) = mpsc::sync_channel(128);
    // The replacement may fail before reading a large snapshot. Keep the watchdog responsive.
    let failed = tx.clone();
    thread::spawn(move || {
        for value in frames {
            if send(&mut stdin, &value).is_err() {
                let _ = failed.send(Control::Exit(id));
                break;
            }
        }
    });
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok((key, args)) = serde_json::from_str::<(String, Value)>(&line) {
                if tx.send(Control::Request(id, key, args)).is_err() {
                    return;
                }
            }
        }
        let _ = tx.send(Control::Exit(id));
    });
    let client = Client {
        id,
        child,
        pipe,
        started: Instant::now(),
        _file: file,
    };
    client.send(initial)?;
    Ok(client)
}

fn send(pipe: &mut impl Write, value: &Value) -> io::Result<()> {
    let mut frame = serde_json::to_vec(value)?;
    frame.push(b'\n');
    pipe.write_all(&frame)
}

fn dispatch(
    backend: Option<&Arc<Backend>>,
    sink: &Sink,
    key: &str,
    args: Value,
    notices: &mut Vec<Value>,
) {
    let Some(backend) = backend else {
        if matches!(key, "start" | "input" | "resize" | "stop")
            && let Err(e) = crate::reload::send(key, &args)
        {
            notices.push(json!(["status", e]));
        }
        return;
    };
    let call = |cmd: &str, data: Value| backend.call(cmd, data, sink.clone());
    let id = args[0].as_u64();
    let result = match key {
        "start" => call("init", json!([])).and_then(|_| call("start", args)),
        "input" | "resize" | "stop" => call(key, args),
        _ => return,
    };
    if let Err(e) = result {
        if key == "start"
            && let Some(id) = id
        {
            notices.push(json!([id, format!("{e}\r\n")]));
            notices.push(json!([id, null]));
        }
        notices.push(json!(["status", e.to_string()]));
    }
}

fn supervise(backend: Option<&Arc<Backend>>, initial: Value) -> io::Result<()> {
    let (tx, controls) = mpsc::channel();
    let wake = tx.clone();
    let (events, sink) = crate::stream::Queue::new(move || {
        let _ = wake.send(Control::Output);
    });
    if let Some(backend) = backend {
        backend
            .call("init", json!([]), sink.clone())
            .map_err(|e| io::Error::other(e.to_string()))?;
    } else {
        // Upgrade a pre-handoff dev session without taking ownership of its live PTYs.
        // The legacy host stays in deferred mode while this supervisor replaces the UI.
        let forward = sink.clone();
        let closed = tx.clone();
        thread::spawn(move || {
            for line in io::stdin().lock().lines().map_while(Result::ok) {
                let Ok(frame) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if frame[0] == "reload" {
                    if crate::reload::send("defer", &Value::Null).is_err() {
                        break;
                    }
                } else if frame[0].is_u64() {
                    forward(frame);
                }
            }
            let _ = closed.send(Control::Disconnected);
        });
    }
    let mut generation = 0;
    let mut active = launch(generation, None, initial, tx.clone())?;
    let watcher = tx.clone();
    thread::spawn(move || watch(watcher));
    let mut next = None;
    let mut requested = None;
    let mut pending: Option<Client> = None;
    let mut retired: Vec<(Client, Instant)> = Vec::new();
    let mut staged: Vec<(String, Value)> = Vec::new();
    let mut notices = Vec::new();
    let mut deferred = false;
    let mut stalled = None;
    loop {
        retired.retain_mut(|(client, t)| {
            t.elapsed() < Duration::from_secs(5) && client.child.try_wait().ok().flatten().is_none()
        });
        if pending
            .as_ref()
            .is_some_and(|p| p.started.elapsed() > Duration::from_secs(20))
        {
            pending = None;
            staged.clear();
            active.resume("Yeni pencere zamanında hazır olmadı")?;
        }
        if pending.is_none() && requested.is_none() {
            for notice in notices.drain(..) {
                active.send(notice)?
            }
            for _ in 0..16 {
                let Some(event) = stalled.take().or_else(|| events.pop()) else {
                    break;
                };
                match active.pipe.try_send(event) {
                    Ok(()) => (),
                    Err(mpsc::TrySendError::Full(event)) => {
                        stalled = Some(event);
                        break;
                    }
                    Err(mpsc::TrySendError::Disconnected(_)) => {
                        return Err(io::Error::other("Arayüz bağlantısı kapandı"));
                    }
                }
            }
            if stalled.is_none() && !deferred && next.is_some() {
                active.send(json!(["handoff"]))?;
                active.send(json!(["reload"]))?;
                requested = next.take();
            }
        }
        let control = match controls.recv_timeout(Duration::from_millis(if stalled.is_some() {
            2
        } else if pending.is_none() && requested.is_none() && events.pending() {
            0
        } else {
            250
        })) {
            Ok(c) => c,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => return Ok(()),
        };
        match control {
            Control::Output => continue,
            Control::Disconnected => return Ok(()),
            Control::Status(msg) => notices.push(json!(["status", msg])),
            Control::Built(Err(e)) => {
                next = None;
                notices.push(json!(["status", format!("Derleme başarısız · {e}")]));
            }
            Control::Built(Ok(file)) => next = Some(file),
            Control::Exit(id) if id == active.id => return Ok(()),
            Control::Exit(id) if pending.as_ref().is_some_and(|p| p.id == id) => {
                pending = None;
                staged.clear();
                active.resume("Yeni pencere başlatılamadı")?;
            }
            Control::Request(id, key, args) if pending.as_ref().is_some_and(|p| p.id == id) => {
                if key == "ready" {
                    let mut client = pending.take().unwrap();
                    if client.child.try_wait()?.is_some() {
                        staged.clear();
                        active.resume("Yeni pencere erken kapandı")?;
                        continue;
                    }
                    let old = std::mem::replace(&mut active, client);
                    let _ = old.send(json!(["retire"]));
                    retired.push((old, Instant::now()));
                    for (cmd, data) in staged.drain(..) {
                        dispatch(backend, &sink, &cmd, data, &mut notices)
                    }
                } else if matches!(key.as_str(), "start" | "input" | "resize" | "stop") {
                    staged.push((key, args));
                }
            }
            Control::Request(id, key, args)
                if id == active.id && key == "input" && pending.is_some() =>
            {
                dispatch(backend, &sink, &key, args, &mut notices)
            }
            Control::Request(id, key, args) if id == active.id && pending.is_none() => {
                match key.as_str() {
                    "defer" if requested.is_some() => {
                        let file = requested.take();
                        if next.is_none() {
                            next = file
                        }
                        deferred = true
                    }
                    "retry" => deferred = false,
                    "snapshot" if requested.is_some() => {
                        generation += 1;
                        match launch(generation, requested.take(), args, tx.clone()) {
                            Ok(client) => pending = Some(client),
                            Err(e) => active.resume(&e.to_string())?,
                        }
                    }
                    _ => dispatch(backend, &sink, &key, args, &mut notices),
                }
            }
            // Exit and any late PTY traffic from a retired generation are harmless.
            _ => {}
        }
    }
}

pub fn upgrade(snapshot: Value) -> io::Result<()> {
    supervise(None, snapshot)
}
pub fn run() -> io::Result<()> {
    let backend = Arc::new(Backend::default());
    let result = supervise(Some(&backend), Value::Null);
    backend.shutdown();
    result
}

#[test]
fn one_frame_per_line() {
    let frames = [
        json!({"sessions":[{"id":7, "buffer":"satır\niki\r\n"}]}),
        json!([7, "\u{1b}[32mOK\n"]),
        json!([7, null]),
        json!(["reload"]),
    ];
    let mut bytes = Vec::new();
    for value in &frames {
        send(&mut bytes, value).unwrap();
    }
    let actual = bytes
        .as_slice()
        .lines()
        .map(|line| serde_json::from_str::<Value>(&line.unwrap()).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(actual, frames);
}

#[test]
fn watcher_ignores_touches_and_detects_same_size_edits() {
    let path = env::temp_dir().join(format!(
        "newterminal-watch-{}-{}.rs",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let stamp = |second| {
        vec![(
            path.clone(),
            SystemTime::UNIX_EPOCH + Duration::from_secs(second),
            3,
        )]
    };
    let mut cache = BTreeMap::new();
    let empty = Vec::new();
    fs::write(&path, b"abc").unwrap();
    assert!(changed(&empty, &stamp(1), &mut cache).unwrap());
    assert!(!changed(&stamp(1), &stamp(2), &mut cache).unwrap());
    fs::write(&path, b"def").unwrap();
    assert!(changed(&stamp(2), &stamp(3), &mut cache).unwrap());
    fs::remove_file(&path).unwrap();
    assert!(changed(&stamp(3), &empty, &mut cache).unwrap());
    assert!(cache.is_empty());
}
