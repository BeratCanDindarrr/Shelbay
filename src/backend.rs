#[path = "index.rs"]
mod index;
use crate::usage;
#[path = "loopback.rs"]
#[allow(dead_code)]
pub(crate) mod loopback;
#[path = "roslyn.rs"]
pub(crate) mod roslyn;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env, fs,
    io::{Read, Write},
    os::windows::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{ChildStdin, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub type Sink = Arc<dyn Fn(Value) + Send + Sync>;
#[derive(Default)]
pub struct Backend {
    projects: Mutex<Vec<PathBuf>>,
    commands: Mutex<HashMap<String, PathBuf>>,
    terms: Mutex<HashMap<u64, ChildStdin>>,
    saves: Mutex<()>,
    index: Mutex<index::Index>,
}
fn cmd(exe: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut c = Command::new(exe);
    c.creation_flags(0x08000000);
    c
}
fn base() -> PathBuf {
    env::current_dir().expect("workspace unavailable")
}
fn settings() -> PathBuf {
    base().join(".local/folders.json")
}
fn known() -> Result<Vec<PathBuf>> {
    paths(&settings())
}
fn paths(path: &Path) -> Result<Vec<PathBuf>> {
    match fs::read(path) {
        Ok(data) => Ok(serde_json::from_slice(&data)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e.into()),
    }
}
fn set_listed(file: &Path, path: &Path, listed: bool) -> Result<()> {
    let mut dirs = paths(file)?;
    let matches = |p: &PathBuf| p.as_os_str().eq_ignore_ascii_case(path.as_os_str());
    if dirs.iter().any(matches) == listed {
        return Ok(());
    }
    if listed {
        dirs.push(path.to_owned())
    } else {
        dirs.retain(|p| !matches(p))
    }
    let tmp = file.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec(&dirs)?)?;
    fs::rename(tmp, file)?;
    Ok(())
}
fn visibility(path: &Path, show: bool) -> Result<()> {
    fs::create_dir_all(".local")?;
    let _lock = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .share_mode(0)
        .open(".local/folders.lock")?;
    if show {
        set_listed(&settings(), path, true)?;
    }
    set_listed(
        &settings().with_file_name("hidden-projects.json"),
        path,
        !show,
    )
}
#[test]
fn hidden_project_keeps_its_files() {
    let dir = env::temp_dir().join(format!("shelbay-folders-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let hidden = dir.join("hidden.json");
    let data = dir.join("TODO.md");
    fs::write(&data, "ok").unwrap();
    set_listed(&hidden, &dir, true).unwrap();
    assert_eq!(paths(&hidden).unwrap(), [dir.clone()]);
    set_listed(&hidden, &dir, false).unwrap();
    assert!(paths(&hidden).unwrap().is_empty());
    assert_eq!(fs::read_to_string(&data).unwrap(), "ok");
    fs::remove_file(data).unwrap();
    fs::remove_file(hidden).unwrap();
    fs::remove_dir(dir).unwrap();
}
fn describe(p: &Path) -> Value {
    let version =
        fs::read_to_string(p.join("ProjectSettings/ProjectVersion.txt")).unwrap_or_default();
    let kind = if !version.is_empty() {
        "Unity"
    } else if p.join("package.json").exists() {
        "Web"
    } else {
        "Genel"
    };
    json!({"id":p,"name":p.file_name().unwrap_or_default().to_string_lossy(),"version":version.split_whitespace().nth(1).unwrap_or(""),"kind":kind,"guide":p.join("AGENTS.md").is_file()})
}
fn scan(dir: &Path, level: u8, projects: &mut Vec<PathBuf>) {
    if level > 0
        && [
            "ProjectSettings/ProjectVersion.txt",
            "package.json",
            "pyproject.toml",
            "Cargo.toml",
        ]
        .iter()
        .any(|s| dir.join(s).is_file())
    {
        projects.push(dir.to_owned());
        return;
    }
    if level >= 2 {
        return;
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for e in entries.flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir())
                && !e.file_name().to_string_lossy().starts_with('.')
            {
                scan(&e.path(), level + 1, projects)
            }
        }
    }
}
pub(crate) const TEXT_LIMIT: u64 = 512_000;
pub(crate) fn source(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some(
            "cs" | "js"
                | "jsx"
                | "ts"
                | "tsx"
                | "css"
                | "html"
                | "mjs"
                | "cjs"
                | "rs"
                | "py"
                | "md"
                | "markdown"
                | "txt"
                | "text"
                | "json"
                | "asset"
                | "so"
                | "yaml"
                | "yml"
                | "xml"
                | "toml"
                | "csv"
        )
    )
}

