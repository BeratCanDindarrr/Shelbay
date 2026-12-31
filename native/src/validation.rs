use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    io::{self, Read},
    os::windows::{fs::MetadataExt, process::CommandExt},
    path::{Component, Path},
    process::Command,
};

fn guid(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let mut ids = text
        .trim_start_matches('\u{feff}')
        .lines()
        .filter_map(|s| s.strip_prefix("guid:"));
    let id = ids.next()?.trim();
    (id.len() == 32
        && id.bytes().all(|b| b.is_ascii_hexdigit())
        && !id.bytes().all(|b| b == b'0')
        && ids.next().is_none())
    .then(|| id.to_ascii_lowercase())
}

fn read_guid(path: &Path) -> Result<Option<String>, String> {
    let mut data = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(8192).read_to_end(&mut data))
        .map_err(|e| format!("{} · {e}", path.display()))?;
    Ok(guid(&data))
}

fn exists(tree: &Path, name: &str) -> Result<bool, String> {
    let mut path = tree.to_path_buf();
    for part in Path::new(name).components() {
        let Component::Normal(s) = part else {
            return Err(format!("Geçersiz proje yolu · {name}"));
        };
        if s.to_string_lossy().contains(':') || s.to_string_lossy().ends_with([' ', '.']) {
            return Err(format!("Geçersiz proje yolu · {name}"));
        }
        path.push(s);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_attributes() & 0x400 != 0 => {
                return Err(format!("Bağlantı yolu denetlenemedi · {name}"));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(format!("{name} · {e}")),
            _ => {}
        }
    }
    Ok(true)
}

fn ignored(name: &str) -> bool {
    name.starts_with('.') || name.ends_with('~') || name.eq_ignore_ascii_case("cvs")
}

// Scan once, but report duplicates only when one side is part of this change.
fn duplicates(
    tree: &Path,
    dir: &Path,
    known: &HashMap<String, String>,
    errors: &mut Vec<String>,
) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if ignored(&name) {
            continue;
        }
        let meta = entry.metadata().map_err(|e| e.to_string())?;
        if meta.file_attributes() & 0x400 != 0 {
            continue;
        }
        if meta.is_dir() {
            duplicates(tree, &entry.path(), known, errors)?;
        } else if name.ends_with(".meta")
            && let Some(id) = read_guid(&entry.path())?
            && let Some(first) = known.get(&id)
            && entry.path() != tree.join(first)
        {
            errors.push(format!(
                "Aynı GUID {id} · {first} ve {}",
                entry.path().display()
            ));
        }
    }
    Ok(())
}

