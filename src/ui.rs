//! The settings window and the optional menu bar / tray icon.
//!
//! It runs as its own small process so the background service stays lean: it only exists while
//! the window is open, or while the icon is turned on. Settings are saved to the config file,
//! which the service picks up live; the service reports back through the status file.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::time::Duration;

mod flight;
mod share;
mod shot;
mod talk;
#[cfg(target_os = "macos")]
pub use flight::airdrop_stays;
pub use talk::Talk;
pub use flight::{Panel, files_gone, files_near_edge, screenshot_soon};

use serde::Deserialize;
use serde_json::{Value, json};
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Window, WindowBuilder};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use wry::{WebView, WebViewBuilder};

use crate::config::{self, Config, Layout};
use crate::geom::{self, Placement, Rect};
use crate::proto::{Setting, Side};
use crate::update::State as Release;
use crate::{platform, service, status, update};

/// Local port a running window listens on, so opening the app again just brings it forward.
const UI_PORT: u16 = 24843;
const HTML: &str = include_str!("ui.html");
/// The small "update available" window next to the icon.
const NOTICE_HTML: &str = include_str!("notice.html");
/// Width of the panel, in points.
const PANEL_W: f64 = 360.0;
const NOTICE_W: f64 = 300.0;
/// How often to see whether the daily update check is due.
const CHECK_EVERY: Duration = Duration::from_secs(3600);
#[cfg(target_os = "macos")]
const TRAY_PNG: &[u8] = include_bytes!("../assets/menubar.png");
#[cfg(not(target_os = "macos"))]
const TRAY_PNG: &[u8] = include_bytes!("../assets/tray.png");

enum UserEvent {
    Show,
    /// Left click on the menu bar / tray icon, with where the icon is.
    TrayClick(tray_icon::Rect),
    Ipc(String),
    Menu(MenuId),
    Tick,
    /// Start-at-login finished changing (it can take a moment, or an admin prompt on Windows).
    LoginChanged,
    /// The newest release, if GitHub answered.
    UpdateChecked(Option<String>),
    /// Whether a note to the studio went out.
    NoteSent(bool),
    /// Files dragged over the edge, in either direction (see `flight`).
    Files(Value),
    /// Another window came to the front (Windows; see `watch_activation`).
    #[cfg_attr(not(windows), allow(dead_code))]
    Deactivated,
}

struct Tray {
    icon: TrayIcon,
    status: MenuItem,
    off: MenuItem,
}

/// Start the settings window in its own process (at login only the icon, if it's turned on).
/// On Windows that's `magicinput-app.exe` next to this program; on a Mac it's this same program.
pub fn launch(background: bool) {
    let Ok(exe) = std::env::current_exe() else { return };
    let exe = if cfg!(windows) { exe.with_file_name("magicinput-app.exe") } else { exe };
    let mut cmd = Command::new(exe);
    cmd.arg("settings");
    if background {
        cmd.arg("--background");
    }
    let _ = cmd.spawn();
}

/// Ask an open panel (and its icon) to make room for a new version. Whether there was one.
#[cfg(target_os = "macos")]
pub fn close_running() -> bool {
    let Ok(mut s) = TcpStream::connect_timeout(&([127, 0, 0, 1], UI_PORT).into(), Duration::from_millis(300)) else { return false };
    let _ = s.write_all(b"exit\n");
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(100));
        if TcpListener::bind(("127.0.0.1", UI_PORT)).is_ok() {
            break;
        }
    }
    true
}

/// A LaunchAgent pointing to the installer breaks as soon as the disk is ejected.
#[cfg(target_os = "macos")]
fn temporary_copy(path: &std::path::Path) -> bool {
    let volume = path.strip_prefix("/Volumes").ok().and_then(|p| p.iter().next()).and_then(|s| s.to_str());
    let installer = volume.is_some_and(|name| {
        name == "MagicInput" || name.strip_prefix("MagicInput ").is_some_and(|n| n.parse::<u32>().is_ok())
    });
    (installer && path.ends_with("MagicInput.app/Contents/MacOS/magicinput"))
        || path.iter().any(|part| part == "AppTranslocation")
}

#[cfg(target_os = "macos")]
fn explain_install() {
    use objc2_app_kit::{NSAlert, NSApplication};
    use objc2_foundation::NSString;
    let Some(main) = objc2::MainThreadMarker::new() else { return };
    let _app = NSApplication::sharedApplication(main);
    let alert = NSAlert::new(main);
    alert.setMessageText(&NSString::from_str("Move MagicInput to Applications"));
    alert.setInformativeText(&NSString::from_str(
        "Drag MagicInput to the Applications folder, then open it from there so sharing can start when you sign in."
    ));
    alert.runModal();
}

