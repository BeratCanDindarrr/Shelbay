use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .collect()
}

fn build(d: &Value) -> Result<Command, String> {
    let exe = Path::new(d["exe"].as_str().ok_or("Claude CLI eksik")?);
    let cwd = Path::new(d["cwd"].as_str().ok_or("Görev dizini eksik")?);
    if !exe.is_absolute()
        || !cwd.is_absolute()
        || d["input"].as_str().is_none_or(|s| s.trim().is_empty())
    {
        return Err("Claude · Geçersiz görev veya dizin".into());
    }
    let mut cmd = Command::new(exe);
    cmd.current_dir(cwd).args([
        "--print",
        "--verbose",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--permission-mode",
        "manual",
        "--permission-prompt-tool",
        "stdio",
        "--include-hook-events",
        "--strict-mcp-config",
    ]);
    if let Some(model) = d["model"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        if model.starts_with('-') || model.chars().any(char::is_control) {
            return Err("Geçersiz Claude modeli".into());
        }
        cmd.arg("--model").arg(model);
    }
    if !d["limit"].is_null() {
        let limit = d["limit"]
            .as_f64()
            .filter(|v| v.is_finite() && *v > 0.)
            .ok_or("Geçersiz Claude bütçesi")?;
        cmd.arg("--max-budget-usd").arg(limit.to_string());
    }
    let mut ask = vec![
        "Bash",
        "PowerShell",
        "Edit",
        "Write",
        "NotebookEdit",
        "Agent",
    ];
    match d["role"].as_str() {
        Some("main" | "review") => {
            cmd.args(["--tools", "Read,Glob,Grep"]);
        }
        Some("build" | "art") => {
            if !d["mcp"].is_null() {
                let servers = d["mcp"].as_object().ok_or("Geçersiz MCP ayarı")?;
                if !servers.is_empty() {
                    ask.push("mcp__*");
                    cmd.arg("--mcp-config")
                        .arg(json!({"mcpServers":servers}).to_string());
                }
            }
        }
        _ => return Err("Geçersiz Claude rolü".into()),
    }
    cmd.arg("--settings")
        .arg(json!({"permissions":{"ask":ask}}).to_string());
    Ok(cmd)
}

fn send(out: &mut impl Write, msg: Value) -> Result<(), String> {
    writeln!(out, "{msg}")
        .and_then(|_| out.flush())
        .map_err(|e| e.to_string())
}

fn answer(out: &mut impl Write, id: &str, body: Value) -> Result<(), String> {
    send(
        out,
        json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":body}}),
    )
}

fn deny() -> Value {
    json!({"behavior":"deny","message":"newTerminal · İzin verilmedi."})
}

enum Event {
    Frame(Value),
    Line(String),
    Closed,
}

struct Approval {
    id: String,
    input: Value,
    risky: bool,
    second: bool,
}

impl Drop for Approval {
    fn drop(&mut self) {
        println!("NT_RESOLVED");
    }
}

fn notice(name: &str) {
    let tool: String = clean(name).chars().take(90).collect();
    println!("NT_PERMISSION Claude · {tool}");
}

fn result_tokens(frame: &Value) -> Option<(u64, u64)> {
    if frame["type"] != "result" {
        return None;
    }
    let usage = &frame["usage"];
    Some((
        usage["input_tokens"].as_u64()?,
        usage["output_tokens"].as_u64()?,
    ))
}

