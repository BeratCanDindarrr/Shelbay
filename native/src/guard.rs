use crate::review::{git, validate};
use std::{
    fs,
    io::Write,
    os::windows::{fs::MetadataExt, process::CommandExt},
    path::{Component, Path, PathBuf},
    process::Command,
    time::SystemTime,
};

fn key(root: &Path, name: &str) -> Result<String, String> {
    let invalid = || format!("Geçersiz proje yolu: {name}");
    let mut path = root.to_owned();
    for part in Path::new(name).components() {
        let Component::Normal(part) = part else {
            return Err(invalid());
        };
        let text = part.to_str().ok_or_else(invalid)?;
        if text.ends_with(['.', ' '])
            || text.contains([':', '*', '?', '"', '<', '>', '|', '\0'])
            || text.eq_ignore_ascii_case(".git")
        {
            return Err(invalid());
        }
        path.push(part);
        // A new file may still be inside an existing junction.
        match fs::symlink_metadata(&path) {
            Ok(_) => {
                path = path.canonicalize().map_err(|_| invalid())?;
                if !path.starts_with(root) {
                    return Err(invalid());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    let relative = path.strip_prefix(root).map_err(|_| invalid())?;
    let key = relative.to_string_lossy().replace('\\', "/").to_lowercase();
    let key = key.strip_suffix(".meta").unwrap_or(&key);
    if key.is_empty() || key.ends_with('/') || key == ".git" || key.starts_with(".git/") {
        return Err(invalid());
    }
    Ok(key.to_owned())
}

// Reservations coordinate declared targets within one project, not arbitrary shell writes.
pub fn reserve(
    root: &Path,
    files: &str,
    owner: u64,
    active: &[(u64, Vec<String>)],
) -> Result<Vec<String>, String> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    if !root.is_dir() {
        return Err("Proje klasörü bulunamadı".into());
    }
    let mut keys = Vec::new();
    for file in files
        .split([',', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let target = key(&root, file)?;
        if !keys.contains(&target) {
            keys.push(target);
        }
    }
    if keys.is_empty() {
        keys.push("*".into());
    }
    check_reservation(&keys, owner, active)?;
    Ok(keys)
}

pub fn check_reservation(
    keys: &[String],
    owner: u64,
    active: &[(u64, Vec<String>)],
) -> Result<(), String> {
    for (id, held) in active {
        if *id == owner {
            continue;
        }
        for existing in held {
            if keys.iter().any(|k| {
                existing == "*"
                    || k == "*"
                    || Path::new(existing).starts_with(k)
                    || Path::new(k).starts_with(existing)
            }) {
                return Err(format!("Oturum #{id} kullanıyor · {existing}"));
            }
        }
    }
    Ok(())
}

fn generated(name: &str) -> bool {
    let Some(tail) = name.strip_prefix(".newterminal-") else {
        return false;
    };
    let mut fields = tail.split('-');
    (0..3).all(|_| {
        fields
            .next()
            .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
    }) && fields.next().is_none()
}

fn owner(root: &Path, tree: &Path, base: &str) -> Result<(PathBuf, String), String> {
    let invalid = "Yalnızca bu projeye ait newTerminal çalışma alanları kaldırılabilir.";
    let io = |e: std::io::Error| e.to_string();
    let resolved = |dir: &Path, arg: &str| -> Result<PathBuf, String> {
        let out = git(dir, &["rev-parse", "--path-format=absolute", arg])?;
        Path::new(std::str::from_utf8(&out).map_err(|_| invalid)?.trim())
            .canonicalize()
            .map_err(io)
    };
    let (project, target) = validate(root, tree, base)?;
    if target.parent() != project.parent()
        || tree.parent() != root.parent()
        || target.file_name() != tree.file_name()
        || !target
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(generated)
        || fs::symlink_metadata(tree).map_err(io)?.file_attributes() & 0x400 != 0
        || fs::symlink_metadata(tree.join(".git"))
            .map_err(io)?
            .file_attributes()
            & 0x400
            != 0
    {
        return Err(invalid.into());
    }
    let common = resolved(root, "--git-common-dir")?;
    let admin = resolved(tree, "--git-dir")?;
    if admin.parent() != Some(common.join("worktrees").as_path())
        || Path::new(fs::read_to_string(admin.join("gitdir")).map_err(io)?.trim())
            .canonicalize()
            .map_err(io)?
            != target.join(".git")
    {
        return Err(invalid.into());
    }
    Ok((
        admin.join("newterminal-owner"),
        format!("{}\n{}\n{base}", project.display(), target.display()),
    ))
}

pub fn worktree(root: &Path, id: u64) -> Result<(PathBuf, String), String> {
    let root = std::path::absolute(root).map_err(|e| e.to_string())?;
    if root.parent().is_none() || !root.join(".git").exists() {
        return Err("Ayrı çalışma alanı için proje bir Git deposu olmalı".into());
    }
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let name = format!(".newterminal-{}-{id}-{nonce}", std::process::id());
    let target = root.with_file_name(&name);
    if target.try_exists().map_err(|e| e.to_string())? {
        return Err("Çalışma alanı zaten var".into());
    }
    let out = Command::new("git.exe")
        .creation_flags(0x08000000)
        .current_dir(&root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "worktree",
            "add",
            "--detach",
        ])
        .arg(&target)
        .arg("HEAD")
        .output()
        .map_err(|e| format!("Git · {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "Git · {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let rev = git(&target, &["rev-parse", "HEAD"])?;
    let base = String::from_utf8_lossy(&rev).trim().to_owned();
    if !matches!(base.len(), 40 | 64) || !base.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "Git başlangıç commit'i okunamadı · {}",
            target.display()
        ));
    }
    let (marker, content) = owner(&root, &target, &base)?;
    fs::File::create_new(marker)
        .and_then(|mut f| f.write_all(content.as_bytes()))
        .map_err(|e| format!("Çalışma alanı kaydedilemedi · {} · {e}", target.display()))?;
    Ok((target, base))
}

pub fn owned_marker(root: &Path, tree: &Path, base: &str) -> Result<PathBuf, String> {
    let (marker, expected) = owner(root, tree, base)?;
    if fs::read_to_string(&marker).ok().as_deref() != Some(&expected) {
        return Err("newTerminal sahiplik kaydı bulunamadı veya eşleşmedi".into());
    }
    Ok(marker)
}
pub fn cleanup(root: &Path, tree: &Path, base: &str) -> Result<(), String> {
    let marker = owned_marker(root, tree, base)?;
    let admin = marker.parent().unwrap();
    for file in [
        "locked",
        "MERGE_HEAD",
        "rebase-merge",
        "rebase-apply",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "sequencer",
        "BISECT_START",
        "index.lock",
        "HEAD.lock",
    ] {
        if admin.join(file).try_exists().map_err(|e| e.to_string())? {
            return Err(format!("Git işlemi veya kilit var · {file}"));
        }
    }
    // A detached HEAD can return to its base and still own otherwise unreachable commits.
    if fs::read_to_string(admin.join("HEAD"))
        .map_err(|e| e.to_string())?
        .trim()
        != base
        || String::from_utf8_lossy(&git(tree, &["reflog", "show", "--format=%H", "HEAD"])?)
            .lines()
            .any(|sha| sha != base)
    {
        return Err("Dal veya commit geçmişi değişti · Çalışma alanı korundu".into());
    }
    if git(tree, &["ls-files", "-v", "-z"])?
        .split(|&b| b == 0)
        .any(|f| !f.is_empty() && f[0] != b'H')
        || !git(
            tree,
            &[
                "-c",
                "core.fsmonitor=false",
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignored=matching",
                "--ignore-submodules=none",
            ],
        )?
        .is_empty()
    {
        return Err(
            "Çalışma alanı korundu · Değişiklik, izlenmeyen veya yok sayılan dosya var".into(),
        );
    }
    git(
        root,
        &[
            "worktree",
            "remove",
            "--",
            tree.to_str().ok_or("Geçersiz yol")?,
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_meta_and_parent_share_a_reservation() {
        let root = Path::new(".");
        let keys = reserve(
            root,
            "Assets/Foo.prefab, ASSETS\\foo.PREFAB.meta\nScripts",
            1,
            &[],
        )
        .unwrap();
        assert_eq!(keys, ["assets/foo.prefab", "scripts"]);
        let active = [(1, keys)];
        for path in ["", "Assets", "Scripts/Test.cs", "Assets/foo.prefab.meta"] {
            assert!(reserve(root, path, 2, &active).is_err());
        }
        assert!(reserve(root, "Scripts2", 2, &active).is_ok());
        assert!(reserve(root, "Assets", 1, &active).is_ok());
        let all = reserve(root, " , \n", 3, &[]).unwrap();
        assert!(reserve(root, "Other", 4, &[(3, all)]).is_err());
    }

    #[test]
    fn rejects_paths_outside_project() {
        for path in [
            "../A",
            "Assets/../A",
            "C:\\x",
            "\\\\server\\dir",
            ".git/config",
            "A:stream",
            "Assets/.. /x",
        ] {
            assert!(reserve(Path::new("."), path, 1, &[]).is_err(), "{path}");
        }
    }

    #[test]
    fn worktree_refuses_a_missing_repository() {
        assert!(worktree(Path::new("Cargo.toml"), 1).is_err());
    }
    #[test]
    fn only_owned_unchanged_worktree_can_be_removed() {
        assert!(!generated(".newterminal-1-user-9"));
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let name = format!("nt-owned-{}-{nonce}", std::process::id());
        let folder = std::env::temp_dir().join(&name);
        fs::create_dir(&folder).unwrap();
        let root = folder.join("project");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q"]).unwrap();
        fs::write(root.join(".gitignore"), "*.ignored\n").unwrap();
        git(&root, &["add", ".gitignore"]).unwrap();
        let commit = [
            "-c",
            "user.name=Test",
            "-c",
            "user.email=guard@example.invalid",
            "commit",
            "--allow-empty",
            "--no-gpg-sign",
            "-qm",
            "test",
        ];
        git(&root, &commit).unwrap();
        let (tree, base) = worktree(&root, 7).unwrap();
        assert!(cleanup(&root, &root, &base).is_err());
        for file in ["local.ignored", "untracked.txt"] {
            fs::write(tree.join(file), "keep").unwrap();
            assert!(cleanup(&root, &tree, &base).is_err());
            assert_eq!(fs::read(tree.join(file)).unwrap(), b"keep");
            fs::remove_file(tree.join(file)).unwrap();
        }
        let (marker, contents) = owner(&root, &tree, &base).unwrap();
        fs::write(&marker, "unknown").unwrap();
        assert!(cleanup(&root, &tree, &base).is_err());
        fs::write(&marker, contents).unwrap();
        cleanup(&root, &tree, &base).unwrap();
        assert!(!tree.exists() && root.join(".gitignore").exists());
        let (tree, base) = worktree(&root, 8).unwrap();
        git(&tree, &commit).unwrap();
        assert!(cleanup(&root, &tree, &base).is_err());
        assert!(tree.exists());
        let expected = std::env::temp_dir().canonicalize().unwrap().join(name);
        assert_eq!(folder.canonicalize().unwrap(), expected);
        fs::remove_dir_all(expected).unwrap();
    }
}