pub fn run(background: bool) {
    // A delayed launch from the service must not bring the icon back after Quit.
    if background && service::QUIT.pending() {
        return;
    }
    #[cfg(target_os = "macos")]
    if std::env::current_exe().is_ok_and(|path| temporary_copy(&path)) {
        if !background {
            explain_install();
        }
        return;
    }
    // Opened from a new download while another copy is installed: update the installed copy
    // first (Windows asks for administrator rights), then open its window. This comes before
    // the check below so an old window that's still open doesn't take over.
    #[cfg(windows)]
    if !background
        && let Some(app) = service::outdated_install()
        && service::set_elevated(true).is_ok()
        && service::outdated_install().is_none()
    {
        // Started in its own folder, so the download can be deleted.
        let _ = Command::new(&app).arg("settings").current_dir(app.parent().unwrap()).spawn();
        return;
    }
    // Already open? Bring that one forward instead. Taking the port first settles a tie, such
    // as the service starting the icon just as an update opens the window.
    let listener = TcpListener::bind(("127.0.0.1", UI_PORT)).ok();
    if listener.is_none()
        && let Ok(mut s) = TcpStream::connect_timeout(&([127, 0, 0, 1], UI_PORT).into(), Duration::from_millis(300))
    {
        if !background {
            let _ = s.write_all(b"show\n");
        }
        return;
    }

    let cfg = Config::load();
    if cfg.code.is_empty() {
        let mut c = cfg.clone();
        c.code = config::new_code();
        c.save();
    }

    #[allow(unused_mut)]
    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
        // At login or after an update only the icon appears: leave the app in use in front.
        event_loop.set_activate_ignoring_other_apps(!background);
    }
    let proxy = event_loop.create_proxy();

    if let Some(l) = listener {
        let p = proxy.clone();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let p = p.clone();
                // Files on their way keep their connection for as long as it takes.
                std::thread::spawn(move || {
                    let Ok(back) = s.try_clone() else { return };
                    let mut talk = None;
                    for line in BufReader::new(s.take(16 << 20)).lines().map_while(Result::ok) {
                        let event = match line.trim() {
                            "show" => UserEvent::Show,
                            "exit" => std::process::exit(0),
                            line => match serde_json::from_str::<Value>(line) {
                                Ok(mut v) if flight::from_service(&v) => {
                                    // These want answers.
                                    if talk.is_none() && matches!(v["t"].as_str(), Some("offered" | "airdrop")) {
                                        talk = talk::begin(&back);
                                    }
                                    v["talk"] = json!(talk);
                                    UserEvent::Files(v)
                                }
                                _ => break,
                            },
                        };
                        let _ = p.send_event(event);
                    }
                    if let Some(n) = talk {
                        talk::end(n);
                        let _ = p.send_event(UserEvent::Files(json!({ "t": "hung_up", "talk": n })));
                    }
                });
            }
        });
    }
    {
        let p = proxy.clone();
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            if let TrayIconEvent::Click { rect, button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                let _ = p.send_event(UserEvent::TrayClick(rect));
            }
        }));
    }
    {
        let p = proxy.clone();
        MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
            let _ = p.send_event(UserEvent::Menu(e.id));
        }));
    }
    {
        let p = proxy.clone();
        std::thread::spawn(move || {
            while p.send_event(UserEvent::Tick).is_ok() {
                std::thread::sleep(Duration::from_secs(1));
            }
        });
    }

    let mut win: Option<(Window, WebView)> = None;
    let mut tray: Option<Tray> = None;
    let mut login = service::installed();
    let mut quit_failed = false;
    if !background {
        let after_quit = service::QUIT.pending();
        if !login && !after_quit {
            // First time on this computer: start the background service right away.
            set_login(true, &proxy);
        } else if login && after_quit {
            std::thread::spawn(|| {
                if let Err(e) = service::resume() {
                    log::warn!("restart after quit: {e}");
                }
            });
        }
    }
    let mut names = MonitorNames::default();
    // Where to attach the panel (the icon), whether it's on screen yet, and when it last closed.
    let mut anchor: Option<tray_icon::Rect> = None;
    let mut shown = false;
    let mut height = 560.0;
    // The current panel has finished loading once (so it can be re-shown as is).
    let mut loaded = false;
    let mut closed_at = std::time::Instant::now() - Duration::from_secs(5);
    let mut shown_at = closed_at;
    #[cfg(windows)]
    let store = crate::packaged();
    #[cfg(not(windows))]
    let store = false;
    // How looking for a release went, the newest one found, and what that means for both computers.
    let mut check = if store { Release::Store } else { Release::Idle };
    let mut latest: Option<String> = None;
    let mut release = check.clone();
    let mut checked_at = None;
    // What was just asked for, until the service gets to it.
    let mut asked: Option<(Release, std::time::Instant)> = None;
    let after_update = update::after_update().filter(|_| !store);
    if after_update == Some(true) {
        check = Release::Updated;
        update::finished();
    }
    // Update on restart, also for a download that was waiting for one. Not in the start that
    // follows an update, so one can never loop.
    let waiting = update::progress().is_some_and(|p| p.step == update::Step::Ready);
    let mut at_start = background && after_update.is_none() && (waiting || (cfg.check_updates && cfg.auto_update));
    // The notice next to the icon, what it says, and what the user doesn't need to hear again.
    let mut notice: Option<(Window, WebView)> = None;
    let mut said = None;
    let mut seen = Release::Available(cfg.update_later);
    let started = std::time::Instant::now();
    // Give the network a moment after signing in.
    let mut look_at = started + Duration::from_secs(if at_start { 10 } else { 60 });
    let mut st = status::read();
    let mut flight = flight::Flight::new();
    let mut corner = shot::Corner::new();
    let mut share = share::Share::new();
    // Open the panel at the report form.
    let mut reporting = false;

    event_loop.run(move |event, target, flow| {
        *flow = ControlFlow::Wait;
        let mut show = false;
        let mut manual_check = false;
        let mut daily_check = false;
        // Opened by hand (Spotlight, Finder, the Start menu), not just from the icon.
        let mut opened = false;
        match event {
            Event::NewEvents(StartCause::Init) => {
                if Config::load().show_tray {
                    tray = make_tray();
                }
                show = !background;
                opened = !background;
            }
            #[cfg(target_os = "macos")]
            Event::Reopen { .. } => {
                show = true;
                opened = true;
            }
            Event::UserEvent(UserEvent::Show) => {
                anchor = None;
                show = true;
                opened = true;
            }
            // The icon toggles the panel. A click that just closed it (by taking focus away)
            // shouldn't immediately reopen it.
            Event::UserEvent(UserEvent::TrayClick(rect)) => {
                if shown {
                    close_panel(&mut win, &mut shown, tray.is_some());
                    closed_at = std::time::Instant::now();
                } else if closed_at.elapsed() > Duration::from_millis(300) {
                    anchor = Some(rect);
                    show = true;
                }
            }
            Event::UserEvent(UserEvent::Menu(id)) => match id.as_ref() {
                "settings" => show = true,
                "hide" => {
                    save(|c| c.show_tray = false);
                    tray = None;
                }
                "report" => {
                    show = true;
                    reporting = true;
                }
                "quit" => {
                    if let Err(e) = service::QUIT.send() && status::read().is_some() {
                        // Keep a way to retry if the service couldn't be reached.
                        log::warn!("quit: {e}");
                        quit_failed = true;
                    } else {
                        win = None;
                        tray = None;
                        asked = None;
                    }
                }
                "off" => set_login(false, &proxy),
                _ => {}
            },
            Event::UserEvent(UserEvent::LoginChanged) => login = service::installed(),
            Event::UserEvent(UserEvent::Files(v)) => {
                if !share.hear(&v, target, &proxy, &st) && !corner.hear(&v, target, &proxy, &st) {
                    flight.hear(&v, target, &proxy, &st);
                }
            }
            Event::UserEvent(UserEvent::NoteSent(ok)) => {
                if let Some((_, wv)) = &win {
                    let _ = wv.evaluate_script(&format!("noteSent({ok})"));
                }
            }
            Event::UserEvent(UserEvent::UpdateChecked(found)) => {
                if let Some(v) = found {
                    check = Release::Current;
                    if std::mem::take(&mut at_start)
                        && update::newer(&v, update::VERSION)
                        && started.elapsed() < update::START
                        && !shown
                        && !in_use(&status::read())
                    {
                        update::spawn(true);
                    }
                    latest = Some(v);
                } else {
                    check = Release::Failed;
                    checked_at = None; // try again within the hour
                    if at_start && started.elapsed() < update::START {
                        look_at = std::time::Instant::now() + Duration::from_secs(60);
                    }
                }
                let _ = proxy.send_event(UserEvent::Tick);
            }
            Event::UserEvent(UserEvent::Tick) => {
                if std::time::Instant::now() >= look_at {
                    look_at = std::time::Instant::now() + CHECK_EVERY;
                    daily_check = true;
                }
                if check == Release::Updated && started.elapsed() > Duration::from_secs(10) {
                    check = Release::Idle;
                }
                st = status::read();
                #[cfg(target_os = "macos")]
                crate::circle::show(pc_for_airdrop(&st));
                flight.tick(st.as_ref().is_some_and(|s| s.peer.is_some()), target, &proxy);
                quit_failed &= st.is_some();
                if let Some(t) = &tray {
                    t.off.set_enabled(login);
                    t.status.set_text(if quit_failed {
                        "Couldn't stop sharing · Try again".into()
                    } else {
                        status_line(&st)
                    });
                }
                release = what_now(&check, latest.as_deref(), &st, &mut asked);
                // A hidden panel catches up when it's shown again.
                if (shown || !loaded) && let Some((_, wv)) = &win {
                    refresh_screens(target, wv, loaded, &mut names);
                    let _ = wv.evaluate_script(&format!("render({})", state(&st, login, &names, &release)));
                }
            }
            Event::UserEvent(UserEvent::Ipc(msg)) => {
                let Ok(m) = serde_json::from_str::<Value>(&msg) else { return };
                let v = &m["v"];
                let t = m["t"].as_str().unwrap_or("");
                if flight.answer(t, &proxy) || corner.answer(t, v, &proxy, &st) || share.answer(t, v, &proxy, &st) {
                    return;
                }
                match m["t"].as_str().unwrap_or("") {
                    "side" => save(|c| c.peer_side = v.as_str().and_then(crate::proto::Side::parse)),
                    "pause" => save(|c| c.set_shared(Setting::Paused, v.as_bool().unwrap_or(true))),
                    "swap" => save(|c| c.set_shared(Setting::SwapCtrlCmd, v.as_bool().unwrap_or(true))),
                    "pin_inputs" => {
                        if let Ok(request) = serde_json::from_value::<config::InputRequest>(v.clone())
                            && status::read().and_then(|s| s.input_ticket).as_ref() == Some(&request.ticket)
                        {
                            save(|c| c.input_request = Some(request));
                        }
                    }
                    "clipboard" => save(|c| c.set_shared(Setting::Clipboard, v.as_bool().unwrap_or(true))),
                    "show_agent_screens" => save(|c| c.show_agent_screens = v.as_bool().unwrap_or(false)),
                    "hide_studio_apps" => save(|c| c.hide_studio_apps = v.as_bool().unwrap_or(true)),
                    "studio_apps" if shown => {
                        let c = Config::load();
                        if let Some(url) = promotion_url(store, c.hide_studio_apps, crate::license::verify(&c.license).is_some(), v) {
                            open_url(url);
                        }
                    }
                    "share_usage" if crate::usage::available() => save(|c| c.share_usage = v.as_bool().unwrap_or(false)),
                    "mouse_speed" => save(|c| c.mouse_speed = v.as_f64().unwrap_or(1.0).clamp(0.25, 3.0)),
                    "scroll_speed" => save(|c| c.scroll_speed = v.as_f64().unwrap_or(1.0).clamp(0.25, 3.0)),
                    "new_code" => save(|c| c.code = config::new_code()),
                    "pair" => {
                        let code = config::normalize_code(v.as_str().unwrap_or(""));
                        if code.len() == 8 {
                            save(|c| c.code = format!("{}-{}", &code[..4], &code[4..]));
                        }
                    }
                    "tray" => {
                        let on = v.as_bool().unwrap_or(false);
                        save(|c| c.show_tray = on);
                        tray = if on { make_tray() } else { None };
                    }
                    "login" => set_login(v.as_bool().unwrap_or(true), &proxy),
                    // The page is drawn: size the panel to it, attach it and show it (no flash).
                    "ready" => {
                        loaded = true;
                        height = v.as_f64().unwrap_or(560.0);
                        if let Some((w, wv)) = &win {
                            place(w, anchor, PANEL_W, height);
                            w.set_visible(true);
                            w.set_focus();
                            shown = true;
                            shown_at = std::time::Instant::now();
                            #[cfg(target_os = "macos")]
                            let _ = wv.evaluate_script(&format!("setWallpapers({})", wallpapers()));
                            #[cfg(not(target_os = "macos"))]
                            let _ = wv;
                        }
                    }
                    "resize" => {
                        height = v.as_f64().unwrap_or(height);
                        if shown && let Some((w, _)) = &win {
                            place(w, anchor, PANEL_W, height);
                        }
                        return;
                    }
                    "license" => {
                        let key = v.as_str().unwrap_or("").trim().to_string();
                        let ok = crate::license::verify(&key).is_some();
                        if ok {
                            save(|c| {
                                c.license = key;
                                c.license_checked = crate::license::now();
                            });
                        }
                        if let Some((_, wv)) = &win {
                            let _ = wv.evaluate_script(&format!("licenseResult({ok})"));
                        }
                    }
                    "buy" => open_url(crate::license::BUY_URL),
                    "report_github" => open_url(&update::report_url()),
                    "note" => {
                        let (note, email) = (v["note"].as_str().unwrap_or("").to_string(), v["email"].as_str().unwrap_or("").to_string());
                        let other = partner(&st).map(|(version, _)| version.to_string());
                        let p = proxy.clone();
                        std::thread::spawn(move || {
                            let _ = p.send_event(UserEvent::NoteSent(crate::report::send(&note, &email, other.as_deref())));
                        });
                        return;
                    }
                    "check_update" => manual_check = true,
                    "check_updates" if !store => save(|c| c.set_shared(Setting::CheckUpdates, v.as_bool().unwrap_or(false))),
                    "release_page" => open_url(update::RELEASES_URL),
                    "auto_update" if !store => save(|c| c.set_shared(Setting::AutoUpdate, v.as_bool().unwrap_or(false))),
                    "update" => if let Release::Available(v) | Release::UpdateFailed(v) = &release {
                        asked = Some((Release::Downloading(v.clone()), std::time::Instant::now()));
                        update_both(&st, false);
                    }
                    "restart" => if let Release::Ready(v) = &release {
                        asked = Some((Release::Restarting(v.clone()), std::time::Instant::now()));
                        update_both(&st, true);
                    }
                    "notice_ready" => {
                        if let Some((w, _)) = &notice {
                            // By the icon on a Mac; where Windows shows its own notifications on a PC.
                            let icon = tray.as_ref().and_then(|t| t.icon.rect()).filter(|_| cfg!(target_os = "macos"));
                            place(w, icon, NOTICE_W, v.as_f64().unwrap_or(90.0));
                            if !w.is_visible() {
                                w.set_visible(true);
                            }
                        }
                        return;
                    }
                    "notice_later" => {
                        seen = release.clone();
                        if let Release::Available(v) = &release {
                            save(|c| c.update_later = v.clone());
                        }
                    }
                    "close" => {
                        close_panel(&mut win, &mut shown, tray.is_some());
                        closed_at = std::time::Instant::now();
                    }
                    "auto" => save(|c| {
                        c.layout = None;
                        c.peer_side = None;
                        c.layout_time = config::now_ms();
                    }),
                    #[cfg(target_os = "macos")]
                    "move_display" => {
                        if let (Some(id), Some(x), Some(y)) = (v["id"].as_u64(), v["x"].as_f64(), v["y"].as_f64()) {
                            move_display(id as u32, x, y);
                        }
                    }
                    "arrange" => {
                        let st = status::read();
                        let side = v["side"].as_str().and_then(Side::parse);
                        let offset = v["offset"].as_f64();
                        let mine: Vec<Rect> = own_displays(&st, &names).into_iter().map(|d| d.0).collect();
                        let theirs = peer_bounds(&st);
                        if let (Some(side), Some(offset), false) = (side, offset, mine.is_empty()) {
                            let length = geom::along_extent(&theirs, side).1;
                            save(|c| {
                                c.layout = Some(Layout { side, offset, length, owner: c.id.clone(), owner_screens: mine });
                                c.layout_time = config::now_ms();
                            });
                        }
                    }
                    _ => {}
                }
                release = what_now(&check, latest.as_deref(), &st, &mut asked);
                if !manual_check && let Some((_, wv)) = &win {
                    let _ = wv.evaluate_script(&format!("render({})", state(&status::read(), login, &names, &release)));
                }
            }
            // Dropping the window frees the web view entirely.
            Event::WindowEvent { window_id, ref event, .. } if flight.is_catcher(window_id) => flight.drag_event(event, &proxy),
            Event::WindowEvent { window_id, .. } if win.as_ref().is_none_or(|(w, _)| w.id() != window_id) => {}
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => win = None,
            // Like a menu: clicking anywhere else closes the panel.
            Event::WindowEvent { event: WindowEvent::Focused(false), .. } if shown && !cfg!(windows) => {
                close_panel(&mut win, &mut shown, tray.is_some());
                closed_at = std::time::Instant::now();
            }
            Event::UserEvent(UserEvent::Deactivated) if shown => {
                // The taskbar can take the focus back while its own flyout closes.
                if shown_at.elapsed() < Duration::from_millis(350)
                    && let Some((w, _)) = &win
                {
                    w.set_focus();
                } else {
                    close_panel(&mut win, &mut shown, tray.is_some());
                    closed_at = std::time::Instant::now();
                }
            }
            _ => {}
        }
        // Opening MagicInput brings a hidden icon back, until it's hidden again from its menu.
        if opened && tray.is_none() {
            save(|c| c.show_tray = true);
            tray = make_tray();
        }
        // On request, or once a day if the user turned that on.
        if show || manual_check || daily_check {
            let now = crate::license::now();
            // A download waiting for its restart goes ahead even without automatic checks.
            if check.can_check(manual_check || (at_start && daily_check), Config::load().check_updates, checked_at, now) {
                checked_at = Some(now);
                check = Release::Checking;
                let _ = proxy.send_event(UserEvent::Tick);
                let p = proxy.clone();
                std::thread::spawn(move || {
                    let _ = p.send_event(UserEvent::UpdateChecked(update::latest()));
                });
            }
        }
        if show {
            match &win {
                // Kept from last time (icon mode): attach it again and replay the entrance.
                Some((w, wv)) if loaded && !w.is_visible() => {
                    place(w, anchor, PANEL_W, height);
                    refresh_screens(target, wv, loaded, &mut names);
                    let _ = wv.evaluate_script(&format!("reopen({})", state(&status::read(), login, &names, &release)));
                    w.set_visible(true);
                    w.set_focus();
                    shown = true;
                    shown_at = std::time::Instant::now();
                }
                // Still loading: it shows itself once drawn.
                Some(_) if !shown => {}
                Some((w, _)) => w.set_focus(),
                None => {
                    shown = false;
                    loaded = false;
                    win = open_window(target, &proxy);
                }
            }
        }
        if reporting && shown && loaded && let Some((_, wv)) = &win {
            reporting = false;
            let _ = wv.evaluate_script("reporting(true)");
        }
        // The panel says it all itself while it's open.
        if (shown || show) && seen != release {
            seen = release.clone();
        }
        let say = if shown || show { None } else { release.notice(&seen, said.as_ref()) };
        if say != said {
            match (&say, &notice) {
                (Some(s), Some((_, wv))) => {
                    let _ = wv.evaluate_script(&format!("render({})", notice_state(s, &st)));
                }
                (Some(s), None) => notice = open_notice(target, &proxy, s, &st),
                (None, _) => notice = None,
            }
            said = say;
        }
        // Nothing on screen and no icon: nothing left to do.
        if win.is_none() && tray.is_none() && notice.is_none() && !flight.active() && !corner.active() {
            *flow = ControlFlow::Exit;
        }
    });
}

