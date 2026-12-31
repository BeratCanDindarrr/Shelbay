//! CoplayDev stdio bridge. A new TCP session evicts other clients, so reuse ours.
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpStream},
    path::{Path, PathBuf},
    time::Duration,
};

const HELLO: &[u8] = b"WELCOME UNITY-MCP 1 FRAMING=1\n";
const MAX_FRAME: u64 = 8 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(3);

fn same(path: &str, expected: &Path) -> bool {
    let p = Path::new(path);
    if !p.is_absolute() {
        return false;
    }
    #[cfg(windows)]
    if !matches!(p.components().next(),Some(std::path::Component::Prefix(prefix)) if matches!(prefix.kind(),std::path::Prefix::Disk(_)|std::path::Prefix::VerbatimDisk(_)))
    {
        return false;
    }
    p.canonicalize().is_ok_and(|v| v == expected)
}

fn discover(root: &Path) -> Result<u16, String> {
    let home = env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .ok_or("Kullanıcı dizini bulunamadı")?;
    let assets = root
        .join("Assets")
        .canonicalize()
        .map_err(|_| "Unity Assets dizini bulunamadı")?;
    let mut candidates = Vec::new();
    for record in fs::read_dir(PathBuf::from(home).join(".unity-mcp"))
        .map_err(|_| "Unity MCP durum dizini bulunamadı")?
        .flatten()
    {
        let name = record.file_name();
        let name = name.to_string_lossy();
        let live = name.starts_with("unity-mcp-status");
        if !name.ends_with(".json") || !(live || name.starts_with("unity-mcp-port")) {
            continue;
        }
        let Ok(meta) = record.metadata() else {
            continue;
        };
        if !meta.is_file() || meta.len() > 131072 {
            continue;
        }
        let Ok(data) = fs::read_to_string(record.path()) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<Value>(data.trim_start_matches('\u{feff}')) else {
            continue;
        };
        if !v["project_path"].as_str().is_some_and(|p| same(p, &assets)) {
            continue;
        }
        if let Some(port) = v["unity_port"]
            .as_u64()
            .and_then(|p| u16::try_from(p).ok())
            .filter(|p| *p != 0)
        {
            candidates.push((live, meta.modified().ok(), port));
        }
    }
    candidates
        .into_iter()
        .max()
        .map(|(_, _, p)| p)
        .ok_or("Bu proje için Unity MCP bağlantısı yok".into())
}

fn connect(port: u16) -> io::Result<TcpStream> {
    let mut stream = TcpStream::connect_timeout(
        &(Ipv4Addr::LOCALHOST, port).into(),
        Duration::from_millis(500),
    )?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    stream.set_nodelay(true)?;
    handshake(&mut stream)?;
    Ok(stream)
}
fn handshake(stream: &mut impl Read) -> io::Result<()> {
    let mut hello = [0; HELLO.len()];
    stream.read_exact(&mut hello)?;
    if hello != HELLO {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Unity MCP FRAMING=1 bekleniyor",
        ));
    }
    Ok(())
}

fn request(stream: &mut (impl Read + Write), command: &str, params: Value) -> io::Result<Value> {
    let data = json!({"type":command,"params":params}).to_string();
    let mut frame = Vec::with_capacity(8 + data.len());
    frame.extend_from_slice(&(data.len() as u64).to_be_bytes());
    frame.extend_from_slice(data.as_bytes());
    stream.write_all(&frame)?;
    let mut size = [0; 8];
    stream.read_exact(&mut size)?;
    let n = u64::from_be_bytes(size);
    if !(1..=MAX_FRAME).contains(&n) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Unity MCP mesaj boyutu geçersiz",
        ));
    }
    let mut bytes = vec![0; n as usize];
    stream.read_exact(&mut bytes)?;
    let mut response: Value = serde_json::from_slice(&bytes)?;
    let result = &response["result"];
    if response["status"] != "success" || result["success"] != true {
        let error = [&response["error"], &result["error"], &result["message"]]
            .into_iter()
            .find_map(Value::as_str)
            .unwrap_or("Unity MCP isteği başarısız");
        return Err(io::Error::other(format!("{command} · {error}")));
    }
    Ok(response["result"]["data"].take())
}

