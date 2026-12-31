use crate::{Native, button};
use gpui::{Context, Image, ImageFormat, RenderImage, div, img, prelude::*, rgb};
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

const SCRIPT: &[u8] = include_bytes!("../../tools/Unity/Editor/NewTerminalGameView.cs");
const OLD: &[u8] = include_bytes!("../../tools/Unity/GameView.v1.txt");
const V2: &[u8] = include_bytes!("../../tools/Unity/GameView.v2.txt");
const V3: &[u8] = include_bytes!("../../tools/Unity/GameView.v3.txt");
const V4: &[u8] = include_bytes!("../../tools/Unity/GameView.v4.txt");
const V5: &[u8] = include_bytes!("../../tools/Unity/GameView.v5.txt");
const V6: &[u8] = include_bytes!("../../tools/Unity/GameView.v6.txt");
const V7: &[u8] = include_bytes!("../../tools/Unity/GameView.v7.txt");
pub(crate) fn needs_drag_hide(root: &Path) -> bool {
    matches_script(root, V5)
}
pub(crate) fn legacy_panels(root: &Path) -> bool {
    matches_script(root, V7) || matches_script(root, V6) || needs_drag_hide(root)
}
pub(crate) fn installed(root: &Path) -> bool {
    matches_script(root, SCRIPT)
}
pub(crate) fn previous_bridge(root: &Path) -> bool {
    matches_script(root, V2)
        || matches_script(root, V3)
        || matches_script(root, V4)
        || legacy_panels(root)
}
fn matches_script(root: &Path, script: &[u8]) -> bool {
    let file = root.join(INSTALL);
    file.metadata()
        .is_ok_and(|m| m.len() == script.len() as u64)
        && fs::read(file).is_ok_and(|data| data == script)
}
const INSTALL: &str = "Assets/Editor/NewTerminalGameView.cs";
const WAITING: &str =
    "Unity’de Play’i başlatın ve Game sekmesini görünür tutun. Etkin bir MonoBehaviour gerekir.";

#[derive(Default)]
pub struct Game {
    project: String,
    last: Option<Instant>,
    busy: bool,
    install: bool,
    can_install: bool,
    status: String,
    stamp: Option<SystemTime>,
    frame: Option<Arc<RenderImage>>,
}

enum Update {
    Missing,
    Old,
    Waiting,
    Same,
    Frame(SystemTime, Arc<RenderImage>),
}

fn prepare(root: &Path, install: bool) -> io::Result<Option<Update>> {
    if !root.join("ProjectSettings/ProjectVersion.txt").is_file() || !root.join("Assets").is_dir() {
        return Err(io::Error::other("Unity projesi bulunamadı."));
    }
    let root = root.canonicalize()?;
    let script = root.join(INSTALL);
    if !script.try_exists()? {
        if !install {
            return Ok(Some(Update::Missing));
        }
        let assets = root.join("Assets").canonicalize()?;
        if !assets.starts_with(&root) {
            return Err(io::Error::other("Assets proje dışında."));
        }
        let editor = assets.join("Editor");
        fs::create_dir_all(&editor)?;
        if !editor.canonicalize()?.starts_with(&assets) {
            return Err(io::Error::other("Editor proje dışında."));
        }
        fs::File::create_new(&script)?.write_all(SCRIPT)?;
    }
    if !script.canonicalize()?.starts_with(&root) || script.symlink_metadata()?.is_symlink() {
        return Err(io::Error::other("Proje dışı eklenti"));
    }
    let length = script.metadata()?.len();
    if let Some(previous) = [OLD, V2, V3, V4, V5, V6, V7]
        .into_iter()
        .find(|v| length == v.len() as u64 && fs::read(&script).is_ok_and(|data| data == *v))
    {
        if !install {
            return Ok(Some(Update::Old));
        }
        crate::backend::save(
            &script,
            std::str::from_utf8(previous).unwrap(),
            std::str::from_utf8(SCRIPT).unwrap(),
        )
        .map_err(|e| io::Error::other(e.to_string()))?;
    }
    if !installed(&root) {
        return Err(io::Error::other(
            "Mevcut NewTerminalGameView.cs farklı. Dosya korunuyor.",
        ));
    }
    Ok(None)
}

pub fn install(root: &Path) -> io::Result<()> {
    prepare(root, true).map(|_| ())
}

