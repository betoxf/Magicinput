//! Dragging files over the edge: the place to drop them, and the animation of them leaving one
//! screen and arriving on the other. The service tells this process when files come near the edge
//! (`files_near_edge`) and when some arrive (`Panel`), over the panel's local port.

use std::path::PathBuf;

use super::*;
use crate::net::files::{self, Batch};
use crate::proto::Purpose;

const HTML: &str = include_str!("flight.html");
/// How deep into the screen the light can reach, in points. It runs along the whole edge and lets
/// every click through.
const DEPTH: f64 = 460.0;
/// The part that takes the files. Small, since it's in the way of whatever is at the edge.
const ZONE: (f64, f64) = (72.0, 260.0);
/// Without a word from the service for this long, nobody is dragging anything there anymore.
const FORGOTTEN: Duration = Duration::from_secs(5);
/// The page stays ready while there's a computer to send files to, and a while longer.
const KEEP: Duration = Duration::from_secs(600);

/// The service's line to the panel process.
pub struct Panel(Option<TcpStream>);

impl Panel {
    pub fn connect() -> Panel {
        if cfg!(test) {
            return Panel(None);
        }
        let stream = TcpStream::connect_timeout(&([127, 0, 0, 1], UI_PORT).into(), Duration::from_millis(300));
        Panel(stream.ok().filter(|s| s.set_nodelay(true).is_ok()))
    }

    /// Whether the panel is there to hear it.
    pub fn say(&mut self, message: &Value) -> bool {
        self.0.as_mut().is_some_and(|s| s.write_all(format!("{message}\n").as_bytes()).is_ok())
    }
}

/// Any program can write to the local port. It may make the light come up, but what gets sent is
/// only ever what someone dropped on our own window, or what just arrived in the usual place.
pub fn from_service(message: &Value) -> bool {
    let paths = || Vec::<PathBuf>::deserialize(&message["paths"]).unwrap_or_default();
    let all_in = |dir: Option<PathBuf>| dir.is_some_and(|d| paths().iter().all(|p| p.parent() == Some(&d)));
    let downloads = || directories::UserDirs::new().and_then(|d| d.download_dir().map(PathBuf::from));
    match message["t"].as_str() {
        Some("near" | "gone" | "arriving" | "progress" | "lost" | "shot_soon") => true,
        // Both only ask: someone still has to click on the card that comes up.
        Some("offered" | "share") => true,
        #[cfg(target_os = "macos")]
        Some("choice") => true,
        #[cfg(target_os = "macos")]
        Some("airdrop") => files::passing_folders().is_some_and(|dir| paths().iter().all(|p| p.starts_with(&dir) && !p.components().any(|c| c == std::path::Component::ParentDir))),
        Some("landed") => all_in(downloads()),
        Some("shot") => match message["kind"].as_str() {
            Some("screenshot") => all_in(Some(crate::shot::own_folder())),
            #[cfg(target_os = "macos")]
            Some("airdropped") => all_in(downloads()) && paths().iter().all(|p| crate::airdrop::airdropped(p)),
            _ => false,
        },
        _ => false,
    }
}

/// Called by the service, on a thread of its own.
pub fn files_near_edge(side: Side, at: (f64, f64), display: Rect) {
    tell_panel(&json!({ "t": "near", "side": side, "at": at, "display": display }));
}

pub fn files_gone() {
    tell_panel(&json!({ "t": "gone" }));
}

/// Someone just asked for a screenshot of the other computer.
pub fn screenshot_soon() {
    tell_panel(&json!({ "t": "shot_soon" }));
}

/// AirDropped files stay on this Mac, while there's a PC they could go to.
#[cfg(target_os = "macos")]
pub fn airdrop_stays(paths: &[PathBuf]) {
    tell_panel(&json!({ "t": "shot", "kind": "airdropped", "paths": paths }));
}