fn read_console(s: &mut (impl Read + Write)) -> io::Result<Vec<Value>> {
    let initial = request(
        s,
        "read_console",
        json!({"action":"get","count":100,"types":["all"],"format":"detailed","includeStacktrace":true}),
    )?;
    let mut items = initial
        .as_array()
        .ok_or_else(|| io::Error::other("Unity günlük listesi eksik"))?;
    let page;
    if items.len() == 100 {
        // Coplay stops counting at the page end. A distant cursor counts all entries without returning history.
        let probe = request(
            s,
            "read_console",
            json!({"action":"get","cursor":2147483646,"pageSize":1,"types":["all"]}),
        )?;
        let total = probe["total"]
            .as_u64()
            .ok_or_else(|| io::Error::other("Unity günlük sayısı eksik"))?;
        if total != 100 {
            page = request(
                s,
                "read_console",
                json!({"action":"get","cursor":total.saturating_sub(100),"pageSize":100,"types":["all"],"format":"detailed","includeStacktrace":true}),
            )?;
            items = page["items"]
                .as_array()
                .ok_or_else(|| io::Error::other("Unity günlük listesi eksik"))?;
        }
    }
    Ok(items.iter().rev().take(100).map(|item|{
  let kind=match item["type"].as_str().unwrap_or("").to_ascii_lowercase().as_str(){
   "error"|"assert"|"exception"=>"error","warning"=>"warning",_=>"log"
  };
  json!({"kind":kind,"message":item["message"].as_str().unwrap_or_default(),"stack":item["stackTrace"].as_str().unwrap_or_default(),"file":item["file"].as_str().unwrap_or_default(),"line":item["line"].as_u64().unwrap_or_default()})
 }).collect())
}

