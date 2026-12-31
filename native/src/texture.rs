use std::{
    collections::HashMap,
    fs,
    ops::Range,
    path::{Component, Path, PathBuf},
};

pub struct Importer {
    root: PathBuf,
    image: PathBuf,
    original: String,
    body: String,
    fields: HashMap<String, Range<usize>>,
}

fn checked_meta(root: &Path, image: &Path) -> Result<PathBuf, String> {
    if image.as_os_str().is_empty()
        || image.to_string_lossy().contains(':')
        || image
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err("Geçersiz göreli görsel yolu".into());
    }
    let mut path = root.to_owned();
    for component in image.components() {
        path.push(component);
        check_link(&path)?;
    }
    if !path.is_file()
        || !path
            .canonicalize()
            .map_err(|e| e.to_string())?
            .starts_with(root)
    {
        return Err("Görsel proje dışında veya dosya değil".into());
    }
    path.as_mut_os_string().push(".meta");
    check_link(&path)?;
    let meta = fs::metadata(&path).map_err(|e| e.to_string())?;
    let resolved = path.canonicalize().map_err(|e| e.to_string())?;
    if !resolved.starts_with(root) || !meta.is_file() || meta.len() > 512000 {
        return Err("Geçersiz .meta dosyası veya 500 KB sınırı aşıldı".into());
    }
    Ok(resolved)
}
fn check_link(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    if std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
        return Err("Bağlantılar üzerinden içe aktarma ayarları düzenlenemez".into());
    }
    if meta.is_symlink() {
        return Err("Sembolik bağlantı desteklenmiyor".into());
    }
    Ok(())
}

// Index only Unity's scalar paths, never same-named fields inside sprite or platform overrides.
fn fields(body: &str) -> Result<HashMap<String, Range<usize>>, String> {
    let mut result = HashMap::new();
    let mut importer = false;
    let mut seen = false;
    let mut group = "";
    let mut end = 0;
    for raw in body.split_inclusive('\n') {
        end += raw.len();
        let line = raw.trim_start_matches('\u{feff}');
        let trimmed = line.split('#').next().unwrap_or("").trim_end();
        if trimmed.is_empty() {
            continue;
        }
        let indent = trimmed.len() - trimmed.trim_start_matches(' ').len();
        let Some((key, value)) = trimmed[indent..].split_once(':') else {
            if indent <= 2 {
                group = ""
            }
            if indent == 0 {
                importer = false
            }
            continue;
        };
        let value = value.trim_start();
        let key = key.trim_end();
        if indent == 0 {
            group = "";
            importer = key == "TextureImporter" && value.is_empty();
            if importer && seen {
                return Err("Birden çok TextureImporter bölümü".into());
            }
            seen |= importer;
            if key != "guid" {
                continue;
            }
        } else if !importer {
            continue;
        } else if indent == 2 {
            group = if value.is_empty() { key } else { "" };
            if !matches!(
                key,
                "textureType"
                    | "spriteMode"
                    | "spritePixelsToUnits"
                    | "spritePivot"
                    | "spriteBorder"
                    | "isReadable"
                    | "alphaIsTransparency"
                    | "maxTextureSize"
            ) {
                continue;
            }
        } else if indent != 4
            || !matches!(
                (group, key),
                ("mipmaps", "enableMipMap" | "sRGBTexture")
                    | ("textureSettings", "filterMode" | "wrapU" | "wrapV")
            )
        {
            continue;
        }
        if value.is_empty() {
            return Err(format!("Boş .meta alanı: {key}"));
        }
        let stop = end - line.len() + trimmed.len();
        if result
            .insert(key.to_owned(), stop - value.len()..stop)
            .is_some()
        {
            return Err(format!("Yinelenen .meta alanı: {key}"));
        }
    }
    if !seen {
        return Err("TextureImporter bölümü bulunamadı".into());
    }
    Ok(result)
}

