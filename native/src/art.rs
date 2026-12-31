use super::*;
use crate::texture::Importer;
use gpui::{AnyElement, App, Asset, RenderImage, Window, img};
use std::{
    collections::VecDeque,
    hash::{DefaultHasher, Hash, Hasher},
    io::{Read, Write},
    os::windows::fs::MetadataExt,
    sync::Arc,
    time::SystemTime,
};

type Source = (PathBuf, SystemTime, u64);
type Image = (Arc<RenderImage>, u32, u32);
const CACHE: &str = ".local/asset-thumbnails-v1";
const DISK_LIMIT: u64 = 128 << 20;
const IMAGE_LIMIT: u64 = 256 * 256 * 4 + 16;
pub(super) const PREVIEW_LIMIT: u64 = 64 << 20;

fn cache_dir() -> io::Result<&'static Path> {
    for dir in [".local", CACHE] {
        fs::create_dir_all(dir)?;
        let meta = fs::symlink_metadata(dir)?;
        if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("Geçersiz önizleme klasörü"));
        }
    }
    Ok(Path::new(CACHE))
}

fn key(source: &Source) -> String {
    let mut hash = DefaultHasher::new();
    source.hash(&mut hash);
    format!("{:016x}.bgra", hash.finish())
}

fn read_cached(path: &Path) -> Option<Image> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.file_attributes() & 0x400 != 0 || meta.len() > IMAGE_LIMIT {
        return None;
    }
    let mut f = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .ok()?;
    let mut dims = [0u32; 4];
    for dim in &mut dims {
        let mut bytes = [0; 4];
        f.read_exact(&mut bytes).ok()?;
        *dim = u32::from_le_bytes(bytes);
    }
    let [w, h, tw, th] = dims;
    if !(1..=16384).contains(&w)
        || !(1..=16384).contains(&h)
        || !(1..=256).contains(&tw)
        || !(1..=256).contains(&th)
        || meta.len() != 16 + u64::from(tw * th * 4)
    {
        return None;
    }
    let mut pixels = vec![0; (tw * th * 4) as usize];
    f.read_exact(&mut pixels).ok()?;
    let _ = f.set_modified(SystemTime::now());
    let frame = image::Frame::new(image::RgbaImage::from_raw(tw, th, pixels)?);
    Some((Arc::new(RenderImage::new([frame])), w, h))
}

fn prune(dir: &Path, limit: u64, count: usize) -> io::Result<()> {
    let mut files = Vec::new();
    let mut bytes = 0u64;
    for item in fs::read_dir(dir)? {
        let entry = item?;
        let file = entry.file_name();
        if !file
            .to_str()
            .and_then(|s| s.strip_suffix(".bgra"))
            .is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            continue;
        }
        let m = entry.metadata()?;
        if !m.is_file() || m.file_attributes() & 0x400 != 0 {
            continue;
        }
        bytes = bytes.saturating_add(m.len());
        files.push((m.modified()?, entry.path(), m.len()));
    }
    if files.len() <= count && bytes <= limit {
        return Ok(());
    }
    files.sort_unstable();
    let mut left = files.len();
    for (_, path, size) in files {
        if left <= count && bytes <= limit {
            break;
        }
        fs::remove_file(path)?;
        bytes -= size;
        left -= 1;
    }
    Ok(())
}

fn cache(path: &Path, (im, w, h): &Image) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let pixels = im.as_bytes(0).ok_or(io::ErrorKind::InvalidData)?;
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("index.lock"))?;
    lock.lock()?;
    prune(dir, DISK_LIMIT - 16 - pixels.len() as u64, 2047)?;
    let file = dir.join("pending.tmp");
    if file.try_exists()? {
        fs::remove_file(&file)?
    }
    let mut f = fs::File::create_new(&file)?;
    let size = im.size(0);
    for n in [*w, *h, size.width.0 as u32, size.height.0 as u32] {
        f.write_all(&n.to_le_bytes())?;
    }
    f.write_all(pixels)?;
    drop(f);
    fs::rename(file, path)
}