pub(crate) fn picture(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|v| v.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "bmp" | "webp" | "tga" | "gif" | "tiff" | "dds")
    )
}

fn unity_data(file: &Path) -> bool {
    file.extension()
        .is_some_and(|v| v.eq_ignore_ascii_case("asset") || v.eq_ignore_ascii_case("so"))
}

pub(crate) fn read_text(file: &Path) -> Result<String> {
    let body = fs::read_to_string(file).map_err(|e| format!("UTF-8 metin okunamadı · {e}"))?;
    if body.contains('\0')
        || unity_data(file) && !body.trim_start_matches('\u{feff}').starts_with("%YAML ")
    {
        return Err("Yalnızca metin biçimindeki Unity YAML dosyaları destekleniyor".into());
    }
    Ok(body)
}

fn scalar(v: &str) -> bool {
    !v.is_empty()
        && v != "-"
        && v == v.trim()
        && !v.starts_with(['&', '*', '!', '|', '>', '@', '%', '?', '\u{60}'])
        && !v.starts_with("- ")
        && !v.contains(['{', '}', '[', ']', '#', ':', '"', '\'', '\t', '\r', '\n'])
}

// Unity writes sequence markers at the same indentation as the list key.
#[derive(Default)]
pub(crate) struct UnityFields<'a> {
    groups: Vec<(usize, &'a str, usize)>,
}

impl<'a> UnityFields<'a> {
    pub(crate) fn next(&mut self, line: &'a str) -> Option<(&'a str, &'a str)> {
        let text = line.trim_start_matches(' ');
        let indent = line.len() - text.len();
        if text.is_empty() || text.starts_with('#') {
            return None;
        }
        let item = text.strip_prefix("- ");
        while self
            .groups
            .last()
            .is_some_and(|&(depth, _, _)| depth > indent || depth == indent && item.is_none())
        {
            self.groups.pop();
        }
        let depth = if item.is_some() { indent + 2 } else { indent };
        if indent < 2 || depth != self.groups.len() * 2 + 2 {
            return None;
        }
        if item.is_some() {
            self.groups.last_mut()?.2 += 1;
        }
        let value = item.unwrap_or(text);
        let Some((key, tail)) = value.split_once(':').filter(|(key, _)| {
            !key.is_empty() && key.chars().all(|c| c.is_alphanumeric() || c == '_')
        }) else {
            return item.map(|v| ("", v));
        };
        if key.starts_with("m_") || matches!(key, "references" | "fileID" | "guid" | "rid") {
            return None;
        }
        if tail.trim().is_empty() {
            self.groups.push((depth, key, 0));
            return None;
        }
        Some((key, tail.strip_prefix(' ')?))
    }