#[derive(Debug, PartialEq)]
pub enum Extra {
    Hierarchy { parent: Option<i64>, cursor: usize },
    Start(&'static str),
    Progress(String),
}

fn query(stream: &mut (impl Read + Write), state: &Value, op: &Extra) -> io::Result<Value> {
    match op {
        Extra::Hierarchy { parent, cursor } => {
            let page = request(
                stream,
                "manage_scene",
                json!({
                    "action":"get_hierarchy","parent":parent,"cursor":cursor,
                    "pageSize":50,"includeTransform":true
                }),
            )?;
            if !page["items"].is_array() {
                return Err(io::Error::other("Hierarchy yanıtı eksik"));
            }
            Ok(page)
        }
        Extra::Start(mode) => {
            if !matches!(*mode, "EditMode" | "PlayMode")
                || state["editor"]["play_mode"]["is_playing"] != false
                || state["editor"]["play_mode"]["is_changing"] == true
                || state["compilation"]["is_compiling"] != false
                || state["tests"]["is_running"] != false
                || state["tests"]["current_job_id"].is_string()
            {
                return Err(io::Error::other(
                    "Test için Unity Edit modunda ve boşta olmalı",
                ));
            }
            let job = request(
                stream,
                "run_tests",
                json!({"mode":mode,"includeFailedTests":true}),
            )?;
            if job["job_id"].as_str().is_none_or(str::is_empty) || job["status"] != "running" {
                return Err(io::Error::other(
                    "Test kimliği alınamadı. Unity Test Runner’ı kontrol et.",
                ));
            }
            Ok(job)
        }
        Extra::Progress(id) => {
            let job = request(
                stream,
                "get_test_job",
                json!({"job_id":id,"includeFailedTests":true}),
            )?;
            if id.is_empty()
                || job["job_id"].as_str() != Some(id.as_str())
                || !matches!(
                    job["status"].as_str(),
                    Some("running" | "failed" | "succeeded")
                )
            {
                return Err(io::Error::other("Unity test kimliği veya durumu geçersiz"));
            }
            Ok(job)
        }
    }
}

fn run(
    stream: &mut (impl Read + Write),
    root: &Path,
    console: bool,
    action: Option<&str>,
    extra: Option<&Extra>,
) -> io::Result<Value> {
    let info = request(stream, "get_project_info", json!({}))?;
    if !info["projectRoot"].as_str().is_some_and(|p| same(p, root)) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Unity MCP proje yolu eşleşmiyor",
        ));
    }
    let state = request(stream, "get_editor_state", json!({}))?;
    let get = |v: &Value| {
        v.as_bool()
            .ok_or_else(|| io::Error::other("Unity durumu eksik"))
    };
    let mode = &state["editor"]["play_mode"];
    let playing = get(&mode["is_playing"])?;
    let paused = get(&mode["is_paused"])?;
    let compiling = get(&state["compilation"]["is_compiling"])?;
    let entries = if console {
        read_console(stream)?
    } else {
        vec![]
    };
    if action.is_some() && (extra.is_some() || state["tests"]["is_running"] == true) {
        return Err(io::Error::other("Test sırasında oynatma değiştirilemez"));
    }
    if let Some(op) = action {
        match op {
            "play" if compiling => return Err(io::Error::other("Unity derleme yapıyor")),
            "play" if !playing => {
                request(stream, "manage_editor", json!({"action":"play"}))?;
            }
            "stop" if playing => {
                request(stream, "manage_editor", json!({"action":"stop"}))?;
            }
            "pause" | "resume" if !playing => {
                return Err(io::Error::other("Unity Play modunda değil"));
            }
            "pause" | "resume" if paused != (op == "pause") => {
                request(stream, "manage_editor", json!({"action":"pause"}))?;
            }
            "step" if playing && paused => {
                request(
                    stream,
                    "execute_menu_item",
                    json!({"menu_path":"Edit/Step"}),
                )?;
            }
            "step" => return Err(io::Error::other("Adım için önce oyunu duraklat")),
            "play" | "stop" | "pause" | "resume" => {}
            _ => return Err(io::Error::other("Geçersiz Unity komutu")),
        }
    }
    // A mode change can reload the Unity domain; report the last measured snapshot until the next poll.
    let mut result = json!({"playing":playing,"paused":paused,"compiling":compiling,"entries":entries,
        "scene":state["editor"]["active_scene"],"tests":state["tests"],"instance":state["unity"]["instance_id"],
        "projectRoot":info["projectRoot"]});
    if let Some(extra) = extra {
        match query(stream, &state, extra) {
            Ok(data) => result["extra"] = data,
            Err(e) if e.kind() == io::ErrorKind::Other => {
                result["extra_error"] = json!(e.to_string())
            }
            Err(e) => return Err(e),
        }
    }
    Ok(result)
}

fn ensure_idle(table: &[u32], port: u16) -> Result<(), String> {
    // MIB_TCPTABLE_OWNER_PID contains a count followed by 6 DWORDs per IPv4 row.
    let (&count, rows) = table.split_first().ok_or("TCP tablosu bo?")?;
    let mut rows = rows.chunks_exact(6);
    if count as usize > rows.len() {
        return Err("TCP tablosu eksik".into());
    }
    let mut listening = false;
    for row in rows.by_ref().take(count as usize) {
        if row[1].to_ne_bytes() != Ipv4Addr::LOCALHOST.octets()
            || u16::from_be(row[2] as u16) != port
        {
            continue;
        }
        match row[0] {
            2 => listening = true,   // LISTEN
            1 | 6 | 7 | 9..=12 => {} // CLOSED, FIN_WAIT, CLOSING, LAST_ACK, TIME_WAIT, DELETE_TCB
            _ => {
                return Err(
                    "Unity MCP ba?ka bir istemciye ba?l?. Mevcut ba?lant? korunuyor.".into(),
                );
            }
        }
    }
    if !listening {
        return Err("Unity MCP yerel dinleyicisi bulunamad?".into());
    }
    Ok(())
}