/// A keyboard or pointer is on the other computer right now, in either direction.
fn in_use(st: &Option<status::Status>) -> bool {
    st.as_ref().is_some_and(|s| s.controlling || s.controlled || s.keyboard_to_peer || s.sending.any() || s.receiving.any())
}

fn open_window(target: &tao::event_loop::EventLoopWindowTarget<UserEvent>, proxy: &EventLoopProxy<UserEvent>) -> Option<(Window, WebView)> {
    let (window, webview) = glass_window(target, proxy, HTML, LogicalSize::new(PANEL_W, 560.0), true)?;
    #[cfg(windows)]
    watch_activation(&window, proxy.clone());
    let _ = proxy.send_event(UserEvent::Tick);
    Some((window, webview))
}

/// The page asks to be shown once it knows its height ("notice_ready").
fn open_notice(target: &tao::event_loop::EventLoopWindowTarget<UserEvent>, proxy: &EventLoopProxy<UserEvent>, release: &Release, st: &Option<status::Status>) -> Option<(Window, WebView)> {
    let html = NOTICE_HTML.replace("/*STATE*/", &notice_state(release, st));
    glass_window(target, proxy, &html, LogicalSize::new(NOTICE_W, 90.0), false)
}

/// The system's name and version. Asking takes a moment, so only once.
fn system() -> &'static str {
    static SYSTEM: std::sync::LazyLock<String> = std::sync::LazyLock::new(update::system);
    &SYSTEM
}