/// The pointer moves often, so the connection stays open.
fn tell_panel(message: &Value) {
    static LINE: std::sync::Mutex<Panel> = std::sync::Mutex::new(Panel(None));
    let mut line = LINE.lock().unwrap();
    // The panel may have been closed since.
    if !line.say(message) {
        *line = Panel::connect();
        line.say(message);
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Doing {
    Nothing,
    Offering,
    Sending,
    Receiving,
}

pub struct Flight {
    window: Option<(Window, WebView)>,
    catcher: Option<(Window, Rect)>,
    /// Files let go over the catcher, which the Mac reports one by one.
    dropped: Vec<PathBuf>,
    ready: bool,
    /// What to tell the page once it has loaded.
    waiting: Vec<String>,
    doing: Doing,
    used: std::time::Instant,
    /// Received files to show once they have landed.
    landed: Vec<PathBuf>,
    /// Where the light was last, and which flight this is.
    shone: Option<(Rect, Side)>,
    flight: u64,
}

impl Flight {
    pub fn new() -> Flight {
        Flight {
            window: None,
            catcher: None,
            dropped: Vec::new(),
            ready: false,
            waiting: Vec::new(),
            doing: Doing::Nothing,
            used: std::time::Instant::now(),
            landed: Vec::new(),
            shone: None,
            flight: 0,
        }
    }

    pub fn active(&self) -> bool {
        self.doing != Doing::Nothing
    }

    fn tell(&mut self, script: String) {
        match &self.window {
            Some((_, wv)) if self.ready => {
                let _ = wv.evaluate_script(&script);
            }
            _ => self.waiting.push(script),
        }
    }

    /// Something the service said.
    pub fn hear(&mut self, v: &Value, target: &tao::event_loop::EventLoopWindowTarget<UserEvent>, proxy: &EventLoopProxy<UserEvent>, st: &Option<status::Status>) {
        self.used = std::time::Instant::now();
        let peer = st.as_ref().and_then(|s| s.peer.clone()).unwrap_or_else(|| "the other computer".into());
        match v["t"].as_str().unwrap_or("") {
            "near" if matches!(self.doing, Doing::Nothing | Doing::Offering) => {
                let parsed = (Side::deserialize(&v["side"]), <(f64, f64)>::deserialize(&v["at"]), Rect::deserialize(&v["display"]));
                let (Ok(side), Ok(at), Ok(display)) = parsed else { return };
                let k = platform::pointer_scale();
                let away = distance(side, display, at) / k;
                let light = along_edge(side, display, DEPTH * k);
                let middle = if matches!(side, Side::Left | Side::Right) { at.1 - light.y } else { at.0 - light.x } / k;
                let reachable = away <= ZONE.0;
                let near = (1.0 - (away - ZONE.0 * 0.4).max(0.0) / crate::core::DRAG_REACH).clamp(0.0, 1.0);
                let what = json!({ "side": side, "peer": peer, "middle": middle, "near": near, "reachable": reachable });
                if self.doing == Doing::Nothing {
                    self.shine(light, side, target, proxy);
                    self.doing = Doing::Offering;
                    self.tell(format!("offer({what})"));
                } else {
                    self.tell(format!("closer({what})"));
                }
                let zone = placed(side, display, at, ZONE, k);
                let covers = self.catcher.as_ref().is_some_and(|(_, old)| (old.y - zone.y).hypot(old.x - zone.x) < 90.0 * k);
                if !reachable {
                    self.catcher = None;
                } else if !covers {
                    self.catcher = catcher(target, proxy, zone).map(|w| (w, zone));
                }
            }
            // The button may just have been let go over the zone: give the drop a moment.
            "gone" if self.doing == Doing::Offering => {
                let p = proxy.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(350));
                    let _ = p.send_event(UserEvent::Files(json!({ "t": "withdraw" })));
                });
            }
            "withdraw" if self.doing == Doing::Offering => self.tell("withdraw()".into()),
            "over" if self.doing == Doing::Offering => self.tell(format!("over({})", v["v"])),
            "dropped" if self.doing == Doing::Offering => {
                let mut paths: Vec<PathBuf> = Vec::deserialize(&v["paths"]).unwrap_or_default();
                paths.append(&mut self.dropped);
                if !paths.is_empty() {
                    self.send(paths, proxy, st);
                }
            }
            "progress" if matches!(self.doing, Doing::Sending | Doing::Receiving) => self.tell(format!("progress({})", v["v"])),
            "picture" if v["flight"] == self.flight => self.tell(format!("picture({})", v["v"])),
            // The files dived into the light long ago. Only bad news is worth coming back for.
            "sent" if v["flight"] == self.flight && self.doing == Doing::Sending => self.tell(format!("sent({})", v["v"])),
            "sent" if v["v"] == false && self.doing == Doing::Nothing => {
                let Some((place, side)) = self.shone else { return };
                self.shine(place, side, target, proxy);
                self.doing = Doing::Sending;
                let middle = if matches!(side, Side::Left | Side::Right) { place.h } else { place.w } / platform::pointer_scale() * 0.46;
                self.tell(format!("failed({})", json!({ "side": side, "peer": peer, "middle": middle, "name": v["name"], "count": v["count"] })));
            }
            "arriving" if matches!(self.doing, Doing::Nothing | Doing::Offering) => {
                let side = Side::deserialize(&v["side"]).unwrap_or(Side::Right);
                let displays = platform::displays();
                let edge = |d: &&Rect| geom::near_edge(&displays, d.x + d.w / 2.0, d.y + d.h / 2.0, side, f64::INFINITY).is_some();
                let Some(display) = displays.iter().find(|d| d.contains(0.0, 0.0)).filter(edge).or_else(|| displays.iter().find(edge)) else { return };
                let k = platform::pointer_scale();
                let light = along_edge(side, *display, DEPTH * k);
                let middle = if matches!(side, Side::Left | Side::Right) { light.h } else { light.w } / k * 0.46;
                self.catcher = None;
                self.shine(light, side, target, proxy);
                self.doing = Doing::Receiving;
                let peer = v["from"].as_str().unwrap_or(&peer);
                self.tell(format!("arrive({})", json!({ "side": side, "peer": peer, "middle": middle, "name": v["name"], "count": v["count"], "airdrop": v["airdrop"] })));
            }
            "landed" => {
                let paths: Vec<PathBuf> = Vec::deserialize(&v["paths"]).unwrap_or_default();
                if self.doing != Doing::Receiving {
                    return show(paths, proxy);
                }
                self.tell(format!("landed({})", describe(&paths)));
                self.show_picture(&paths, proxy);
                self.landed = paths;
            }
            "lost" if self.doing == Doing::Receiving => self.tell("lost()".into()),
            _ => {}
        }
    }

    /// Something the page said. Whether it was meant for us.
    pub fn answer(&mut self, t: &str, proxy: &EventLoopProxy<UserEvent>) -> bool {
        match t {
            "flight_ready" => {
                self.ready = true;
                for script in std::mem::take(&mut self.waiting) {
                    self.tell(script);
                }
            }
            "flight_landed" => show(std::mem::take(&mut self.landed), proxy),
            "flight_over" => {
                self.doing = Doing::Nothing;
                self.hide();
            }
            _ => return false,
        }
        true
    }

    /// Every second. Loading the page and compiling the light take a moment, so that happens as
    /// soon as there's another computer, not when the first files come near the edge.
    pub fn tick(&mut self, connected: bool, target: &tao::event_loop::EventLoopWindowTarget<UserEvent>, proxy: &EventLoopProxy<UserEvent>) {
        if self.doing == Doing::Offering && self.used.elapsed() > FORGOTTEN {
            self.catcher = None;
            self.tell("withdraw()".into());
        }
        if connected {
            self.prepare(target, proxy);
            if self.doing == Doing::Nothing {
                self.used = std::time::Instant::now();
            }
        } else if self.window.is_some() && self.used.elapsed() > KEEP {
            *self = Flight::new();
        }
    }

    fn prepare(&mut self, target: &tao::event_loop::EventLoopWindowTarget<UserEvent>, proxy: &EventLoopProxy<UserEvent>) {
        if self.window.is_none() {
            self.ready = false;
            self.window = open(target, proxy, HTML);
        }
    }

    /// Make the small picture in the background. The file sets out as a plain one until it's there.
    fn show_picture(&self, paths: &[PathBuf], proxy: &EventLoopProxy<UserEvent>) {
        let [path] = paths else { return };
        let (path, flight, p) = (path.clone(), self.flight, proxy.clone());
        std::thread::spawn(move || {
            if let Some(url) = shot::thumb(&path, 200) {
                let _ = p.send_event(UserEvent::Files(json!({ "t": "picture", "flight": flight, "v": url })));
            }
        });
    }

    /// Files held or let go over the catcher (Mac).
    pub fn drag_event(&mut self, event: &WindowEvent, proxy: &EventLoopProxy<UserEvent>) {
        match event {
            WindowEvent::HoveredFile(_) => self.tell("over(true)".into()),
            WindowEvent::DroppedFile(path) => {
                if self.dropped.is_empty() {
                    let p = proxy.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(40));
                        let _ = p.send_event(UserEvent::Files(json!({ "t": "dropped" })));
                    });
                }
                self.dropped.push(path.clone());
            }
            _ => {}
        }
    }

    pub fn is_catcher(&self, id: tao::window::WindowId) -> bool {
        self.catcher.as_ref().is_some_and(|(w, _)| w.id() == id)
    }

    fn hide(&mut self) {
        self.catcher = None;
        if let Some((w, _)) = &self.window {
            w.set_visible(false);
        }
    }

    /// Lay the light's window along the edge.
    fn shine(&mut self, place: Rect, side: Side, target: &tao::event_loop::EventLoopWindowTarget<UserEvent>, proxy: &EventLoopProxy<UserEvent>) {
        self.prepare(target, proxy);
        self.shone = Some((place, side));
        self.flight += 1;
        let Some((w, _)) = &self.window else { return };
        set_bounds(w, place);
        let _ = w.set_ignore_cursor_events(true);
        w.set_visible(true);
    }

    fn send(&mut self, paths: Vec<PathBuf>, proxy: &EventLoopProxy<UserEvent>, st: &Option<status::Status>) {
        self.doing = Doing::Sending;
        self.catcher = None;
        let file = describe(&paths);
        self.tell(format!("launch({file})"));
        self.show_picture(&paths, proxy);
        let flight = self.flight;
        let address = st.as_ref().and_then(|s| s.peer_address.as_ref()?.parse().ok());
        let linked = st.as_ref().is_some_and(|s| s.about.is_some());
        let p = proxy.clone();
        std::thread::spawn(move || {
            let mut said = 0.0;
            let sent = address.ok_or("not connected".into()).and_then(|address| {
                files::send(address, &Config::load().code, Purpose::Drop, Batch::of_files(&paths, None)?, linked, &mut |done| {
                    if done - said > 0.01 || done >= 1.0 {
                        said = done;
                        let _ = p.send_event(UserEvent::Files(json!({ "t": "progress", "v": done })));
                    }
                })
            });
            if let Err(e) = &sent {
                eprintln!("send files: {e}");
            }
            let _ = p.send_event(UserEvent::Files(json!({ "t": "sent", "flight": flight, "v": sent.unwrap_or(false), "name": file["name"], "count": file["count"] })));
        });
    }
}

