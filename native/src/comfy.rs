use crate::{Native, backend::loopback::get, button, project::art};
use gpui::{Context, RenderImage, div, img, prelude::*, px, rgb};
use serde_json::Value;
use std::{
    fs,
    io::{Cursor, Write},
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Gallery {
    jobs: Vec<Job>,
    busy: bool,
}

struct Job {
    project: String,
    port: u16,
    id: String,
    next: Option<Instant>,
    attempts: u16,
    started: Instant,
    elapsed: Duration,
    status: String,
    photos: Vec<Photo>,
}

struct Photo {
    thumb: Arc<RenderImage>,
    label: String,
    png: Vec<u8>,
}

impl Job {
    fn polled(&mut self, result: Result<Option<(Vec<Photo>, usize)>, String>, now: Instant) {
        self.attempts += 1;
        self.elapsed = now.duration_since(self.started);
        self.next = None;
        match result {
            Ok(None) if self.attempts < 600 && self.elapsed < Duration::from_secs(1200) => {
                self.next = Some(now + Duration::from_secs(2))
            }
            Ok(None) => self.status = "Üretim bekleme süresi doldu".into(),
            Ok(Some((photos, total))) => {
                self.status = format!("{} / {total} görsel · İlk 16 görsel, 64 MB", photos.len());
                self.photos = photos;
            }
            Err(e) => self.status = e,
        }
    }
}

impl Photo {
    fn size(&self) -> usize {
        self.png.len() + self.thumb.as_bytes(0).map_or(0, |b| b.len())
    }
}
impl Gallery {
    fn due(&self, now: Instant) -> Option<usize> {
        self.jobs
            .iter()
            .enumerate()
            .filter_map(|(index, j)| j.next.filter(|at| *at <= now).map(|t| (t, index)))
            .min()
            .map(|(_, index)| index)
    }
    pub fn track(&mut self, project: &str, port: u16, id: &str) {
        if port == 0
            || id.is_empty()
            || id.len() > 128
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            || self
                .jobs
                .iter()
                .any(|j| j.id == id && j.project == project && j.port == port)
        {
            return;
        }
        self.jobs.push(Job {
            project: project.into(),
            port,
            id: id.into(),
            next: Some(Instant::now()),
            started: Instant::now(),
            elapsed: Duration::ZERO,
            attempts: 0,
            status: "Üretim bekleniyor".into(),
            photos: vec![],
        });
    }
}

fn outputs<'a>(history: &'a Value, id: &str) -> Result<Option<Vec<(&'a str, &'a str)>>, String> {
    let Some(run) = history.get(id) else {
        return Ok(None);
    };
    if run["status"]["status_str"] == "error" {
        return Err("Üretim başarısız · ComfyUI kayıtlarını kontrol et".into());
    }
    if run["status"]["completed"] == false {
        return Ok(None);
    }
    let mut images = Vec::new();
    for node in run["outputs"]
        .as_object()
        .ok_or("ComfyUI outputs eksik")?
        .values()
    {
        for item in node["images"].as_array().into_iter().flatten() {
            if item["type"] != "output" {
                continue;
            }
            let file = item["filename"].as_str().ok_or("Dosya adı eksik")?;
            let sub = item["subfolder"].as_str().unwrap_or("");
            if file.is_empty()
                || file.contains(['\\', '/'])
                || [file, sub].iter().any(|s| {
                    s.contains([':', '\0'])
                        || s.len() > 512
                        || Path::new(s)
                            .components()
                            .any(|c| !matches!(c, Component::Normal(_)))
                })
            {
                return Err("ComfyUI dosya yolu geçersiz".into());
            }
            images.push((file, sub));
        }
    }
    if images.is_empty() {
        return Err("Görsel bulunamadı · İş akışına Save Image ekle".into());
    }
    Ok(Some(images))
}

fn fetch(port: u16, id: &str) -> Result<Option<(Vec<Photo>, usize)>, String> {
    let history: Value =
        serde_json::from_slice(&get(port, &format!("history/{id}"), &[], 8 << 20)?)
            .map_err(|e| e.to_string())?;
    let Some(items) = outputs(&history, id)? else {
        return Ok(None);
    };
    let mut photos = vec![];
    let mut bytes = 0;
    for &(file, sub) in items.iter().take(16) {
        let data = get(
            port,
            "view",
            &[("type", "output"), ("filename", file), ("subfolder", sub)],
            32 << 20,
        )?;
        let format = image::guess_format(&data).map_err(|e| e.to_string())?;
        if !matches!(
            format,
            image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP
        ) {
            return Err("PNG, JPEG veya WebP gerekli".into());
        }
        let mut reader = image::ImageReader::with_format(Cursor::new(data), format);
        let mut limits = image::Limits::default();
        limits.max_image_height = Some(8192);
        limits.max_image_width = Some(8192);
        limits.max_alloc = Some(128 << 20);
        reader.limits(limits);
        let decoded = reader.decode().map_err(|e| e.to_string())?;
        let label = format!("{} × {}", decoded.width(), decoded.height());
        // Re-encode pixels so embedded workflows and prompt metadata stay out of Assets.
        let mut png = Vec::new();
        decoded
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .map_err(|e| e.to_string())?;
        bytes += png.len();
        if bytes > 64 << 20 {
            break;
        }
        photos.push(Photo {
            thumb: art::thumbnail(decoded),
            label,
            png,
        });
    }
    if photos.is_empty() {
        return Err("Görsel 64 MB sınırını aşıyor".into());
    }
    Ok(Some((photos, items.len())))
}