/// The other computer, if it can be updated from here: connected, and 0.12 or later.
fn partner(st: &Option<status::Status>) -> Option<(&str, &update::Progress)> {
    let about = st.as_ref()?.about.as_ref()?;
    Some((&about.version, about.update.as_ref()?))
}

/// What there is to say about updates right now.
fn what_now(check: &Release, latest: Option<&str>, st: &Option<status::Status>, asked: &mut Option<(Release, std::time::Instant)>) -> Release {
    let here = update::progress().unwrap_or_default();
    let now = Release::of_both(check, latest, (update::VERSION, &here), partner(st));
    // The service notices a request within a second. Don't flip back to the button until then.
    if let Some((wanted, since)) = asked {
        let done = std::mem::discriminant(wanted) == std::mem::discriminant(&now);
        if !done && since.elapsed() < Duration::from_secs(4) {
            return wanted.clone();
        }
        *asked = None;
    }
    now
}

/// Through the service, which asks the other computer, too. By itself if the service is off.
fn update_both(st: &Option<status::Status>, restart: bool) {
    if st.is_some() {
        save(|c| c.update_request = Some(config::UpdateRequest { restart, at: config::now_ms() }));
    } else {
        update::spawn(restart);
    }
}

fn notice_state(release: &Release, st: &Option<status::Status>) -> String {
    let c = Config::load();
    json!({
        "peer": partner(st).and(st.as_ref().and_then(|s| s.peer.as_ref())),
        "auto_update": c.check_updates && c.auto_update,
        "os": if cfg!(target_os = "macos") { "mac" } else { "windows" },
        "version": env!("CARGO_PKG_VERSION"),
        "update": release,
    })
    .to_string()
}

