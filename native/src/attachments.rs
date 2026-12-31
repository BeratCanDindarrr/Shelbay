use super::*;
use gpui::{ClipboardEntry, ClipboardItem, ExternalPaths};
use std::{fs, io::Write, path::Path, time::SystemTime};

#[derive(PartialEq, Debug)]
pub(super) struct Picture {
    pub(super) path: PathBuf,
    created: SystemTime,
}

impl Drop for Picture {
    fn drop(&mut self) {
        if self
            .path
            .parent()
            .is_some_and(|dir| recovery::local(dir).is_ok())
            && fs::symlink_metadata(&self.path)
                .is_ok_and(|m| m.is_file() && m.created().ok() == Some(self.created))
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl Draft {
    pub(crate) fn release_images(&mut self) {
        for image in self.pictures.drain(..) {
            let path = image.path.to_string_lossy();
            self.fields[0] = self.fields[0]
                .replace(&format!("\"{path}\""), "[Görseli yeniden ekle]")
                .replace(path.as_ref(), "[Görseli yeniden ekle]");
        }
    }
}

impl Record {
    pub(crate) fn release_images(&mut self) {
        self.pictures.clear();
        if let Some(d) = self.retry.as_mut() {
            d.release_images();
        }
    }
    pub(crate) fn has_images(&self) -> bool {
        !self.pictures.is_empty() || self.retry.as_ref().is_some_and(|d| !d.pictures.is_empty())
    }
}

#[test]
fn paste_preserves_original_paths_without_executing() {
    let files = [
        PathBuf::from(r"C:\İş\A B's.pdf"),
        PathBuf::from(r"D:\$(test).mp4"),
    ];
    let mut item = ClipboardItem::new_string("preview".into());
    item.entries
        .push(ClipboardEntry::ExternalPaths(ExternalPaths(
            files.to_vec().into(),
        )));
    assert_eq!(
        attachment(&item, false, &mut vec![]).unwrap(),
        r#""C:\İş\A B's.pdf" "D:\$(test).mp4" "#
    );
    assert_eq!(
        attachment(&item, true, &mut vec![]).unwrap(),
        r"'C:\İş\A B''s.pdf' 'D:\$(test).mp4' "
    );
    assert!(paths_text(&["C:\\a\rtest".into()], false).is_err());
    assert!(paths_text(&["test.pdf".into()], false).is_err());
}

#[test]
fn screenshot_preserves_bytes_in_unique_files() {
    let dir = std::env::temp_dir().join(format!("shelbay-paste-{}", std::process::id()));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2, 3)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    let img = gpui::Image {
        id: 1,
        format: gpui::ImageFormat::Png,
        bytes: bytes.into_inner(),
    };
    let a = save_image(&dir, &img).unwrap();
    let b = save_image(&dir, &img).unwrap();
    assert_ne!(a, b);
    assert_eq!(fs::read(&a.path).unwrap(), img.bytes);
    assert_eq!(image::open(&b.path).unwrap().height(), 3);
    let path = a.path.clone();
    let mut draft = Draft::default();
    draft.fields[0] = format!("\"{}\"", path.display());
    draft.pictures.push(Arc::new(a));
    let mut first = Record {
        retry: Some(draft.clone()),
        ..Default::default()
    };
    let mut last = Record {
        retry: Some(draft),
        ..Default::default()
    };
    first.release_images();
    assert!(path.exists());
    last.release_images();
    assert!(!path.exists());
    assert_eq!(last.retry.unwrap().fields[0], "[Görseli yeniden ekle]");
    drop(b);
    fs::remove_dir(dir).unwrap();
}

fn paths_text(paths: &[PathBuf], powershell: bool) -> Result<String, String> {
    if paths.is_empty() {
        return Err("Dosya seçilmedi".into());
    }
    let mut text = String::new();
    for path in paths {
        let name = path.to_str().ok_or("Dosya adı okunamadı")?;
        if !path.is_absolute() || name.contains('"') || name.chars().any(char::is_control) {
            return Err("Geçersiz dosya yolu".into());
        }
        if powershell {
            text.push_str(&format!("'{}' ", name.replace('\'', "''")));
        } else {
            text.push_str(&format!("\"{name}\" "));
        }
    }
    Ok(text)
}

fn save_image(dir: &Path, image: &gpui::Image) -> std::io::Result<Picture> {
    fs::create_dir_all(dir)?;
    recovery::local(dir)?;
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let path = dir.join(format!(
        "paste-{}-{stamp}.{}",
        std::process::id(),
        image.format.extension()
    ));
    let mut file = fs::File::create_new(&path)?;
    if let Err(err) = file.write_all(&image.bytes) {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(err);
    }
    Ok(Picture {
        path,
        created: file.metadata()?.created()?,
    })
}

fn attachment(
    item: &ClipboardItem,
    powershell: bool,
    pictures: &mut Vec<Arc<Picture>>,
) -> Result<String, String> {
    for entry in &item.entries {
        if let ClipboardEntry::ExternalPaths(paths) = entry {
            return paths_text(paths.paths(), powershell);
        }
    }
    for entry in &item.entries {
        if let ClipboardEntry::Image(image) = entry {
            let store = || -> std::io::Result<Picture> {
                let local = std::env::current_dir()?.join("ShelbayTemp");
                fs::create_dir_all(&local)?;
                recovery::local(&local)?;
                save_image(&local.join("Attachments"), image)
            };
            let picture = store().map_err(|e| format!("Görsel kaydedilemedi · {e}"))?;
            let text = paths_text(std::slice::from_ref(&picture.path), powershell)?;
            pictures.push(Arc::new(picture));
            return Ok(text);
        }
    }
    Err("Dosya bulunamadı".into())
}

impl Native {
    pub(crate) fn shutdown_sessions(&mut self) {
        self.backend.shutdown();
        for s in &mut self.sessions {
            s.job.release_images();
        }
        self.jobs = Board::default();
    }

