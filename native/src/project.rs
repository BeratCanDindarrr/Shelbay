#[path = "art.rs"]
pub(crate) mod art;
use crate::{Native, backend, button};
use gpui::{
    Context, ScrollStrategy, UniformListScrollHandle, div, prelude::*, px, rgb, uniform_list,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub struct Browser {
    gallery: bool,
    isolated_image: Option<Entry>,
    wait_meta: Option<std::time::Instant>,
    folder: Option<PathBuf>,
    selected: Option<PathBuf>,
    tree: Vec<PathBuf>,
    entries: Vec<Entry>,
    scroll: UniformListScrollHandle,
    tree_scroll: UniformListScrollHandle,
    error: String,
    grid: bool,
    importer: Option<crate::texture::Importer>,
    import_error: String,
    ppu: Option<String>,
}

struct Entry {
    path: PathBuf,
    directory: bool,
    bytes: u64,
    modified: std::time::SystemTime,
}

#[derive(Debug, PartialEq)]
enum OpenRoute {
    Shelbay,
    Windows,
    Reveal,
}

fn open_route(item: &Entry, external: bool) -> OpenRoute {
    let path = &item.path;
    if item.directory
        || !external
            && (backend::source(path) && item.bytes <= backend::TEXT_LIMIT
                || backend::picture(path) && item.bytes <= art::PREVIEW_LIMIT)
    {
        return OpenRoute::Shelbay;
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    // Shell associations can execute code even when no command interpreter is used.
    if matches!(
        ext.as_str(),
        "exe"
            | "com"
            | "scr"
            | "pif"
            | "bat"
            | "cmd"
            | "ps1"
            | "psm1"
            | "psd1"
            | "msi"
            | "msp"
            | "mst"
            | "msix"
            | "appx"
            | "appinstaller"
            | "application"
            | "lnk"
            | "url"
            | "website"
            | "scf"
            | "reg"
            | "inf"
            | "cpl"
            | "msc"
            | "vbs"
            | "vbe"
            | "wsf"
            | "wsh"
            | "wsc"
            | "js"
            | "jse"
            | "hta"
            | "jar"
            | "py"
            | "pyw"
            | "sh"
            | "bash"
            | "pl"
            | "rb"
            | "ahk"
            | "dll"
            | "sys"
    ) {
        OpenRoute::Reveal
    } else {
        OpenRoute::Windows
    }
}

fn windows_open(path: &Path) -> Result<(), isize> {
    use std::{
        os::windows::ffi::OsStrExt,
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::UI::{Shell::*, WindowsAndMessaging::SW_SHOWNORMAL};
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // GPUI initializes OLE on its window thread. Pass only a path, never a command line.
    let code = unsafe {
        ShellExecuteW(
            null_mut(),
            windows_sys::core::w!("open"),
            wide.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    if code > 32 {
        return Ok(());
    }
    if code == SE_ERR_NOASSOC as isize {
        let info = OPENASINFO {
            pcszFile: wide.as_ptr(),
            pcszClass: null(),
            oaifInFlags: OAIF_EXEC | OAIF_ALLOW_REGISTRATION,
        };
        let hr = unsafe { SHOpenWithDialog(null_mut(), &info) };
        return if hr >= 0 { Ok(()) } else { Err(hr as isize) };
    }
    Err(code)
}
fn name(path: &Path) -> &str {
    path.file_name().and_then(|x| x.to_str()).unwrap_or("")
}
fn kind(entry: &Entry) -> &str {
    if entry.directory {
        return "Klasör";
    }
    match entry.path.extension().and_then(|x| x.to_str()) {
        Some("cs") => "C#",
        Some("unity") => "Scene",
        Some("prefab") => "Prefab",
        Some("asset") => "Asset",
        Some("mat") => "Material",
        Some("shader") => "Shader",
        Some("anim") => "Animation",
        Some("png" | "jpg" | "jpeg" | "webp" | "psd" | "tga") => "Texture",
        Some("fbx" | "obj" | "gltf" | "glb") => "Model",
        Some("wav" | "ogg" | "mp3") => "Audio",
        Some(other) => other,
        None => "Dosya",
    }
}

fn entries(root: &Path, folder: &Path) -> io::Result<Vec<Entry>> {
    let dir = root.join(folder).canonicalize()?;
    if !dir.starts_with(root) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Proje dışı klasör",
        ));
    }
    let mut items = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Ok(file) = entry.file_name().into_string() else {
            continue;
        };
        if file.starts_with('.') || file.to_ascii_lowercase().ends_with(".meta") {
            continue;
        }
        let meta = entry.metadata()?;
        if meta.is_symlink() {
            continue;
        }
        #[cfg(windows)]
        if std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
            continue;
        }
        if meta.is_dir()
            && matches!(
                file.to_ascii_lowercase().as_str(),
                "library"
                    | "temp"
                    | "logs"
                    | "obj"
                    | "bin"
                    | "cache"
                    | "node_modules"
                    | "target"
                    | "usersettings"
                    | "__pycache__"
            )
        {
            continue;
        }
        items.push(Entry {
            path: folder.join(file),
            directory: meta.is_dir(),
            bytes: meta.len(),
            modified: meta.modified().unwrap_or(std::time::UNIX_EPOCH),
        });
    }
    items.sort_by_cached_key(|e| {
        let order = match name(&e.path) {
            "Assets" => 0,
            "Packages" => 1,
            "ProjectSettings" => 2,
            _ => 3,
        };
        (!e.directory, order, name(&e.path).to_lowercase())
    });
    Ok(items)
}

