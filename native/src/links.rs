use crate::{Native, Session, backend};
use gpui::Context;
use serde_json::json;
use std::{
    ops::Range,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Target(String, usize, usize);

pub(crate) fn in_app(file: &str) -> bool {
    let path = Path::new(file);
    backend::source(path) || backend::picture(path)
}

fn linkable(file: &str) -> bool {
    if in_app(file) {
        return true;
    }
    let path = Path::new(file);
    let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
        return false;
    };
    if ext.eq_ignore_ascii_case("exe")
        && path
            .file_stem()
            .is_some_and(|stem| Path::new(stem).extension().is_some())
    {
        return false;
    }
    // Avoid turning ordinary dotted words and version numbers into file links.
    ext.bytes().any(|b| b.is_ascii_alphabetic())
        && (file.contains(['/', '\\'])
            || matches!(
                ext.to_ascii_lowercase().as_str(),
                "zip"
                    | "7z"
                    | "rar"
                    | "tar"
                    | "gz"
                    | "xz"
                    | "bz2"
                    | "apk"
                    | "aab"
                    | "unitypackage"
                    | "pdf"
                    | "docx"
                    | "xlsx"
                    | "pptx"
                    | "mp4"
                    | "wav"
                    | "mp3"
                    | "fbx"
                    | "glb"
            ))
}

pub(crate) fn explorer_file(root: &Path, name: &str) -> Result<PathBuf, String> {
    let path = root.join(name);
    let resolved = path.canonicalize().map_err(|e| format!("{name} · {e}"))?;
    let base = root.canonicalize().map_err(|e| e.to_string())?;
    if !resolved.is_file()
        || std::os::windows::fs::MetadataExt::file_attributes(
            &std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?,
        ) & 0x400
            != 0
        || resolved.strip_prefix(base).map_or(true, |rel| {
            rel.components()
                .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
        })
    {
        return Err("Dosya proje dışında veya geçersiz".into());
    }
    // Keep the original drive path for Explorer after checking the resolved target.
    Ok(path)
}

fn number(s: &str) -> Option<(usize, &str)> {
    let n = s.bytes().take_while(u8::is_ascii_digit).count();
    Some((s[..n].parse().ok().filter(|v| *v > 0)?, &s[n..]))
}
fn suffix(s: &str) -> Option<(usize, usize, usize)> {
    let tail = s.strip_prefix(['"', '\'']).unwrap_or(s);
    let input = tail
        .strip_prefix(", line ")
        .or_else(|| tail.strip_prefix(":line "))
        .or_else(|| tail.strip_prefix([':', '(']))?;
    let (row, rest) = number(input)?;
    let (col, rest) = if let Some(t) = rest
        .strip_prefix([',', ':'])
        .filter(|t| t.starts_with(|c: char| c.is_ascii_digit()))
    {
        number(t)?
    } else {
        (1, rest)
    };
    let rest = if tail.starts_with('(') {
        rest.strip_prefix(')')?
    } else {
        rest
    };
    if rest.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some((row, col, s.len() - rest.len()))
}

fn parse(text: &str) -> Vec<(Range<usize>, Target)> {
    let mut entries = vec![];
    let mut consumed = 0;
    for (dot, _) in text.match_indices('.') {
        let ext = text[dot + 1..]
            .bytes()
            .take_while(u8::is_ascii_alphanumeric)
            .count();
        if !(1..=24).contains(&ext) {
            continue;
        }
        let end = dot + 1 + ext;
        let (line, column, width) = match suffix(&text[end..]) {
            Some(loc) => loc,
            None if text[end..]
                .strip_prefix('.')
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
                || text[end..].chars().next().is_none_or(|c| {
                    c.is_whitespace()
                        || matches!(
                            c,
                            ')' | ']' | '"' | '\'' | '’' | '\u{60}' | ',' | ';' | '>' | '!' | '?'
                        )
                }) =>
            {
                (1, 1, 0)
            }
            _ => continue,
        };
        let before = &text[consumed..dot];
        let quote_start = [end, end + width].into_iter().find_map(|pos| {
            let q = text[pos..].chars().next()?;
            if !matches!(q, '"' | '\'') || text[pos + 1..].starts_with(char::is_alphabetic) {
                return None;
            }
            before.rfind(q)
        });
        let start = if let Some(i) = quote_start {
            i + 1
        } else if let Some((prefix, _)) = before.rsplit_once("(at ") {
            prefix.len() + 4
        } else if let Some(i) = before.as_bytes().windows(3).rposition(|w| {
            w[0].is_ascii_alphabetic() && w[1] == b':' && matches!(w[2], b'\\' | b'/')
        }) {
            if before[..i].ends_with("file:///") {
                i - 8
            } else {
                i
            }
        } else {
            before
                .rmatch_indices(|c: char| {
                    c.is_whitespace() || matches!(c, '\u{60}' | '(' | '[' | '"' | '\'' | '>')
                })
                .next()
                .map_or(0, |(i, s)| i + s.len())
        };
        let start = consumed + start;
        let mut file = &text[start..end];
        if let Some(uri) = file.strip_prefix("file:///") {
            file = uri;
        }
        if file.contains("://") || !linkable(file) {
            continue;
        }
        entries.push((
            start..end + width,
            Target(file.replace("%20", " "), line, column),
        ));
        consumed = end + width;
    }
    entries
}