fn drive(
    d: &Value,
    out: &mut impl Write,
    rx: Receiver<Event>,
    ask: impl Fn(),
) -> Result<(), String> {
    // SDK hooks and permission decisions use this child's private stdio only.
    send(
        out,
        json!({"type":"control_request","request_id":"nt_init","request":{"subtype":"initialize",
        "hooks":{"PermissionRequest":[{"matcher":null,"hookCallbackIds":["nt_request"]}]}}}),
    )?;
    let readonly = matches!(d["role"].as_str(), Some("main" | "review"));
    let mut started = false;
    let mut printed = false;
    let mut warned = false;
    let mut pending: Option<Approval> = None;
    loop {
        let event = if started {
            rx.recv().map_err(|_| "Claude bağlantısı kesildi")?
        } else {
            rx.recv_timeout(Duration::from_secs(60))
                .map_err(|_| "Claude başlatılamadı")?
        };
        let frame = match event {
            Event::Closed => {
                return Err("Claude · Sonuç alınamadı. CLI sürümünü ve oturumu kontrol et.".into());
            }
            Event::Line(line) => {
                let Some(mut a) = pending.take() else {
                    continue;
                };
                let ok = if a.second {
                    line.trim() == "ONAYLA"
                } else {
                    line.trim() == "evet"
                };
                if ok && a.risky && !a.second {
                    println!("İşlem değişiklik yapabilir. İkinci onay için ONAYLA yaz.");
                    a.second = true;
                    pending = Some(a);
                    ask();
                    continue;
                }
                let result = if ok {
                    json!({"behavior":"allow","updatedInput":a.input})
                } else {
                    deny()
                };
                answer(out, &a.id, result)?;
                continue;
            }
            Event::Frame(frame) => frame,
        };
        if let Some((input, output)) = result_tokens(&frame) {
            println!("NT_TOKENS {input} {output}");
        }
        let spent = frame["total_cost_usd"]
            .as_f64()
            .filter(|v| v.is_finite() && *v >= 0.);
        if let Some(usd) = spent {
            println!("NT_COST {usd:.8}");
            if let Some(limit) = d["limit"].as_f64() {
                if usd >= limit {
                    println!("NT_LIMIT {limit} USD");
                    return Err("Claude · Görev bütçesine ulaşıldı".into());
                }
                if !warned && usd >= limit * 0.8 {
                    println!("Claude · Görev bütçesinin en az %80’i kullanıldı.");
                    warned = true;
                }
            }
        }
        match frame["type"].as_str() {
            Some("control_response")
                if !started && frame["response"]["request_id"] == "nt_init" =>
            {
                if frame["response"]["subtype"] != "success" {
                    return Err("Claude · İzin kanalı başlatılamadı".into());
                }
                started = true;
                send(
                    out,
                    json!({"type":"user","session_id":"","parent_tool_use_id":null,
                    "message":{"role":"user","content":d["input"]}}),
                )?;
            }
            Some("control_request") => {
                let id = frame["request_id"]
                    .as_str()
                    .ok_or("Claude · İstek kimliği yok")?;
                let req = &frame["request"];
                match req["subtype"].as_str() {
                    Some("hook_callback") if req["callback_id"] == "nt_request" => {
                        if pending.is_none() {
                            notice(req["input"]["tool_name"].as_str().unwrap_or("Tool"));
                            println!("NT_RESOLVED");
                        }
                        // A hook observation cannot grant any permission.
                        answer(out, id, json!({}))?;
                    }
                    Some("can_use_tool") => {
                        let name = req["tool_name"].as_str().unwrap_or("");
                        let risky = !matches!(name, "Read" | "Glob" | "Grep");
                        if !started
                            || name.is_empty()
                            || !req["input"].is_object()
                            || pending.is_some()
                            || (readonly && risky)
                        {
                            answer(out, id, deny())?;
                            continue;
                        }
                        notice(name);
                        println!("│ {}", clean(&req["input"].to_string()));
                        println!("Bir defalık izin için evet yaz. Diğer yanıtlar reddeder.");
                        pending = Some(Approval {
                            id: id.to_owned(),
                            input: req["input"].clone(),
                            risky,
                            second: false,
                        });
                        ask();
                    }
                    _ => send(
                        out,
                        json!({"type":"control_response","response":{"subtype":"error","request_id":id,"error":"Unsupported request"}}),
                    )?,
                }
            }
            Some("control_cancel_request")
                if pending
                    .as_ref()
                    .is_some_and(|a| frame["request_id"] == a.id) =>
            {
                return Err("Claude · İzin isteği iptal edildi".into());
            }
            Some("assistant") => {
                for block in frame["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] == "text"
                        && let Some(text) = block["text"].as_str()
                    {
                        for line in text.lines() {
                            println!("│ {}", clean(line));
                        }
                        printed = true;
                    }
                }
            }
            Some("result") => {
                if let Some(q) = pending.take() {
                    answer(out, &q.id, deny())?;
                    return Err("Claude · İzin isteği yanıtlanmadan oturum sonlandı".into());
                }
                if frame["subtype"] == "error_max_budget_usd" {
                    println!("NT_LIMIT Claude USD");
                    return Err("Claude · Bütçe sınırı".into());
                }
                if !printed || frame["is_error"] == true {
                    for line in frame["result"].as_str().unwrap_or("").lines() {
                        println!("│ {}", clean(line));
                    }
                }
                if frame["subtype"] != "success" || frame["is_error"] == true {
                    return Err("Claude · Görev tamamlanamadı".into());
                }
                if spent.is_none() {
                    println!("Claude · USD tutarı bildirilmedi.");
                }
                return Ok(());
            }
            _ => {}
        }
    }
}