impl Browser {
    pub(crate) fn folder(&self) -> Option<&Path> {
        self.folder.as_deref()
    }
    pub(crate) fn selected(&self) -> Option<&Path> {
        self.selected.as_deref()
    }
    fn load(&mut self, root: &Path, folder: &Path) -> io::Result<()> {
        let root = root.canonicalize()?;
        let mut tree = Vec::new();
        // Expand just the selected branch. Never crawl an entire Unity checkout on redraw.
        let mut chain = folder.ancestors().collect::<Vec<_>>();
        chain.reverse();
        for parent in chain {
            let items = entries(&root, parent)?;
            let index = tree.iter().position(|p| p == parent).map_or(0, |i| i + 1);
            tree.splice(
                index..index,
                items.iter().filter(|e| e.directory).map(|e| e.path.clone()),
            );
            if parent == folder {
                self.entries = items;
            }
        }
        let index = tree.iter().position(|p| p == folder).unwrap_or(0);
        self.tree_scroll
            .scroll_to_item(index, ScrollStrategy::Nearest);
        self.isolated_image = None;
        self.tree = tree;
        self.folder = Some(folder.to_owned());
        self.wait_meta = None;
        self.selected = None;
        self.grid = self.entries.iter().any(art::visual);
        self.importer = None;
        self.import_error.clear();
        self.ppu = None;
        self.error.clear();
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        Ok(())
    }
}

