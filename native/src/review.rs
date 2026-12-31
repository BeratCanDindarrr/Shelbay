use base64::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Write},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

const LIMIT: usize = 8 * 1024 * 1024;
const SIZE_ERROR: &str = "İnceleme sınırı 128 dosya ve toplam 8 MiB";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Report {
    pub files: Vec<String>,
    pub diff: String,
    pub errors: Vec<String>,
    root: PathBuf,
    tree: PathBuf,
    base: String,
    images: Vec<[Option<String>; 2]>,
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let result = Command::new("git.exe")
        .creation_flags(0x08000000)
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .args(["-c", "core.hooksPath=/dev/null", "--no-pager"])
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if !result.status.success()
        && !(args.contains(&"--no-index") && result.status.code() == Some(1))
    {
        return Err(format!(
            "Git · {}",
            String::from_utf8_lossy(&result.stderr).trim()
        ));
    }
    Ok(result.stdout)
}

fn paths(dir: &Path, args: &[&str]) -> Result<BTreeSet<String>, String> {
    let data = String::from_utf8(git(dir, args)?).map_err(|_| "UTF-8 olmayan dosya adı")?;
    Ok(data.split_terminator('\0').map(str::to_owned).collect())
}

pub(crate) fn validate(root: &Path, tree: &Path, base: &str) -> Result<(PathBuf, PathBuf), String> {
    if !matches!(base.len(), 40 | 64) || !base.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("Geçersiz başlangıç commit'i".into());
    }
    let canonical = |p: &Path| p.canonicalize().map_err(|e| e.to_string());
    let root = canonical(root)?;
    let tree = canonical(tree)?;
    let common = |p: &Path| {
        let raw = git(
            p,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?;
        canonical(Path::new(String::from_utf8_lossy(&raw).trim()))
    };
    if root == tree
        || !root.join(".git").exists()
        || !tree.join(".git").is_file()
        || common(&root)? != common(&tree)?
    {
        return Err("Çalışma alanı bu projeye ait değil".into());
    }
    git(&root, &["cat-file", "-e", &format!("{base}^{{commit}}")])?;
    Ok((root, tree))
}

fn allowed(name: &str, scope: &[String]) -> bool {
    let key = name.to_lowercase();
    let asset = key.strip_suffix(".meta").unwrap_or(&key);
    scope
        .iter()
        .any(|f| f == "*" || Path::new(asset).starts_with(f) && !f.is_empty())
}