impl Importer {
    pub fn load(root: &Path, relative_image: &Path) -> Result<Self, String> {
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        let path = checked_meta(&root, relative_image)?;
        let body = fs::read_to_string(path).map_err(|e| e.to_string())?;
        let fields = fields(&body)?;
        Ok(Self {
            root,
            image: relative_image.to_owned(),
            original: body.clone(),
            body,
            fields,
        })
    }
    pub fn get(&self, key: &str) -> Option<&str> {
        self.fields.get(key).map(|range| &self.body[range.clone()])
    }
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        let valid = match key {
            "textureType" => matches!(value, "0" | "8"),
            "spriteMode" => matches!(value, "0" | "1"),
            "enableMipMap" | "isReadable" | "sRGBTexture" | "alphaIsTransparency" => {
                matches!(value, "0" | "1")
            }
            "filterMode" => matches!(value, "0" | "1" | "2"),
            "wrapU" | "wrapV" => matches!(value, "0" | "1" | "2" | "3"),
            "spritePixelsToUnits" => {
                value.len() <= 32 && value.parse::<f32>().is_ok_and(|n| n.is_finite() && n > 0.)
            }
            _ => return Err("Bu alan salt okunur".into()),
        };
        if !valid {
            return Err(format!("Geçersiz {key} değeri"));
        }
        let range = self
            .fields
            .get(key)
            .ok_or_else(|| format!("Alan yok: {key}"))?
            .clone();
        let mut next = self.body.clone();
        next.replace_range(range, value);
        self.fields = fields(&next)?;
        self.body = next;
        Ok(())
    }
    pub fn dirty(&self) -> bool {
        self.body != self.original
    }
    pub fn preset(&mut self, label: &str) -> Result<(), String> {
        if !matches!(self.get("textureType"), Some("0" | "8"))
            || !matches!(self.get("spriteMode"), Some("0" | "1"))
        {
            return Err("Bu doku tekli Sprite veya Texture olmalı".into());
        }
        let (kind, mode, filter, mip, wrap) = match label {
            "UI Sprite" => ("8", "1", "1", "0", "1"),
            "Pixel" => ("8", "1", "0", "0", "1"),
            "Texture" => ("0", "0", "1", "1", "0"),
            _ => return Err("Bilinmeyen doku ayarı".into()),
        };
        let fields = [
            ("textureType", kind),
            ("spriteMode", mode),
            ("filterMode", filter),
            ("enableMipMap", mip),
            ("wrapU", wrap),
            ("wrapV", wrap),
            ("alphaIsTransparency", mode),
        ];
        if let Some((k, _)) = fields.iter().find(|(k, _)| self.get(k).is_none()) {
            return Err(format!("Unity .meta alanı eksik · {k}"));
        }
        for (k, v) in fields {
            self.set(k, v)?;
        }
        Ok(())
    }
    pub fn revert(&mut self) {
        self.body.clone_from(&self.original);
        self.fields = fields(&self.body).expect("previously validated TextureImporter");
    }
    pub fn save(&mut self) -> Result<(), String> {
        if !self.dirty() {
            return Ok(());
        }
        let path = checked_meta(&self.root, &self.image)?;
        crate::backend::save(&path, &self.original, &self.body).map_err(|e| e.to_string())?;
        self.original.clone_from(&self.body);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn presets_are_reversible_and_leave_sprite_sheets_alone(){
        let source="TextureImporter:\n  mipmaps:\n    enableMipMap: 1\n  textureSettings:\n    filterMode: -1\n    wrapU: 0\n    wrapV: 0\n  alphaIsTransparency: 0\n  spriteMode: 0\n  textureType: 0\n";
        let mut t=Importer{root:PathBuf::new(),image:PathBuf::new(),original:source.into(),body:source.into(),fields:fields(source).unwrap()};
        t.preset("Pixel").unwrap();
        assert_eq!(t.get("filterMode"),Some("0"));
        assert_eq!(t.get("textureType"),Some("8"));
        t.preset("UI Sprite").unwrap();
        assert_eq!(t.get("filterMode"),Some("1"));
        t.preset("Texture").unwrap();
        assert_eq!(t.get("textureType"),Some("0"));
        t.revert();
        assert!(!t.dirty());
        t.body=source.replace("spriteMode: 0","spriteMode: 2");
        assert!(t.preset("Pixel").is_err());
        assert_eq!(t.get("spriteMode"),Some("2"));
    }
    #[test]
    fn texture_round_trip() {
        let root = std::env::temp_dir().join(format!(
            "newterminal-texture-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let image = Path::new("Sprite.png");
        let path = root.join("Sprite.png.meta");
        fs::write(root.join(image), []).unwrap();
        let source = "\u{feff}fileFormatVersion: 2\r\nguid: 0123456789abcdef0123456789abcdef\r\nTextureImporter:\r\n  mipmaps:\r\n    enableMipMap: 1\r\n    sRGBTexture: 0\r\n  textureSettings:\r\n    filterMode: 1  # preserve\r\n    wrapU: 2\r\n    wrapV: 0\r\n  spritePixelsToUnits: 100\r\n  spritePivot: {x: 0.5, y: 0.5}\r\n  maxTextureSize: 2048\r\n  platformSettings:\r\n  - serializedVersion: 3\r\n    maxTextureSize: 16\r\n    filterMode: 0";
        fs::write(&path, source).unwrap();
        assert!(Importer::load(&root, Path::new("../Sprite.png")).is_err());
        assert!(Importer::load(&root, &root.join(image)).is_err());
        let mut t = Importer::load(&root, image).unwrap();
        assert_eq!(t.get("maxTextureSize"), Some("2048"));
        assert_eq!(t.get("spritePivot"), Some("{x: 0.5, y: 0.5}"));
        for (key, bad) in [
            ("guid", "new"),
            ("filterMode", "3"),
            ("wrapU", "4"),
            ("spritePixelsToUnits", "inf"),
            ("spritePixelsToUnits", "0"),
            ("sRGBTexture", "1\nfoo: x"),
            ("enableMipMap", "2"),
        ] {
            assert!(t.set(key, bad).is_err());
        }
        assert!(!t.dirty());
        t.set("spritePixelsToUnits", "123.5").unwrap();
        t.set("filterMode", "2").unwrap();
        assert!(t.dirty());
        t.save().unwrap();
        let expected = source
            .replace("100", "123.5")
            .replace("filterMode: 1", "filterMode: 2");
        assert_eq!(fs::read_to_string(&path).unwrap(), expected);
        t.set("wrapU", "3").unwrap();
        t.revert();
        assert_eq!(t.get("wrapU"), Some("2"));
        t.set("sRGBTexture", "1").unwrap();
        fs::write(&path, "external").unwrap();
        assert!(t.save().is_err() && t.dirty());
        assert_eq!(fs::read_to_string(&path).unwrap(), "external");
        fs::remove_file(path).unwrap();
        fs::remove_file(root.join(image)).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