fn save(root: &Path, folder: &Path, png: &[u8]) -> Result<PathBuf, String> {
    if !folder.starts_with("Assets") {
        return Err("Project içinde Assets klasörü seç".into());
    }
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let mut dir = root.clone();
    for part in folder.components() {
        let Component::Normal(name) = part else {
            return Err("Geçersiz Assets yolu".into());
        };
        if name.to_string_lossy().contains(':') || name.to_string_lossy().ends_with(['.', ' ']) {
            return Err("Geçersiz klasör".into());
        }
        dir.push(name);
        let meta = fs::symlink_metadata(&dir).map_err(|e| e.to_string())?;
        if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
            return Err("Bağlantı klasörüne yazılamaz".into());
        }
    }
    if !dir
        .canonicalize()
        .map_err(|e| e.to_string())?
        .starts_with(root.join("Assets"))
    {
        return Err("Assets dışı hedef".into());
    }
    for n in 1..=9999 {
        let file = format!("Comfy-{n:04}.png");
        let path = dir.join(&file);
        if dir
            .join(format!("{file}.meta"))
            .try_exists()
            .map_err(|e| e.to_string())?
        {
            continue;
        }
        match fs::File::create_new(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
            Ok(mut dest) => {
                dest.write_all(png)
                    .map_err(|e| format!("{} eksik yazıldı · {e}", path.display()))?;
                return Ok(folder.join(file));
            }
        }
    }
    Err("Boş Comfy dosya adı yok".into())
}