fn safe_path(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let mut path = dir.to_owned();
    for part in name.split('/') {
        let device = part
            .split('.')
            .next()
            .unwrap()
            .trim_end()
            .to_ascii_uppercase();
        if part.is_empty()
            || part.ends_with([' ', '.'])
            || part.contains(['\\', ':', '*', '?', '"', '<', '>', '|', '~'])
            || part.chars().any(char::is_control)
            || part.eq_ignore_ascii_case(".git")
            || matches!(
                device.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            )
            || device.len() == 4
                && (device.starts_with("LPT") || device.starts_with("COM"))
                && device.as_bytes()[3].is_ascii_digit()
        {
            return Err(format!("Güvenli olmayan yol · {name}"));
        }
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(m) if m.file_attributes() & 0x400 != 0 => {
                return Err(format!("Bağlantı desteklenmiyor · {name}"));
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
            _ => {}
        }
    }
    Ok(path)
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let file = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let mut bytes = Vec::new();
    file.take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > LIMIT {
        return Err(SIZE_ERROR.into());
    }
    Ok(Some(bytes))
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn io(e: std::io::Error) -> String {
    e.to_string()
}

impl Report {
    fn bytes(&self, i: usize, side: usize) -> Result<Option<Vec<u8>>, String> {
        self.images[i][side]
            .as_ref()
            .map(|s| BASE64_STANDARD.decode(s).map_err(|e| e.to_string()))
            .transpose()
    }

    // Build the binary patch from verified bytes, never from editable preview text.
    fn patch(&self, reverse: bool, apply: bool) -> Result<String, String> {
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("nt-review-{}-{nonce}", std::process::id()));
        fs::create_dir(&dir).map_err(io)?;
        let scratch = Scratch(dir);
        let mut left = LIMIT;
        for (side, folder) in ["before", "after"].iter().enumerate() {
            let base = scratch.0.join(folder);
            fs::create_dir(&base).map_err(io)?;
            for (i, name) in self.files.iter().enumerate() {
                if let Some(data) = self.bytes(i, side)? {
                    left = left.checked_sub(data.len()).ok_or(SIZE_ERROR)?;
                    let file = safe_path(&base, name)?;
                    fs::create_dir_all(file.parent().unwrap()).map_err(io)?;
                    fs::File::create_new(file)
                        .and_then(|mut f| f.write_all(&data))
                        .map_err(io)?;
                }
            }
        }
        let args = [
            "-c",
            "core.autocrlf=false",
            "diff",
            "--no-index",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "before",
            "after",
        ];
        let mut binary = args.to_vec();
        if apply {
            binary.insert(4, "--binary");
        }
        let raw = git(&scratch.0, &binary)?;
        if apply {
            fs::write(scratch.0.join("change.patch"), raw).map_err(io)?;
            let side = usize::from(reverse);
            let base = scratch.0.join(if reverse { "after" } else { "before" });
            let mut opts = vec![
                "-c",
                "core.autocrlf=false",
                "apply",
                "--binary",
                "--whitespace=nowarn",
                "-p2",
            ];
            if reverse {
                opts.push("--reverse");
            }
            opts.push("../change.patch");
            git(&base, &opts)?;
            for (i, name) in self.files.iter().enumerate() {
                if read(&safe_path(&base, name)?)? != self.bytes(i, 1 - side)? {
                    return Err(format!("Yama doğrulanamadı · {name}"));
                }
            }
            return Ok(String::new());
        }
        let n = raw.len().min(128 * 1024);
        let mut preview = String::from_utf8_lossy(&raw[..n]).into_owned();
        if raw.len() > n {
            preview.push_str("\n… Önizleme 128 KiB ile sınırlı.");
        }
        Ok(preview)
    }
}

fn staged_changes(root: &Path, base: &str) -> Result<BTreeSet<String>, String> {
    paths(
        root,
        &[
            "diff",
            "--cached",
            "--no-renames",
            "--name-only",
            "-z",
            base,
            "--",
        ],
    )
}

fn baseline(root: &Path, base: &str, name: &str, left: usize) -> Result<Option<Vec<u8>>, String> {
    let spec = format!(":(literal){name}");
    let entry = git(root, &["ls-tree", "-z", "-l", base, "--", &spec])?;
    Ok(if entry.is_empty() {
        None
    } else {
        if !entry.starts_with(b"100644 ") && !entry.starts_with(b"100755 ") {
            return Err(format!("Dosya türü desteklenmiyor · {name}"));
        }
        let size = String::from_utf8_lossy(&entry)
            .split_whitespace()
            .nth(3)
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(usize::MAX);
        if size > left {
            return Err(SIZE_ERROR.into());
        }
        Some(git(
            root,
            &["cat-file", "--filters", &format!("{base}:{name}")],
        )?)
    })
}

