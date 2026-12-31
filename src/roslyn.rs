use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::windows::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

static SERVER: Mutex<Option<Worker>> = Mutex::new(None);
static REVISION: AtomicU64 = AtomicU64::new(0);

pub fn supersede(revision: u64) {
    REVISION.fetch_max(revision, Ordering::Relaxed);
}

fn stale(revision: Option<u64>) -> bool {
    revision.is_some_and(|r| r < REVISION.load(Ordering::Relaxed))
}

struct Worker {
    child: Child,
    send: mpsc::Sender<String>,
    lines: mpsc::Receiver<String>,
}

impl Worker {
    fn start(dll: &Path) -> Result<Self, String> {
        let mut child = Command::new("dotnet.exe")
            .creation_flags(0x08000000)
            .arg(dll)
            .arg("--server")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Roslyn · {e}"))?;
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let (send, requests) = mpsc::channel::<String>();
        let (reply, lines) = mpsc::channel();
        // Bound both the pipe write and the response wait from the caller's side.
        std::thread::spawn(move || {
            for line in requests {
                if writeln!(input, "{line}").is_err() || input.flush().is_err() {
                    break;
                }
            }
        });
        std::thread::spawn(move || {
            loop {
                let mut result = String::new();
                if !matches!(output.read_line(&mut result),Ok(n) if n>0)
                    || reply.send(result).is_err()
                {
                    break;
                }
            }
        });
        Ok(Self { child, send, lines })
    }

    fn exchange(&self, message: &Value, revision: Option<u64>) -> Result<Value, String> {
        self.send
            .send(message.to_string())
            .map_err(|_| "Roslyn bağlantısı kapandı")?;
        let start = Instant::now();
        let mut cancelled = false;
        let response =
            loop {
                match self.lines.recv_timeout(Duration::from_millis(40)) {
                    Ok(line) => break line,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Err(
                        "Roslyn kapandı · .NET 11 ve .local/check/Check.dll dosyasını kontrol et"
                            .into(),
                    ),
                    Err(_) if start.elapsed() >= Duration::from_secs(45) => {
                        return Err("Roslyn yanıt süresi aşıldı".into());
                    }
                    Err(_) => {}
                }
                if !cancelled && stale(revision) {
                    self.send
                        .send("cancel".into())
                        .map_err(|_| "Roslyn bağlantısı kapandı")?;
                    cancelled = true;
                }
            };
        serde_json::from_str(&response).map_err(|e| format!("Roslyn yanıtı · {e}"))
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn shutdown() {
    if let Ok(mut worker) = SERVER.try_lock() {
        worker.take();
    }
}

pub fn check(root: &Path, file: &str, request: Value) -> Result<Value, String> {
    editor_check(root, file, request, None)
}

pub fn editor_check(
    root: &Path,
    file: &str,
    request: Value,
    revision: Option<u64>,
) -> Result<Value, String> {
    if let Some(r) = revision {
        supersede(r);
    }
    let msg = json!({"root":root,"file":file,"request":request});
    let mut server = SERVER.lock().map_err(|_| "Roslyn durumu okunamadı")?;
    if stale(revision) {
        return Err("Roslyn isteği yenilendi".into());
    }
    if server
        .as_mut()
        .is_some_and(|w| !matches!(w.child.try_wait(), Ok(None)))
    {
        *server = None;
    }
    if server.is_none() {
        *server = Some(Worker::start(Path::new(".local/check/Check.dll"))?);
    }
    match server.as_ref().unwrap().exchange(&msg, revision) {
        Ok(_) if stale(revision) => Err("Roslyn isteği yenilendi".into()),
        Ok(mut reply) if reply["result"].is_object() => Ok(reply["result"].take()),
        Ok(reply) => Err(reply["serviceError"]
            .as_str()
            .unwrap_or("Geçersiz Roslyn yanıtı")
            .into()),
        Err(e) => {
            *server = None;
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_editor_requests_do_not_cancel_validation() {
        supersede(3);
        supersede(2);
        assert!(stale(Some(2)));
        assert!(!stale(Some(3)));
        assert!(!stale(None));
    }
    #[test]
    #[ignore = "Requires the built .local/check/Check.dll and .NET 11"]
    fn persistent_buffer_cache_and_recovery() {
        let mut root = Path::new(env!("CARGO_MANIFEST_DIR"));
        if root.ends_with("native") {
            root = root.parent().unwrap();
        }
        let service = Worker::start(&root.join(".local/check/Check.dll")).unwrap();
        let call = |file: &str, source: &str| {
            service.exchange(&json!({"root":root,"file":file,"request":{"buffer":source,"op":"diagnostics"}}),None).unwrap()
        };
        let file = "roslyn/Program.cs";
        assert!(
            call(file, "class A{}")["result"]["issues"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert_eq!(call(file, "class A{}")["TreeHits"], 1);
        service.exchange(&json!({"root":root.join("roslyn"),"file":"Program.cs","request":{"buffer":"class A{}"}}),None).unwrap();
        assert_eq!(call(file, "class A{}")["TreeHits"], 1);
        assert!(call("../bad.cs", "")["serviceError"].is_string());
        let changed = call(file, "class A{");
        assert_eq!(changed["TreeHits"], 0);
        assert!(!changed["result"]["issues"].as_array().unwrap().is_empty());
    }
}