/// A borderless window on top of the others, hidden until its page is drawn. Without `focus` it
/// never takes the keyboard from the app in use, and its buttons work on the first click.
fn glass_window(
    target: &tao::event_loop::EventLoopWindowTarget<UserEvent>,
    proxy: &EventLoopProxy<UserEvent>,
    html: &str,
    size: LogicalSize<f64>,
    focus: bool,
) -> Option<(Window, WebView)> {
    let builder = WindowBuilder::new()
        .with_title("MagicInput")
        .with_inner_size(size)
        .with_focused(focus)
        .with_focusable(focus)
        .with_resizable(false)
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top(true)
        .with_visible(false);
    #[cfg(target_os = "macos")]
    let builder = {
        use tao::platform::macos::WindowBuilderExtMacOS;
        builder.with_has_shadow(true)
    };
    #[cfg(windows)]
    let builder = {
        use tao::platform::windows::WindowBuilderExtWindows;
        // tao's own shadow puts invisible margins around the page: pale strips at the sides and
        // a window that ends under the taskbar. Windows 11 adds one with the corners below.
        builder.with_skip_taskbar(true).with_undecorated_shadow(false)
    };
    let window = builder.build(target).ok()?;
    let p = proxy.clone();
    let webview = WebViewBuilder::new()
        .with_html(html)
        .with_transparent(true)
        .with_focused(focus)
        .with_accept_first_mouse(!focus)
        .with_ipc_handler(move |req| {
            let _ = p.send_event(UserEvent::Ipc(req.body().clone()));
        })
        .build(&window)
        .ok()?;
    // Real frosted glass behind the page, like system menus. (After the web view: building it
    // replaces the window's content.)
    #[cfg(target_os = "macos")]
    {
        use window_vibrancy::{NSVisualEffectMaterial, NSVisualEffectState, apply_vibrancy};
        let _ = apply_vibrancy(&window, NSVisualEffectMaterial::Popover, Some(NSVisualEffectState::Active), Some(16.0));
    }
    #[cfg(windows)]
    {
        let _ = window_vibrancy::apply_acrylic(&window, None);
        round_corners(&window);
    }
    Some((window, webview))
}

/// Rounded corners with a shadow, like other small Windows 11 windows. Windows 10 ignores it.
#[cfg(windows)]
fn round_corners(w: &Window) {
    use tao::platform::windows::WindowExtWindows;
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};
    let round = DWMWCP_ROUND;
    unsafe {
        DwmSetWindowAttribute(w.hwnd() as _, DWMWA_WINDOW_CORNER_PREFERENCE as u32, (&raw const round).cast(), size_of_val(&round) as u32);
    }
}

/// On Windows, focus moving into the web page looks like the window losing it, so the panel goes
/// by activation instead: that only ends when another window comes to the front.
#[cfg(windows)]
fn watch_activation(w: &Window, proxy: EventLoopProxy<UserEvent>) {
    use tao::platform::windows::WindowExtWindows;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{WA_INACTIVE, WM_ACTIVATE, WM_NCDESTROY};

    const ID: usize = 1;
    unsafe extern "system" fn watch(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _: usize, proxy: usize) -> LRESULT {
        let proxy = proxy as *mut EventLoopProxy<UserEvent>;
        unsafe {
            if msg == WM_ACTIVATE && wparam as u32 & 0xFFFF == WA_INACTIVE {
                let _ = (*proxy).send_event(UserEvent::Deactivated);
            } else if msg == WM_NCDESTROY {
                RemoveWindowSubclass(hwnd, Some(watch), ID);
                drop(Box::from_raw(proxy));
            }
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }
    }
    unsafe { SetWindowSubclass(w.hwnd() as HWND, Some(watch), ID, Box::into_raw(Box::new(proxy)) as usize) };
}

/// Pick up screens that were added, removed or renamed, along with their wallpapers.
#[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
fn refresh_screens(target: &tao::event_loop::EventLoopWindowTarget<UserEvent>, wv: &WebView, loaded: bool, names: &mut MonitorNames) {
    let next = monitor_names(target);
    #[cfg(target_os = "macos")]
    if loaded && next.regular != names.regular {
        let _ = wv.evaluate_script(&format!("setWallpapers({})", wallpapers()));
    }
    *names = next;
}

/// Hide the panel. With the icon on it's kept for next time (opens instantly); otherwise it's
/// dropped, which ends this process.
fn close_panel(win: &mut Option<(Window, WebView)>, shown: &mut bool, keep: bool) {
    *shown = false;
    match win {
        Some((w, _)) if keep => w.set_visible(false),
        _ => *win = None,
    }
}

/// Size the panel (or the notice) and attach it under the menu bar icon (above it when the
/// taskbar is at the bottom, as on Windows). Without an icon it sits at the top right, under the menu bar.
fn place(w: &Window, anchor: Option<tray_icon::Rect>, width: f64, height: f64) {
    w.set_inner_size(LogicalSize::new(width, height));
    let monitors: Vec<_> = w.available_monitors().collect();
    let in_monitor = |m: &tao::monitor::MonitorHandle, x: f64, y: f64| {
        let (p, s) = (m.position(), m.size());
        x >= p.x as f64 && x < p.x as f64 + s.width as f64 && y >= p.y as f64 && y < p.y as f64 + s.height as f64
    };
    let monitor = anchor
        .and_then(|r| monitors.iter().find(|m| in_monitor(m, r.position.x, r.position.y)).cloned())
        .or_else(|| w.primary_monitor())
        .or_else(|| monitors.first().cloned());
    let Some(m) = monitor else { return };
    let k = m.scale_factor();
    let (mx, my) = (m.position().x as f64 / k, m.position().y as f64 / k);
    let (mw, mh) = (m.size().width as f64 / k, m.size().height as f64 / k);
    let (x, y) = match anchor {
        Some(r) => {
            let (rx, ry) = (r.position.x / k, r.position.y / k);
            let (rw, rh) = (r.size.width as f64 / k, r.size.height as f64 / k);
            let below = ry < my + mh / 2.0;
            (rx + rw / 2.0 - width / 2.0, if below { ry + rh + 5.0 } else { ry - height - 10.0 })
        }
        None if cfg!(target_os = "macos") => (mx + mw - width - 10.0, my + 34.0),
        None => (mx + mw - width - 12.0, my + mh - height - 60.0),
    };
    let x = x.clamp(mx + 8.0, mx + mw - width - 8.0);
    let y = y.min(my + mh - height - 8.0).max(my + 8.0);
    w.set_outer_position(LogicalPosition::new(x, y));
}

fn make_tray() -> Option<Tray> {
    let status = MenuItem::new("MagicInput", false, None);
    let off = MenuItem::with_id("off", if cfg!(target_os = "macos") { "Turn Off and Don’t Start at Login" } else { "Turn Off and Don’t Start at Sign-in" }, true, None);
    let menu = Menu::new();
    menu.append_items(&[
        &status,
        &PredefinedMenuItem::separator(),
        &MenuItem::with_id("settings", "Open MagicInput", true, None),
        &MenuItem::with_id("report", "Report a Problem…", true, None),
        &MenuItem::with_id("hide", if cfg!(target_os = "macos") { "Hide from Menu Bar" } else { "Hide Icon" }, true, None),
        &PredefinedMenuItem::separator(),
        &off,
        &MenuItem::with_id("quit", if cfg!(target_os = "macos") { "Quit MagicInput" } else { "Exit MagicInput" }, true, None),
    ])
    .ok()?;
    // On a Mac the icon is drawn as a template, so it follows the menu bar's light/dark look.
    #[cfg(target_os = "macos")]
    let builder = TrayIconBuilder::new().with_icon_templated(load_icon()?);
    #[cfg(not(target_os = "macos"))]
    let builder = TrayIconBuilder::new().with_icon(load_icon()?);
    let icon = builder
        .with_tooltip("MagicInput")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_menu_on_right_click(true)
        .build()
        .ok()?;
    #[cfg(target_os = "macos")]
    apply_vector_icon(&icon);
    status.set_text(status_line(&status::read()));
    Some(Tray { icon, status, off })
}

