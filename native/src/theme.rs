use serde_json::Value;
use std::{
    fs::File,
    io::{self, Read},
    time::{Duration, Instant},
};

const FILE: &str = "terminal-theme.json";
const LIMIT: u64 = 4096;

#[derive(Default)]
pub struct Theme {
    pub current: Palette,
    checked: Option<Instant>,
    failed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub font_size: f32,
    pub line_spacing: f32,
    pub foreground: u32,
    pub background: u32,
    pub cursor: u32,
    pub accent: u32,
}
impl Default for Palette {
    fn default() -> Self {
        Self {
            font_size: 14.,
            line_spacing: 5.,
            foreground: 0xdce3eb,
            background: 0x101417,
            cursor: 0x8fe1bf,
            accent: 0x8fe1bf,
        }
    }
}
impl Palette {
    pub fn line_height(self) -> f32 {
        self.font_size + self.line_spacing
    }
    pub fn advance(self) -> f32 {
        self.font_size * 0.55
    }
}

fn parse(text: &str) -> Result<Palette, String> {
    let v: Value =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    let mut p = Palette::default();
    for (k, v) in v.as_object().ok_or("JSON nesnesi gerekli")? {
        let number = |min, max| {
            v.as_f64()
                .filter(|x| (min..=max).contains(x))
                .map(|x| x as f32)
                .ok_or_else(|| format!("{k} {min}–{max} px olmalı"))
        };
        let color = || {
            v.as_str()
                .and_then(|s| s.strip_prefix('#'))
                .filter(|s| s.len() == 6 && s.bytes().all(|c| c.is_ascii_hexdigit()))
                .and_then(|s| u32::from_str_radix(s, 16).ok())
                .ok_or_else(|| format!("{k} için #RRGGBB gerekli"))
        };
        match k.as_str() {
            "font_size" => p.font_size = number(10., 32.)?,
            "line_spacing" => p.line_spacing = number(0., 16.)?,
            "foreground" => p.foreground = color()?,
            "background" => p.background = color()?,
            "cursor" => p.cursor = color()?,
            "accent" => p.accent = color()?,
            _ => return Err(format!("Bilinmeyen alan: {k}")),
        }
    }
    if p.foreground == p.background || p.cursor == p.background {
        return Err("Yazı ve imleç arka plandan farklı olmalı".into());
    }
    Ok(p)
}

fn read_theme() -> Result<Palette, String> {
    let file = match File::open(FILE) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Palette::default()),
        Err(e) => return Err(e.to_string()),
    };
    let mut s = String::new();
    file.take(LIMIT + 1)
        .read_to_string(&mut s)
        .map_err(|e| e.to_string())?;
    if s.len() > LIMIT as usize {
        return Err("Dosya 4 KB sınırını aşıyor".into());
    }
    parse(&s)
}

impl crate::Native {
    pub fn poll_theme(&mut self, cx: &mut gpui::Context<Self>) {
        if self
            .theme
            .checked
            .is_some_and(|t| t.elapsed() < Duration::from_millis(750))
        {
            return;
        }
        self.theme.checked = Some(Instant::now());
        match read_theme() {
            Ok(p) => {
                let previous = self.theme.current;
                let recovered = std::mem::take(&mut self.theme.failed);
                if previous == p && !recovered {
                    return;
                }
                self.theme.current = p;
                self.status = "Terminal teması güncellendi".into();
                if p.font_size != previous.font_size || p.line_spacing != previous.line_spacing {
                    self.resize(cx);
                } else {
                    cx.notify()
                }
            }
            Err(e) if !self.theme.failed => {
                self.theme.failed = true;
                self.status = format!("{FILE} · {e} · Son geçerli tema korundu");
                cx.notify();
            }
            Err(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terminal_theme_defaults_and_overrides() {
        assert_eq!(parse("{}").unwrap(), Palette::default());
        let p =
            parse("\u{feff}{\"font_size\":16,\"line_spacing\":6,\"cursor\":\"#09fAbC\"}").unwrap();
        assert_eq!(
            (p.line_height(), p.cursor, p.foreground),
            (22., 0x09fabc, 0xdce3eb)
        );
    }
    #[test]
    fn terminal_theme_rejects_invalid_values() {
        for s in [
            r#"{"font_size":9}"#,
            r#"{"line_spacing":-1}"#,
            r#"{"accent":"123456"}"#,
            r##"{"cursor":"#+12345"}"##,
            r##"{"foreground":"#101417"}"##,
            r#"{"unknown":1}"#,
            "[1]",
            "{",
        ] {
            assert!(parse(s).is_err(), "{s}");
        }
    }
}