    pub(crate) fn parents(&self) -> impl Iterator<Item = (&'a str, usize)> + '_ {
        self.groups.iter().map(|&(_, key, index)| (key, index))
    }
}

fn components(value: &str) -> Option<Vec<&str>> {
    let mut keys = Vec::new();
    for part in value.strip_prefix('{')?.strip_suffix('}')?.split(", ") {
        let (key, number) = part.split_once(": ")?;
        if !number.parse::<f32>().ok()?.is_finite() {
            return None;
        }
        keys.push(key);
    }
    matches!(
        keys.as_slice(),
        ["x", "y"]
            | ["x", "y", "z"]
            | ["x", "y", "z", "w"]
            | ["r", "g", "b", "a"]
            | ["x", "y", "width", "height"]
    )
    .then_some(keys)
}

pub(crate) fn unity_editable(from: &str, to: &str) -> bool {
    scalar(from) && scalar(to) || components(from).is_some_and(|keys| components(to) == Some(keys))
}
pub(crate) fn validate_edit(file: &Path, original: &str, body: &str) -> Result<()> {
    if file
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("AGENTS.md"))
    {
        return Err("AGENTS.md salt okunur".into());
    }
    if body.contains('\0') {
        return Err("İkili veri kaydedilemez".into());
    }
    if file
        .extension()
        .is_some_and(|v| v.eq_ignore_ascii_case("json"))
    {
        serde_json::from_str::<Value>(body.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("Geçersiz JSON · {e}"))?;
    }
    if unity_data(file) {
        let invalid = "Unity YAML · Yalnızca mevcut basit alanların değerlerini değiştir. Kimlik ve referanslar korunur.";
        if !original
            .trim_start_matches('\u{feff}')
            .starts_with("%YAML ")
            || original.lines().count() != body.lines().count()
        {
            return Err(invalid.into());
        }
        let mut fields = UnityFields::default();
        for (i, (old, new)) in original.lines().zip(body.lines()).enumerate() {
            let field = fields.next(old);
            if old != new {
                let allowed = field.is_some_and(|(_, from)| {
                    new.strip_prefix(&old[..old.len() - from.len()])
                        .is_some_and(|to| unity_editable(from, to))
                });
                if !allowed {
                    return Err(format!("Satır {} · {invalid}", i + 1).into());
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn inside(root: &Path, name: &str) -> Result<PathBuf> {
    let file = Path::new(name);
    if !source(file)
        || file
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        || name.contains(':')
        || file
            .components()
            .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
    {
        return Err("Desteklenmeyen dosya".into());
    }
    let path = root.join(file).canonicalize()?;
    if !source(&path)
        || path.strip_prefix(root.canonicalize()?).map_or(true, |rel| {
            rel.components()
                .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
        })
        || !path.is_file()
        || path.metadata()?.len() > TEXT_LIMIT
    {
        return Err("Proje dışında veya 500 KB sınırı aşıldı".into());
    }
    Ok(path)
}
pub fn save(file: &Path, original: &str, body: &str) -> Result<()> {
    if body.len() as u64 > TEXT_LIMIT {
        return Err("500 KB sınırı aşıldı".into());
    }
    let tmp = file.with_extension(format!("newterminal-{}.tmp", std::process::id()));
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    let result = (|| -> Result<()> {
        output.write_all(body.as_bytes())?;
        output.sync_all()?;
        drop(output);
        let mut current = String::new();
        let mut guard = fs::OpenOptions::new()
            .read(true)
            .share_mode(1 | 4)
            .open(file)?;
        guard.read_to_string(&mut current)?;
        if current != original {
            return Err("Dosya diskte değişti. Yeniden aç veya değişiklikleri kopyala.".into());
        }
        if guard.metadata()?.permissions().readonly() {
            return Err("Salt okunur dosya".into());
        }
        fs::rename(&tmp, file)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
fn text(args: &Value, i: usize) -> Result<&str> {
    args[i].as_str().ok_or_else(|| "Metin bekleniyor".into())
}
fn number(args: &Value, i: usize) -> Result<u64> {
    args[i].as_u64().ok_or_else(|| "Sayı bekleniyor".into())
}
fn quote(x: &str) -> String {
    format!("'{}'", x.replace('\'', "''"))
}
fn powershell() -> PathBuf {
    PathBuf::from(env::var_os("SystemRoot").unwrap())
        .join("System32/WindowsPowerShell/v1.0/powershell.exe")
}
fn direct_launch(child: &mut Command, name: &str, args: &Value) -> Result<bool> {
    let Some(path) = args[4].as_str().map(Path::new) else {
        return Ok(false);
    };
    let worker = name == "Görev"
        && path
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("newterminal-worker.exe"));
    let integrated = name == "PowerShell" && path == powershell() && args[5] == true;
    if !worker && !integrated {
        return Ok(false);
    }
    let argv = args[3].as_array().ok_or("CLI parametreleri")?;
    if worker
        && (args[5] != true
            || argv.len() != 1
            || !argv[0].as_str().is_some_and(|s| {
                s.len() == 32
                    && s.bytes()
                        .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
            }))
    {
        return Err("Geçersiz görev bileti".into());
    }
    if !path.is_absolute() || !path.is_file() {
        return Err("CLI bulunamadı".into());
    }
    child.arg(path);
    for arg in argv {
        child.arg(arg.as_str().ok_or("CLI parametresi")?);
    }
    Ok(true)
}
impl Backend {
    fn project(&self, args: &Value, i: usize) -> Result<PathBuf> {
        let p = PathBuf::from(text(args, i)?);
        if !self.projects.lock().unwrap().contains(&p) {
            return Err("Kayıtsız proje".into());
        }
        Ok(p)
    }
    fn init(&self) -> Result<Value> {
        let dir = base();
        let root = dir.parent().unwrap_or(&dir);
        let mut projects = known()?;
        projects.retain(|p| p.is_dir());
        scan(root, 0, &mut projects);
        projects.push(dir.clone());
        let hidden = paths(&settings().with_file_name("hidden-projects.json")).unwrap_or_default();
        projects.sort();
        projects.dedup();
        let list = projects
            .iter()
            .map(|p| {
                let mut item = describe(p);
                if hidden
                    .iter()
                    .any(|h| h.as_os_str().eq_ignore_ascii_case(p.as_os_str()))
                {
                    item["hidden"] = json!(true);
                }
                item
            })
            .collect::<Vec<_>>();
        *self.projects.lock().unwrap() = projects;
        let mut commands = self.commands.lock().unwrap();
        commands.insert("PowerShell".into(), powershell());
        let orchestra = root.join("OrchestraSystem/.venv/Scripts");
        if orchestra.join("orchestra.exe").is_file() {
            commands.insert("Orchestra".into(), orchestra.join("orchestra.exe"));
        }
        let path = env::var_os("PATH").unwrap_or_default();
        for (name, cli) in [
            ("Codex", "codex"),
            ("Antigravity", "agy"),
            ("Gemini", "gemini"),
            ("Ollama", "ollama"),
            ("Claude", "claude"),
        ] {
            if let Some(p) = env::split_paths(&path)
                .filter(|p| p.is_absolute())
                .flat_map(|p| ["exe", "cmd", "bat"].map(|ext| p.join(format!("{cli}.{ext}"))))
                .find(|p| p.is_file())
            {
                commands.insert(name.into(), p);
            }
        }
        Ok(json!({"projects":list,"commands":*commands,"orchestra":orchestra.join("python.exe")}))
    }
    pub fn call(self: &Arc<Self>, key: &str, args: Value, send: Sink) -> Result<Value> {
        match key {
            "init" => return self.init(),
            "hide_project" => {
                visibility(&self.project(&args, 0)?, false)?;
            }
            "add" => {
                let result=cmd(powershell()).args(["-NoProfile","-STA","-Command",r#"[Console]::OutputEncoding=[Text.Encoding]::UTF8; Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.FolderBrowserDialog; if($d.ShowDialog() -eq "OK"){$d.SelectedPath}"#]).output()?;
                if !result.status.success() {
                    return Err("Klasör seçilemedi".into());
                }
                let name = std::str::from_utf8(&result.stdout)?.trim();
                if name.is_empty() {
                    return Ok(Value::Null);
                }
                let path = PathBuf::from(name);
                let _guard = self.saves.lock().unwrap();
                visibility(&path, true)?;
                let mut projects = self.projects.lock().unwrap();
                if !projects.contains(&path) {
                    projects.push(path.clone());
                }
                return Ok(describe(&path));
            }
            "usage" => return Ok(usage::usage(&self.project(&args, 0)?)?),
            "files_changed" => {
                let p = self.project(&args, 0)?;
                return Ok(json!(
                    self.index.try_lock().is_ok_and(|index| index.changed(&p))
                ));
            }
            "files" => {
                let p = self.project(&args, 0)?;
                let list = self
                    .index
                    .lock()
                    .map_err(|_| "Dizin okunamadı")?
                    .files(&p, args[1] == true)?;
                return Ok(json!(list));
            }
            "read" | "save" | "check" => {
                let p = self.project(&args, 0)?;
                let f = inside(&p, text(&args, 1)?)?;
                if key == "read" {
                    return Ok(json!(read_text(&f)?));
                }
                if key == "save" {
                    let _guard = self.saves.lock().unwrap();
                    validate_edit(&f, text(&args, 2)?, text(&args, 3)?)?;
                    save(&f, text(&args, 2)?, text(&args, 3)?)?;
                    return Ok(json!(true));
                }
                if f.extension().and_then(|x| x.to_str()) != Some("cs") {
                    return Err("C# dosyası seç".into());
                }
                let req = json!({"buffer":args[2],"op":args[3].as_str().unwrap_or("diagnostics"),"offset":args[4].as_u64().unwrap_or(0),"newName":args[5]});
                return Ok(roslyn::editor_check(
                    &p,
                    text(&args, 1)?,
                    req,
                    args[6].as_u64(),
                )?);
            }
            "comfy" => {
                let port = u16::try_from(number(&args, 0)?)?;
                let url = format!("http://127.0.0.1:{port}");
                loopback::health(port)?;
                cmd("explorer.exe").arg(url).spawn()?;
            }
            "start" => self.start(args, send)?,
            "input" | "resize" | "stop" => {
                let id = number(&args, 0)?;
                let mut terms = self.terms.lock().unwrap();
                if key == "stop" {
                    terms.remove(&id);
                } else if let Some(stdin) = terms.get_mut(&id) {
                    let message = if key == "input" {
                        json!(text(&args, 1)?)
                    } else {
                        json!([number(&args, 1)?, number(&args, 2)?])
                    };
                    writeln!(stdin, "{message}")?;
                }
            }
            _ => return Err("Bilinmeyen komut".into()),
        }
        Ok(Value::Null)
    }
    fn start(self: &Arc<Self>, args: Value, send: Sink) -> Result<()> {
        let id = number(&args, 0)?;
        let p = self.project(&args, 1)?;
        let name = text(&args, 2)?;
        let mut terms = self.terms.lock().unwrap();
        if terms.contains_key(&id) {
            return Err("Oturum zaten açık".into());
        }
        let mut child = cmd(env::current_exe()?.with_file_name("newterminal-pty.exe"));
        child.current_dir(p);
        if args[6] == true {
            child.arg("--managed-tree");
        }
        let direct = direct_launch(&mut child, name, &args)?;
        if !direct {
            child.arg(powershell()).args(["-NoLogo", "-NoProfile"]);
        }
        if !direct && (name != "PowerShell" || args[4].is_string()) {
            let exe = if let Some(custom) = args[4].as_str() {
                PathBuf::from(custom)
            } else {
                self.commands
                    .lock()
                    .unwrap()
                    .get(name)
                    .ok_or("CLI bulunamadı")?
                    .clone()
            };
            if !exe.is_absolute() || !exe.is_file() {
                return Err("CLI bulunamadı".into());
            }
            let mut command = format!("& {}", quote(exe.to_str().ok_or("CLI yolu")?));
            for a in args[3].as_array().ok_or("CLI parametreleri")? {
                command.push(' ');
                command.push_str(&quote(a.as_str().ok_or("CLI parametresi")?));
            }
            if args[5] != true {
                child.arg("-NoExit");
            }
            child.args(["-Command", &command]);
        } else if !direct
            && cfg!(debug_assertions)
            && env::args().any(|arg| arg == "--bridge-test" || arg == "--verify")
        {
            child.args([
                "-NoExit",
                "-Command",
                "Set-PSReadLineOption -HistorySaveStyle SaveNothing",
            ]);
        }
        let mut t = child.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        terms.insert(id, t.stdin.take().unwrap());
        let state = Arc::downgrade(self);
        thread::spawn(move || {
            let mut out = t.stdout.take().unwrap();
            let mut buf = [0; 16384];
            let mut pending = Vec::new();
            while let Ok(n) = out.read(&mut buf) {
                if n == 0 {
                    break;
                }
                pending.extend_from_slice(&buf[..n]);
                let end = match std::str::from_utf8(&pending) {
                    Err(e) if e.error_len().is_none() => e.valid_up_to(),
                    _ => pending.len(),
                };
                if end > 0 {
                    send(json!([id, String::from_utf8_lossy(&pending[..end])]));
                    pending.drain(..end);
                }
            }
            let exit = t.wait().ok().and_then(|s| s.code());
            if let Some(s) = state.upgrade() {
                s.terms.lock().unwrap().remove(&id);
            }
            send(json!([id, null, exit]));
        });
        Ok(())
    }
    pub fn shutdown(&self) {
        roslyn::shutdown();
        self.terms.lock().unwrap().clear()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn launch_worker_and_integrated_shell_without_a_wrapper() {
        let mut cmd = Command::new("newterminal-pty.exe");
        let ps = powershell();
        let setup = json!([
            1,
            ".",
            "PowerShell",
            ["-NoExit", "-EncodedCommand", "test"],
            ps,
            true
        ]);
        assert!(direct_launch(&mut cmd, "PowerShell", &setup).unwrap());
        assert_eq!(cmd.get_args().count(), 4);
        assert!(!direct_launch(&mut cmd, "Claude", &setup).unwrap());
        let dir = env::temp_dir().join(format!("nt-worker-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let exe = dir.join("newterminal-worker.exe");
        fs::File::create_new(&exe).unwrap();
        let mut worker = Command::new("newterminal-pty.exe");
        let mut task = json!([
            1,
            ".",
            "Görev",
            ["0123456789abcdef0123456789abcdef"],
            exe,
            true
        ]);
        assert!(direct_launch(&mut worker, "Görev", &task).unwrap());
        assert_eq!(worker.get_args().count(), 2);
        for bad in [
            json!([]),
            json!(["cmd"]),
            json!(["a", "b"]),
            json!(["0000000000000000000000000000000Z"]),
        ] {
            task[3] = bad;
            assert!(direct_launch(&mut worker, "Görev", &task).is_err());
        }
        fs::remove_file(exe).unwrap();
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn editable_documents() {
        for name in ["a.MD", "a.json", "a.txt", "a.text", "a.asset", "a.so"] {
            assert!(source(Path::new(name)));
        }
        assert!(picture(Path::new("a.PNG")) && !source(Path::new("a.png")));
        let path = Path::new("data.asset");
        let data = "%YAML 1.1\n--- !u!114 &1\nMonoBehaviour:\n  m_Name: Foo\n  speed: 3\n  icon: {fileID: 4}";
        assert!(validate_edit(path, data, &data.replace("speed: 3", "speed: 4")).is_ok());
        for bad in [
            data.replace("Foo", "Bar"),
            data.replace("4}", "5}"),
            data.replace("speed:", "value:"),
        ] {
            assert!(validate_edit(path, data, &bad).is_err());
        }
        assert!(validate_edit(Path::new("a.json"), "{}", "{").is_err());
    }
    #[test]
    fn unity_nested_edits_preserve_structure() {
        let data = "%YAML 1.1\nMonoBehaviour:\n  layers:\n  - name: Tap\n    options:\n      volume: 1\n    offset: {x: 1, y: 2}\n    clip: {fileID: 3}\n  levels:\n  - 7\n  m_Data:\n    id: 9\n  note: |\n    text: A\n";
        let check = |from: &str, to: &str| {
            assert!(data.contains(from));
            validate_edit(Path::new("test.so"), data, &data.replace(from, to)).is_ok()
        };
        assert!(check("Tap", "Tap 2"));
        assert!(check("volume: 1", "volume: 0.5"));
        assert!(check("- 7", "- 10"));
        assert!(check("x: 1", "x: -0.2"));
        for (from, to) in [
            ("x: 1", "z: 2"),
            ("y: 2", "y: NaN"),
            ("fileID: 3", "fileID: 4"),
            ("id: 9", "id: 1"),
            ("text: A", "text: B"),
            ("- 7", "- - 7"),
            ("- name", "- code"),
            ("options:", "hidden:"),
        ] {
            assert!(!check(from, to), "{from}");
        }
    }
    #[test]
    fn atomic_save_preserves_external_changes_and_encoding() {
        let dir = std::env::temp_dir().join(format!("newterminal-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Probe.cs");
        let bom = "\u{feff}class Test {}\r\n";
        fs::write(&file, bom).unwrap();
        let path = inside(&dir, "Probe.cs").unwrap();
        assert!(inside(&dir, "../Probe.cs").is_err());
        assert!(save(&path, "earlier", "lost").is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), bom);
        let updated = bom.replace("Test", "Example");
        save(&path, bom, &updated).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), updated);
        fs::remove_file(&file).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
