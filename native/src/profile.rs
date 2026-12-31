use super::*;
use std::fs;
pub const NAME: &str = "newTerminal.settings.json";
const SETTINGS: &str = ".local/profiles.json";
fn empty() -> Value {
    json!({"rules":"","memory":"","cli":{},"mcp":{},"workflows":{}})
}
fn data() -> Result<Value, String> {
    match fs::read_to_string(SETTINGS) {
        Ok(s) => serde_json::from_str(s.trim_start_matches('\u{feff}')).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(
            json!({"global":{"rules":"","memory":"","port":8188,"cli":{},"mcp":{},"ollama":"","workflows":{}},"profiles":{"Unity":empty(),"Web":empty(),"Genel":empty()},"projects":{}}),
        ),
        Err(e) => Err(e.to_string()),
    }
}
fn resolve(doc: &Value, project: &str, kind: &str) -> Result<Value, String> {
    let p = &doc["projects"][project];
    let group = p["profile"].as_str().unwrap_or(kind);
    let mut value = empty();
    let mut context = vec![];
    for layer in [&doc["global"], &doc["profiles"][group], p] {
        if layer.is_null() {
            continue;
        }
        if let Some(flag) = layer.get("format_on_save") {
            if !flag.is_boolean() {
                return Err("format_on_save true veya false olmalı".into());
            }
            value["format_on_save"] = flag.clone();
        }
        if let Some(mode) = layer.get("panel_shortcuts") {
            if !matches!(mode.as_str(), Some("off" | "left_alt" | "ctrl_shift")) {
                return Err("panel_shortcuts için off, left_alt veya ctrl_shift seç".into());
            }
            value["panel_shortcuts"] = mode.clone();
        }
        if let Some(items) = layer.get("workflows") {
            crate::palette::merge(&mut value["workflows"], items)?;
        }
        for k in ["rules", "memory"] {
            if let Some(s) = layer[k].as_str().filter(|s| !s.trim().is_empty()) {
                context.push(s)
            }
        }
        for k in ["cli", "mcp"] {
            if layer[k].is_null() {
                continue;
            }
            for (name, item) in layer[k]
                .as_object()
                .ok_or("CLI ve MCP alanı nesne olmalı")?
            {
                if item.is_null() {
                    value[k].as_object_mut().unwrap().remove(name);
                    continue;
                }
                if name.is_empty()
                    || !name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                {
                    return Err(format!("Geçersiz araç adı: {name}"));
                }
                let exe = if k == "cli" {
                    item.as_str()
                } else {
                    item["command"].as_str()
                };
                if !exe
                    .is_some_and(|s| Path::new(s).is_absolute() && !s.chars().any(char::is_control))
                {
                    return Err(format!("{name}: tam yol gerekli"));
                }
                if k == "mcp"
                    && !item["args"].is_null()
                    && !item["args"].as_array().is_some_and(|a| {
                        a.iter()
                            .all(|arg| arg.as_str().is_some_and(|s| !s.contains('\0')))
                    })
                {
                    return Err(format!("{name}: args dizisi gerekli"));
                }
                value[k][name] = item.clone();
                if k == "mcp" && item["args"].is_null() {
                    value[k][name]["args"] = json!([]);
                }
            }
        }
        if let Some(roles) = layer.get("roles") {
            let roles = roles.as_object().ok_or("roles bir nesne olmalı")?;
            if value["roles"].is_null() || roles.is_empty() {
                value["roles"] = json!({});
            }
            for (name, policy) in roles {
                if policy.is_null() {
                    value["roles"].as_object_mut().unwrap().remove(name);
                } else {
                    value["roles"][name] = policy.clone();
                }
            }
        }
        if let Some(managed) = layer.get("managed_cli") {
            if !managed.as_array().is_some_and(|items| {
                items
                    .iter()
                    .all(|s| s.as_str().is_some_and(|name| !name.is_empty()))
            }) {
                return Err("managed_cli bir araç adı listesi olmalı".into());
            }
            value["managed_cli"] = managed.clone();
        }
        for k in ["port", "ollama", "comfy"] {
            if !layer[k].is_null() {
                value[k] = layer[k].clone()
            }
        }
    }
    if let Some(cmd) = p.get("test_command") {
        let args = cmd.as_array().ok_or("test_command bir dizi olmalı")?;
        let exe = args
            .first()
            .and_then(Value::as_str)
            .map(Path::new)
            .ok_or("Test komutu için tam exe yolu gerekli")?;
        if !exe.is_absolute()
            || !exe
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("exe"))
            || args
                .iter()
                .any(|v| !v.as_str().is_some_and(|s| !s.chars().any(char::is_control)))
        {
            return Err("test_command tam exe yolu ve metin argümanları içermeli".into());
        }
        value["test_command"] = cmd.clone();
    }
    budget::validate(&value)?;
    value["context"] = json!(context.join("\n"));
    value["profile"] = json!(group);
    Ok(value)
}
impl Native {
    pub fn reload_profile(&mut self) {
        self.doctor.profile_error.clear();
        self.profile = match data().and_then(|doc| {
            resolve(
                &doc,
                &self.project(),
                self.projects[self.index]["kind"]
                    .as_str()
                    .unwrap_or("Genel"),
            )
        }) {
            Ok(v) => v,
            Err(e) => {
                self.doctor.profile_error = e.clone();
                self.status = e;
                json!({"roles":{}})
            }
        };
    }
    pub fn settings_text(&mut self) -> Result<String, String> {
        let mut d = data()?;
        if d["global"].is_object() && d["global"]["workflows"].is_null() {
            d["global"]["workflows"] = json!({});
        }
        let id = self.project();
        if d["projects"][&id].is_null() {
            d["projects"][&id] = empty();
            d["projects"][&id]["profile"] = self.projects[self.index]["kind"].clone();
        }
        let s = serde_json::to_string_pretty(&d).unwrap();
        self.profile_source = fs::read_to_string(SETTINGS).unwrap_or_default();
        Ok(s)
    }
    pub fn store_settings(&mut self) -> Result<(), String> {
        let doc: Value = serde_json::from_str(&self.code).map_err(|e| e.to_string())?;
        for k in ["global", "profiles", "projects"] {
            if !doc[k].is_object() {
                return Err(format!("Eksik alan: {k}"));
            }
        }
        for p in &self.projects {
            resolve(&doc, p["id"].as_str().unwrap(), p["kind"].as_str().unwrap())?;
        }
        fs::create_dir_all(".local").map_err(|e| e.to_string())?;
        let path = Path::new(SETTINGS);
        if !path.exists() {
            fs::File::create_new(path).map_err(|e| e.to_string())?;
        }
        backend::save(path, &self.profile_source, &self.code).map_err(|e| e.to_string())?;
        self.profile_source = self.code.clone();
        self.original = self.code.clone();
        self.reload_profile();
        Ok(())
    }
    pub fn launch_args(&self, name: &str) -> Vec<String> {
        let mut args = vec![];
        match name {
            "Ollama" => match self.profile["ollama"].as_str().filter(|s| !s.is_empty()) {
                Some(model) => args.extend(["run".into(), model.into()]),
                None => args.push("list".into()),
            },
            "Orchestra" => args.push("--help".into()),
            "Codex" => args.extend(codex_mcp(&self.profile)),
            _ => (),
        }
        args
    }
}
#[test]
fn workflow_overrides_and_deletion() {
    let doc = json!({"global":{"workflows":[{"title":"logs","cmd":"git log"}]},"profiles":{"Unity":{"workflows":{"logs":{"cmd":"git log -- {{file}}"}}}},"projects":{"A":{"workflows":{"logs":null}}}});
    assert!(resolve(&doc, "A", "Unity").unwrap()["workflows"]["logs"].is_null());
    assert_eq!(
        resolve(&doc, "B", "Unity").unwrap()["workflows"]["logs"]["cmd"],
        "git log -- {{file}}"
    );
    assert_eq!(
        resolve(&doc, "B", "Web").unwrap()["workflows"]["logs"]["cmd"],
        "git log"
    );
}
#[test]
fn overrides_and_isolation() {
    let d = json!({"global":{"memory":"global","cli":{"foo":"C:/bin/foo.exe"}},"profiles":{"Unity":{"memory":"unity"}},"projects":{"A":{"memory":"only A","cli":{"foo":null}}}});
    let a = resolve(&d, "A", "Unity").unwrap();
    assert_eq!(a["context"], "global\nunity\nonly A");
    assert!(a["cli"]["foo"].is_null());
    assert_eq!(resolve(&d, "B", "Web").unwrap()["context"], "global")
}