pub struct Links(Vec<Vec<(Range<usize>, Target)>>);
impl Links {
    pub fn contains(&self, row: usize, byte: usize) -> bool {
        self.at(row, byte).is_some()
    }
    fn at(&self, row: usize, byte: usize) -> Option<&Target> {
        self.0
            .get(row)?
            .iter()
            .find(|(span, _)| span.contains(&byte))
            .map(|(_, target)| target)
    }
}
pub fn visible(screen: &vt100::Screen, ctrl: bool) -> Links {
    if !ctrl {
        return Links(vec![]);
    }
    let (rows, cols) = screen.size();
    let mut links = vec![vec![]; rows as usize];
    let mut starts = vec![];
    let mut text = String::new();
    for (y, line) in screen.rows(0, cols).enumerate() {
        starts.push((y, text.len(), text.len() + line.len()));
        text.push_str(&line);
        if screen.row_wrapped(y as u16) && y + 1 < rows as usize {
            continue;
        }
        for (range, target) in parse(&text) {
            for &(row, start, end) in &starts {
                if range.end > start && range.start < end {
                    links[row].push((
                        range.start.saturating_sub(start)..(range.end.min(end) - start),
                        target.clone(),
                    ));
                }
            }
        }
        text.clear();
        starts.clear();
    }
    Links(links)
}

pub fn hit(session: &Session, (row, byte): (usize, usize), top: usize) -> Option<Target> {
    let screen = session
        .selection
        .as_ref()
        .map_or_else(|| session.screen.screen(), |s| &s.screen);
    visible(screen, true)
        .at(row.checked_sub(top)?, byte)
        .cloned()
}

