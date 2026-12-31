use super::*;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{cell::Cell, collections::BTreeSet, rc::Rc};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{
        Input::KeyboardAndMouse::{GetFocus, GetLastInputInfo, LASTINPUTINFO, SetFocus},
        Shell::{DefSubclassProc, SetWindowSubclass, GetWindowSubclass},
        WindowsAndMessaging::*,
    },
};
use windows_sys::core::w;

const HOST: *const u16 = w!("Shelbay.UnityHost");
// Unity's first tab, above the Game / Display / Scale toolbar.
const GAME_TAB: (f32, f32) = (74., 15.);

unsafe extern "system" fn game_tab_proc(h: HWND, msg: u32, wp: usize, lp: isize, _: usize, _: usize) -> isize {
    unsafe {
        match msg {
            WM_NCHITTEST => HTCLIENT as isize,
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                // GPUI captures the mouse on down and owns the rest of the drag.
                let origin = GetWindowLongPtrW(h, GWLP_USERDATA);
                SendMessageW(GetParent(h), WM_LBUTTONDOWN, wp, origin + lp)
            }
            WM_SETCURSOR => {
                SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_SIZEALL));
                1
            }
            _ => DefSubclassProc(h, msg, wp, lp),
        }
    }
}

fn hwnd(w: &Window) -> HWND {
    match HasWindowHandle::window_handle(w).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get() as HWND,
        _ => std::ptr::null_mut(),
    }
}

pub fn register(w: &Window) -> i64 {
    let h = hwnd(w);
    if h.is_null() || unsafe { SetPropW(h, HOST, std::process::id() as _) } == 0 {
        return 0;
    }
    h as i64
}

pub fn focus_shell(w: &Window) {
    let h = hwnd(w);
    unsafe {
        if !h.is_null() && IsChild(h, GetFocus()) != 0 {
            SetFocus(h);
        }
    }
}

fn surface(h: HWND) -> HWND {
    if h.is_null() {
        return std::ptr::null_mut();
    }
    unsafe {
        FindWindowExW(
            h,
            std::ptr::null_mut(),
            w!("Static"),
            w!("Shelbay.UnitySurface"),
        )
    }
}

fn contains_panel(h: i64) -> bool {
    !surface(h as HWND).is_null()
}

fn last_input() -> Option<u32> {
    let mut input = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    (unsafe { GetLastInputInfo(&mut input) } != 0).then_some(input.dwTime)
}

fn process_id(h: HWND) -> u32 {
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(h, &mut pid);
    }
    pid
}

fn editor_window(h: HWND) -> bool {
    let mut class = [0u16; 64];
    let len = unsafe { GetClassNameW(h, class.as_mut_ptr(), class.len() as i32) };
    class[..len as usize]
        .iter()
        .copied()
        .eq("UnityContainerWndClass".encode_utf16())
}

fn check_drop_focus(host: HWND, front: HWND) -> bool {
    if front == host {
        unsafe {
            if IsChild(host, GetFocus()) != 0 {
                SetFocus(host);
            }
        }
        return true;
    }
    if front.is_null() {
        return true;
    }
    if !editor_window(front) {
        return false;
    }
    // A first drop from the menu can create the Unity surface after mouse-up.
    let pid = process_id(surface(host));
    if pid == 0 {
        return true;
    }
    unsafe {
        if process_id(front) == pid
            && GetForegroundWindow() == front
            && SetForegroundWindow(host) != 0
        {
            SetFocus(host);
        }
    }
    false
}

pub fn attached(w: &Window) -> bool {
    contains_panel(hwnd(w) as i64)
}

pub fn remove_popup(w: &mut Window, _: &mut App) {
    if attached(w) {
        unsafe {
            RemovePropW(hwnd(w), HOST);
        }
        w.on_next_frame(remove_popup);
    } else {
        w.remove_window();
    }
}