fn check_port(port: u16) -> Result<(), String> {
    #[link(name = "iphlpapi")]
    unsafe extern "system" {
        fn GetExtendedTcpTable(
            table: *mut u32,
            size: *mut u32,
            sort: i32,
            family: u32,
            class: i32,
            reserved: u32,
        ) -> u32;
    }
    const AF_INET: u32 = 2;
    const TCP_TABLE_OWNER_PID_ALL: i32 = 5;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    let mut data = vec![0u32; 4096];
    for _ in 0..4 {
        let mut bytes = (data.len() * size_of::<u32>()) as u32;
        // SAFETY: data is DWORD-aligned and bytes is its exact writable capacity.
        let status = unsafe {
            GetExtendedTcpTable(
                data.as_mut_ptr(),
                &mut bytes,
                0,
                AF_INET,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            )
        };
        match status {
            0 => return ensure_idle(&data, port),
            ERROR_INSUFFICIENT_BUFFER if bytes <= 16 * 1024 * 1024 => {
                data.resize((bytes as usize).div_ceil(4), 0)
            }
            _ => {
                return Err(format!(
                    "Unity MCP ? TCP durumu do?rulanamad? ? Windows {status}"
                ));
            }
        }
    }
    Err("TCP tablosu de?i?ti. Yenile?ye bas.".into())
}