pub fn inspect(root: &Path, tree: &Path, base: &str, files: &[String]) -> Result<Report, String> {
    let (root, tree) = validate(root, tree, base)?;
    let raw = git(
        &tree,
        &[
            "diff",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--raw",
            "-z",
            base,
            "--",
        ],
    )?;
    let raw = std::str::from_utf8(&raw).map_err(|_| "UTF-8 olmayan dosya adı")?;
    let mut entries = raw.split_terminator('\0');
    let mut names = BTreeSet::new();
    while let Some(header) = entries.next() {
        let name = entries.next().ok_or("Geçersiz Git kaydı")?;
        let mut fields = header.trim_start_matches(':').split_whitespace();
        let old = fields.next();
        let new = fields.next();
        if !matches!(new, Some("000000" | "100644" | "100755"))
            || old != new && old != Some("000000") && new != Some("000000")
        {
            return Err(format!(
                "Dosya türü veya mod değişikliği desteklenmiyor · {name}"
            ));
        }
        names.insert(name.to_string());
    }
    names.extend(paths(
        &tree,
        &["ls-files", "-z", "--others", "--exclude-standard"],
    )?);
    if names.len() > 128 {
        return Err(SIZE_ERROR.into());
    }
    let staged = staged_changes(&root, base)?;
    let mut report = Report {
        files: names.into_iter().collect(),
        root,
        tree,
        base: base.into(),
        images: vec![],
        diff: String::new(),
        errors: vec![],
    };
    let mut left = LIMIT;
    let mut seen = BTreeSet::new();
    for name in &report.files {
        if !allowed(name, files) {
            report
                .errors
                .push(format!("Görev kapsamı dışında · {name}"));
        }
        if !seen.insert(name.to_lowercase()) {
            return Err(format!("Dosya adı çakışması · {name}"));
        }
        let dst = safe_path(&report.root, name)?;
        let src = safe_path(&report.tree, name)?;
        let before = baseline(&report.root, base, name, left)?;
        let after = read(&src)?;
        if before == after {
            return Err(format!(
                "Dosya modu veya filtre değişikliği desteklenmiyor · {name}"
            ));
        }
        if staged.contains(name) || read(&dst)? != before {
            report
                .errors
                .push(format!("Ana projede değişiklik var · {name}"));
        }
        for data in [&before, &after].into_iter().flatten() {
            left = left.checked_sub(data.len()).ok_or(SIZE_ERROR)?;
        }
        report
            .images
            .push([before, after].map(|data| data.map(|d| BASE64_STANDARD.encode(d))));
    }
    if !report.files.is_empty() {
        report.diff = report.patch(false, false)?;
    }
    Ok(report)
}

// Check each path again immediately before replacing it; never overwrite a new file.
fn install(r: &Report, i: usize, side: usize) -> Result<(), String> {
    let name = &r.files[i];
    let dst = safe_path(&r.root, name)?;
    let before = r.bytes(i, side)?;
    let after = r.bytes(i, 1 - side)?;
    let guard = if let Some(expected) = &before {
        let mut f = fs::OpenOptions::new()
            .read(true)
            .share_mode(1 | 4)
            .open(&dst)
            .map_err(io)?;
        let mut current = Vec::new();
        (&mut f)
            .take(expected.len() as u64 + 1)
            .read_to_end(&mut current)
            .map_err(io)?;
        if &current != expected || f.metadata().map_err(io)?.permissions().readonly() {
            return Err(format!("Dosya değişti veya salt okunur · {name}"));
        }
        Some(f)
    } else {
        None
    };
    if let Some(data) = after {
        let parent = dst.parent().unwrap();
        fs::create_dir_all(parent).map_err(io)?;
        let tmp = parent.join(format!(".nt-patch-{}-{i}.tmp", std::process::id()));
        let mut f = fs::File::create_new(&tmp).map_err(io)?;
        let result = (|| {
            f.write_all(&data)?;
            f.sync_all()?;
            drop(f);
            if guard.is_some() {
                fs::rename(&tmp, &dst)
            } else {
                fs::hard_link(&tmp, &dst)
            }
        })();
        let _ = fs::remove_file(tmp);
        result.map_err(io)
    } else if guard.is_some() {
        fs::remove_file(dst).map_err(io)
    } else {
        Err("Geçersiz silme isteği".into())
    }
}