impl Native {
    pub(crate) fn open_image(
        &mut self,
        root: &Path,
        file: &str,
        isolated: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.asset_blocked(cx) {
            return Err("Önce doku ayarlarını kaydet".into());
        }
        let path = root.join(file).canonicalize().map_err(|e| e.to_string())?;
        if !path.starts_with(root.canonicalize().map_err(|e| e.to_string())?)
            || !backend::picture(&path)
            || !path.is_file()
        {
            return Err("Geçersiz proje görseli".into());
        }
        if isolated {
            let meta = path.metadata().map_err(|e| e.to_string())?;
            self.browser.isolated_image = Some(Entry {
                path,
                directory: false,
                bytes: meta.len(),
                modified: meta.modified().map_err(|e| e.to_string())?,
            });
            self.status = format!("Ayrı çalışma alanı · {file}");
        } else {
            self.inspect_comfy(Path::new(file), cx);
            if self.browser.selected() != Some(Path::new(file)) {
                return Err("Görsel bulunamadı".into());
            }
        }
        self.project_height = self.project_height.max(420.);
        self.project_open = true;
        self.select_tool(crate::tools_dock::PROJECT, cx);
        Ok(())
    }
    pub fn open_comfy(&mut self, cx: &mut Context<Self>) {
        if self.asset_blocked(cx) {
            return;
        }
        if self.browser.folder.is_none() {
            self.refresh_project(cx);
        }
        self.browser.isolated_image = None;
        self.browser.gallery = !self.project_open || !self.browser.gallery;
        self.project_open = true;
        self.select_tool(crate::tools_dock::PROJECT, cx);
        self.project_height = self.project_height.max(310.);
        cx.notify();
    }
    pub(crate) fn inspect_comfy(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.browser.gallery = false;
        self.restore_folder(
            path.parent()
                .unwrap_or(Path::new("Assets"))
                .to_str()
                .unwrap_or("Assets"),
            path.to_str(),
            cx,
        );
        if self.browser.importer.is_none() && self.browser.selected() == Some(path) {
            self.browser.import_error = "Unity .meta oluşturduğunda doku ayarları açılacak".into();
            self.browser.wait_meta = Some(std::time::Instant::now());
        }
    }
    pub(crate) fn poll_meta(&mut self, cx: &mut Context<Self>) {
        if !self.project_open || self.browser.gallery {
            art::release(cx);
        }
        if !self.project_open
            || self
                .browser
                .wait_meta
                .is_none_or(|at| at.elapsed().as_millis() < 1200)
        {
            return;
        }
        let Some(path) = self.browser.selected() else {
            self.browser.wait_meta = None;
            return;
        };
        if let Ok(importer) = crate::texture::Importer::load(Path::new(&self.project()), path) {
            self.browser.importer = Some(importer);
            self.browser.wait_meta = None;
            self.status = "Unity içe aktardı · Inspector hazır".into();
            cx.notify();
        } else {
            self.browser.wait_meta = Some(std::time::Instant::now());
        }
    }
    pub(crate) fn restore_folder(
        &mut self,
        folder: &str,
        selected: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        self.visit_folder(Path::new(folder), cx);
        if let Some(path) = selected
            && let Some(i) = self
                .browser
                .entries
                .iter()
                .position(|item| item.path == Path::new(path) && art::visual(item))
        {
            self.browse_item(i, cx);
        }
    }
    fn visit_folder(&mut self, path: &Path, cx: &mut Context<Self>) {
        if self.asset_blocked(cx) {
            return;
        }
        let previous = self.browser.folder.clone();
        if let Err(e) = self.browser.load(Path::new(&self.project()), path) {
            self.browser.error = format!("Klasör açılamadı · {e}");
            self.status = self.browser.error.clone();
        } else if previous != self.browser.folder {
            art::release(cx);
        }
        cx.notify();
    }

    pub fn refresh_project(&mut self, cx: &mut Context<Self>) {
        let folder = self.browser.folder.clone().unwrap_or_else(|| {
            if Path::new(&self.project()).join("Assets").is_dir() {
                PathBuf::from("Assets")
            } else {
                PathBuf::new()
            }
        });
        self.visit_folder(&folder, cx);
    }

    fn project_click(&mut self, index: usize, event: &gpui::ClickEvent, cx: &mut Context<Self>) {
        if event.click_count() > 1 || self.asset_blocked(cx) {
            return;
        }
        let Some(item) = self.browser.entries.get(index) else {
            return;
        };
        let route = open_route(item, event.modifiers().control);
        if route == OpenRoute::Shelbay {
            self.browse_item(index, cx);
            return;
        }
        let file = item.path.to_string_lossy();
        self.status = match crate::links::explorer_file(Path::new(&self.project()), &file) {
            Err(error) => error,
            Ok(path) if route == OpenRoute::Reveal => {
                cx.reveal_path(&path);
                format!("Çalıştırılmadı · Dosya Gezgini · {file}")
            }
            Ok(path) => match windows_open(&path) {
                Ok(()) => format!("Windows · {file}"),
                Err(code) => {
                    cx.reveal_path(&path);
                    format!("Windows açamadı ({code}) · Dosya Gezgini · {file}")
                }
            },
        };
        cx.notify();
    }