fn load_icon() -> Option<Icon> {
    decode_icon(TRAY_PNG)
}

/// Give the Mac menu bar icon a live vector image, so macOS draws it at the screen's exact
/// resolution like its own icons: the app icon's two overlapping squares, the overlap cut out.
/// (Windows keeps the bundled icon.)
#[cfg(target_os = "macos")]
fn apply_vector_icon(tray: &TrayIcon) -> Option<()> {
    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2::runtime::Bool;
    use objc2_app_kit::{NSBezierPath, NSColor, NSImage, NSWindingRule};
    use objc2_foundation::{NSPoint, NSRect, NSSize};

    let mtm = MainThreadMarker::new()?;
    let button = tray.ns_status_item()?.button(mtm)?;
    // The proportions of installer/make-icons.py (a square of 360 and a second one 154 right and
    // 52 down, corners of 86), with 12-point squares.
    let s = 12.0;
    let (dx, dy, r) = (s * 154.0 / 360.0, s * 52.0 / 360.0, s * 86.0 / 360.0);
    let (w, h) = (18.0, 16.0);
    // Runs whenever macOS draws the icon, at whatever resolution it needs.
    let handler = RcBlock::new(move |_: NSRect| -> Bool {
        let half = |v: f64| (v * 2.0).round() / 2.0;
        let (x0, y0) = (half((w - s - dx) / 2.0), half((h - s - dy) / 2.0));
        let square = |x: f64, y: f64| {
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(NSRect::new(NSPoint::new(x, y), NSSize::new(s, s)), r, r)
        };
        // y grows upwards here, so the first (left) square is the higher one.
        let path = square(x0, y0 + dy);
        path.appendBezierPath(&square(x0 + dx, y0));
        path.setWindingRule(NSWindingRule::EvenOdd);
        NSColor::blackColor().setFill();
        path.fill();
        Bool::YES
    });
    let image = NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(w, h), false, &handler);
    image.setTemplate(true);
    button.setImage(Some(&image));
    Some(())
}

fn decode_icon(png: &[u8]) -> Option<Icon> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png)).read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    Icon::from_rgba(buf, info.width, info.height).ok()
}

fn status_line(st: &Option<status::Status>) -> String {
    let Some(s) = st else { return "Not running".into() };
    if s.waiting_for_permission {
        return "Permissions needed".into();
    }
    if s.paused {
        return "Paused".into();
    }
    match &s.peer {
        Some(p) if s.sending.any() && s.receiving.any() => format!("Exchanging inputs with {p}"),
        Some(p) if s.sending.any() => format!("{} pinned to {p}", input_names(s.sending)),
        Some(p) if s.receiving.any() => format!("{} from {p}", input_names(s.receiving)),
        Some(p) if s.controlling => format!("Controlling {p}"),
        Some(p) if s.controlled => format!("{p} is in control"),
        Some(p) if s.keyboard_to_peer => format!("Keyboard typing on {p}"),
        Some(p) => format!("Connected to {p}"),
        None if s.last_peer.is_some() => "Offline · Reconnecting…".into(),
        None => "Searching for a computer…".into(),
    }
}

fn input_names(inputs: crate::proto::Inputs) -> &'static str {
    match (inputs.pointer, inputs.keyboard) {
        (true, true) => "Pointer and keyboard",
        (true, false) => "Pointer",
        (false, true) => "Keyboard",
        (false, false) => "",
    }
}

fn open_url(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = Command::new("open").arg(url).spawn();
    #[cfg(windows)]
    let _ = Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn();
}

/// Load, change and save the config; the background service notices within a second.
/// The PC that gets a place of its own in AirDrop: connected, and able to ask whoever uses it.
#[cfg(target_os = "macos")]
fn pc_for_airdrop(st: &Option<status::Status>) -> Option<crate::circle::Pc> {
    let st = st.as_ref().filter(|s| s.peer_os.as_deref() == Some("Windows") && !s.paused)?;
    let able = st.about.as_ref().is_some_and(|a| !update::newer("0.13.0", &a.version));
    if !able || Config::load().airdrop == config::AirDrop::Never {
        return None;
    }
    Some(crate::circle::Pc { name: st.peer.clone()?, address: st.peer_address.as_ref()?.parse().ok()? })
}

/// Files for AirDrop, from Explorer's menu or the command line.
pub fn share(paths: &[std::path::PathBuf]) {
    let paths: Vec<_> = paths.iter().filter_map(|p| std::path::absolute(p).ok()).collect();
    #[cfg(target_os = "macos")]
    let paths = crate::net::files::for_airdrop(paths);
    let message = json!({ "t": "share", "paths": paths });
    if Panel::connect().say(&message) {
        return;
    }
    launch(true);
    for _ in 0..40 {
        std::thread::sleep(Duration::from_millis(250));
        if Panel::connect().say(&message) {
            return;
        }
    }
}

pub fn save(change: impl FnOnce(&mut Config)) {
    let mut c = Config::load();
    change(&mut c);
    c.save();
}

fn set_login(enable: bool, proxy: &EventLoopProxy<UserEvent>) {
    let p = proxy.clone();
    std::thread::spawn(move || {
        #[cfg(target_os = "macos")]
        let r = if enable { service::install(None).map(|_| ()) } else { service::uninstall().map(|_| ()) };
        #[cfg(windows)]
        let r = service::set_elevated(enable);
        if let Err(e) = r {
            log::warn!("start at login: {e}");
        }
        let _ = p.send_event(UserEvent::LoginChanged);
    });
}

/// Size of the other computer's screen when it isn't connected (a 16:10 screen, in points).
const PLACEHOLDER: Rect = Rect { x: 0.0, y: 0.0, w: 1600.0, h: 1000.0 };

/// Drawing and dragging must use the same dimensions, even during a disconnect.
fn peer_bounds(st: &Option<status::Status>) -> Rect {
    st.as_ref()
        .and_then(|s| geom::union(&s.peer_screens).or_else(|| s.last_peer.as_ref()?.bounds))
        .unwrap_or(PLACEHOLDER)
}

#[derive(Default)]
struct MonitorNames {
    #[cfg(target_os = "macos")]
    regular: std::collections::BTreeMap<u32, String>,
    #[cfg(not(target_os = "macos"))]
    regular: Vec<(Rect, String)>,
    agents: Vec<String>,
}