fn git(tree: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new("git.exe")
        .creation_flags(0x08000000)
        .current_dir(tree)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "Git HEAD · {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}

fn assets(
    base: &str,
    tree: &Path,
    files: &[String],
    errors: &mut Vec<String>,
) -> Result<(), String> {
    let mut pairs = BTreeSet::new();
    let mut modified = BTreeSet::new();
    for file in files {
        let Some(tail) = file.strip_prefix("Assets/") else {
            continue;
        };
        let asset = file.strip_suffix(".meta").unwrap_or(file);
        if tail.is_empty() || asset.split('/').any(ignored) {
            continue;
        }
        pairs.insert(asset);
        if file.ends_with(".meta") {
            modified.insert(file.as_str());
        }
    }
    if pairs.is_empty() {
        return Ok(());
    }
    let mut known = HashMap::new();
    for asset in pairs {
        let name = format!("{asset}.meta");
        match (exists(tree, asset)?, exists(tree, &name)?) {
            (false, false) => continue,
            (true, false) => errors.push(format!("Eksik .meta · {asset}")),
            (false, true) => errors.push(format!("Karşılığı olmayan .meta · {name}")),
            (true, true) => match read_guid(&tree.join(&name))? {
                Some(id) => {
                    known.insert(id, name);
                }
                None => errors.push(format!("Geçersiz GUID · {name}")),
            },
        }
    }
    if !known.is_empty() {
        duplicates(tree, &tree.join("Assets"), &known, errors)?;
    }
    if !modified.is_empty() && tree.join(".git").exists() {
        let original = git(
            tree,
            &["ls-tree", "-r", "--name-only", "-z", base, "--", "Assets"],
        )?;
        let tracked: BTreeSet<_> = original.split(|b| *b == 0).collect();
        for (id, name) in known {
            if modified.contains(name.as_str()) && tracked.contains(name.as_bytes()) {
                let old = git(tree, &["cat-file", "blob", &format!("{base}:{name}")])?;
                if guid(&old).is_some_and(|before| before != id) {
                    errors.push(format!("GUID değişmiş · {name}"));
                }
            }
        }
    }
    Ok(())
}

fn roslyn(tree: &Path, file: &str) -> Result<Value, String> {
    let data = crate::backend::roslyn::check(tree, file, serde_json::json!({"op":"diagnostics"}))?;
    if !data["issues"].is_array() {
        return Err("Geçersiz Roslyn yanıtı".into());
    }
    Ok(data)
}

pub fn check(
    tree: &Path,
    files: &[String],
    base: &str,
) -> Result<(Vec<String>, Vec<String>), String> {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let files: Vec<_> = files.iter().map(|name| name.replace('\\', "/")).collect();
    assets(base, tree, &files, &mut errors)?;
    for file in files
        .iter()
        .filter(|f| f.to_ascii_lowercase().ends_with(".cs"))
    {
        if !exists(tree, file)? {
            warnings.push(format!("{file} silindi · Unity'de yeniden derle"));
            continue;
        }
        let data = match roslyn(tree, file) {
            Ok(data) => data,
            Err(e) => {
                warnings.push(format!("{file} · Roslyn denetlenemedi · {e}"));
                continue;
            }
        };
        if data["semantic"] != true {
            warnings.push(format!("{file} · Yalnızca C# sözdizimi denetlendi"));
        } else if data["missing"] != 0 {
            warnings.push(format!(
                "{file} · Roslyn girdileri eksik · {}",
                data["missing"]
            ));
        }
        for issue in data["issues"].as_array().unwrap() {
            let line = format!(
                "{file}:{} · {} {}",
                issue["line"],
                issue["id"].as_str().unwrap_or("Roslyn"),
                issue["message"].as_str().unwrap_or("")
            );
            if issue["severity"] == "Error" {
                errors.push(line);
            } else {
                warnings.push(line);
            }
        }
    }
    Ok((errors, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_valid_top_level_guid() {
        let id = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            guid(format!("guid: {id}\n  guid: bad").as_bytes()).as_deref(),
            Some(id)
        );
        for text in [
            "guid: bad",
            "guid: 00000000000000000000000000000000",
            "guid: 0123456789abcdef0123456789abcdef\nguid: 0",
        ] {
            assert_eq!(guid(text.as_bytes()), None);
        }
    }
    #[test]
    fn changed_pairs_and_duplicates() {
        let tree =
            std::env::temp_dir().join(format!("newterminal-validation-{}", std::process::id()));
        fs::create_dir(&tree).unwrap();
        let dir = tree.join("Assets");
        fs::create_dir(&dir).unwrap();
        let files = ["Assets/Thing.prefab".to_string()];
        for f in ["Thing.prefab", "B.mat"] {
            fs::write(dir.join(f), "").unwrap();
        }
        assert!(check(&tree, &files, "HEAD").unwrap().0[0].contains("Eksik"));
        for f in ["Thing.prefab.meta", "B.mat.meta"] {
            fs::write(dir.join(f), "guid: 0123456789abcdef0123456789abcdef").unwrap();
        }
        assert!(check(&tree, &files, "HEAD").unwrap().0[0].contains("Aynı GUID"));
        fs::remove_file(dir.join("B.mat.meta")).unwrap();
        assert!(check(&tree, &files, "HEAD").unwrap().0.is_empty());
        fs::remove_file(dir.join("Thing.prefab")).unwrap();
        assert!(check(&tree, &files, "HEAD").unwrap().0[0].contains("Karşılığı"));
        fs::remove_file(dir.join("Thing.prefab.meta")).unwrap();
        assert!(check(&tree, &files, "HEAD").unwrap().0.is_empty());
        fs::remove_file(dir.join("B.mat")).unwrap();
        fs::remove_dir(dir).unwrap();
        fs::remove_dir(tree).unwrap();
    }
}