    fn browse_item(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.asset_blocked(cx) {
            return;
        }
        let Some(item) = self.browser.entries.get(index) else {
            return;
        };
        let path = item.path.clone();
        if item.directory {
            self.visit_folder(&path, cx);
            return;
        }
        self.browser.selected = Some(path.clone());
        self.browser.wait_meta = None;
        self.browser.importer = None;
        if art::visual(item) {
            self.project_height = self.project_height.max(420.);
            self.browser.import_error = "Unity import ayarları bulunamadı".into();
            if self.projects[self.index]["kind"] == "Unity" {
                match crate::texture::Importer::load(Path::new(&self.project()), &path) {
                    Ok(t) => self.browser.importer = Some(t),
                    Err(e) => self.browser.import_error = e,
                }
            }
            self.status = path.display().to_string();
        } else if backend::source(&path) || path == Path::new("AGENTS.md") {
            self.open_file(path.to_str().unwrap(), cx)
        } else {
            self.status = format!(
                "{}  ·  {}  ·  {} bayt",
                path.display(),
                kind(item),
                item.bytes
            );
        }
        cx.notify()
    }
}

pub fn panel(
    view: &Native,
    w: &mut gpui::Window,
    cx: &mut Context<Native>,
) -> impl IntoElement + use<> {
    art::begin_frame(cx);
    let browser = &view.browser;
    let folder = browser.folder.as_deref().unwrap_or(Path::new(""));
    let mut crumbs = div()
        .id("project-crumbs")
        .flex()
        .items_center()
        .flex_1()
        .min_w(px(0.))
        .overflow_x_scroll();
    for (i, path) in folder
        .ancestors()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .enumerate()
    {
        let target = path.to_owned();
        let label = if i == 0 {
            name(Path::new(&view.project())).to_string()
        } else {
            format!("›  {}", name(path))
        };
        crumbs = crumbs.child(
            button(("crumb", i), label, path == folder)
                .flex_none()
                .on_click(cx.listener(move |s, _, _, cx| s.visit_folder(&target, cx))),
        );
    }
    let selection = browser
        .entries
        .iter()
        .find(|e| browser.selected.as_ref() == Some(&e.path) && art::visual(e));
    let pane_width = view
        .detached
        .get(&crate::tools_dock::PROJECT)
        .copied()
        .or_else(|| {
            crate::panels::tree(view).size(crate::tools_dock::PROJECT, view.area.0, view.area.1)
        })
        .unwrap_or(view.area)
        .0;
    let tree_width = folder_width(pane_width, selection.is_some());
    let top = div()
        .flex()
        .items_center()
        .h(px(32.))
        .px_2()
        .gap_1()
        .flex_none()
        .bg(rgb(0x1a1e22))
        .when(tree_width > 0., |d| {
            d.child(
                div()
                    .w(px(tree_width - 39.))
                    .flex_none()
                    .text_color(rgb(0xb5c2ce))
                    .child("PROJECT"),
            )
        })
        .child(
            button("asset-up", "↑", false).on_click(cx.listener(|s, _, _, cx| {
                if let Some(parent) = s
                    .browser
                    .folder
                    .clone()
                    .and_then(|p| p.parent().map(Path::to_owned))
                {
                    s.visit_folder(&parent, cx);
                }
            })),
        )
        .child(crumbs)
        .when(view.projects[view.index]["kind"] == "Unity", |d| {
            d.child(
                button("comfy-outputs", "ComfyUI", browser.gallery)
                    .on_click(cx.listener(|s, _, _, cx| s.open_comfy(cx))),
            )
        })
        .child(
            button("grid", if browser.grid { "Liste" } else { "Izgara" }, false).on_click(
                cx.listener(|s, _, _, cx| {
                    s.browser.grid = !s.browser.grid;
                    s.browser.scroll.scroll_to_item(0, ScrollStrategy::Top);
                    cx.notify();
                }),
            ),
        )
        .child(
            div()
                .text_color(rgb(0x96a5b3))
                .child(format!("{} öğe", browser.entries.len())),
        )
        .child(
            button("asset-refresh", "Yenile", false)
                .on_click(cx.listener(|s, _, _, cx| s.refresh_project(cx))),
        )
        .child(
            button("asset-close", "×", false).on_click(cx.listener(|s, _, _, cx| {
                if s.asset_blocked(cx) {
                    return;
                }
                s.project_open = false;
                cx.notify()
            })),
        );
    let tree = uniform_list(
        "project-folders",
        browser.tree.len(),
        cx.processor(|s, range: std::ops::Range<usize>, _, cx| {
            range
                .map(|i| {
                    let path = s.browser.tree[i].clone();
                    let depth = path.components().count() - 1;
                    let selected = s.browser.folder.as_ref() == Some(&path);
                    let expanded = s
                        .browser
                        .folder
                        .as_ref()
                        .is_some_and(|d| d.starts_with(&path));
                    let prefix = if expanded { "▾" } else { "›" };
                    button(("tree", i), prefix, selected)
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(art::folder(false))
                        .child(div().truncate().child(name(&path).to_owned()))
                        .h(px(24.))
                        .pl(px(10. + depth.min(7) as f32 * 12.))
                        .on_click(cx.listener(move |s, _, _, cx| s.visit_folder(&path, cx)))
                })
                .collect::<Vec<_>>()
        }),
    )
    .track_scroll(&browser.tree_scroll)
    .w(px(tree_width))
    .h_full()
    .flex_none()
    .bg(rgb(0x191d21));
    let cols = (((pane_width - tree_width - 12. - if selection.is_some() { 288. } else { 0. })
        / 99.) as usize)
        .max(1);
    let list = uniform_list(
        "project-files",
        browser.entries.len(),
        cx.processor(|s, range: std::ops::Range<usize>, w, cx| {
            range
                .map(|i| {
                    let item = &s.browser.entries[i];
                    let active = s.browser.selected.as_ref() == Some(&item.path);
                    let tone = if item.directory {
                        0xeac78e
                    } else if backend::source(&item.path) {
                        0x91dbbb
                    } else {
                        0x99b5dc
                    };
                    div()
                        .id(("asset", i))
                        .flex()
                        .h(px(24.))
                        .items_center()
                        .px_3()
                        .cursor_pointer()
                        .gap_2()
                        .bg(rgb(if active { 0x25403a } else { 0x13171c }))
                        .hover(|s| s.bg(rgb(0x2a333a)))
                        .child(
                            div()
                                .size(px(18.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .child(art::icon(s, item, w, cx, false)),
                        )
                        .child(
                            div()
                                .w(px(73.))
                                .flex_none()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_color(rgb(tone))
                                .child(kind(item).to_owned()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .child(name(&item.path).to_owned()),
                        )
                        .child(div().text_color(rgb(0x94a3b2)).child(if item.directory {
                            "›".into()
                        } else {
                            format!("{} KB", item.bytes.div_ceil(1024))
                        }))
                        .on_click(cx.listener(move |s, e, _, cx| s.project_click(i, e, cx)))
                })
                .collect::<Vec<_>>()
        }),
    )
    .track_scroll(&browser.scroll)
    .h_full()
    .flex_1();
    let mut body = div()
        .flex()
        .flex_1()
        .min_h(px(0.))
        .when(tree_width > 0., |d| d.child(tree));
    if let Some(image) = &browser.isolated_image {
        body = body
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .child(art::preview(view, image, w, cx, true)),
            )
            .child(
                button("image-back", "Projeye dön", false).on_click(cx.listener(|s, _, _, cx| {
                    s.browser.isolated_image = None;
                    cx.notify();
                })),
            );
    } else if browser.gallery {
        body = body.child(crate::comfy::panel(view, cx));
    } else if !browser.error.is_empty() || browser.entries.is_empty() {
        body = body.child(div().p_3().text_color(rgb(0xaabcce)).child(
            if !browser.error.is_empty() {
                browser.error.clone()
            } else {
                "Bu klasör boş".into()
            },
        ))
    } else {
        if browser.grid {
            body = body.child(
                uniform_list(
                    "asset-grid",
                    browser.entries.len().div_ceil(cols),
                    cx.processor(move |s, range: std::ops::Range<usize>, w, cx| {
                        art::tiles(s, range, cols, w, cx)
                    }),
                )
                .track_scroll(&browser.scroll)
                .h_full()
                .flex_1()
                .min_w_0(),
            );
        } else {
            body = body.child(list.min_w_0())
        }
        if let Some(item) = selection {
            body = body.child(art::inspector(view, item, w, cx));
        }
    }
    div()
        .flex()
        .flex_col()
        .flex_none()
        .h_full()
        .w_full()
        .overflow_hidden()
        .bg(rgb(0x13171c))
        .text_size(px(12.))
        .text_color(rgb(0xd5dde5))
        .child(top)
        .child(body)
}

fn folder_width(width: f32, inspector: bool) -> f32 {
    let available = width - if inspector { 288. } else { 0. };
    if available < 340. {
        0.
    } else {
        (available - 200.).min(218.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn project_file_routing() {
        use OpenRoute::*;
        let mut entry = Entry {
            path: PathBuf::new(),
            directory: false,
            bytes: 100,
            modified: std::time::UNIX_EPOCH,
        };
        for name in [
            "Veri örneği.PNG",
            "Logo.webp",
            "a.cs",
            "a.asset",
            "a.md",
            "a.json",
            "a.so",
        ] {
            entry.path = name.into();
            assert_eq!(open_route(&entry, false), Shelbay);
            assert_eq!(open_route(&entry, true), Windows);
        }
        entry.bytes = backend::TEXT_LIMIT + 1;
        assert_eq!(open_route(&entry, false), Windows);
        entry.path = "a.PNG".into();
        entry.bytes = art::PREVIEW_LIMIT + 1;
        assert_eq!(open_route(&entry, false), Windows);
        entry.bytes = 100;
        for name in [
            "a.unity",
            "a.blend",
            "a.prefab",
            "a.fbx",
            "a.mp3",
            "a.ogg",
            "a.mp4",
            "A & B (1).pdf",
            "a.zip",
            "a.unknown",
            "LICENSE",
        ] {
            entry.path = name.into();
            assert_eq!(open_route(&entry, false), Windows);
        }
        for name in ["a.png.EXE", "a.cmd", "a.lnk", "a.ps1", "a.url", "a.msi"] {
            entry.path = name.into();
            assert_eq!(open_route(&entry, false), Reveal);
            assert_eq!(open_route(&entry, true), Reveal);
        }
        entry.directory = true;
        assert_eq!(open_route(&entry, true), Shelbay);
    }

    #[test]
    fn temporary_outputs_and_builds_are_browsable() {
        let root = std::env::temp_dir().join(format!("shelbay-project-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for dir in ["ShelbayTemp", "Builds", "dist", ".local", "Library", "Temp"] {
            fs::create_dir(root.join(dir)).unwrap();
        }
        let mut browser = Browser::default();
        browser.load(&root, Path::new("")).unwrap();
        assert_eq!(
            browser.tree.iter().map(|p| name(p)).collect::<Vec<_>>(),
            ["Builds", "dist", "ShelbayTemp"]
        );
        let file = "ShelbayTemp/Örnek & ses.wav";
        fs::write(root.join(file), b"test").unwrap();
        browser.load(&root, Path::new("ShelbayTemp")).unwrap();
        assert_eq!(open_route(&browser.entries[0], false), OpenRoute::Windows);
        assert_eq!(
            crate::links::explorer_file(&root, file).unwrap(),
            root.join(file)
        );
        fs::remove_file(root.join(file)).unwrap();
        assert!(crate::links::explorer_file(&root, file).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn project_scope() {
        assert_eq!(folder_width(600., true), 0.);
        assert_eq!(folder_width(660., true), 172.);
        assert_eq!(folder_width(900., true), 218.);
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .canonicalize()
            .unwrap();
        let mut browser = Browser::default();
        browser.load(&root, Path::new("native/src")).unwrap();
        assert!(
            browser
                .entries
                .iter()
                .any(|e| e.path.ends_with("project.rs"))
        );
        assert!(
            !browser.tree.iter().any(|p| name(p) == "node_modules"
                || name(p) == "target"
                || name(p).starts_with('.'))
        );
        assert!(browser.load(&root, Path::new("..")).is_err());
    }
}