// Let the editor release its child HWNDs before Windows destroys their parent.
pub fn can_close(v: &mut Native, cx: &mut Context<Native>) -> bool {
    let shell = v.unity_host;
    let hosts: Vec<_> = std::iter::once(shell)
        .chain(v.unity_panels.areas.iter().map(|a| a.get()[0]))
        .collect();
    if shell != 0 {
        unsafe {
            RemovePropW(shell as HWND, HOST);
        }
    }
    if !hosts.iter().copied().any(contains_panel) {
        return true;
    }
    if !v.unity_panels.closing {
        v.unity_panels.closing = true;
        cx.spawn(async move |this, cx| {
            for _ in 0..60 {
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
                if !hosts.iter().copied().any(contains_panel) {
                    let _ = this.update(cx, |v, _| {
                        v.unity_panels.closing = false;
                        unsafe {
                            PostMessageW(shell as HWND, WM_CLOSE, 0, 0);
                        }
                    });
                    return;
                }
            }
            let _ = this.update(cx, |v, cx| {
                v.unity_panels.closing = false;
                unsafe {
                    SetPropW(shell as HWND, HOST, std::process::id() as _);
                }
                v.status =
                    "Unity yanıt vermedi. Bağlı pencereyi korumak için kapanış durduruldu.".into();
                cx.notify();
            });
        })
        .detach();
    }
    false
}

// Append only. Layout files use the ordinal as part of the tool ID.
pub const NAMES: [&str; 13] = [
    "Game",
    "Recorder",
    "Scene",
    "Inspector",
    "Hierarchy",
    "Project Browser",
    "Unity Console",
    "Animation",
    "Animator",
    "Profiler",
    "Audio Mixer",
    "Lighting",
    "Unity’den al",
];
const FIRST: u64 = tools_dock::JOBS - 1;
pub fn index(id: u64) -> Option<usize> {
    let i = FIRST.checked_sub(id)? as usize;
    (i < NAMES.len()).then_some(i)
}

#[derive(Default)]
pub struct Panels {
    pub moving: bool,
    pub menu: bool,
    pub target: Option<u64>,
    pub menu_position: gpui::Point<gpui::Pixels>,
    owner: Option<usize>,
    legacy: bool,
    hide_main: bool,
    closing: bool,
    launched: Option<std::process::Child>,
    pub open: BTreeSet<u64>,
    areas: [Rc<Cell<[i64; 5]>>; NAMES.len()],
    game_tab: i64,
    game_scale: Rc<Cell<f32>>,
    last: Option<(Instant, Value)>,
    busy: bool,
    message: String,
}