#[test]
fn task_roles_are_scoped() {
    let roles = json!({"global":{"roles":{"review":{"max_input_chars":50}}},"profiles":{"Unity":{"roles":{"build":{"cli":["Codex"]}}}},"projects":{"A":{"roles":{"review":null}}}});
    let a = resolve(&roles, "A", "Unity").unwrap();
    assert!(a["roles"]["review"].is_null());
    assert_eq!(a["roles"]["build"]["cli"][0], "Codex");
    let b = resolve(&roles, "B", "Web").unwrap();
    assert_eq!(b["roles"]["review"]["max_input_chars"], 50);
    assert!(b["roles"]["build"].is_null());
    assert!(
        resolve(
            &json!({"global":{"roles":{"build":{"max_chars":2}}}}),
            "C",
            "Genel"
        )
        .is_err()
    );
}

pub(crate) fn capabilities(cli: &str, role: &str, profile: &Value) -> String {
    let (channel, accepts_mcp) = match cli {
        "Gemini" | "Antigravity" => ("ACP · İzin ve bildirilen USD", true),
        "Claude" => ("İzin ve bildirilen USD", matches!(role, "build" | "art")),
        "Codex" => ("CLI · Günlükten kullanım", true),
        "Ollama" => ("CLI · Maliyet bilinmiyor", false),
        "ComfyUI" => ("Görsel işi · Maliyet bilinmiyor", false),
        _ => ("Bilinmiyor", false),
    };
    let count = profile["mcp"].as_object().map_or(0, |v| v.len());
    if count == 0 {
        return channel.into();
    }
    if accepts_mcp {
        format!("{channel} · {count} MCP aktarımı")
    } else {
        format!("{channel} · MCP aktarılmaz")
    }
}