/// AppKit screens can briefly overlap when a virtual desktop appears. Use the same
/// Quartz ID for names, wallpapers and positioning, including on macOS before 26.
#[cfg(target_os = "macos")]
fn screen_id(screen: &objc2_app_kit::NSScreen) -> Option<u32> {
    use objc2_foundation::{NSNumber, ns_string};
    let id = screen.deviceDescription().objectForKey(ns_string!("NSScreenNumber"))?;
    Some(id.downcast_ref::<NSNumber>()?.unsignedIntValue())
}

#[cfg(target_os = "macos")]
fn monitor_names(_target: &tao::event_loop::EventLoopWindowTarget<UserEvent>) -> MonitorNames {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSScreen;
    let mut names = MonitorNames::default();
    let Some(mtm) = MainThreadMarker::new() else { return names };
    for screen in NSScreen::screens(mtm).iter() {
        let Some(id) = screen_id(&screen) else { continue };
        let name = screen.localizedName().to_string();
        if platform::is_agent_display(id) {
            names.agents.push(name);
        } else {
            names.regular.insert(id, friendly_name(name));
        }
    }
    names.agents.sort();
    names
}

/// Each user display's desktop picture as a small JPEG data URL, keyed by display ID.
/// Thumbnails are cached, so only the first look at a new wallpaper takes a moment.
#[cfg(target_os = "macos")]
fn wallpapers() -> String {
    use base64::Engine;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSScreen, NSWorkspace};
    use std::hash::{Hash, Hasher};

    let Some(mtm) = MainThreadMarker::new() else { return "{}".into() };
    let screens = NSScreen::screens(mtm);
    let workspace = NSWorkspace::sharedWorkspace();
    let cache = Config::path().with_file_name("wallpapers");
    let _ = std::fs::create_dir_all(&cache);
    let mut out = serde_json::Map::new();
    for screen in screens.iter() {
        let Some(id) = screen_id(&screen) else { continue };
        if platform::is_agent_display(id) {
            continue;
        }
        let Some(path) = workspace.desktopImageURLForScreen(&screen).and_then(|u| u.path()).map(|p| p.to_string()) else {
            continue;
        };
        let mut h = std::collections::hash_map::DefaultHasher::new();
        path.hash(&mut h);
        std::fs::metadata(&path).and_then(|m| m.modified()).ok().hash(&mut h);
        let thumb = cache.join(format!("{:016x}.jpg", h.finish()));
        if !thumb.exists() {
            let _ = Command::new("sips")
                .args(["-s", "format", "jpeg", "-s", "formatOptions", "72", "-Z", "480", &path, "--out"])
                .arg(&thumb)
                .output();
        }
        if let Ok(bytes) = std::fs::read(&thumb) {
            let url = format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes));
            out.insert(id.to_string(), Value::String(url));
        }
    }
    Value::Object(out).to_string()
}

/// Display names, positioned in the same logical units the service reports.
#[cfg(not(target_os = "macos"))]
fn monitor_names(target: &tao::event_loop::EventLoopWindowTarget<UserEvent>) -> MonitorNames {
    let regular = target
        .available_monitors()
        .map(|m| {
            // Macs work in points already; Windows positions are in pixels of the system scale.
            let k = if cfg!(target_os = "macos") { m.scale_factor() } else { platform::pointer_scale() };
            let (p, s) = (m.position(), m.size());
            let r = Rect { x: p.x as f64 / k, y: p.y as f64 / k, w: s.width as f64 / k, h: s.height as f64 / k };
            (r, friendly_name(m.name().unwrap_or_default()))
        })
        .collect();
    MonitorNames { regular, agents: Vec::new() }
}

fn friendly_name(name: String) -> String {
    let lower = name.to_lowercase();
    if lower.contains("sidecar") || lower.contains("ipad") {
        "iPad".into()
    } else if lower.contains("color lcd") || lower.contains("built-in") || lower.contains("built in") {
        "Built-in".into()
    } else if let Some(n) = name.strip_prefix(r"\\.\DISPLAY") {
        format!("Display {n}")
    } else {
        name
    }
}

/// The arrangement as seen from this computer, for drawing.
fn placement_here(c: &Config, mine: &[Rect], st: &Option<status::Status>) -> Option<Placement> {
    let peer = match st {
        Some(s) if !s.peer_screens.is_empty() => s.peer_screens.as_slice(),
        Some(status::Status { last_peer: Some(last), .. }) => last.bounds.as_slice(),
        _ => &[],
    };
    c.layout.as_ref()?.placement_here(&c.id, mine, peer)
}

/// This computer's displays: rectangle, an id that can be moved (`None` if it can't), main or not.
fn own_displays(st: &Option<status::Status>, names: &MonitorNames) -> Vec<(Rect, Option<u32>, bool)> {
    #[cfg(target_os = "macos")]
    {
        let _ = (st, names);
        platform::display_list().into_iter().map(|(id, r, main)| (r, Some(id), main)).collect()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let rs: Vec<Rect> = match st {
            Some(s) if !s.screens.is_empty() => s.screens.clone(),
            _ => names.regular.iter().map(|n| n.0).collect(),
        };
        rs.into_iter().map(|r| (r, None, r.x == 0.0 && r.y == 0.0)).collect()
    }
}

/// Move one of this computer's displays (Mac). The arrangement with the other computer is
/// re-saved against the new screen positions so both computers stay in step.
#[cfg(target_os = "macos")]
fn move_display(id: u32, x: f64, y: f64) {
    let before: Vec<Rect> = platform::display_list().into_iter().map(|d| d.1).collect();
    if let Err(e) = platform::move_display(id, x, y) {
        log::warn!("move display: {e}");
        return;
    }
    let after: Vec<Rect> = platform::display_list().into_iter().map(|d| d.1).collect();
    let c = Config::load();
    if let Some(p) = placement_here(&c, &before, &status::read()) {
        save(|c| {
            c.layout = Some(Layout { side: p.side, offset: p.offset, length: p.length, owner: c.id.clone(), owner_screens: after });
            c.layout_time = config::now_ms();
        });
    }
}

#[derive(serde::Deserialize, serde::Serialize)]
struct Promotion {
    id: String,
    title: String,
    caption: String,
    #[serde(skip_serializing)]
    url: String,
}

#[derive(serde::Deserialize)]
struct Promotions {
    spotlight: Vec<Promotion>,
}

fn promotions(store: bool, licensed: bool) -> &'static [Promotion] {
    if store || licensed {
        return &[];
    }
    static CARDS: std::sync::LazyLock<Vec<Promotion>> = std::sync::LazyLock::new(|| {
        toml::from_str::<Promotions>(include_str!("../assets/promotions.toml"))
            .map(|p| p.spotlight).unwrap_or_default()
    });
    &CARDS
}

// Resolve the clicked id against the same bundled list. The webview cannot supply a URL.
fn promotion_url(store: bool, hidden: bool, licensed: bool, id: &Value) -> Option<&'static str> {
    if hidden {
        return None;
    }
    let id = id.as_str()?;
    let card = promotions(store, licensed).iter().find(|c| c.id == id)?;
    let uri = card.url.parse::<wry::http::Uri>().ok()?;
    (uri.scheme_str() == Some("https") && uri.host().is_some_and(|host| !host.is_empty())).then_some(&card.url)
}