/// How far the pointer still is from the edge.
fn distance(side: Side, d: Rect, at: (f64, f64)) -> f64 {
    match side {
        Side::Left => at.0 - d.x,
        Side::Right => d.right() - at.0,
        Side::Top => at.1 - d.y,
        Side::Bottom => d.bottom() - at.1,
    }
    .max(0.0)
}

/// The strip of the display along this edge.
fn along_edge(side: Side, d: Rect, depth: f64) -> Rect {
    let (w, h) = (depth.min(d.w), depth.min(d.h));
    match side {
        Side::Left => Rect { w, ..d },
        Side::Right => Rect { x: d.right() - w, w, ..d },
        Side::Top => Rect { h, ..d },
        Side::Bottom => Rect { y: d.bottom() - h, h, ..d },
    }
}

/// An area of `size` (points: deep, long) against the edge, next to the pointer. `k`: units per
/// point.
fn placed(side: Side, d: Rect, at: (f64, f64), size: (f64, f64), k: f64) -> Rect {
    let strip = along_edge(side, d, size.0 * k);
    let long = size.1 * k;
    if matches!(side, Side::Left | Side::Right) {
        Rect { y: (at.1 - long / 2.0).clamp(d.y, (d.bottom() - long).max(d.y)), h: long.min(d.h), ..strip }
    } else {
        Rect { x: (at.0 - long / 2.0).clamp(d.x, (d.right() - long).max(d.x)), w: long.min(d.w), ..strip }
    }
}