    // None targets the current prompt. Terminal drops use the pane ID even in detached windows.
    pub(crate) fn drop_files(
        &mut self,
        id: Option<u64>,
        paths: &ExternalPaths,
        cx: &mut Context<Self>,
    ) {
        self.insert_files(
            id,
            &ClipboardItem {
                entries: vec![ClipboardEntry::ExternalPaths(paths.clone())],
            },
            cx,
        );
    }

    pub(crate) fn insert_files(
        &mut self,
        id: Option<u64>,
        item: &ClipboardItem,
        cx: &mut Context<Self>,
    ) -> bool {
        if !item.entries.iter().any(|e| {
            matches!(
                e,
                ClipboardEntry::ExternalPaths(_) | ClipboardEntry::Image(_)
            )
        }) {
            return false;
        }
        self.status = match self.route_attachment(id, item, cx) {
            Ok(()) => "Dosya yolu eklendi · Göndermeden önce kontrol et".into(),
            Err(e) => e,
        };
        cx.notify();
        true
    }

    fn route_attachment(
        &mut self,
        id: Option<u64>,
        item: &ClipboardItem,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.sharing.is_some() || self.waiting {
            return Err("Önce bekleyen işlemi tamamla".into());
        }
        if let Some(id) = id {
            let i = self
                .sessions
                .iter()
                .position(|s| s.id == id)
                .ok_or("Terminal kapalı")?;
            let s = &self.sessions[i];
            if s.alert || !s.shell.request.is_empty() || s.ask.visible() {
                return Err("Önce izin veya soru kartını yanıtla".into());
            }
            if s.job.managed() {
                if self.jobs.busy || s.project != self.index {
                    return Err("İlgili projede bir taslak aç".into());
                }
                let mut draft = Draft::new(self.project(), &self.profile);
                draft.target(&s.job.cli, &self.profile);
                draft.fields[0] = attachment(item, false, &mut draft.pictures)?;
                draft.parent = id;
                self.show_draft(draft, cx);
                return Ok(());
            }
            if s.ended || s.blocks.open {
                return Err("Açık bir terminal seç".into());
            }
            let mut pictures = Vec::new();
            let text = attachment(item, s.shell.integrated, &mut pictures)?;
            let data = shell::paste(&text, s.screen.screen().bracketed_paste());
            self.call("input", json!([id, data]))?;
            self.sessions[i].job.pictures.extend(pictures);
            self.sessions[i].jump_bottom();
        } else {
            let project = self.project();
            let b = &mut self.jobs;
            let d = b
                .drafts
                .get_mut(b.current)
                .filter(|d| !b.busy && d.project == project)
                .ok_or("Önce bir görev taslağı aç")?;
            let text = attachment(item, false, &mut d.pictures)?;
            let value = &mut d.fields[0];
            let pos = if b.field == 0 {
                value.floor_char_boundary(b.caret.unwrap_or(value.len()).min(value.len()))
            } else {
                value.len()
            };
            value.insert_str(pos, &text);
            b.field = 0;
            b.caret = Some(pos + text.len());
        }
        Ok(())
    }
}