pub struct Client {
    dir: PathBuf,
    stream: TcpStream,
}
impl Client {
    pub fn connect(root: &Path) -> Result<Self, String> {
        let dir = root.canonicalize().map_err(|e| e.to_string())?;
        let port = discover(&dir)?;
        check_port(port)?;
        let stream = connect(port).map_err(|e| format!("Unity MCP · {e}"))?;
        Ok(Self { dir, stream })
    }
    pub fn poll(
        &mut self,
        console: bool,
        action: Option<&str>,
        extra: Option<&Extra>,
    ) -> io::Result<Value> {
        let mut state = run(&mut self.stream, &self.dir, console, action, extra)?;
        state["endpoint"] = json!(self.stream.peer_addr()?.to_string());
        Ok(state)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    struct Wire {
        input: io::Cursor<Vec<u8>>,
        calls: Vec<String>,
    }
    impl Read for Wire {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            self.input.read(b)
        }
    }
    impl Write for Wire {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            assert_eq!(
                u64::from_be_bytes(b[..8].try_into().unwrap()) as usize,
                b.len() - 8
            );
            let msg: Value = serde_json::from_slice(&b[8..])?;
            self.calls.push(msg["type"].as_str().unwrap().into());
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    fn mock(input: Vec<Value>) -> Wire {
        let mut raw = HELLO.to_vec();
        for data in input {
            let frame =
                json!({"status":"success","result":{"success":true,"data":data}}).to_string();
            raw.extend_from_slice(&(frame.len() as u64).to_be_bytes());
            raw.extend_from_slice(frame.as_bytes());
        }
        let mut w = Wire {
            input: io::Cursor::new(raw),
            calls: vec![],
        };
        handshake(&mut w).unwrap();
        w
    }
    pub(crate) fn replay_console(entries: Value) -> Vec<Value> {
        let mut wire=mock(vec![entries]);
        let out=read_console(&mut wire).unwrap();
        assert_eq!(wire.calls,["read_console"]);
        out
    }
    #[test]
    fn wrong_project_fails_closed() {
        let mut c = mock(vec![json!({"projectRoot":"not-an-absolute-project"})]);
        let path = env::current_dir().unwrap().canonicalize().unwrap();
        assert!(run(&mut c, &path, true, Some("play"), None).is_err());
        assert_eq!(c.calls, ["get_project_info"]);
    }
    #[test]
    fn console_and_pause_guard() {
        let path = env::current_dir().unwrap().canonicalize().unwrap();
        let mut c = mock(vec![
            json!({"projectRoot":path}),
            json!({"editor":{"play_mode":{"is_playing":true,"is_paused":true}},"compilation":{"is_compiling":false}}),
            json!([{"type":"Warning","message":"old"},{"type":"Exception","message":"new","line":33,"stackTrace":"trace"}]),
        ]);
        let result = run(&mut c, &path, true, Some("pause"), None).unwrap();
        assert_eq!(result["entries"][0]["kind"], "error");
        assert_eq!(result["entries"][0]["line"], 33);
        assert_eq!(
            c.calls,
            ["get_project_info", "get_editor_state", "read_console"]
        );
    }
    #[test]
    fn test_job_is_started_once_and_polled_by_id() {
        let path = env::current_dir().unwrap().canonicalize().unwrap();
        let project = json!({"projectRoot":path});
        let state = json!({"editor":{"play_mode":{"is_playing":false,"is_paused":false}},
            "compilation":{"is_compiling":false},"tests":{"is_running":false}});
        for mode in ["EditMode", "PlayMode"] {
            let mut c = mock(vec![
                project.clone(),
                state.clone(),
                json!({"job_id":"abc","status":"running","mode":mode}),
                project.clone(),
                state.clone(),
                json!({"job_id":"abc","status":"succeeded"}),
            ]);
            let started = run(&mut c, &path, false, None, Some(&Extra::Start(mode))).unwrap();
            assert_eq!(started["extra"]["mode"], mode);
            let result = run(
                &mut c,
                &path,
                false,
                None,
                Some(&Extra::Progress("abc".into())),
            )
            .unwrap();
            assert_eq!(result["extra"]["status"], "succeeded");
            assert_eq!(
                c.calls,
                [
                    "get_project_info",
                    "get_editor_state",
                    "run_tests",
                    "get_project_info",
                    "get_editor_state",
                    "get_test_job"
                ]
            );
        }
        let mut c = mock(vec![
            project.clone(),
            state.clone(),
            json!({"items":[{"instanceID":-18}]}),
        ]);
        let result = run(
            &mut c,
            &path,
            false,
            None,
            Some(&Extra::Hierarchy {
                parent: Some(7),
                cursor: 50,
            }),
        )
        .unwrap();
        assert_eq!(result["extra"]["items"][0]["instanceID"], -18);
        assert_eq!(c.calls.last().unwrap(), "manage_scene");
        let mut c = mock(vec![json!({"projectRoot":"wrong"})]);
        assert!(run(&mut c, &path, false, None, Some(&Extra::Start("EditMode"))).is_err());
        assert_eq!(c.calls, ["get_project_info"]);
    }
    #[test]
    fn busy_editor_and_unknown_test_results_fail_closed() {
        let mut c = mock(vec![json!({"job_id":"wrong","status":"succeeded"})]);
        let state = json!({"editor":{"play_mode":{"is_playing":false}},
            "compilation":{"is_compiling":false},"tests":{"is_running":true}});
        assert!(query(&mut c, &state, &Extra::Start("PlayMode")).is_err());
        assert!(c.calls.is_empty());
        assert!(query(&mut c, &state, &Extra::Progress("abc".into())).is_err());
    }
    #[test]
    fn oversized_frame_rejected() {
        let mut c = mock(vec![]);
        c.input
            .get_mut()
            .extend_from_slice(&(MAX_FRAME + 1).to_be_bytes());
        assert_eq!(
            request(&mut c, "get_project_info", json!({}))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
    #[test]
    fn refuse_occupied_port() {
        let ip = u32::from_ne_bytes(Ipv4Addr::LOCALHOST.octets());
        let port = 6400u16.to_be() as u32;
        let mut data = [2, 2, ip, port, 0, 0, 55, 7, ip, port, ip, 0, 55];
        assert!(ensure_idle(&data, 6400).is_ok());
        assert!(ensure_idle(&data[..7], 6400).is_err());
        assert!(ensure_idle(&data, 6401).is_err());
        for state in [3, 4, 5, 8, 100] {
            data[7] = state;
            assert!(ensure_idle(&data, 6400).is_err());
        }
    }
    #[test]
    fn native_table_finds_local_listener() {
        let socket = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        check_port(socket.local_addr().unwrap().port()).unwrap();
    }
}