// GPUI keeps assets and atlas entries separately. Release both after a folder switch.
#[derive(Default)]
struct Resident {
    frame: u64,
    lru: VecDeque<(Source, Option<Arc<RenderImage>>, u64)>,
}
impl gpui::Global for Resident {}

pub(super) fn release(cx: &mut App) {
    if let Some(cache) = cx.try_global::<Resident>()
        && !cache.lru.is_empty()
    {
        let entries = std::mem::take(&mut cx.global_mut::<Resident>().lru);
        for (key, img, _) in entries {
            cx.remove_asset::<Thumb>(&key);
            if let Some(img) = img {
                cx.drop_image(img, None)
            }
        }
    }
}

pub(super) fn begin_frame(cx: &mut App) {
    cx.default_global::<Resident>().frame += 1;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disk_thumbnail_reuses_pixels_and_evicts_least_recent() {
        let dir = std::env::temp_dir().join(format!("nt-thumbnails-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let old = dir.join("1111111111111111.bgra");
        let new = dir.join("2222222222222222.bgra");
        let image = (
            thumbnail(image::DynamicImage::new_rgba8(600, 300)),
            600,
            300,
        );
        cache(&old, &image).unwrap();
        cache(&new, &image).unwrap();
        let read = read_cached(&old).unwrap();
        assert_eq!(read.0.as_bytes(0), image.0.as_bytes(0));
        assert_eq!((read.1, read.2), (600, 300));
        fs::File::options()
            .write(true)
            .open(&new)
            .unwrap()
            .set_modified(SystemTime::now() - std::time::Duration::from_secs(60))
            .unwrap();
        prune(&dir, DISK_LIMIT, 1).unwrap();
        assert!(old.exists() && !new.exists());
        fs::write(&old, [255; 16]).unwrap();
        assert!(read_cached(&old).is_none());
        prune(&dir, 1, 8).unwrap();
        assert!(!old.exists());
        fs::remove_file(dir.join("index.lock")).unwrap();
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn thumbnail_key_tracks_source_changes() {
        let t = SystemTime::UNIX_EPOCH;
        assert_ne!(key(&("a".into(), t, 1)), key(&("a".into(), t, 2)));
        assert_ne!(key(&("a".into(), t, 1)), key(&("b".into(), t, 1)));
    }
}

struct Thumb;
pub(crate) fn thumbnail(image: image::DynamicImage) -> Arc<RenderImage> {
    let mut pixels = if image.width() > 256 || image.height() > 256 {
        image.thumbnail(256, 256)
    } else {
        image
    }
    .into_rgba8();
    for p in pixels.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    Arc::new(RenderImage::new([image::Frame::new(pixels)]))
}
impl Asset for Thumb {
    type Source = Source;
    type Output = Result<Image, String>;
    fn load(
        source: Self::Source,
        _: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        async move {
            let path = &source.0;
            let m = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
            if !m.is_file()
                || m.file_attributes() & 0x400 != 0
                || m.len() != source.2
                || m.len() > PREVIEW_LIMIT
                || m.modified().ok() != Some(source.1)
            {
                return Err("Dosya değişti · Yenile".into());
            }
            let disk = cache_dir().ok().map(|dir| dir.join(key(&source)));
            if let Some(hit) = disk.as_deref().and_then(read_cached) {
                return Ok(hit);
            }
            let mut reader = image::ImageReader::open(path).map_err(|e| e.to_string())?;
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(16384);
            limits.max_image_height = Some(16384);
            limits.max_alloc = Some(128 * 1024 * 1024);
            reader.limits(limits);
            let image = reader.decode().map_err(|e| e.to_string())?;
            let (w, h) = (image.width(), image.height());
            let result = (thumbnail(image), w, h);
            if let Some(path) = disk {
                let _ = cache(&path, &result);
            }
            Ok(result)
        }
    }
}

pub(super) fn visual(item: &Entry) -> bool {
    !item.directory && backend::picture(&item.path)
}
pub(super) fn preview(
    s: &Native,
    item: &Entry,
    w: &mut Window,
    cx: &mut Context<Native>,
    large: bool,
) -> AnyElement {
    let path = Path::new(&s.project()).join(&item.path);
    if item.bytes > PREVIEW_LIMIT {
        return div().child("64 MB üzeri").into_any_element();
    }
    let source = (path, item.modified, item.bytes);
    let result = w.use_asset::<Thumb>(&source, cx);
    let cache = cx.default_global::<Resident>();
    if let Some(i) = cache.lru.iter().position(|(k, _, _)| k == &source) {
        cache.lru.remove(i);
    }
    cache.lru.push_back((
        source,
        result
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map(|r| r.0.clone()),
        cache.frame,
    ));
    let mut evicted = Vec::new();
    while cache.lru.len() > 256
        && cache
            .lru
            .front()
            .is_some_and(|(_, _, frame)| *frame != cache.frame)
    {
        evicted.push(cache.lru.pop_front().unwrap());
    }
    for (source, img, _) in evicted {
        cx.remove_asset::<Thumb>(&source);
        if let Some(img) = img {
            cx.drop_image(img, Some(w));
        }
    }
    match result {
        Some(Ok((im, width, height))) => div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .child(img(im).w_full().flex_1().min_h_0())
            .when(large, |d| {
                d.child(div().text_color(rgb(0xacc4ce)).child(format!(
                    "{width} × {height} px   ·   {} KB",
                    item.bytes.div_ceil(1024)
                )))
            })
            .into_any_element(),
        Some(Err(_)) => div().child("Önizleme yok").into_any_element(),
        None => div().child("…").into_any_element(),
    }
}

pub(super) fn folder(big: bool) -> AnyElement {
    let unit = if big { 3. } else { 1. };
    div()
        .flex_none()
        .w(px(16. * unit))
        .child(
            div()
                .w(px(7. * unit))
                .h(px(2. * unit))
                .bg(rgb(0xbc945e))
                .rounded_t_sm(),
        )
        .child(
            div()
                .w_full()
                .h(px(10. * unit))
                .rounded_sm()
                .bg(rgb(0xe9bd78)),
        )
        .into_any_element()
}
pub(super) fn icon(
    s: &Native,
    item: &Entry,
    w: &mut Window,
    cx: &mut Context<Native>,
    big: bool,
) -> AnyElement {
    if item.directory {
        return folder(big);
    }
    if visual(item) {
        return preview(s, item, w, cx, false);
    }
    let ext = item
        .path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let (mark, color) = match ext.as_str() {
        "cs" => ("C#", 0xbfa3ff),
        "js" | "jsx" | "mjs" => ("JS", 0xf5d46a),
        "ts" | "tsx" => ("TS", 0x7bc4ff),
        "rs" => ("Rs", 0xf7ad86),
        "py" => ("Py", 0x8bcdee),
        "unity" => ("◈", 0xd8e5ee),
        "prefab" => ("◆", 0x74afff),
        "asset" => ("▤", 0xa8d3ea),
        "shader" | "shadergraph" | "hlsl" => ("◩", 0x94eace),
        "mat" => ("●", 0xe99cbe),
        "wav" | "mp3" | "ogg" | "aiff" | "flac" => ("♫", 0xeabe76),
        "fbx" | "gltf" | "glb" | "obj" => ("⬡", 0x92c3ef),
        "anim" | "controller" | "mov" | "mp4" => ("▶", 0xc79eea),
        "ttf" | "otf" => ("Aa", 0xf7b46b),
        "md" | "txt" => ("≡", 0xd8dee8),
        "json" | "asmdef" | "xml" | "yaml" | "toml" => ("{}", 0x8fe1bf),
        "dll" | "exe" => ("⚙", 0xaac1d9),
        _ => ("▧", 0xb2becb),
    };
    let side = if big { 43. } else { 18. };
    div()
        .w(px(side))
        .h(px(side))
        .rounded_sm()
        .bg(rgb(0x283038))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(if big { 21. } else { 11. }))
        .text_color(rgb(color))
        .child(mark)
        .into_any_element()
}

pub(super) fn tiles(
    s: &Native,
    range: std::ops::Range<usize>,
    cols: usize,
    w: &mut Window,
    cx: &mut Context<Native>,
) -> Vec<gpui::Div> {
    range
        .map(|row| {
            let mut line = div().h(px(99.)).flex().gap_1().p_1();
            for i in row * cols..((row + 1) * cols).min(s.browser.entries.len()) {
                let item = &s.browser.entries[i];
                let active = s.browser.selected.as_ref() == Some(&item.path);
                let art = icon(s, item, w, cx, true);
                line = line.child(
                    div()
                        .id(("asset", i))
                        .flex()
                        .flex_col()
                        .w(px(95.))
                        .p_1()
                        .rounded_sm()
                        .cursor_pointer()
                        .bg(rgb(if active { 0x244438 } else { 0x191e22 }))
                        .hover(|d| d.bg(rgb(0x2a343a)))
                        .child(
                            div()
                                .h(px(62.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(art),
                        )
                        .child(div().truncate().child(name(&item.path).to_owned()))
                        .on_click(cx.listener(move |s, e, _, cx| s.project_click(i, e, cx))),
                );
            }
            line
        })
        .collect()
}

impl Browser {
    pub(crate) fn dirty(&self) -> bool {
        self.ppu.is_some() || self.importer.as_ref().is_some_and(Importer::dirty)
    }
    fn field(&mut self, key: &str, value: &str) -> Result<(), String> {
        self.importer
            .as_mut()
            .ok_or("Importer yok")?
            .set(key, value)
    }
    fn finish_ppu(&mut self) -> Result<(), String> {
        if let Some(text) = self.ppu.clone() {
            self.field("spritePixelsToUnits", &text.replace(',', "."))?;
            self.ppu = None;
        }
        Ok(())
    }
}
impl Native {
    pub(crate) fn asset_key(&mut self, k: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(text) = &mut self.browser.ppu else {
            return false;
        };
        match k.key.as_str() {
            "escape" => self.browser.ppu = None,
            "enter" => {
                if let Err(e) = self.browser.finish_ppu() {
                    self.status = e;
                }
            }
            "backspace" => {
                text.pop();
            }
            _ => {
                if let Some(c) = &k.key_char
                    && text.len() < 12
                    && c.chars()
                        .all(|c| c.is_ascii_digit() || c == '.' || c == ',')
                {
                    text.push_str(c);
                }
            }
        }
        cx.notify();
        true
    }
    pub(crate) fn asset_blocked(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.browser.dirty() {
            return false;
        }
        self.status = "Önce Inspector içinde Uygula veya Geri al seç".into();
        self.project_open = true;
        cx.notify();
        true
    }
}
pub(super) fn inspector(
    s: &Native,
    item: &Entry,
    w: &mut Window,
    cx: &mut Context<Native>,
) -> AnyElement {
    let b = &s.browser;
    let mut body = div()
        .id("import-settings")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .child(
            div()
                .h(px(135.))
                .mb_1()
                .bg(rgb(0x292f34))
                .child(preview(s, item, w, cx, true)),
        );
    if let Some(meta) = &b.importer {
        let sprite = meta.get("textureType") == Some("8");
        let ty = match meta.get("textureType") {
            Some("8") => "Sprite (2D / UI)",
            Some("0") => "Default",
            Some("1") => "Normal Map",
            Some("10") => "Cursor",
            _ => "Texture",
        };
        body = body.child(div().text_color(rgb(0x9ce0c6)).child(ty));
        if matches!(meta.get("textureType"), Some("0" | "8"))
            && matches!(meta.get("spriteMode"), Some("0" | "1"))
        {
            let mut presets = div().flex().gap_1();
            for label in ["UI Sprite", "Pixel", "Texture"] {
                presets = presets.child(button(label, label, false).on_click(cx.listener(
                    move |s, _, _, cx| {
                        if let Some(t) = &mut s.browser.importer {
                            s.status = match t.preset(label) {
                                Ok(()) => {
                                    s.browser.ppu = None;
                                    format!("{label} · Kaydetmek için Uygula")
                                }
                                Err(e) => e,
                            };
                            cx.notify();
                        }
                    },
                )));
            }
            body = body.child(presets);
        }
        if sprite {
            if let Some(v) = meta.get("spriteMode") {
                body = body.child(format!(
                    "Sprite Mode    {}",
                    match v {
                        "1" => "Single",
                        "2" => "Multiple",
                        "3" => "Polygon",
                        _ => v,
                    }
                ));
            }
            if let Some(ppu) = meta.get("spritePixelsToUnits") {
                let label = b
                    .ppu
                    .as_ref()
                    .map(|x| format!("{x}│"))
                    .unwrap_or_else(|| ppu.into());
                body=body.child(div().flex().items_center().justify_between().child("Pixels Per Unit").child(button("ppu",label,b.ppu.is_some()).on_click(cx.listener(|s,_,_,cx|{
                    s.browser.ppu=Some(String::new());s.status="Pixels Per Unit · Değeri yaz, Enter ile onayla veya Esc ile vazgeç".into();cx.notify();
                }))));
            }
        }
        for (key, label, values) in [
            (
                "filterMode",
                "Filter Mode",
                &["Point", "Bilinear", "Trilinear"][..],
            ),
            (
                "wrapU",
                "Wrap U",
                &["Repeat", "Clamp", "Mirror", "Mirror Once"],
            ),
            (
                "wrapV",
                "Wrap V",
                &["Repeat", "Clamp", "Mirror", "Mirror Once"],
            ),
            ("enableMipMap", "Mip Maps", &["Kapalı", "Açık"]),
            ("isReadable", "Read / Write", &["Kapalı", "Açık"]),
            ("sRGBTexture", "sRGB", &["Kapalı", "Açık"]),
            (
                "alphaIsTransparency",
                "Alpha Is Transparency",
                &["Kapalı", "Açık"],
            ),
        ] {
            let Some(raw) = meta.get(key) else { continue };
            let value = raw.parse::<usize>().unwrap_or(values.len());
            let text = values.get(value).copied().unwrap_or("Varsayılan");
            let next = if value >= values.len() {
                0
            } else {
                (value + 1) % values.len()
            };
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(label)
                    .child(
                        button(key, format!("{text}  ›"), values.len() == 2 && value == 1)
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if let Err(e) = s.browser.field(key, &next.to_string()) {
                                    s.status = e;
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        for (key, label) in [
            ("maxTextureSize", "Max Size"),
            ("spritePivot", "Pivot"),
            ("spriteBorder", "Border"),
            ("guid", "GUID"),
        ] {
            if !sprite && key.starts_with("sprite") {
                continue;
            }
            if let Some(v) = meta.get(key) {
                body = body.child(
                    div()
                        .text_color(rgb(0x9caebd))
                        .child(format!("{label}   {v}")),
                );
            }
        }
    } else {
        body = body.child(b.import_error.clone());
    }
    div()
        .w(px(288.))
        .max_w_full()
        .flex_none()
        .bg(rgb(0x1b2126))
        .p_2()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .truncate()
                        .flex_1()
                        .child(format!("Inspector  ·  {}", name(&item.path))),
                )
                .child(button("hide-inspector", "×", false).on_click(cx.listener(
                    |s, _, _, cx| {
                        if !s.asset_blocked(cx) {
                            s.browser.selected = None;
                            s.browser.importer = None;
                            cx.notify();
                        }
                    },
                ))),
        )
        .child(body)
        .when(b.importer.is_some(), |d| {
            d.child(
                div()
                    .flex()
                    .justify_end()
                    .gap_1()
                    .child(
                        button("revert-import", "Geri al", false).on_click(cx.listener(
                            |s, _, _, cx| {
                                s.browser.ppu = None;
                                if let Some(t) = &mut s.browser.importer {
                                    t.revert();
                                }
                                s.status = "Değişiklikler geri alındı".into();
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        button("apply-import", "Uygula", b.dirty()).on_click(cx.listener(
                            |s, _, _, cx| {
                                let b = &mut s.browser;
                                let result = b.finish_ppu().and_then(|_| {
                                    b.importer
                                        .as_mut()
                                        .ok_or("Importer yok".to_string())?
                                        .save()
                                });
                                s.status = match result {
                                    Ok(()) => "Unity içe aktarma ayarları kaydedildi".into(),
                                    Err(e) => e,
                                };
                                cx.notify();
                            },
                        )),
                    ),
            )
        })
        .into_any_element()
}
