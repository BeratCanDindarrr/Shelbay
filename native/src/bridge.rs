use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
    time::Duration,
};

fn exchange(root: &Path, action: Option<&str>, layout_only: bool) -> std::io::Result<Value> {
    let root = root.canonicalize()?;
    let library = root.join("Library");
    if !library.is_dir() || !library.canonicalize()?.starts_with(&root) {
        return Err(std::io::Error::other("Unity Library bulunamadı"));
    }
    let dir = library.join("NewTerminal");
    fs::create_dir_all(&dir)?;
    if !dir.canonicalize()?.starts_with(&root) {
        return Err(std::io::Error::other("Proje dışı klasör"));
    }
    let request = dir.join("bridge.request");
    if request.try_exists()? {
        if !request.canonicalize()?.starts_with(&dir.canonicalize()?) {
            return Err(std::io::Error::other("Geçersiz istek yolu"));
        }
        fs::File::options()
            .write(true)
            .open(request)?
            .set_modified(std::time::SystemTime::now())?;
    } else {
        fs::File::create_new(request)?;
    }
    let state = dir.join("bridge.json");
    if !state.try_exists()? || !state.canonicalize()?.starts_with(&dir.canonicalize()?) {
        return Err(std::io::Error::other("Unity yanıtı bekleniyor"));
    }
    let mut buf = Vec::new();
    // Unity can block its update loop while a resolution menu or dialog is open.
    let stale =
        state.metadata()?.modified()?.elapsed().unwrap_or_default() > Duration::from_secs(4);
    if stale && (!layout_only || action.is_some()) {
        return Err(std::io::Error::other("Unity yanıtı bekleniyor"));
    }
    fs::File::open(state)?.take(2097152).read_to_end(&mut buf)?;
    let mut v: Value = serde_json::from_slice(&buf)?;
    if stale && v.is_object() {
        v["panelError"] = json!("Unity yanıtı bekleniyor");
    }
    let token = v["token"]
        .as_str()
        .filter(|t| t.len() == 16 && t.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| std::io::Error::other("Unity yanıtı geçersiz"))?;
    if let Some(action) = action {
        if !matches!(action, "play" | "stop" | "pause" | "resume" | "step") {
            return Err(std::io::Error::other("Desteklenmeyen işlem"));
        }
        let payload = json!({"action":action, "token":token});
        let command = dir.join("command.json");
        let tmp = dir.join(format!("command-{}.tmp", std::process::id()));
        let mut out = fs::File::create_new(&tmp)?;
        let result = (|| {
            write!(out, "{payload}")?;
            drop(out);
            // Publish once without replacing another window's pending command.
            fs::hard_link(&tmp, &command)
        })();
        let _ = fs::remove_file(tmp);
        result?;
    }
    if let Some(entries) = v["entries"].as_array_mut() {
        entries.reverse();
    }
    Ok(v)
}
pub fn poll(root: &Path, action: Option<&str>) -> Result<Value, String> {
    if !crate::game::installed(root) && !crate::game::previous_bridge(root) {
        return Err("Unity → Game üzerinden eklentiyi kur veya güncelle".into());
    }
    exchange(root, action, false).map_err(|e| e.to_string())
}