fn poll(
    root: &Path,
    install: bool,
    last: Option<SystemTime>,
    renderer: gpui::SvgRenderer,
) -> io::Result<Update> {
    if let Some(update) = prepare(root, install)? {
        return Ok(update);
    }
    let root = root.canonicalize()?;
    let library = root.join("Library");
    if !library.is_dir() {
        return Ok(Update::Waiting);
    }
    if !library.canonicalize()?.starts_with(&root) {
        return Err(io::Error::other("Library proje dışında."));
    }
    let cache = library.join("NewTerminal");
    fs::create_dir_all(&cache)?;
    if !cache.canonicalize()?.starts_with(&root) {
        return Err(io::Error::other("Önbellek proje dışında."));
    }
    let request = cache.join("preview.request");
    if request.try_exists()? {
        if !request.canonicalize()?.starts_with(&root) {
            return Err(io::Error::other("Geçersiz istek dosyası."));
        }
        fs::File::options()
            .write(true)
            .open(request)?
            .set_modified(SystemTime::now())?;
    } else {
        fs::File::create_new(request)?;
    }
    let file = match fs::File::open(cache.join("preview.jpg")) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Update::Waiting),
        Err(e) => return Err(e),
    };
    let stamp = file.metadata()?.modified()?;
    if stamp.elapsed().unwrap_or_default() > Duration::from_secs(2) {
        return Ok(Update::Waiting);
    }
    if Some(stamp) == last {
        return Ok(Update::Same);
    }
    let mut bytes = Vec::new();
    file.take(1_048_576).read_to_end(&mut bytes)?;
    let frame = Image::from_bytes(ImageFormat::Jpeg, bytes)
        .to_image_data(renderer)
        .map_err(|_| io::Error::other("JPEG okunamadı."))?;
    Ok(Update::Frame(stamp, frame))
}

impl Native {
    pub fn poll_game(&mut self, cx: &mut Context<Self>) {
        if !self.game_open || self.projects[self.index]["kind"] != "Unity" {
            if !self.game.project.is_empty() {
                if let Some(old) = self.game.frame.take() {
                    cx.drop_image(old, None);
                }
                self.game = Game::default();
                cx.notify();
            }
            return;
        }
        let project = self.project();
        if self.game.project != project {
            if let Some(old) = self.game.frame.take() {
                cx.drop_image(old, None);
            }
            self.game = Game {
                project: project.clone(),
                ..Default::default()
            };
            cx.notify();
        }
        let game = &mut self.game;
        if game.busy
            || game
                .last
                .is_some_and(|t| t.elapsed() < Duration::from_millis(330))
        {
            return;
        }
        game.busy = true;
        game.last = Some(Instant::now());
        let install = std::mem::take(&mut game.install);
        let stamp = game.stamp;
        let renderer = cx.svg_renderer();
        let task = cx.background_executor().spawn(async move {
            let result = poll(Path::new(&project), install, stamp, renderer);
            (project, result)
        });
        cx.spawn(async move |this, cx| {
            let (project, result) = task.await;
            let _ = this.update(cx, |view, cx| {
                let game = &mut view.game;
                if game.project != project {
                    return;
                }
                game.busy = false;
                let (status, frame, stamp, can_install) = match result {
                    Ok(Update::Same) => return,
                    Ok(Update::Frame(stamp, frame)) => {
                        (String::new(), Some(frame), Some(stamp), false)
                    }
                    Ok(Update::Old) => (
                        format!("Güncelleme {INSTALL} dosyasına gömülü Unity pencerelerini ekler."),
                        None,
                        None,
                        true,
                    ),
                    Ok(Update::Missing) => (
                        format!("Kurulum {INSTALL} dosyasını ekler."),
                        None,
                        None,
                        true,
                    ),
                    Ok(Update::Waiting) => (WAITING.to_string(), None, None, false),
                    Err(e) => (e.to_string(), None, None, false),
                };
                if frame.is_none() && game.status == status && game.can_install == can_install {
                    return;
                }
                if let Some(old) = game.frame.take() {
                    cx.drop_image(old, None);
                }
                game.frame = frame;
                game.status = status;
                game.stamp = stamp;
                game.can_install = can_install;
                cx.notify();
            });
        })
        .detach();
    }
}

pub fn panel(view: &Native, cx: &mut Context<Native>) -> impl IntoElement + use<> {
    let game = &view.game;
    let current = game.project == view.project();
    let mut body = div()
        .size_full()
        .flex()
        .flex_col()
        .gap_2()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .bg(rgb(0x101316))
        .text_sm()
        .text_color(rgb(0xafb9c1));
    if view.projects[view.index]["kind"] != "Unity" {
        return body.child("Bir Unity projesi seçin.");
    }
    if !current {
        return body.child("Game görünümü hazırlanıyor…");
    }
    if let Some(frame) = &game.frame {
        return body.child(img(frame.clone()).size_full());
    }
    body = body.child(game.status.clone());
    if game.can_install {
        let project = game.project.clone();
        body = body.child(
            button("install-game", "Unity eklentisini kur / güncelle", true).on_click(cx.listener(
                move |view, _, _, cx| {
                    if view.game_open && view.project() == project && view.game.project == project {
                        view.game.install = true;
                        view.game.last = None;
                        view.poll_game(cx);
                    }
                },
            )),
        );
    }
    body
}