#[test]
fn test_commands_are_local_to_one_project() {
    let doc = json!({"projects":{"A":{"test_command":["C:/bin/python.exe","-m","pytest"]}}});
    assert!(resolve(&doc, "A", "Web").unwrap()["test_command"].is_array());
    assert!(resolve(&doc, "B", "Web").unwrap()["test_command"].is_null());
    for bad in [
        json!([]),
        json!(["test.exe"]),
        json!(["C:/x.cmd"]),
        json!(["C:/x.exe", 5]),
    ] {
        assert!(resolve(&json!({"projects":{"A":{"test_command":bad}}}), "A", "Web").is_err());
    }
}

#[test]
fn mcp_is_scoped_and_previews_match_provider_channels() {
    let settings = json!({"global":{"mcp":{"demo":{"command":"C:/bin/demo.exe","args":null}}},"projects":{"B":{"mcp":{"demo":null}}}});
    let a = resolve(&settings, "A", "Unity").unwrap();
    let b = resolve(&settings, "B", "Unity").unwrap();
    assert_eq!(a["mcp"]["demo"]["args"], json!([]));
    assert!(codex_mcp(&a)[1].contains("mcp_servers.demo="));
    assert!(codex_mcp(&b).is_empty());
    for cli in ["Claude", "Codex", "Gemini", "Antigravity"] {
        assert!(capabilities(cli, "build", &a).contains("1 MCP"));
        assert!(!capabilities(cli, "build", &b).contains("MCP"));
    }
    for cli in ["Ollama", "ComfyUI", "Claude"] {
        assert!(capabilities(cli, "review", &a).contains("aktarılmaz"));
    }
}

pub fn codex_mcp(profile: &Value) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(servers) = profile["mcp"].as_object() {
        for (name, mcp) in servers {
            let params = if mcp["args"].is_null() {
                json!([])
            } else {
                mcp["args"].clone()
            };
            args.push("-c".into());
            args.push(format!(
                "mcp_servers.{name}={{command={},args={params}}}",
                mcp["command"]
            ))
        }
    }
    args
}

#[test]
fn managed_terminals_are_opt_in() {
    let p = json!({"global":{"managed_cli":["Claude"]},"projects":{"test":{"managed_cli":[]}}});
    assert_eq!(
        resolve(&p, "test", "Unity").unwrap()["managed_cli"],
        json!([])
    );
    assert_eq!(
        resolve(&p, "other", "Unity").unwrap()["managed_cli"],
        json!(["Claude"])
    );
    assert!(resolve(&json!({"global":{"managed_cli":true}}), "test", "Unity").is_err());
}

#[test]
fn editor_settings_are_scoped() {
    let doc = json!({"global":{"panel_shortcuts":"off"},"profiles":{"Unity":{"format_on_save":true}},"projects":{"foo":{"panel_shortcuts":"left_alt"}}});
    let a = resolve(&doc, "foo", "Unity").unwrap();
    assert_eq!(a["panel_shortcuts"], "left_alt");
    assert_eq!(a["format_on_save"], true);
    assert!(resolve(&doc, "bar", "Web").unwrap()["format_on_save"].is_null());
    assert!(
        resolve(
            &json!({"global":{"panel_shortcuts":"altgr"}}),
            "foo",
            "Unity"
        )
        .is_err()
    );
}