pub fn set_bounds(w: &Window, r: Rect) {
    #[cfg(target_os = "macos")]
    {
        w.set_inner_size(LogicalSize::new(r.w, r.h));
        w.set_outer_position(LogicalPosition::new(r.x, r.y));
    }
    #[cfg(windows)]
    {
        w.set_outer_position(tao::dpi::PhysicalPosition::new(r.x, r.y));
        w.set_inner_size(tao::dpi::PhysicalSize::new(r.w, r.h));
    }
}

fn bare_window(target: &tao::event_loop::EventLoopWindowTarget<UserEvent>) -> Option<Window> {
    let builder = WindowBuilder::new()
        .with_title("MagicInput")
        .with_resizable(false)
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top(true)
        .with_visible_on_all_workspaces(true)
        .with_focused(false)
        .with_focusable(false)
        .with_visible(false);
    #[cfg(target_os = "macos")]
    let builder = {
        use tao::platform::macos::WindowBuilderExtMacOS;
        builder.with_has_shadow(false)
    };
    #[cfg(windows)]
    let builder = {
        use tao::platform::windows::WindowBuilderExtWindows;
        builder.with_skip_taskbar(true).with_undecorated_shadow(false).with_drag_and_drop(false)
    };
    builder.build(target).ok()
}

pub fn open(target: &tao::event_loop::EventLoopWindowTarget<UserEvent>, proxy: &EventLoopProxy<UserEvent>, html: &str) -> Option<(Window, WebView)> {
    let window = bare_window(target)?;
    let p = proxy.clone();
    let webview = WebViewBuilder::new()
        .with_html(html)
        .with_accept_first_mouse(true)
        .with_transparent(true)
        .with_focused(false)
        .with_ipc_handler(move |req| {
            let _ = p.send_event(UserEvent::Ipc(req.body().clone()));
        })
        .build(&window)
        .ok()?;
    Some((window, webview))
}