impl Native {
    pub fn poll_comfy(&mut self, cx: &mut Context<Self>) {
        self.poll_meta(cx);
        if self.comfy.busy {
            return;
        }
        let Some(index) = self.comfy.due(Instant::now()) else {
            return;
        };
        let job = &self.comfy.jobs[index];
        let (port, id) = (job.port, job.id.clone());
        self.comfy.busy = true;
        let task = cx
            .background_executor()
            .spawn(async move { fetch(port, &id) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.comfy.busy = false;
                let job = &mut s.comfy.jobs[index];
                job.polled(result, Instant::now());
                if !job.photos.is_empty() {
                    let mut bytes = job.photos.iter().map(Photo::size).sum::<usize>();
                    let mut count = job.photos.len();
                    for (i, old) in s.comfy.jobs.iter_mut().enumerate().rev() {
                        if i == index {
                            continue;
                        }
                        let used = old.photos.iter().map(Photo::size).sum::<usize>();
                        if bytes + used > 128 << 20 || count + old.photos.len() > 128 {
                            for p in old.photos.drain(..) {
                                cx.drop_image(p.thumb, None);
                            }
                            old.status = "Önizleme belleği boşaltıldı".into();
                        } else {
                            bytes += used;
                            count += old.photos.len();
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

pub fn panel(view: &Native, cx: &mut Context<Native>) -> impl IntoElement + use<> {
    let root = view.project();
    let target = view.browser.folder().unwrap_or(Path::new(""));
    let valid = target.starts_with("Assets");
    let mut list = div()
        .id("comfy-gallery")
        .flex_1()
        .min_w_0()
        .h_full()
        .p_2()
        .overflow_y_scroll()
        .child(div().text_color(rgb(0x8fe1bf)).child(if valid {
            format!("PNG hedefi · {}", target.display())
        } else {
            "Soldan Assets içinde bir klasör seç".into()
        }));
    let mut empty = true;
    for (i, job) in view
        .comfy
        .jobs
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, j)| j.project == root)
    {
        empty = false;
        list = list.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .py_1()
                .child(format!(
                    "{} · {} sn · {}",
                    job.id,
                    job.elapsed.as_secs(),
                    job.status
                ))
                .when(job.next.is_none() && job.photos.is_empty(), |d| {
                    d.child(button(("retry-comfy", i), "Yeniden dene", false).on_click(
                        cx.listener(move |s, _, _, cx| {
                            let j = &mut s.comfy.jobs[i];
                            j.next = Some(Instant::now());
                            j.attempts = 0;
                            j.started = Instant::now();
                            j.elapsed = Duration::ZERO;
                            j.status = "Bekleniyor".into();
                            cx.notify();
                        }),
                    ))
                }),
        );
        let mut grid = div().flex().flex_wrap().gap_2();
        for (k, p) in job.photos.iter().enumerate() {
            grid = grid.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .w(px(157.))
                    .bg(rgb(0x20262a))
                    .p_1()
                    .child(img(p.thumb.clone()).w(px(145.)).h(px(120.)))
                    .child(p.label.clone())
                    .when(valid, |d| {
                        d.child(
                            button(("comfy-add", i * 16 + k), "Assets’e ekle", false).on_click(
                                cx.listener(move |s, _, _, cx| {
                                    if s.asset_blocked(cx) {
                                        return;
                                    }
                                    let project = s.project();
                                    let Some(j) =
                                        s.comfy.jobs.get(i).filter(|j| j.project == project)
                                    else {
                                        return;
                                    };
                                    let Some(p) = j.photos.get(k) else {
                                        return;
                                    };
                                    let Some(folder) = s.browser.folder() else {
                                        return;
                                    };
                                    match save(Path::new(&project), folder, &p.png) {
                                        Ok(path) => {
                                            s.inspect_comfy(&path,cx);
                                            s.status=format!("PNG kaydedildi · {} · Unity içe aktarımını Inspector’da kontrol et",path.display());
                                        }
                                        Err(e) => s.status = e,
                                    }
                                    cx.notify();
                                }),
                            ),
                        )
                    }),
            );
        }
        list = list.child(grid);
    }
    list.when(empty, |d| {
        d.child(
            "Ajanlara yaz üzerinden ComfyUI ile görsel üret. Save Image çıktıları burada görünür.",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn pending_productions_take_turns_and_do_not_share_results() {
        let mut gallery = Gallery::default();
        gallery.track("A", 8188, "id-1");
        gallery.track("A", 8188, "id-2");
        gallery.track("A", 8188, "id-1");
        assert_eq!(gallery.jobs.len(), 2);
        let now = gallery.jobs[1].started;
        assert_eq!(gallery.due(now), Some(0));
        gallery.jobs[0].polled(Ok(None), now);
        assert_eq!(gallery.due(now + Duration::from_secs(3)), Some(1));
        let data = json!({"id-1":{"status":{"completed":false}},"id-2":{"status":{"status_str":"error","completed":false}}});
        assert_eq!(outputs(&data, "id-1").unwrap(), None);
        let error = outputs(&data, "id-2").unwrap_err();
        gallery.jobs[1].polled(Err(error), now + Duration::from_secs(1));
        let deadline = gallery.jobs[0].started + Duration::from_secs(1200);
        gallery.jobs[0].polled(Ok(None), deadline);
        assert!(gallery.jobs[0].status.contains("süresi doldu"));
        assert_eq!(gallery.jobs[0].elapsed.as_secs(), 1200);
        assert!(gallery.jobs[1].status.contains("başarısız"));
        assert_eq!(gallery.jobs[1].elapsed.as_secs(), 1);
        assert_eq!(gallery.due(deadline), None);
    }
    #[test]
    fn history_scoped_to_id_and_output() {
        let mut history = json!({"a":{"outputs":{"8":{"images":[{"type":"temp"},{"filename":"a b.png","subfolder":"demo","type":"output"}]}}}});
        assert_eq!(outputs(&history, "b").unwrap(), None);
        assert_eq!(
            outputs(&history, "a").unwrap().unwrap(),
            [("a b.png", "demo")]
        );
        history["a"]["outputs"]["8"]["images"][1]["subfolder"] = json!("../outside");
        assert!(outputs(&history, "a").is_err());
    }
    #[test]
    fn safe_unique_import() {
        let dir =
            std::env::temp_dir().join(format!("newterminal-comfy-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let assets = dir.join("Assets");
        fs::create_dir(&assets).unwrap();
        assert!(save(&dir, Path::new("Assets/.."), b"").is_err());
        fs::write(assets.join("Comfy-0001.png.meta"), "x").unwrap();
        fs::write(assets.join("Comfy-0002.png"), "x").unwrap();
        let file = save(&dir, Path::new("Assets"), b"new").unwrap();
        assert_eq!(file, Path::new("Assets/Comfy-0003.png"));
        assert_eq!(fs::read(dir.join(&file)).unwrap(), b"new");
        assert_eq!(fs::read(assets.join("Comfy-0001.png.meta")).unwrap(), b"x");
        assert_eq!(fs::read(assets.join("Comfy-0002.png")).unwrap(), b"x");
        assert!(crate::texture::Importer::load(&dir, &file).is_err());
        let meta = assets.join("Comfy-0003.png.meta");
        fs::write(
            &meta,
            "guid: 0123456789abcdef0123456789abcdef\nTextureImporter:\n  textureType: 8\n",
        )
        .unwrap();
        let importer = crate::texture::Importer::load(&dir, &file).unwrap();
        assert_eq!(importer.get("textureType"), Some("8"));
        fs::remove_file(meta).unwrap();
        for f in ["Comfy-0001.png.meta", "Comfy-0002.png", "Comfy-0003.png"] {
            fs::remove_file(assets.join(f)).unwrap();
        }
        fs::remove_dir(assets).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