fn state(st: &Option<status::Status>, login: bool, names: &MonitorNames, release: &Release) -> String {
    let c = Config::load();
    let own = own_displays(st, names);
    let mine: Vec<Rect> = own.iter().map(|d| d.0).collect();
    let screens: Vec<Value> = own
        .iter()
        .map(|(r, id, main)| {
            #[cfg(target_os = "macos")]
            let name = id.and_then(|id| names.regular.get(&id)).cloned().unwrap_or_default();
            #[cfg(not(target_os = "macos"))]
            let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
            #[cfg(not(target_os = "macos"))]
            let name = names.regular
                .iter()
                .min_by(|a, b| {
                    let d = |q: &Rect| (q.x + q.w / 2.0 - cx).powi(2) + (q.y + q.h / 2.0 - cy).powi(2);
                    d(&a.0).total_cmp(&d(&b.0))
                })
                .map(|n| n.1.clone())
                .unwrap_or_default();
            json!({ "x": r.x, "y": r.y, "w": r.w, "h": r.h, "name": name, "id": id, "main": main })
        })
        .collect();
    let peer = peer_bounds(st);
    let license = crate::license::verify(&c.license).map(|l| l.plan);
    let cards = promotions(matches!(release, Release::Store), license.is_some());
    let placement = placement_here(&c, &mine, st).map(|p| json!({ "side": format!("{:?}", p.side).to_lowercase(), "offset": p.offset, "length": p.length }));
    json!({
        "os": if cfg!(target_os = "macos") { "mac" } else { "windows" },
        "version": env!("CARGO_PKG_VERSION"),
        "system": system(),
        "update": release,
        "check_updates": c.check_updates,
        "auto_update": c.auto_update,
        "hide_studio_apps": c.hide_studio_apps,
        "promotions": cards,
        "usage_available": crate::usage::available(),
        "share_usage": c.share_usage,
        "name": c.name,
        "code": c.code,
        "side": c.peer_side.map(|s| format!("{s:?}").to_lowercase()).unwrap_or_else(|| "auto".into()),
        "swap": c.swap_ctrl_cmd,
        "clipboard": c.clipboard,
        "mouse_speed": c.mouse_speed,
        "scroll_speed": c.scroll_speed,
        "tray": c.show_tray,
        "login": login,
        "running": st.is_some(),
        "paused": c.paused,
        "linked": st.as_ref().is_some_and(|s| s.about.is_some()),
        "partner": partner(st).map(|(version, p)| json!({ "version": version, "step": p.step })),
        "waiting_for_permission": st.as_ref().is_some_and(|s| s.waiting_for_permission),
        "status": status_line(st),
        "peer": st.as_ref().and_then(|s| s.peer.clone()),
        "peer_os": st.as_ref().and_then(|s| s.peer_os.clone()),
        "input_ticket": st.as_ref().and_then(|s| s.input_ticket.as_ref()),
        "sending": st.as_ref().map(|s| s.sending).unwrap_or_default(),
        "receiving": st.as_ref().map(|s| s.receiving).unwrap_or_default(),
        "last_peer": st.as_ref().and_then(|s| s.last_peer.as_ref()),
        "license": license,
        "screens": screens,
        "agent_screens": names.agents,
        "show_agent_screens": c.show_agent_screens,
        "peer_size": { "w": peer.w, "h": peer.h },
        "placement": placement,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::{LastPeer, Status};

    #[test]
    fn spotlight_resolves_each_displayed_id_to_its_own_bundled_page() {
        let cards = promotions(false, false);
        assert_eq!(cards.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["usagebar", "ucu", "xatlas", "teamschatbackup"]);
        for card in cards {
            assert!(!card.title.trim().is_empty() && !card.caption.trim().is_empty());
            assert!(json!(card).get("url").is_none());
            assert_eq!(promotion_url(false, false, false, &json!(card.id)), Some(card.url.as_str()));
        }
        for invalid in [json!("https://example.org/"), json!("missing"), json!(0), Value::Null] {
            assert_eq!(promotion_url(false, false, false, &invalid), None);
        }
    }

    #[test]
    fn only_visible_personal_direct_download_cards_can_open_links() {
        assert!(promotions(false, true).is_empty());
        assert!(promotions(true, false).is_empty());
        let id = json!("usagebar");
        assert_eq!(promotion_url(true, false, false, &id), None);
        assert_eq!(promotion_url(false, true, false, &id), None);
        assert_eq!(promotion_url(false, false, true, &id), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn opening_the_dmg_cannot_install_a_temporary_login_path() {
        for (root, temporary) in [
            ("/Applications", false), ("/Volumes/External/Applications", false),
            ("/Volumes/MagicInput", true), ("/Volumes/MagicInput 1", true),
            ("/private/var/folders/example/AppTranslocation/abc/d", true)
        ] {
            let path = std::path::Path::new(root).join("MagicInput.app/Contents/MacOS/magicinput");
            assert_eq!(temporary_copy(&path), temporary);
        }
    }
    #[test]
    fn sidecar_displays_get_the_ipad_preview() {
        assert_eq!(friendly_name("Sidecar Display".into()), "iPad");
        assert_eq!(friendly_name("iPad Pro".into()), "iPad");
        assert_eq!(friendly_name("Studio Display".into()), "Studio Display");
    }

    #[test]
    fn service_and_connection_states_are_distinct() {
        assert_eq!(status_line(&None), "Not running");
        let waiting = Status { waiting_for_permission: true, ..Default::default() };
        assert_eq!(status_line(&Some(waiting)), "Permissions needed");
        let fresh: Status = toml::from_str("updated = 1").unwrap();
        assert_eq!(status_line(&Some(fresh)), "Searching for a computer…");

        let bounds = Rect { w: 1920.0, h: 1080.0, ..PLACEHOLDER };
        let last = LastPeer { name: "PC".into(), os: crate::proto::Os::Windows, bounds: Some(bounds) };
        let offline = Some(Status { last_peer: Some(last), ..Default::default() });
        assert_eq!(status_line(&offline), "Offline · Reconnecting…");
        assert_eq!(peer_bounds(&offline), bounds);
        assert_eq!(peer_bounds(&None), PLACEHOLDER);
    }

    #[test]
    fn connected_status_follows_control() {
        let connected = Status { peer: Some("PC".into()), ..Default::default() };
        assert_eq!(status_line(&Some(connected.clone())), "Connected to PC");
        assert_eq!(status_line(&Some(Status { controlling: true, ..connected.clone() })), "Controlling PC");
        assert_eq!(status_line(&Some(Status { controlled: true, ..connected.clone() })), "PC is in control");
        assert_eq!(status_line(&Some(Status { keyboard_to_peer: true, ..connected })), "Keyboard typing on PC");
    }

    #[test]
    fn pinned_status_distinguishes_the_source_and_destination() {
        use crate::proto::Inputs;
        let mut s = Status { peer: Some("Studio".into()), ..Default::default() };
        s.receiving.pointer = true;
        assert_eq!(status_line(&Some(s.clone())), "Pointer from Studio");
        s.sending.keyboard = true;
        assert_eq!(status_line(&Some(s.clone())), "Exchanging inputs with Studio");
        s.receiving = Inputs::default();
        assert_eq!(status_line(&Some(s)), "Keyboard pinned to Studio");
    }
}