fn transfer(
    root: &Path,
    tree: &Path,
    base: &str,
    files: &[String],
    r: &Report,
    reverse: bool,
) -> Result<(), String> {
    let (a, b) = validate(root, tree, base)?;
    if r.root != a
        || r.tree != b
        || r.base != base
        || !r.errors.is_empty()
        || r.files.is_empty()
        || r.files.len() > 128
        || r.images.len() != r.files.len()
    {
        return Err("İnceleme geçersiz veya engellenmiş".into());
    }
    if !reverse && inspect(root, tree, base, files)? != *r {
        return Err("İçerik değişti. Tekrar incele.".into());
    }
    let staged = if reverse {
        staged_changes(&a, base)?
    } else {
        BTreeSet::new()
    };
    let side = usize::from(reverse);
    let mut seen = BTreeSet::new();
    for (i, name) in r.files.iter().enumerate() {
        if !allowed(name, files)
            || !seen.insert(name.to_lowercase())
            || staged.contains(name)
            || read(&safe_path(&a, name)?)? != r.bytes(i, side)?
            || reverse && baseline(&a, base, name, LIMIT)? != r.bytes(i, 0)?
        {
            return Err(format!("Kapsam veya dosya değişti · {name}"));
        }
    }
    r.patch(reverse, true)?;
    for i in 0..r.files.len() {
        if let Err(e) = install(r, i, side) {
            let mut errors = vec![e];
            for j in (0..i).rev() {
                if let Err(rollback) = install(r, j, 1 - side) {
                    errors.push(format!("Geri alınamadı · {} · {rollback}", r.files[j]));
                }
            }
            return Err(errors.join("\n"));
        }
    }
    Ok(())
}