/// An all but invisible window that takes the files (see `drag_event`). macOS looks right
/// through one that's entirely clear.
#[cfg(target_os = "macos")]
fn catcher(target: &tao::event_loop::EventLoopWindowTarget<UserEvent>, _proxy: &EventLoopProxy<UserEvent>, place: Rect) -> Option<Window> {
    let w = bare_window(target)?;
    w.set_background_color(Some((255, 255, 255, 3)));
    set_bounds(&w, place);
    w.set_visible(true);
    Some(w)
}

/// Explorer may not use its usual way to drop files onto a program that runs as administrator,
/// as this one does when the service started it. The old way works: an all but invisible window
/// on top of the animation that asks for `WM_DROPFILES` and lets it through.
#[cfg(windows)]
fn catcher(target: &tao::event_loop::EventLoopWindowTarget<UserEvent>, proxy: &EventLoopProxy<UserEvent>, place: Rect) -> Option<Window> {
    use tao::platform::windows::WindowExtWindows;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, DragAcceptFiles, DragFinish, DragQueryFileW, HDROP, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const ID: usize = 2;
    /// The message that carries the files between the two programs.
    const WM_COPYGLOBALDATA: u32 = 0x0049;
    unsafe extern "system" fn watch(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _: usize, proxy: usize) -> LRESULT {
        let proxy = proxy as *mut EventLoopProxy<UserEvent>;
        unsafe {
            if msg == WM_DROPFILES {
                let files = wparam as HDROP;
                let paths: Vec<PathBuf> = (0..DragQueryFileW(files, u32::MAX, std::ptr::null_mut(), 0))
                    .map(|i| {
                        let mut name = vec![0u16; DragQueryFileW(files, i, std::ptr::null_mut(), 0) as usize + 1];
                        let n = DragQueryFileW(files, i, name.as_mut_ptr(), name.len() as u32);
                        std::os::windows::ffi::OsStringExt::from_wide(&name[..n as usize])
                    })
                    .map(|s: std::ffi::OsString| s.into())
                    .collect();
                DragFinish(files);
                let _ = (*proxy).send_event(UserEvent::Files(json!({ "t": "dropped", "paths": paths })));
                return 0;
            }
            if msg == WM_NCDESTROY {
                RemoveWindowSubclass(hwnd, Some(watch), ID);
                drop(Box::from_raw(proxy));
            }
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }
    }
    let w = bare_window(target)?;
    set_bounds(&w, place);
    let hwnd = w.hwnd() as HWND;
    unsafe {
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, GetWindowLongPtrW(hwnd, GWL_EXSTYLE) | WS_EX_LAYERED as isize);
        SetLayeredWindowAttributes(hwnd, 0, 1, LWA_ALPHA);
        for msg in [WM_DROPFILES, WM_COPYDATA, WM_COPYGLOBALDATA] {
            ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, std::ptr::null_mut());
        }
        SetWindowSubclass(hwnd, Some(watch), ID, Box::into_raw(Box::new(proxy.clone())) as usize);
        DragAcceptFiles(hwnd, 1);
    }
    w.set_visible(true);
    Some(w)
}