pub fn run(data: &Value) -> Result<(), String> {
    let mut child = build(data)?
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut input = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let (tx, rx) = mpsc::sync_channel(32);
    let stream = tx.clone();
    thread::spawn(move || {
        loop {
            let mut line = String::new();
            if (&mut reader)
                .take(16 * 1024 * 1024)
                .read_line(&mut line)
                .is_err()
                || !line.ends_with('\n')
            {
                break;
            }
            let Ok(v) = serde_json::from_str(&line) else {
                break;
            };
            if stream.send(Event::Frame(v)).is_err() {
                return;
            }
        }
        let _ = stream.send(Event::Closed);
    });
    let result = drive(data, &mut input, rx, || {
        let tx = tx.clone();
        thread::spawn(move || {
            let mut line = String::new();
            if io::stdin().read_line(&mut line).is_err() {
                line.clear()
            }
            let _ = tx.send(Event::Line(line));
        });
    });
    drop(input);
    let _ = child.kill();
    let _ = child.wait();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_report_complete_result_counts() {
        let mut frame = json!({"type":"assistant","usage":{"input_tokens":42,"output_tokens":0}});
        assert_eq!(result_tokens(&frame), None);
        frame["type"] = json!("result");
        assert_eq!(result_tokens(&frame), Some((42, 0)));
        frame["usage"]["input_tokens"] = json!(-1);
        assert_eq!(result_tokens(&frame), None);
        assert_eq!(result_tokens(&json!({"type":"result"})), None);
    }
    fn data() -> Value {
        json!({"exe":std::env::current_exe().unwrap(),"cwd":std::env::temp_dir(),
            "model":"sonnet","role":"build","input":"secret task","limit":2.5,
            "mcp":{"demo":{"command":"fake","args":[]}}})
    }
    fn mock(d: &Value, events: Vec<Event>) -> (bool, Vec<Value>) {
        let (tx, rx) = mpsc::channel();
        tx.send(Event::Frame(json!({"type":"control_response","response":{"subtype":"success","request_id":"nt_init"}}))).unwrap();
        for e in events {
            tx.send(e).unwrap();
        }
        tx.send(Event::Frame(
            json!({"type":"result","subtype":"success","total_cost_usd":2.1}),
        ))
        .unwrap();
        drop(tx);
        let mut out = Vec::new();
        let ok = drive(d, &mut out, rx, || {}).is_ok();
        let frames = out
            .lines()
            .map(|s| serde_json::from_str(&s.unwrap()).unwrap())
            .collect();
        (ok, frames)
    }
    fn request() -> Event {
        Event::Frame(
            json!({"type":"control_request","request_id":"1","request":{"subtype":"can_use_tool","tool_name":"Edit","input":{"file_path":"test"}}}),
        )
    }
    #[test]
    fn private_prompt_and_scoped_mcp() {
        let mut d = data();
        let args = |d: &Value| {
            build(d)
                .unwrap()
                .get_args()
                .map(|s| s.to_string_lossy().to_string())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let a = args(&d);
        assert!(
            a.contains("--max-budget-usd 2.5")
                && a.contains("--mcp-config")
                && a.contains("mcpServers")
        );
        assert!(
            !a.contains("secret task")
                && !a.contains("bypassPermissions")
                && !a.contains("--allowedTools")
        );
        d["role"] = json!("review");
        assert!(!args(&d).contains("--mcp-config"));
        d["limit"] = json!(-1);
        assert!(build(&d).is_err());
        assert!(!clean("a\x1b\r\n").contains('\x1b'));
    }
    #[test]
    fn permissions_require_user_input() {
        let d = data();
        let (ok, frames) = mock(
            &d,
            vec![
                request(),
                Event::Line("evet".into()),
                Event::Line("ONAYLA".into()),
            ],
        );
        assert!(ok);
        assert_eq!(frames[1]["message"]["content"], "secret task");
        assert_eq!(frames[2]["response"]["response"]["behavior"], "allow");
        let (_, frames) = mock(
            &d,
            vec![
                request(),
                Event::Line("evet".into()),
                Event::Line("".into()),
            ],
        );
        assert_eq!(frames[2]["response"]["response"]["behavior"], "deny");
        let mut review = d;
        review["role"] = json!("main");
        let (_, frames) = mock(&review, vec![request()]);
        assert_eq!(frames[2]["response"]["response"]["behavior"], "deny");
    }
    #[test]
    fn unresolved_permission_cannot_mark_job_successful() {
        let (ok, frames) = mock(&data(), vec![request()]);
        assert!(!ok);
        assert_eq!(frames[2]["response"]["request_id"], "1");
        assert_eq!(frames[2]["response"]["response"]["behavior"], "deny");
    }
    #[test]
    fn budget_stops_before_permission() {
        let (ok, frames) = mock(
            &data(),
            vec![
                request(),
                Event::Frame(json!({"type":"result","total_cost_usd":2.5})),
                Event::Line("evet".into()),
            ],
        );
        assert!(!ok);
        assert_eq!(frames.len(), 2);
    }
}