impl Panels {
    fn sync_game_tab(&mut self, [host, x, y, _, _]: [i64; 5], scale: f32) {
        use std::ptr::{null, null_mut};
        let host = host as HWND;
        let mut tab = self.game_tab as HWND;
        unsafe {
            let mut data = 0;
            if !tab.is_null() && GetWindowSubclass(tab, Some(game_tab_proc), 1, &mut data) == 0 {
                self.game_tab = 0;
                tab = null_mut();
            }
            if !tab.is_null() && (host.is_null() || GetParent(tab) != host || data != scale.to_bits() as usize) {
                DestroyWindow(tab);
                self.game_tab = 0;
                tab = null_mut();
            }
            if host.is_null() {
                return;
            }
            if tab.is_null() {
                // The embedded Unity HWND sits above GPUI. Keep its label visible under a hit target.
                tab = CreateWindowExW(WS_EX_LAYERED | WS_EX_NOACTIVATE, w!("Static"), null(),
                    WS_CHILD, 0, 0, 0, 0, host, null_mut(), null_mut(), null());
                if tab.is_null() {
                    return;
                }
                if SetWindowSubclass(tab, Some(game_tab_proc), 1, scale.to_bits() as usize) == 0
                    || SetLayeredWindowAttributes(tab, 0, 1, LWA_ALPHA) == 0
                {
                    DestroyWindow(tab);
                    return;
                }
                self.game_tab = tab as i64;
            }
            let origin = (y << 16 | x & 0xffff) as isize;
            if GetWindowLongPtrW(tab, GWLP_USERDATA) != origin || GetTopWindow(host) != tab
                || IsWindowVisible(tab) == 0
            {
                SetWindowLongPtrW(tab, GWLP_USERDATA, origin);
                SetWindowPos(tab, HWND_TOP, x as i32, y as i32,
                    (GAME_TAB.0 * scale).round() as i32, (GAME_TAB.1 * scale).round() as i32,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
        }
    }

    pub fn begin_move(&mut self, w: &Window) {
        if !self.moving && unsafe { GetForegroundWindow() } == hwnd(w) {
            self.moving = true;
            focus_shell(w);
        }
    }

    pub fn end_move(&mut self, w: &Window, cx: &mut Context<Native>) {
        if !std::mem::take(&mut self.moving) {
            return;
        }
        let host = hwnd(w);
        let Some(released) = last_input() else { return };
        // Unity applies the final layout asynchronously, after Windows releases mouse capture.
        cx.spawn(async move |this, cx| {
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(350) {
                if this.upgrade().is_none()
                    || last_input() != Some(released)
                    || !check_drop_focus(host, unsafe { GetForegroundWindow() })
                {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
            }
        })
        .detach();
    }

    pub fn switch_project(&mut self, previous: usize) {
        self.target = None;
        self.menu = false;
        if !self.open.is_empty() || self.hide_main || self.last.is_some() {
            self.owner.get_or_insert(previous);
        }
    }
    #[cfg(test)]
    pub fn drag_points(&self, scale: f32) -> [gpui::Point<gpui::Pixels>;2] {
        let center = |i:usize| {
            let [_,x,y,w,h] = self.areas[i].get();
            let unit = |n:i64| px(n as f32/scale);
            if i == 0 { gpui::point(unit(x)+px(30.), unit(y)+px(7.)) } else { gpui::point(unit(x+w/2), unit(y+h/2)) }
        };
        [center(0),center(3)]
    }
    #[cfg(test)]
    pub fn check_area(&self) {
        let [host, x, y, width, height] = self.areas[0].get();
        assert_eq!(
            unsafe { GetPropW(host as HWND, HOST) } as u32,
            std::process::id()
        );
        assert!(
            host != 0 && x >= 0 && y >= 0 && width > 0 && height > 0,
            "{:?}",
            self.areas[0].get()
        );
    }
    pub fn restore(&mut self, ids: impl Iterator<Item = u64>) {
        self.open = ids.filter(|&id| index(id).is_some()).collect();
    }

    fn launch(&mut self, root: &Path) -> Result<(), String> {
        use std::os::windows::fs::OpenOptionsExt;
        if !game::installed(root) && !game::legacy_panels(root) {
            return Err("Önce Unity eklentisini güncelle.".into());
        }
        if let Some(child) = &mut self.launched
            && child.try_wait().map_err(|e| e.to_string())?.is_none()
        {
            return Err("Unity zaten başlatıldı.".into());
        }
        let lock = root.join("Temp/UnityLockfile");
        if lock.exists()
            && std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(lock)
                .is_err()
        {
            return Err("Proje Unity’de zaten açık. Derlemenin bitmesini bekle.".into());
        }
        let settings = std::fs::read_to_string(root.join("ProjectSettings/ProjectVersion.txt"))
            .map_err(|e| e.to_string())?;
        let version = editor_version(&settings).ok_or("Unity sürümü okunamadı.")?;
        let exe = Path::new("C:/Program Files/Unity/Hub/Editor")
            .join(version)
            .join("Editor/Unity.exe");
        if !exe.is_file() {
            return Err(format!(
                "Unity {version} bulunamadı. Projeyi Unity Hub üzerinden aç."
            ));
        }
        self.launched = Some(
            std::process::Command::new(exe)
                .arg("-projectPath")
                .arg(root)
                .spawn()
                .map_err(|e| e.to_string())?,
        );
        Ok(())
    }
}

fn editor_version(settings: &str) -> Option<&str> {
    let version = settings
        .lines()
        .find_map(|line| line.strip_prefix("m_EditorVersion: "))?
        .trim();
    (version.starts_with(|c: char| c.is_ascii_digit())
        && version.len() < 32
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.'))
    .then_some(version)
}

fn visibility(v: &Native, id: usize, cx: &mut Context<Native>) -> impl IntoElement + use<> {
    let hidden = v.unity_panels.hide_main;
    button(
        ("unity-visible", id),
        if hidden {
            "Ana pencereyi göster"
        } else {
            "Ana pencereyi gizle"
        },
        hidden,
    )
    .on_click(cx.listener(|s, _, _, cx| {
        s.unity_panels.hide_main = !s.unity_panels.hide_main;
        if let Some((_, previous)) = &mut s.unity_panels.last {
            *previous = Value::Null;
        }
        s.poll_unity_panels(cx);
        cx.notify();
    }))
}

impl Native {
    pub fn unity_project(&self) -> &str {
        self.projects[self.unity_panels.owner.unwrap_or(self.index)]["id"]
            .as_str()
            .unwrap()
    }

    pub fn open_unity(&mut self, id: u64, cx: &mut Context<Self>) {
        let target = self.unity_panels.target.take();
        self.unity_panels.menu = false;
        if !self.unity_panels.open.contains(&id)
            && let Some(target) = target.filter(|&t| self.dock.visible(t))
        {
            panels::dropped(self, id, target, 2, cx);
        } else {
            self.unity_panels.open.insert(id);
            self.sync_tools(cx);
            self.select_tool(id, cx);
        }
    }

    pub fn poll_unity_panels(&mut self, cx: &mut Context<Self>) {
        if self.unity_panels.open.is_empty() && self.unity_panels.owner.is_some() {
            self.unity_panels.hide_main = false;
            if !self.unity_panels.busy && self.unity_panels.last.is_none() {
                self.unity_panels.owner = None;
                self.unity_panels.message.clear();
                self.unity_panels.legacy = false;
            }
        }
        let panels = &self.unity_panels;
        if panels.busy || (panels.open.is_empty() && panels.last.is_none() && !panels.hide_main) {
            return;
        }
        let mut game_area = [0; 5];
        let slots = Value::Array(
            panels
                .open
                .iter()
                .map(|&id| {
                    let i = index(id).unwrap();
                    let [mut host, x, y, width, height] = panels.areas[i].get();
                    if self.sharing.is_some()
                        || self.waiting
                        || self.jobs.busy
                        || self.changes.busy
                        || (!self.detached.contains_key(&id)
                            && (!self.dock.visible(id)
                                || self.finder
                                || self.palette.open
                                || self.codeview.maximized))
                    {
                        host = 0;
                    }
                    if i == 0 && host == self.unity_host && width >= 180 && height >= 100 {
                        game_area = [host, x, y, width, height];
                    }
                    let dragging = cx.has_active_drag() && (self.dragging.is_some() || panels.moving) && host == self.unity_host;
                    json!({"name":NAMES[i], "host":host, "x":x,"y":y,"width":width,"height":height,"dragging":dragging})
                })
                .collect(),
        );
        self.unity_panels.sync_game_tab(game_area, panels.game_scale.get());
        let panels = &self.unity_panels;
        if panels.last.as_ref().is_some_and(|(time, previous)| {
            *previous == slots && time.elapsed() < Duration::from_millis(600)
        }) {
            return;
        }
        let root = self.unity_project().to_owned();
        let hide_main = panels.hide_main;
        let shell = self.unity_host;
        self.unity_panels.last =
            (hide_main || !panels.open.is_empty()).then(|| (Instant::now(), slots.clone()));
        self.unity_panels.busy = true;
        let task = cx.background_executor().spawn(async move {
            let status =
                bridge::panels(Path::new(&root), shell, hide_main, slots).unwrap_or_else(|e| e);
            let legacy = game::legacy_panels(Path::new(&root));
            (root, status, legacy)
        });
        cx.spawn(async move |this, cx| {
            let (root, status, legacy) = task.await;
            let _ = this.update(cx, |v, cx| {
                v.unity_panels.busy = false;
                if v.unity_project() != root {
                    return;
                }
                if status != v.unity_panels.message || legacy != v.unity_panels.legacy {
                    v.unity_panels.legacy = legacy;
                    if !status.is_empty() {
                        v.status = status.clone();
                    }
                    v.unity_panels.message = status;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

pub fn playback_panel(v: &Native) -> Option<u64> {
    let open = &v.unity_panels.open;
    if open.is_empty() {
        return None;
    }
    let dock = panels::tree(v);
    if open.contains(&FIRST) && (dock.visible(FIRST) || v.detached.contains_key(&FIRST)) {
        return Some(FIRST);
    }
    dock.groups()
        .into_iter()
        .flatten()
        .find(|id| open.contains(id) && dock.visible(*id))
        .or_else(|| open.iter().copied().find(|id| v.detached.contains_key(id)))
}

pub fn body(v: &Native, id: u64, cx: &mut Context<Native>) -> gpui::AnyElement {
    let Some(i) = index(id) else {
        return div().into_any_element();
    };
    let area = v.unity_panels.areas[i].clone();
    let scale = v.unity_panels.game_scale.clone();
    let target = gpui::canvas(
        move |bounds, w, _| {
            if i == 0 {
                scale.set(w.scale_factor());
            }
            let host = hwnd(w) as i64;
            let physical = |n: gpui::Pixels| (f32::from(n) * w.scale_factor()).round() as i64;
            area.set([
                host,
                physical(bounds.origin.x),
                physical(bounds.origin.y),
                physical(bounds.right()) - physical(bounds.origin.x),
                physical(bounds.bottom()) - physical(bounds.origin.y),
            ]);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
    .size_full();
    let [host, _, _, width, height] = v.unity_panels.areas[i].get();
    let message = if host != 0 && (width < 180 || height < 100) {
        "Unity penceresi için bölmeyi büyüt.".to_owned()
    } else if !v.unity_panels.message.is_empty() {
        v.unity_panels.message.clone()
    } else if i == NAMES.len() - 1 {
        "Unity’nin yüzen penceresini başlığından sürükleyip bu alana bırak.".to_owned()
    } else {
        format!("{} · Unity bağlantısı bekleniyor…", NAMES[i])
    };
    let body = div()
        .size_full()
        .flex()
        .flex_col()
        .when(playback_panel(v) == Some(id), |d| {
            let controls = div()
                .id("unity-playback")
                .flex()
                .items_center()
                .flex_none()
                .h(px(30.))
                .px_1()
                .overflow_x_scroll()
                .bg(rgb(0x1b2025))
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation());
            if let Some(owner) = v.unity_panels.owner.filter(|&owner| owner != v.index) {
                d.child(controls.child(
                    button("unity-return", "Unity projesine dön", false).on_click(cx.listener(
                        move |s, _, _, cx| {
                            s.choose(owner, cx);
                        },
                    )),
                ))
            } else {
                d.child(controls.child(console::playback(v, cx)))
            }
        });
    body.child(
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(target)
            .when(i == 0, |d| {
                d.child(div().id("game-tab-grip").absolute().top_0().left_0()
                    .w(px(GAME_TAB.0)).h(px(GAME_TAB.1)).cursor_move()
                    .on_drag(panels::Tab(id, NAMES[i].into()), |tab, _, _, cx| {
                        cx.new(|_| tab.clone())
                    }))
            })
            .child(div().p_3().child(message))
            .child(
                button(
                    ("unity-install", i),
                    "Unity eklentisini kur / güncelle",
                    false,
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    v.status = match game::install(Path::new(v.unity_project())) {
                        Ok(()) => "Unity eklentisi hazır. Unity’nin derlemeyi bitirmesini bekle."
                            .to_owned(),
                        Err(e) => e.to_string(),
                    };
                    cx.notify();
                })),
            )
            .child(
                button(("unity-launch", i), "Unity’yi başlat", false).on_click(cx.listener(
                    |v, _, _, cx| {
                        let root = v.unity_project().to_owned();
                        v.status = v
                            .unity_panels
                            .launch(Path::new(&root))
                            .map(|_| "Unity başlatılıyor…".to_owned())
                            .unwrap_or_else(|e| e);
                        cx.notify();
                    },
                )),
            ),
    )
    .into_any_element()
}

pub fn menu(v: &Native, cx: &mut Context<Native>) -> impl IntoElement + use<> {
    let mut bar = div()
        .id("unity-windows")
        .flex()
        .flex_wrap()
        .gap_1()
        .p_1()
        .flex_none()
        .bg(rgb(0x20262b));
    if v.unity_panels.target.is_some() {
        bar = bar.child(div().px_2().py_1().text_color(rgb(0x8fe1bf)).child("Unity"));
    }
    if let Some(owner) = v.unity_panels.owner.filter(|&i| i != v.index) {
        bar = bar.child(
            button(
                "unity-owner",
                format!(
                    "Unity · {}",
                    v.projects[owner]["name"].as_str().unwrap_or_default()
                ),
                true,
            )
            .on_click(cx.listener(move |s, _, _, cx| {
                s.choose(owner, cx);
            })),
        );
    }
    for (i, name) in NAMES.iter().enumerate() {
        let id = FIRST - i as u64;
        let item = div().flex().items_center().child(
            button(
                ("unity-window", i),
                *name,
                v.unity_panels.open.contains(&id),
            )
            .on_drag(panels::Tab(id, (*name).into()), |tab, _, _, cx| {
                cx.new(|_| tab.clone())
            })
            .on_click(cx.listener(move |s, _, _, cx| {
                s.open_unity(id, cx);
            })),
        );
        bar = bar.child(item.when(v.unity_panels.open.contains(&id), |d| {
            d.child(
                button(("unity-close", i), "×", false)
                    .on_click(cx.listener(move |s, _, _, cx| s.close_tool(id, cx))),
            )
        }));
    }
    if v.unity_panels.target.is_some() {
        return bar.max_h(px(154.)).overflow_y_scroll();
    }
    if (v.unity_panels.legacy || v.unity_panels.open.is_empty()) && v.unity_project() == v.project()
    {
        bar = bar.child(
            button("unity-upgrade", "Unity eklentisini güncelle", false).on_click(cx.listener(
                |s, _, _, cx| {
                    s.status = match game::install(Path::new(s.unity_project())) {
                        Ok(()) => "Unity eklentisi güncellendi.".into(),
                        Err(e) => e.to_string(),
                    };
                    cx.notify();
                },
            )),
        );
    }
    if v.unity_project() != v.project() {
        return bar.child(visibility(v, NAMES.len(), cx));
    }
    bar.when(
        !v.unity_panels.open.is_empty()
            && !v.dock.visible(tools_dock::CONSOLE)
            && !v.dock.visible(tools_dock::GAME),
        |d| {
            d.child(
                div()
                    .id("unity-actions")
                    .min_w_0()
                    .overflow_x_scroll()
                    .child(console::toolbar(v, cx)),
            )
        },
    )
    .child(visibility(v, NAMES.len(), cx))
    .child(
        button("game-panel", "Önizleme", v.game_open).on_click(cx.listener(|s, _, _, cx| {
            s.unity_panels.menu = false;
            if !s.reveal_tool(tools_dock::GAME, cx) {
                s.game_open = !s.game_open;
            }
            cx.notify();
        })),
    )
    .child(
        button("console-panel", "Shelbay Console", v.console_open).on_click(cx.listener(
            |s, _, _, cx| {
                s.unity_panels.menu = false;
                s.toggle_console(cx);
            },
        )),
    )
}

#[test]
fn drop_recovers_child_focus_only_in_our_window() {
    use std::ptr::{null, null_mut};
    unsafe {
        let host = CreateWindowExW(
            0,
            w!("Static"),
            null(),
            WS_POPUP,
            0,
            0,
            100,
            100,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        assert!(!host.is_null());
        let child = CreateWindowExW(
            0,
            w!("Static"),
            w!("Shelbay.UnitySurface"),
            WS_CHILD,
            0,
            0,
            80,
            80,
            host,
            null_mut(),
            null_mut(),
            null(),
        );
        assert!(!child.is_null());
        assert_eq!(process_id(surface(host)), std::process::id());
        let mut panels = Panels::default();
        for scale in [1., 1.5] {
            panels.sync_game_tab([host as i64, 5, 10, 300, 200], scale);
            let tab = panels.game_tab as HWND;
            assert!(!tab.is_null());
            let hit = |y| ChildWindowFromPoint(host, windows_sys::Win32::Foundation::POINT { x: 35, y });
            assert_eq!(hit(17), tab);
            assert_eq!(hit(10 + (15. * scale).round() as i32), child);
            assert_eq!(SendMessageW(tab, WM_NCHITTEST, 0, 0), HTCLIENT as isize);
        }
        panels.sync_game_tab([0; 5], 1.);
        assert_eq!(GetTopWindow(host), child);
        SetFocus(child);
        assert!(!check_drop_focus(host, child));
        assert_eq!(GetFocus(), child);
        assert!(check_drop_focus(host, host));
        assert_eq!(GetFocus(), host);
        DestroyWindow(host);
    }
}

#[test]
fn launch_uses_only_an_editor_version() {
    assert_eq!(
        editor_version("m_EditorVersion: 2022.3.62f2\r\n"),
        Some("2022.3.62f2")
    );
    for bad in ["..", "6/../../x", "C:/Unity", "1 & test", ""] {
        assert_eq!(editor_version(&format!("m_EditorVersion: {bad}")), None);
    }
}

#[test]
fn panel_slots_restore_only_unity_windows() {
    let mut panels = Panels::default();
    panels.restore(tools_dock::IDS.into_iter().chain([1, 2]));
    assert_eq!(panels.open.len(), NAMES.len());
    for (i, name) in NAMES.iter().enumerate() {
        assert_eq!(tools_dock::name(FIRST - i as u64), Some(*name));
    }
}