/// Open the folder with the file selected. Several land in the same folder.
fn reveal(paths: &[PathBuf]) {
    if let Some(path) = paths.first() {
        platform::reveal(path);
    }
}

/// Files from the other computer have landed. On a Mac they can go on to an iPhone from the corner.
fn show(paths: Vec<PathBuf>, proxy: &EventLoopProxy<UserEvent>) {
    reveal(&paths);
    if cfg!(target_os = "macos") {
        let _ = proxy.send_event(UserEvent::Files(json!({ "t": "shot", "kind": "dropped", "paths": paths })));
    }
}

/// How the files look on their way: a name, and how many.
fn describe(paths: &[PathBuf]) -> Value {
    let name = paths.first().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
    json!({ "name": name, "count": paths.len() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_program_cannot_send_files_through_the_local_port() {
        for ours in ["near", "gone", "arriving", "lost"] {
            assert!(from_service(&json!({ "t": ours })));
        }
        let downloads = directories::UserDirs::new().unwrap().download_dir().unwrap().to_path_buf();
        assert!(from_service(&json!({ "t": "landed", "paths": [downloads.join("a.png")] })));
        assert!(from_service(&json!({ "t": "shot", "kind": "screenshot", "paths": [crate::shot::own_folder().join("a.png")] })));
        for elsewhere in [PathBuf::from("/etc/hosts"), downloads.join("../.ssh/id_rsa")] {
            assert!(!from_service(&json!({ "t": "landed", "paths": [elsewhere] })));
            for kind in ["screenshot", "airdropped", "dropped"] {
                assert!(!from_service(&json!({ "t": "shot", "kind": kind, "paths": [elsewhere] })));
            }
        }
        assert!(!from_service(&json!({ "t": "shot", "kind": "airdropped", "paths": [downloads.join("not marked")] })));
        assert!(!from_service(&json!({ "t": "shot", "kind": "dropped", "paths": [downloads.join("a.png")] })), "only said in here");
        for not in ["dropped", "sent", "over", "withdraw", ""] {
            assert!(!from_service(&json!({ "t": not, "paths": ["/etc/hosts"] })));
        }
    }

    #[test]
    fn the_light_runs_along_the_edge_and_the_zone_follows_the_pointer() {
        let d = Rect { x: 1000.0, y: -200.0, w: 800.0, h: 600.0 };
        let light = along_edge(Side::Right, d, DEPTH);
        assert_eq!((light.x, light.right(), light.y, light.h), (1340.0, 1800.0, -200.0, 600.0));
        assert_eq!(distance(Side::Right, d, (1790.0, 100.0)), 10.0);
        assert_eq!(distance(Side::Top, d, (1790.0, -260.0)), 0.0);
        let right = placed(Side::Right, d, (1790.0, 100.0), ZONE, 1.0);
        assert_eq!((right.right(), right.y, right.w, right.h), (1800.0, -30.0, 72.0, 260.0));
        let corner = placed(Side::Left, d, (1001.0, 399.0), ZONE, 1.0);
        assert_eq!((corner.x, corner.bottom()), (1000.0, 400.0));
        let scaled = placed(Side::Bottom, d, (1400.0, 399.0), ZONE, 1.5);
        assert_eq!((scaled.w, scaled.h, scaled.x, scaled.bottom()), (390.0, 108.0, 1205.0, 400.0));
    }
}