pub fn panels(
    root: &Path,
    shell: i64,
    hide_main: bool,
    mut slots: Value,
) -> Result<String, String> {
    if !crate::game::installed(root) {
        if !crate::game::legacy_panels(root) {
            return Err(
                "Gömülü pencereler için Play Mode dışında Unity eklentisini güncelle.".into(),
            );
        }
        if crate::game::needs_drag_hide(root) {
            for slot in slots.as_array_mut().into_iter().flatten() {
                if slot["dragging"] == true {
                    slot["host"] = json!(0);
                }
            }
        }
    }
    let state = exchange(root, None, true).map_err(|e| e.to_string())?;
    let write = || -> std::io::Result<()> {
        let root = root.canonicalize()?;
        let dir = root.join("Library/NewTerminal").canonicalize()?;
        if !dir.starts_with(&root) {
            return Err(std::io::Error::other("Proje dışı klasör"));
        }
        let path = dir.join("panels.json");
        let tmp = dir.join(format!("panels-{}.tmp", std::process::id()));
        let mut out = fs::File::create_new(&tmp)?;
        let result = (|| {
            write!(
                out,
                "{}",
                json!({"token":state["token"],"pid":std::process::id(),"shell":shell,"hideMain":hide_main,"slots":slots})
            )?;
            drop(out);
            fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    };
    write().map_err(|e| e.to_string())?;
    Ok(state["panelError"].as_str().unwrap_or_default().to_owned())
}

#[test]
fn commands_are_bound_to_instance() {
    let root = std::env::temp_dir().join(format!("newterminal-bridge-{}", std::process::id()));
    let dir = root.join("Library/NewTerminal");
    fs::create_dir(&root).unwrap();
    fs::create_dir_all(&dir).unwrap();
    let data = dir.join("bridge.json");
    fs::write(&data, r#"{"token":"0123456789abcdef","entries":[1,2]}"#).unwrap();
    assert_eq!(
        exchange(&root, Some("step"), false).unwrap()["entries"],
        json!([2, 1])
    );
    assert!(exchange(&root, Some("stop"), false).is_err());
    let command = dir.join("command.json");
    let request: Value = serde_json::from_slice(&fs::read(&command).unwrap()).unwrap();
    assert_eq!(request, json!({"token":"0123456789abcdef","action":"step"}));
    let editor = root.join("Assets/Editor");
    fs::create_dir_all(&editor).unwrap();
    let plugin = editor.join("NewTerminalGameView.cs");
    fs::write(&plugin, include_bytes!("../../tools/Unity/GameView.v2.txt")).unwrap();
    assert!(poll(&root, None).is_ok());
    assert!(panels(&root, 42, false, json!([])).is_err());
    fs::write(&plugin, include_bytes!("../../tools/Unity/GameView.v3.txt")).unwrap();
    assert!(poll(&root, None).is_ok());
    assert!(panels(&root, 42, true, json!([])).is_err());
    fs::write(&plugin, include_bytes!("../../tools/Unity/GameView.v4.txt")).unwrap();
    assert!(poll(&root, None).is_ok());
    assert!(panels(&root, 42, true, json!([])).is_err());
    fs::create_dir(root.join("ProjectSettings")).unwrap();
    let version = root.join("ProjectSettings/ProjectVersion.txt");
    fs::write(&plugin, include_bytes!("../../tools/Unity/GameView.v5.txt")).unwrap();
    assert!(crate::game::legacy_panels(&root));
    panels(
        &root,
        42,
        false,
        json!([{"name":"Game","host":42,"dragging":true}]),
    )
    .unwrap();
    let legacy: Value =
        serde_json::from_slice(&fs::read(dir.join("panels.json")).unwrap()).unwrap();
    assert_eq!(legacy["slots"][0]["host"], 0);
    fs::write(&plugin, include_bytes!("../../tools/Unity/GameView.v6.txt")).unwrap();
    panels(
        &root,
        42,
        false,
        json!([{"name":"Game","host":42,"dragging":true}]),
    )
    .unwrap();
    let legacy: Value =
        serde_json::from_slice(&fs::read(dir.join("panels.json")).unwrap()).unwrap();
    assert_eq!(legacy["slots"][0]["host"], 42);
    fs::write(&plugin, include_bytes!("../../tools/Unity/GameView.v7.txt")).unwrap();
    assert!(crate::game::legacy_panels(&root));
    fs::write(&version, "m_EditorVersion: 2022.3.62f2").unwrap();
    crate::game::install(&root).unwrap();
    assert!(crate::game::installed(&root));
    fs::remove_file(version).unwrap();
    fs::remove_dir(root.join("ProjectSettings")).unwrap();
    let slots = json!([{"name":"Game","host":42,"x":30,"y":10,"width":500,"height":400}]);
    panels(&root, 42, true, slots.clone()).unwrap();
    let path = dir.join("panels.json");
    let layout: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(layout["token"], request["token"]);
    assert_eq!(layout["slots"], slots);
    assert_eq!(layout["shell"], 42);
    assert_eq!(layout["hideMain"], true);
    fs::File::options()
        .write(true)
        .open(&data)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(30))
        .unwrap();
    assert!(poll(&root, None).is_err());
    assert_eq!(
        panels(&root, 42, false, json!([])).unwrap(),
        "Unity yanıtı bekleniyor"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap()["slots"],
        json!([])
    );
    fs::remove_file(path).unwrap();
    fs::remove_file(plugin).unwrap();
    fs::remove_dir(editor).unwrap();
    fs::remove_dir(root.join("Assets")).unwrap();
    for file in [command, data, dir.join("bridge.request")] {
        fs::remove_file(file).unwrap();
    }
    for d in [dir, root.join("Library"), root] {
        fs::remove_dir(d).unwrap();
    }
}