fn relative(root: &Path, raw: &str) -> Result<String, String> {
    let invalid = "Bağlantı proje dışında veya geçersiz";
    let path = Path::new(raw);
    if raw.starts_with(['/', '\\']) || raw.chars().any(char::is_control) {
        return Err(invalid.into());
    }
    let mut parts = path.components();
    if path.is_absolute() {
        let prefix = root.to_string_lossy();
        for base in Path::new(prefix.trim_start_matches(r"\\?\")).components() {
            if !parts
                .next()
                .is_some_and(|part| part.as_os_str().eq_ignore_ascii_case(base.as_os_str()))
            {
                return Err(invalid.into());
            }
        }
    }
    let mut file = PathBuf::new();
    for c in parts {
        if c == Component::CurDir {
            continue;
        }
        let Component::Normal(part) = c else {
            return Err(invalid.into());
        };
        let name = part.to_str().ok_or(invalid)?;
        if name.starts_with('.')
            || name.ends_with([' ', '.'])
            || name.contains(':')
            || name.eq_ignore_ascii_case(".git")
        {
            return Err(invalid.into());
        }
        file.push(part);
    }
    if !linkable(raw) || file == Path::new(crate::profile::NAME) {
        return Err(invalid.into());
    }
    Ok(file.to_string_lossy().into_owned())
}

pub fn outputs(text: &str) -> Vec<String> {
    let mut files = Vec::new();
    for line in text.lines().rev() {
        let Some(file) = line
            .trim()
            .trim_start_matches("│ ")
            .strip_prefix("SHELBAY_OPEN ")
            .map(|s| s.trim().trim_matches('"'))
        else {
            continue;
        };
        let file = file.strip_prefix("./").unwrap_or(file);
        if file.len() > 512
            || file.contains('\\')
            || file.split('/').any(|s| s.starts_with('.') || s.is_empty())
            || relative(Path::new("."), file).is_err()
            || files.iter().any(|s| s == file)
        {
            continue;
        }
        files.push(file.to_owned());
        if files.len() == 12 {
            break;
        }
    }
    files.reverse();
    files
}
pub fn output_target(file: String) -> Target {
    Target(file, 1, 1)
}

impl Native {
    pub(crate) fn open_link(
        &mut self,
        id: u64,
        target: Target,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let session = self
            .sessions
            .iter()
            .find(|s| s.id == id)
            .ok_or("Terminal kapandı")?;
        let project = session.project;
        let project_path = PathBuf::from(
            self.projects[project]["id"]
                .as_str()
                .ok_or("Proje bulunamadı")?,
        );
        let isolated = !session.job.tree.is_empty();
        let root = if isolated {
            Path::new(&session.job.tree)
        } else {
            &project_path
        };
        if isolated
            && (root.parent() != project_path.parent()
                || std::os::windows::fs::MetadataExt::file_attributes(
                    &std::fs::symlink_metadata(root).map_err(|e| e.to_string())?,
                ) & 0x400
                    != 0
                || !root
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with(".newterminal-"))
                || !root.join(".git").is_file()
                || root.canonicalize().map_err(|e| e.to_string())?.parent()
                    != project_path
                        .canonicalize()
                        .map_err(|e| e.to_string())?
                        .parent())
        {
            return Err("Ayrı çalışma alanı doğrulanamadı".into());
        }
        let name = relative(root, &target.0)?;
        if !in_app(&name) {
            let path = explorer_file(root, &name)?;
            cx.reveal_path(&path);
            self.status = format!("Dosya Gezgini · {name}");
            cx.notify();
            return Ok(());
        }
        let editable = isolated
            && session.ended
            && !session.job.stopping
            && session
                .job
                .outputs
                .iter()
                .any(|f| Path::new(f) == Path::new(&name))
            && self
                .changes
                .entries
                .iter()
                .any(|e| e.id == id && e.tree == session.job.tree && e.applied.is_none());
        let root = root.to_owned();
        if backend::picture(Path::new(&name)) {
            if !self.choose(project, cx) {
                return Ok(());
            }
            return self.open_image(&root, &name, isolated, cx);
        }
        let path = backend::inside(&root, &name).map_err(|e| e.to_string())?;
        if !self.choose(project, cx) {
            return Ok(());
        }
        if isolated {
            if self.code != self.original {
                return Err("Önce açık dosyayı kaydet".into());
            }
            let body = backend::read_text(&path).map_err(|e| e.to_string())?;
            self.file.clear();
            self.code = body;
            self.original = self.code.clone();
            self.caret = 0;
            self.edit = Default::default();
            if editable
                && !path
                    .file_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case("AGENTS.md"))
            {
                self.edit.tree_file = Some((id, name.clone()));
                if crate::editor::document(&name).is_some() {
                    self.edit.owner = Some(self.project());
                }
            } else {
                self.edit.preview = Some(format!("#{id} · Salt okunur · {name}"));
            }
            self.diagnostics = serde_json::Value::Null;
        } else {
            if self.file == name
                && self.code == self.original
                && backend::read_text(&path).is_ok_and(|body| body != self.code)
            {
                self.file.clear();
            }
            self.open_file(&name, cx);
            if self.file != name || self.foreign_document() {
                return Ok(());
            }
        }
        self.jump_to(&json!({"line":target.1,"column":target.2}), cx);
        self.focus_editor(cx);
        self.status = format!("{name}:{}:{}", target.1, target.2);
        if self.detached.contains_key(&id) {
            let main = self.main_window;
            cx.defer(move |cx| {
                let _ = main.update(cx, |_, w, _| w.activate_window());
            });
        }
        Ok(())
    }
    pub fn follow_link(
        &mut self,
        id: u64,
        point: (usize, usize),
        top: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target) = self
            .sessions
            .iter()
            .find(|s| s.id == id)
            .and_then(|s| hit(s, point, top))
        else {
            return false;
        };
        if let Err(e) = self.open_link(id, target, cx) {
            self.status = e;
            cx.notify();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn common_terminal_diagnostics() {
        for (text, file, line, column) in [
            (" --> src/main.rs:2:5", "src/main.rs", 2, 5),
            ("at init (app/logic.ts:6:8)", "app/logic.ts", 6, 8),
            (
                "node (file:///C:/Dev/My%20Code/index.js:5:16)",
                "C:/Dev/My Code/index.js",
                5,
                16,
            ),
            (
                r#" File "My Folder/main.py", line 16, in test"#,
                "My Folder/main.py",
                16,
                1,
            ),
            (
                "Run() (at Assets/Foo Bar.cs:38)",
                "Assets/Foo Bar.cs",
                38,
                1,
            ),
            (
                r#" "Assets/Foo Bar.cs"(7,2): error CS123"#,
                "Assets/Foo Bar.cs",
                7,
                2,
            ),
            (
                r"C:\My Code\Game\Fx.cs(4,19)",
                r"C:\My Code\Game\Fx.cs",
                4,
                19,
            ),
        ] {
            let links = parse(text);
            assert_eq!(links.len(), 1, "{text}");
            assert_eq!(links[0].1, Target(file.into(), line, column));
        }
    }
    #[test]
    fn project_relative_markdown() {
        for text in [
            "./TODO.md",
            "Çıktı ./TODO.md. Bitti",
            "Liste ./TODO.md'yi aç",
            "[Liste](./TODO.md)",
            "`./TODO.md`",
        ] {
            let start = text.find("./TODO.md").unwrap();
            assert_eq!(
                parse(text),
                [(start..start + 9, Target("./TODO.md".into(), 1, 1))]
            );
        }
        assert_eq!(
            outputs(
                "SHELBAY_OPEN ./TODO.md\nSHELBAY_OPEN ./../secret.md\nSHELBAY_OPEN ./.local/config.json"
            ),
            ["TODO.md"]
        );
        assert!(parse("./TODO.md.exe").is_empty());
    }
    #[test]
    fn reveal_build_outputs_without_opening_them() {
        let demo = "Builds/IncrementalGame-Menu-Demo.zip";
        let mut p = vt100::Parser::new(4, 18, 0);
        p.process(format!("→ {demo}").as_bytes());
        let links = visible(p.screen(), true);
        for row in 0..2 {
            assert_eq!(links.at(row, 6).unwrap().0, demo);
        }
        for file in [
            demo,
            r"Builds\test file.7z",
            "part.tar.gz",
            "App.APK",
            "Builds/demo.unitypackage",
            "Builds/setup.exe",
            "data/result.bin",
        ] {
            assert_eq!(parse(&format!("Teslim: \"{file}\"."))[0].1.0, file);
            assert!(!in_app(file));
        }
        assert_eq!(
            outputs(&format!("SHELBAY_OPEN {demo}\nSHELBAY_OPEN ../x.zip")),
            [demo]
        );
        assert!(parse("1.23  example.com https://example.org/out.zip").is_empty());
        for file in ["TODO.md", "foo.png", "data.json", "data.asset"] {
            assert!(in_app(file));
        }
        let dir = std::env::temp_dir().join(format!("shelbay-links-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::create_dir(dir.join("Builds")).unwrap();
        let name = relative(&dir, demo).unwrap();
        assert!(explorer_file(&dir, &name).is_err());
        std::fs::write(dir.join(demo), b"test").unwrap();
        assert_eq!(explorer_file(&dir, &name).unwrap(), dir.join(demo));
        assert!(explorer_file(&dir, "Builds").is_err());
        std::fs::write(dir.join("outside.zip"), b"outside").unwrap();
        assert!(explorer_file(&dir.join("Builds"), r"..\outside.zip").is_err());
        std::fs::remove_file(dir.join("outside.zip")).unwrap();
        std::fs::remove_file(dir.join(demo)).unwrap();
        std::fs::remove_dir(dir.join("Builds")).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn output_paths() {
        assert_eq!(
            outputs(
                "│ SHELBAY_OPEN docs/my notes.md\nSHELBAY_OPEN ../test.md\nSHELBAY_OPEN .local/key.json\nSHELBAY_OPEN x.png"
            ),
            ["docs/my notes.md", "x.png"]
        );
        assert_eq!(parse("a.md b.asset data.json test.png").len(), 4);
        assert!(parse("out.json.exe").is_empty());
    }
    #[test]
    fn wrapped_position_matches_rendered_bytes() {
        let mut p = vt100::Parser::new(3, 14, 20);
        p.process("→ app/Foo.cs:12:3".as_bytes());
        let links = visible(p.screen(), true);
        assert!(!links.contains(0, 1));
        assert!(links.contains(0, 5));
        assert_eq!(links.at(1, 0).unwrap().1, 12);
        assert!(!visible(p.screen(), false).contains(1, 0));
    }
    #[test]
    fn multiple_links_do_not_share_a_prefix() {
        let row = r#"C:\Dev\a.cs:3 and "code with spaces/lib.rs:9:4" and next.js:13"#;
        let links = parse(row);
        assert_eq!(links.len(), 3);
        assert_eq!(links[1].1, Target("code with spaces/lib.rs".into(), 9, 4));
        assert_eq!(links[2].1, Target("next.js".into(), 13, 1));
    }
    #[test]
    fn restrict_links_to_session() {
        let root = Path::new(r"C:\Dev");
        assert_eq!(relative(root, "c:/dev/src/Foo.py").unwrap(), r"src\Foo.py");
        for path in [
            "C:/Dev2/app.cs",
            "../Foo.cs",
            r"\\files\path\app.py",
            "C:foo.cs",
            "Assets/../Foo.cs",
            "a:x.py",
            "a.exe",
            "test/.. /file.js",
        ] {
            assert!(relative(root, path).is_err(), "{path}");
        }
    }
}
