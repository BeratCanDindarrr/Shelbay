use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

enum Event {
    Agent(Value),
    Answer(String),
    Closed,
}

fn send(out: &mut impl Write, frame: Value) -> Result<(), String> {
    writeln!(out, "{frame}")
        .and_then(|_| out.flush())
        .map_err(|e| e.to_string())
}

fn request(out: &mut impl Write, id: u8, method: &str, params: Value) -> Result<(), String> {
    send(
        out,
        json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
    )
}

fn reply(out: &mut impl Write, id: &Value, option: Option<&str>) -> Result<(), String> {
    let outcome = match option {
        Some(id) => json!({"outcome":"selected","optionId":id}),
        None => json!({"outcome":"cancelled"}),
    };
    send(
        out,
        json!({"jsonrpc":"2.0","id":id,"result":{"outcome":outcome}}),
    )
}

fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .collect()
}

struct Permission {
    id: Value,
    allow: String,
    deny: Option<String>,
    risky: bool,
    second: bool,
}

impl Drop for Permission {
    fn drop(&mut self) {
        println!("\nNT_RESOLVED");
    }
}

fn permission(frame: &Value, role: &str) -> Option<Permission> {
    let p = &frame["params"];
    let call = p.get("toolCall").unwrap_or(&p["subject"]["toolCall"]);
    let kind = call["kind"].as_str().unwrap_or("other");
    let risky = !matches!(kind, "read" | "search" | "fetch" | "think");
    if risky && matches!(role, "main" | "review") {
        println!("\nACP · Salt okunur rol nedeniyle istek reddedildi.");
        return None;
    }
    let options = p["options"].as_array()?;
    let option = |kind: &str| {
        options.iter().find(|o| o["kind"] == kind)?["optionId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let allow = option("allow_once")?;
    if options.iter().filter(|o| o["optionId"] == allow).count() != 1 {
        return None;
    }
    let deny = option("reject_once")
        .filter(|id| options.iter().filter(|o| o["optionId"] == *id).count() == 1);
    let title = call["title"]
        .as_str()
        .or_else(|| p["title"].as_str())
        .unwrap_or("Araç çağrısı");
    let summary = clean(title);
    let short: String = summary.chars().take(104).collect();
    println!("\nNT_PERMISSION ACP {} · {short}", clean(kind));
    println!("│ {summary}");
    if let Some(input) = call.get("rawInput") {
        println!("│ {}", clean(&input.to_string()));
    }
    println!("Bir kez izin vermek için evet yaz. Diğer yanıtlar reddeder.");
    Some(Permission {
        id: frame["id"].clone(),
        allow,
        deny,
        risky,
        second: false,
    })
}

fn drive(
    data: &Value,
    out: &mut impl Write,
    rx: Receiver<Event>,
    ask: impl Fn(),
) -> Result<(), String> {
    let limit = match &data["limit"] {
        Value::Null => None,
        v => Some(
            v.as_f64()
                .filter(|n| n.is_finite() && *n > 0.)
                .ok_or("ACP · Geçersiz USD sınırı")?,
        ),
    };
    let role = data["role"].as_str().ok_or("ACP · Görev rolü eksik")?;
    if !matches!(role, "main" | "review" | "build" | "art") {
        return Err("ACP · Geçersiz rol".into());
    }
    let model = data["model"].as_str().unwrap_or("").trim();
    let mut sid = String::new();
    let mut pending: Option<Permission> = None;
    let mut fresh = true;
    let mut warned = false;
    let mut verdict = String::new();
    let mut oauth = false;
    let mut id = 1;
    request(
        out,
        id,
        "initialize",
        json!({"protocolVersion":1,"clientCapabilities":{},"clientInfo":{"name":"newTerminal","version":"0.2.0"}}),
    )?;
    loop {
        let event = if id == 4 {
            rx.recv().map_err(|_| "ACP · Bağlantı kesildi")?
        } else {
            rx.recv_timeout(Duration::from_secs(60))
                .map_err(|_| "ACP · Oturum başlatılamadı")?
        };
        let frame = match event {
            Event::Closed => return Err("ACP · Geçersiz yanıt veya bağlantı kapandı".into()),
            Event::Answer(line) => {
                fresh = true;
                let Some(mut p) = pending.take() else {
                    continue;
                };
                let yes = if p.second {
                    line.trim() == "ONAYLA"
                } else {
                    line.trim() == "evet"
                };
                if yes && p.risky && !p.second {
                    println!("Değişiklik yapabilecek işlem. İkinci onay için ONAYLA yaz.");
                    p.second = true;
                    pending = Some(p);
                    ask();
                    continue;
                }
                reply(
                    out,
                    &p.id,
                    if yes {
                        Some(&p.allow)
                    } else {
                        p.deny.as_deref()
                    },
                )?;
                continue;
            }
            Event::Agent(v) => v,
        };
        if frame["jsonrpc"] != "2.0" {
            return Err("ACP · Geçersiz JSON-RPC".into());
        }
        if let Some(method) = frame["method"].as_str() {
            let p = &frame["params"];
            let same = !sid.is_empty() && p["sessionId"] == sid;
            if !frame["id"].is_null() {
                if method == "session/request_permission" {
                    fresh = true;
                    if id == 4
                        && data["cross_review"] != true
                        && same
                        && pending.is_none()
                        && let Some(q) = permission(&frame, role)
                    {
                        pending = Some(q);
                        ask();
                    } else {
                        reply(out, &frame["id"], None)?;
                    }
                } else {
                    send(
                        out,
                        json!({"jsonrpc":"2.0","id":frame["id"],"error":{"code":-32601,"message":"Unsupported client method"}}),
                    )?;
                }
            } else if method == "session/update" && same {
                let u = &p["update"];
                match u["sessionUpdate"].as_str() {
                    Some("agent_message_chunk") => {
                        if let Some(text) = u["content"]["text"].as_str() {
                            if data["cross_review"] == true && id == 4 && verdict.len() < 256 {
                                verdict.push_str(text);
                            }
                            // Prevent agent output from forging UI markers or terminal escapes.
                            for line in text.split_inclusive('\n') {
                                if fresh {
                                    print!("│ ");
                                }
                                print!("{}", clean(line));
                                fresh = line.ends_with('\n');
                                if fresh {
                                    println!();
                                }
                            }
                            let _ = io::stdout().flush();
                        }
                    }
                    Some("usage_update") => {
                        let cost = &u["cost"];
                        if cost["currency"] != "USD" {
                            continue;
                        }
                        let Some(amount) = cost["amount"]
                            .as_f64()
                            .filter(|n| n.is_finite() && *n >= 0.)
                        else {
                            continue;
                        };
                        println!("\nNT_COST {amount:.8}");
                        fresh = true;
                        if let Some(cap) = limit {
                            if amount >= cap {
                                println!("NT_LIMIT {cap} USD");
                                send(
                                    out,
                                    json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":sid}}),
                                )?;
                                if let Some(q) = pending.take() {
                                    reply(out, &q.id, None)?;
                                }
                                return Err("ACP · USD sınırına ulaşıldı. İptal istendi.".into());
                            }
                            if !warned && amount >= cap * 0.8 {
                                println!("ACP · Görev bütçesinin en az %80’i kullanıldı.");
                                warned = true;
                            }
                        }
                    }
                    _ => {}
                }
            }
            continue;
        }
        if frame["id"] != id {
            continue;
        }
        if let Some(error) = frame.get("error") {
            if data["cli"] == "Antigravity" && matches!(id, 2 | 5 | 6) && error["code"] == -32000 {
                // Only reuse an existing Google login. Never start an interactive login in a worker.
                if id == 2
                    && oauth
                    && Command::new(data["exe"].as_str().unwrap_or(""))
                        .args(["login", "--status"])
                        .current_dir(data["cwd"].as_str().unwrap_or(""))
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                        .is_ok_and(|s| s.success())
                {
                    id = 5;
                    request(
                        out,
                        id,
                        "authenticate",
                        json!({"methodId":"oauth-personal"}),
                    )?;
                    continue;
                }
                let step = if id == 5 {
                    "authenticate"
                } else {
                    "session/new"
                };
                return Err(format!(
                    "AGY · {step} · -32000 · Authentication required. Shelbay'i Google girişinin yapıldığı Windows hesabında çalıştır. Gerekirse agy acp --login çalıştır."
                ));
            }
            return Err(format!(
                "ACP · {} · {}",
                error["code"].as_i64().unwrap_or_default(),
                clean(error["message"].as_str().unwrap_or("İstek reddedildi"))
            ));
        }
        let r = frame.get("result").ok_or("ACP · Sonuç eksik")?;
        match id {
            1 | 5 => {
                if id == 1 {
                    if r["protocolVersion"] != 1 {
                        return Err("ACP v1 desteklenmiyor".into());
                    }
                    oauth = r["authMethods"]
                        .as_array()
                        .is_some_and(|methods| methods.iter().any(|m| m["id"] == "oauth-personal"));
                    id = 2;
                } else {
                    id = 6;
                }
                request(
                    out,
                    id,
                    "session/new",
                    json!({"cwd":data["cwd"],"mcpServers":data.get("mcpServers").cloned().unwrap_or(json!([]))}),
                )?;
                continue;
            }
            2 | 6 => {
                sid = r["sessionId"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or("ACP · Oturum yok")?
                    .to_owned();
                if !model.is_empty() {
                    id = 3;
                    if let Some(cfg) = r["configOptions"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|o| o["category"] == "model" || o["id"] == "model")
                    {
                        if cfg["currentValue"] != model {
                            let config = cfg["id"].as_str().ok_or("ACP · Model seçeneği eksik")?;
                            request(
                                out,
                                id,
                                "session/set_config_option",
                                json!({"sessionId":sid,"configId":config,"type":"id","value":model}),
                            )?;
                            continue;
                        }
                    } else if r["models"]["currentModelId"] != model {
                        request(
                            out,
                            id,
                            "session/set_model",
                            json!({"sessionId":sid,"modelId":model}),
                        )?;
                        continue;
                    }
                }
            }
            3 => {}
            4 => {
                println!();
                if let Some(q) = pending.take() {
                    reply(out, &q.id, None)?;
                    return Err("ACP · İzin isteği yanıtlanmadan oturum sonlandı".into());
                }
                return match r["stopReason"].as_str() {
                    Some("end_turn") if data["cross_review"] == true => {
                        crate::require_approval(&verdict)
                    }
                    Some("end_turn") => Ok(()),
                    _ => Err("ACP · Görev tamamlanmadan durdu".into()),
                };
            }
            _ => unreachable!(),
        }
        if data["probe"] == true {
            println!("SHELBAY_ACP_READY");
            return Ok(());
        }
        id = 4;
        if limit.is_some() {
            println!("ACP · Sınır, sağlayıcının bildirdiği birikimli USD tutarına göre uygulanır.");
        }
        request(
            out,
            id,
            "session/prompt",
            json!({"sessionId":sid,"prompt":[{"type":"text","text":data["input"]}]}),
        )?;
    }
}

pub fn run(data: &Value) -> Result<(), String> {
    let exe = Path::new(data["exe"].as_str().ok_or("ACP · CLI eksik")?);
    let cwd = Path::new(data["cwd"].as_str().ok_or("ACP · Dizin eksik")?);
    let args: Vec<String> =
        serde_json::from_value(data["acp"].clone()).map_err(|_| "ACP · Geçersiz parametre")?;
    if !exe.is_absolute() || !cwd.is_absolute() || !data["input"].is_string() {
        return Err("ACP · Geçersiz komut veya görev".into());
    }
    let mut child = Command::new(exe)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut writer = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let (tx, rx) = mpsc::sync_channel(32);
    let agent = tx.clone();
    thread::spawn(move || {
        loop {
            let mut line = String::new();
            if (&mut reader)
                .take(8 * 1024 * 1024)
                .read_line(&mut line)
                .is_err()
                || !line.ends_with('\n')
            {
                break;
            }
            let Ok(frame) = serde_json::from_str(&line) else {
                break;
            };
            if agent.send(Event::Agent(frame)).is_err() {
                return;
            }
        }
        let _ = agent.send(Event::Closed);
    });
    let result = drive(data, &mut writer, rx, || {
        let tx = tx.clone();
        thread::spawn(move || {
            let mut line = String::new();
            if io::stdin().read_line(&mut line).is_err() {
                line.clear();
            }
            let _ = tx.send(Event::Answer(line));
        });
    });
    drop(writer);
    let _ = child.kill();
    let _ = child.wait();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn mock(role: &str, events: Vec<Event>) -> (bool, Vec<Value>) {
        let data = json!({"cwd":"C:/demo","model":"test","role":role,"limit":1.0,"input":"ask","mcpServers":[{"name":"local","command":"example","args":[],"env":[]} ]});
        let (tx, rx) = mpsc::channel();
        for (id, result) in [
            (1, json!({"protocolVersion":1})),
            (
                2,
                json!({"sessionId":"demo","configOptions":[{"id":"model","category":"model","currentValue":"other"}]}),
            ),
            (3, json!({})),
        ] {
            tx.send(Event::Agent(
                json!({"jsonrpc":"2.0","id":id,"result":result}),
            ))
            .unwrap();
        }
        for event in events {
            tx.send(event).unwrap();
        }
        tx.send(Event::Agent(
            json!({"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn"}}),
        ))
        .unwrap();
        drop(tx);
        let mut out = Vec::new();
        let ok = drive(&data, &mut out, rx, || {}).is_ok();
        let frames = out
            .lines()
            .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
            .collect();
        (ok, frames)
    }
    #[test]
    fn review_verdict_uses_only_agent_text() {
        for (suffix, ok) in [("APPROVE", true), ("APPROVE but fix", false)] {
            let (tx, rx) = mpsc::channel();
            for f in [
                json!({"id":1,"result":{"protocolVersion":1}}),
                json!({"id":2,"result":{"sessionId":"s"}}),
                json!({"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"SHELBAY_"}}}}),
                json!({"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"usage_update","cost":{"currency":"USD","amount":0.01}}}}),
                json!({"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"text":suffix}}}}),
                json!({"id":4,"result":{"stopReason":"end_turn"}}),
            ] {
                let mut frame = f;
                frame["jsonrpc"] = json!("2.0");
                tx.send(Event::Agent(frame)).unwrap();
            }
            drop(tx);
            assert_eq!(
                drive(
                    &json!({"role":"review","cross_review":true}),
                    &mut Vec::new(),
                    rx,
                    || panic!()
                )
                .is_ok(),
                ok
            );
        }
    }
    fn ask() -> Event {
        Event::Agent(
            json!({"jsonrpc":"2.0","id":"q","method":"session/request_permission",
          "params":{"sessionId":"demo","toolCall":{"kind":"execute","title":"run build"},
            "options":[{"kind":"allow_always","optionId":"all"},{"kind":"allow_once","optionId":"yes"},{"kind":"reject_once","optionId":"no"}]}}),
        )
    }
    #[test]
    fn acp_handshake_and_permission() {
        let (ok, f) = mock(
            "build",
            vec![
                ask(),
                Event::Answer("evet".into()),
                Event::Answer("ONAYLA".into()),
            ],
        );
        assert!(ok);
        assert_eq!(f[0]["method"], "initialize");
        assert_eq!(f[1]["method"], "session/new");
        assert_eq!(f[1]["params"]["mcpServers"][0]["name"], "local");
        assert!(f[3]["params"].get("mcpServers").is_none());
        assert_eq!(f[2]["method"], "session/set_config_option");
        assert_eq!(f[3]["method"], "session/prompt");
        assert_eq!(f[4]["result"]["outcome"]["optionId"], "yes");
        let (_, f) = mock("review", vec![ask()]);
        assert_eq!(f[4]["result"]["outcome"]["outcome"], "cancelled");
        let (_, f) = mock(
            "build",
            vec![
                ask(),
                Event::Answer("evet".into()),
                Event::Answer(String::new()),
            ],
        );
        assert_eq!(f[4]["result"]["outcome"]["optionId"], "no");
    }
    #[test]
    fn unrelated_session_and_pending_end_cannot_succeed_silently() {
        let Event::Agent(mut wrong) = ask() else {
            unreachable!()
        };
        wrong["id"] = json!("foreign");
        wrong["params"]["sessionId"] = json!("other");
        let (ok, f) = mock("build", vec![ask(), Event::Agent(wrong)]);
        assert!(!ok);
        for (frame, id) in f[4..].iter().zip(["foreign", "q"]) {
            assert_eq!(frame["id"], id);
            assert_eq!(frame["result"]["outcome"]["outcome"], "cancelled");
        }
        assert_eq!(f.len(), 6);
    }
    #[test]
    fn acp_cap_cancels_pending_approval() {
        let update = |amount: f64| {
            Event::Agent(json!({"jsonrpc":"2.0","method":"session/update",
            "params":{"sessionId":"demo","update":{"sessionUpdate":"usage_update","cost":{"currency":"USD","amount":amount}}}}))
        };
        let (ok, f) = mock(
            "build",
            vec![
                update(0.8),
                ask(),
                Event::Answer("evet".into()),
                update(1.),
                Event::Answer("ONAYLA".into()),
            ],
        );
        assert!(!ok);
        assert_eq!(f[4]["method"], "session/cancel");
        assert_eq!(f[5]["result"]["outcome"]["outcome"], "cancelled");
        assert_eq!(f.len(), 6);
    }
}