pub fn apply(
    root: &Path,
    tree: &Path,
    base: &str,
    files: &[String],
    expected: &Report,
) -> Result<(), String> {
    transfer(root, tree, base, files, expected, false)
}
pub fn undo(
    root: &Path,
    tree: &Path,
    base: &str,
    files: &[String],
    expected: &Report,
) -> Result<(), String> {
    transfer(root, tree, base, files, expected, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn safe_scope() {
        assert!(allowed("Assets/X.png.meta", &["assets/x.png".into()]));
        assert!(!allowed("Assets/Other", &["assets/x.png".into()]));
        for name in [
            "../a",
            "C:/p",
            "dir/../a",
            ".git/index",
            "a:b",
            "con",
            "/tmp",
            "a\\..\\b",
        ] {
            assert!(safe_path(Path::new("."), name).is_err(), "{name}");
        }
    }
    #[test]
    fn review_temporary_git_repo() {
        let dir = std::env::temp_dir().join(format!(
            "nt-git-review-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let fixture = Scratch(dir);
        let root = fixture.0.join("root");
        let tree = fixture.0.join("tree");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q"]).unwrap();
        git(&root, &["config", "core.autocrlf", "false"]).unwrap();
        fs::write(root.join("Board.cs"), b"before\n").unwrap();
        fs::write(root.join("Unused.cs"), b"class Unused {}\n").unwrap();
        fs::write(root.join("Board.cs.meta"), b"guid: 321\n").unwrap();
        fs::write(root.join("removed.bin"), [0, 1, 2]).unwrap();
        git(&root, &["add", "."]).unwrap();
        git(
            &root,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=guard@example.invalid",
                "commit",
                "--no-gpg-sign",
                "-qm",
                "test",
            ],
        )
        .unwrap();
        let base = String::from_utf8(git(&root, &["rev-parse", "HEAD"]).unwrap()).unwrap();
        let base = base.trim();
        git(&root, &["worktree", "add", "--detach", "../tree", "HEAD"]).unwrap();
        let other = fixture.0.join("other");
        git(&root, &["worktree", "add", "--detach", "../other", "HEAD"]).unwrap();
        fs::write(other.join("Board.cs"), b"alternative\n").unwrap();
        let alternative = inspect(&root, &other, base, &["board.cs".into()]).unwrap();
        assert!(alternative.diff.contains("+alternative"));
        fs::write(tree.join("Board.cs"), b"after\n").unwrap();
        fs::write(tree.join("Board.cs.meta"), b"guid: 321\nvalue: 5\n").unwrap();
        fs::write(tree.join("new.png"), [0, 255, 2]).unwrap();
        fs::write(tree.join("new.png.meta"), b"guid: 123\n").unwrap();
        fs::remove_file(tree.join("removed.bin")).unwrap();
        let scope = vec!["board.cs".into(), "removed.bin".into(), "new.png".into()];
        let denied = inspect(&root, &tree, base, &scope[..2]).unwrap();
        assert_eq!(denied.errors.len(), 2);
        assert!(apply(&root, &tree, base, &scope[..2], &denied).is_err());
        let report = inspect(&root, &tree, base, &scope).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.diff.contains("+after"));
        fs::remove_file(other.join("Unused.cs")).unwrap();
        let compare = |id, path: &Path, estimate| {
            let entry = crate::changes::Entry {
                id,
                project: root.display().to_string(),
                tree: path.display().to_string(),
                base: base.into(),
                label: "Review".into(),
                scope: vec!["*".into()],
                applied: None,
            };
            crate::changes::comparison(&entry, estimate, true, None)
        };
        let (first, a) = compare(1, &tree, Some(0.25));
        let (second, b) = compare(2, &other, None);
        assert!(first.contains("0.25 USD") && second.contains("Tahmin yok"));
        assert!(a.contains("+after") && !a.contains("+alternative"));
        assert!(b.contains("+alternative") && !b.contains("+after"));
        assert!(b.contains("Unused.cs silindi") && b.contains("Çalıştırılmadı"));
        fs::write(other.join("Unused.cs"), b"class Unused {}\n").unwrap();
        fs::write(tree.join("Board.cs"), b"changed\n").unwrap();
        assert!(apply(&root, &tree, base, &scope, &report).is_err());
        fs::write(tree.join("Board.cs"), b"after\n").unwrap();
        fs::write(root.join("Board.cs"), b"local\n").unwrap();
        assert!(apply(&root, &tree, base, &scope, &report).is_err());
        fs::write(root.join("Board.cs"), b"before\n").unwrap();
        let collision = root.join(format!(".nt-patch-{}-1.tmp", std::process::id()));
        fs::write(&collision, b"other").unwrap();
        assert!(apply(&root, &tree, base, &scope, &report).is_err());
        assert_eq!(fs::read(root.join("Board.cs")).unwrap(), b"before\n");
        assert_eq!(fs::read(&collision).unwrap(), b"other");
        fs::remove_file(collision).unwrap();
        apply(&root, &tree, base, &scope, &report).unwrap();
        assert_eq!(fs::read(other.join("Board.cs")).unwrap(), b"alternative\n");
        assert!(apply(&root, &other, base, &["board.cs".into()], &alternative).is_err());
        assert_eq!(fs::read(root.join("new.png")).unwrap(), [0, 255, 2]);
        assert_eq!(fs::read(root.join("Board.cs")).unwrap(), b"after\n");
        assert!(!root.join("removed.bin").exists());
        fs::write(root.join("new.png"), [3, 2]).unwrap();
        assert!(undo(&root, &tree, base, &scope, &report).is_err());
        fs::write(root.join("new.png"), [0, 255, 2]).unwrap();
        let mut stale = report.clone();
        stale.images[0][0] = Some(BASE64_STANDARD.encode("stale"));
        assert!(undo(&root, &tree, base, &scope, &stale).is_err());
        fs::write(tree.join("Board.cs"), b"changed again").unwrap();
        undo(&root, &tree, base, &scope, &report).unwrap();
        assert_eq!(fs::read(other.join("Board.cs")).unwrap(), b"alternative\n");
        assert!(git(&root, &["status", "--porcelain"]).unwrap().is_empty());
    }
}
