//! macOS backend: a Quartz event tap for capture, CGEventPost for injection.

#![allow(non_upper_case_globals)]

pub mod clipboard;

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use objc2::rc::autoreleasepool;
use objc2_app_kit::NSSharingServiceDelegate;
use objc2_foundation::NSObjectProtocol;

use super::{MAGIC, core};
use crate::core::LocalEvent;
use crate::geom::Rect;
use crate::keymap;
use crate::proto::Button;

type Ref = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    width: f64,
    height: f64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

type TapCallback = extern "C" fn(Ref, u32, Ref, Ref) -> Ref;

#[link(name = "CoreGraphics", kind = "framework")]
#[link(name = "CoreFoundation", kind = "framework")]
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn CGEventTapCreate(tap: u32, place: u32, options: u32, mask: u64, cb: TapCallback, refcon: Ref) -> Ref;
    fn CGEventTapEnable(tap: Ref, enable: bool);
    fn CGEventTapIsEnabled(tap: Ref) -> bool;
    fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
    fn CGEventSourceFlagsState(state: i32) -> u64;
    fn CFMachPortCreateRunLoopSource(alloc: Ref, port: Ref, order: isize) -> Ref;
    fn CFRunLoopGetCurrent() -> Ref;
    fn CFRunLoopAddSource(rl: Ref, source: Ref, mode: Ref);
    fn CFRunLoopRun();
    fn CFRelease(cf: Ref);
    fn CFStringCreateWithCString(alloc: Ref, s: *const i8, encoding: u32) -> Ref;
    static kCFRunLoopCommonModes: Ref;
    static kCFBooleanTrue: Ref;

    fn CGEventGetLocation(e: Ref) -> CGPoint;
    fn CGEventGetIntegerValueField(e: Ref, field: u32) -> i64;
    fn CGEventGetDoubleValueField(e: Ref, field: u32) -> f64;
    fn CGEventSetIntegerValueField(e: Ref, field: u32, value: i64);
    fn CGEventGetFlags(e: Ref) -> u64;
    fn CGEventSetFlags(e: Ref, flags: u64);
    fn CGEventSetType(e: Ref, t: u32);
    fn CGEventCreate(source: Ref) -> Ref;
    fn CGEventCreateMouseEvent(source: Ref, t: u32, p: CGPoint, button: u32) -> Ref;
    fn CGEventCreateKeyboardEvent(source: Ref, key: u16, down: bool) -> Ref;
    fn CGEventCreateScrollWheelEvent2(source: Ref, units: u32, count: u32, w1: i32, w2: i32, w3: i32) -> Ref;
    fn CGEventPost(tap: u32, e: Ref);
    fn CGEventSourceCreate(state: i32) -> Ref;
    fn CGEventSourceSetLocalEventsSuppressionInterval(source: Ref, seconds: f64);
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;

    fn CGWarpMouseCursorPosition(p: CGPoint) -> i32;
    fn CGAssociateMouseAndMouseCursorPosition(connected: u32) -> i32;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayHideCursor(display: u32) -> i32;
    fn CGDisplayShowCursor(display: u32) -> i32;
    fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
    fn CGGetOnlineDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
    fn CGDisplayIsAsleep(display: u32) -> u32;
    fn CGDisplayMirrorsDisplay(display: u32) -> u32;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGDisplayIsMain(display: u32) -> u32;
    fn CGDisplayVendorNumber(display: u32) -> u32;
    fn CGDisplayModelNumber(display: u32) -> u32;
    fn CGBeginDisplayConfiguration(config: *mut Ref) -> i32;
    fn CGConfigureDisplayOrigin(config: Ref, display: u32, x: i32, y: i32) -> i32;
    fn CGCompleteDisplayConfiguration(config: Ref, option: u32) -> i32;
    fn CGCancelDisplayConfiguration(config: Ref) -> i32;

    fn AXIsProcessTrusted() -> u8;
    fn CGPreflightListenEventAccess() -> bool;
    fn CGRequestListenEventAccess() -> bool;
    fn CGRequestPostEventAccess() -> bool;
    fn CGPreflightScreenCaptureAccess() -> bool;

    // Private but long-standing: lets a background app hide the cursor.
    fn _CGSDefaultConnection() -> i32;
    fn CGSSetConnectionProperty(cid: i32, target: i32, key: Ref, value: Ref) -> i32;
}

// Event types
const LEFT_DOWN: u32 = 1;
const LEFT_UP: u32 = 2;
const RIGHT_DOWN: u32 = 3;
const RIGHT_UP: u32 = 4;
const MOUSE_MOVED: u32 = 5;
const LEFT_DRAGGED: u32 = 6;
const RIGHT_DRAGGED: u32 = 7;
const KEY_DOWN: u32 = 10;
const KEY_UP: u32 = 11;
const FLAGS_CHANGED: u32 = 12;
const SYSTEM_DEFINED: u32 = 14; // includes media keys
const SCROLL: u32 = 22;
const OTHER_DOWN: u32 = 25;
const OTHER_UP: u32 = 26;
const OTHER_DRAGGED: u32 = 27;
const TAP_DISABLED_TIMEOUT: u32 = 0xFFFF_FFFE;
const TAP_DISABLED_USER: u32 = 0xFFFF_FFFF;

// Event fields
const F_CLICK_STATE: u32 = 1;
const F_BUTTON_NUMBER: u32 = 3;
const F_DELTA_X: u32 = 4;
const F_DELTA_Y: u32 = 5;
const F_KEYCODE: u32 = 9;
const F_SOURCE_PID: u32 = 41; // 0 for real devices
const F_USER_DATA: u32 = 42;
const F_SCROLL_POINT_Y: u32 = 96;
const F_SCROLL_POINT_X: u32 = 97;

const HID_TAP: u32 = 0;
/// Pixels of Mac scrolling per wheel notch (120 units).
const PX_PER_NOTCH: f64 = 40.0;

static TAP: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static SOURCE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static HIDDEN: AtomicBool = AtomicBool::new(false);

// A pinned mouse must see the target keyboard's modifiers (e.g. Command-click).
// Keep forwarded modifiers off this Mac's local clicks when only the keyboard is pinned.
// The tap owns the first two masks. Only the injector writes the third.
static LOCAL_MODS: AtomicU64 = AtomicU64::new(0);
static SENT_MODS: AtomicU64 = AtomicU64::new(0);
static RECEIVED_MODS: AtomicU64 = AtomicU64::new(0);

struct Inject {
    buttons: Vec<Button>,
    last_click: Option<(Button, Instant, CGPoint, i64)>,
    scroll_rem: (f64, f64),
}
static INJECT: Mutex<Inject> = Mutex::new(Inject { buttons: Vec::new(), last_click: None, scroll_rem: (0.0, 0.0) });

pub fn init() -> Result<(), String> {
    unsafe {
        let granted = || AXIsProcessTrusted() != 0 && CGPreflightListenEventAccess();
        if !granted() {
            CGRequestListenEventAccess();
            CGRequestPostEventAccess();
            let _ = std::process::Command::new("open")
                .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
                .status();
            let msg = "magicinput needs permission to use the keyboard and mouse. In System Settings → \
                       Privacy & Security, turn on MagicInput (or the terminal app you started it from) under \
                       both Accessibility and Input Monitoring. Waiting…";
            log::warn!("{msg}");
            // Keep waiting instead of exiting, so it just starts working once allowed.
            while !granted() {
                crate::status::write_waiting();
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
            log::info!("Permission granted");
        }
        let src = CGEventSourceCreate(0); // combined session state
        CGEventSourceSetLocalEventsSuppressionInterval(src, 0.0);
        SOURCE.store(src, Ordering::SeqCst);

        let key = CFStringCreateWithCString(null_mut(), c"SetsCursorInBackground".as_ptr(), 0x0800_0100);
        let cid = _CGSDefaultConnection();
        CGSSetConnectionProperty(cid, cid, key, kCFBooleanTrue);
        CFRelease(key);
    }
    Ok(())
}

pub fn run_capture() -> Result<(), String> {
    unsafe {
        // Everything up to event type 34 (covers mouse, keys, scroll, gestures, media keys).
        let mask: u64 = (1u64 << 35) - 2;
        let tap = CGEventTapCreate(HID_TAP, 0, 0, mask, tap_callback, null_mut());
        if tap.is_null() {
            return Err("could not start the input tap (check Accessibility / Input Monitoring permissions)".into());
        }
        TAP.store(tap, Ordering::SeqCst);
        let src = CFMachPortCreateRunLoopSource(null_mut(), tap, 0);
        CFRunLoopAddSource(CFRunLoopGetCurrent(), src, kCFRunLoopCommonModes);
        CGEventTapEnable(tap, true);
        CFRunLoopRun();
    }
    Ok(())
}

pub fn cleanup() {
    if HIDDEN.load(Ordering::SeqCst) {
        let p = cursor_pos();
        grab_end(p.x, p.y);
    }
}

extern "C" fn tap_callback(_proxy: Ref, ty: u32, ev: Ref, _refcon: Ref) -> Ref {
    unsafe {
        if ty == TAP_DISABLED_TIMEOUT || ty == TAP_DISABLED_USER {
            // Re-enabling the tap alone can leave the cursor detached after a
            // lost key-up or button-up. Return it before resuming capture.
            core().emergency_home("macOS interrupted input capture");
            CGEventTapEnable(TAP.load(Ordering::SeqCst), true);
            return ev;
        }
        if CGEventGetIntegerValueField(ev, F_USER_DATA) == MAGIC {
            return ev;
        }
        let core = core();
        let local = match ty {
            MOUSE_MOVED | LEFT_DRAGGED | RIGHT_DRAGGED | OTHER_DRAGGED => {
                let p = CGEventGetLocation(ev);
                Some(LocalEvent::Move {
                    x: p.x,
                    y: p.y,
                    dx: CGEventGetDoubleValueField(ev, F_DELTA_X),
                    dy: CGEventGetDoubleValueField(ev, F_DELTA_Y),
                })
            }
            LEFT_DOWN | LEFT_UP => Some(LocalEvent::Button { button: Button::Left, down: ty == LEFT_DOWN }),
            RIGHT_DOWN | RIGHT_UP => Some(LocalEvent::Button { button: Button::Right, down: ty == RIGHT_DOWN }),
            OTHER_DOWN | OTHER_UP => {
                let button = match CGEventGetIntegerValueField(ev, F_BUTTON_NUMBER) {
                    3 => Button::Back,
                    4 => Button::Forward,
                    _ => Button::Middle,
                };
                Some(LocalEvent::Button { button, down: ty == OTHER_DOWN })
            }
            SCROLL => {
                let k = 120.0 / PX_PER_NOTCH;
                Some(LocalEvent::Wheel {
                    dx: -CGEventGetDoubleValueField(ev, F_SCROLL_POINT_X) * k,
                    dy: CGEventGetDoubleValueField(ev, F_SCROLL_POINT_Y) * k,
                })
            }
            KEY_DOWN | KEY_UP => {
                let code = CGEventGetIntegerValueField(ev, F_KEYCODE) as u16;
                // The modifiers may have been held before crossing, or the tap
                // may have missed a flags-changed event.
                if ty == KEY_DOWN && escape_chord(code, CGEventGetFlags(ev)) && core.emergency_home("escape hotkey") {
                    return null_mut();
                }
                keymap::hid_from_mac(code).map(|hid| LocalEvent::Key { hid, down: ty == KEY_DOWN })
            }
            FLAGS_CHANGED => {
                let code = CGEventGetIntegerValueField(ev, F_KEYCODE) as u16;
                let hid = keymap::hid_from_mac(code);
                if hid == Some(keymap::HID_CAPS_LOCK) {
                    // Caps lock reports one event per toggle; send a full press.
                    let swallow = core.on_local_input(LocalEvent::Key { hid: keymap::HID_CAPS_LOCK, down: true });
                    core.on_local_input(LocalEvent::Key { hid: keymap::HID_CAPS_LOCK, down: false });
                    return if swallow { null_mut() } else { ev };
                }
                hid.and_then(|hid| Some(LocalEvent::Key { hid, down: modifier_is_down(hid, CGEventGetFlags(ev))? }))
            }
            _ => None,
        };
        let swallow = match local {
            Some(e) if !matches!(e, LocalEvent::Key { .. }) && CGEventGetIntegerValueField(ev, F_SOURCE_PID) != 0 => core.on_program_mouse(e),
            Some(e) => core.on_local_input(e),
            None => core.forwards_input(matches!(ty, KEY_DOWN | KEY_UP | FLAGS_CHANGED | SYSTEM_DEFINED)),
        };
        if ty == FLAGS_CHANGED && let Some(LocalEvent::Key { hid, down }) = local {
            set_modifier(&LOCAL_MODS, hid, down && !swallow);
            set_modifier(&SENT_MODS, hid, down && swallow);
        }
        if swallow {
            return null_mut();
        }
        let sent = SENT_MODS.load(Ordering::Relaxed);
        let received = RECEIVED_MODS.load(Ordering::Relaxed);
        if (sent | received) != 0 {
            let flags = (CGEventGetFlags(ev) & !sent) | LOCAL_MODS.load(Ordering::Relaxed) | received;
            CGEventSetFlags(ev, flags);
        }
        ev
    }
}

fn escape_chord(code: u16, flags: u64) -> bool {
    const CONTROL_OPTION: u64 = 0x0004_0000 | 0x0008_0000;
    keymap::hid_from_mac(code) == Some(keymap::HID_ESCAPE) && flags & CONTROL_OPTION == CONTROL_OPTION
}

/// Backup for an interrupted tap or a missed key event. Check only the return
/// chord, on the existing status timer, and only while our cursor is away.
pub fn recovery_request() -> Option<&'static str> {
    const HID_SYSTEM: i32 = 1;
    const ESC: u16 = 0x35;
    let tap = TAP.load(Ordering::SeqCst);
    unsafe {
        if tap.is_null() || !CGEventTapIsEnabled(tap) {
            return Some("input capture unavailable");
        }
        if CGEventSourceKeyState(HID_SYSTEM, ESC) && escape_chord(ESC, CGEventSourceFlagsState(HID_SYSTEM)) {
            return Some("held escape hotkey");
        }
    }
    None
}

/// Device-dependent flag bit for each modifier (lets us tell left from right).
fn modifier_device_mask(hid: u16) -> Option<u64> {
    Some(match hid {
        0xE0 => 0x0001,
        0xE1 => 0x0002,
        0xE5 => 0x0004,
        0xE3 => 0x0008,
        0xE7 => 0x0010,
        0xE2 => 0x0020,
        0xE6 => 0x0040,
        0xE4 => 0x2000,
        _ => return None,
    })
}

/// Flag bit shared by the left and right key of each modifier.
fn modifier_shared_mask(hid: u16) -> u64 {
    match hid {
        0xE0 | 0xE4 => 0x0004_0000, // control
        0xE1 | 0xE5 => 0x0002_0000, // shift
        0xE2 | 0xE6 => 0x0008_0000, // option
        _ => 0x0010_0000, // command
    }
}

/// Whether a change of modifier flags is a press. Some third-party and remapped keyboards set
/// only the shared bit, never the one that tells left from right.
fn modifier_is_down(hid: u16, flags: u64) -> Option<bool> {
    let side = modifier_device_mask(hid)?;
    let either = side | modifier_device_mask(hid ^ 4)?;
    Some(flags & modifier_shared_mask(hid) != 0 && (flags & side != 0 || flags & either == 0))
}

fn set_modifier(mods: &AtomicU64, hid: u16, down: bool) {
    let Some(side) = modifier_device_mask(hid) else { return };
    let generic = modifier_shared_mask(hid);
    let mut flags = mods.load(Ordering::Relaxed);
    if down {
        flags |= side | generic;
    } else {
        flags &= !side;
        // HID left/right modifiers are four usages apart.
        if flags & modifier_device_mask(hid ^ 4).unwrap() == 0 {
            flags &= !generic;
        }
    }
    mods.store(flags, Ordering::Relaxed);
}

fn cursor_pos() -> CGPoint {
    unsafe {
        let e = CGEventCreate(null_mut());
        let p = CGEventGetLocation(e);
        CFRelease(e);
        p
    }
}

pub fn cursor_position() -> (f64, f64) {
    let p = cursor_pos();
    (p.x, p.y)
}

/// Pixels per logical point for pointer movement (macOS already works in points).
pub fn pointer_scale() -> f64 {
    1.0
}

/// UCU sets both IDs on its private desktops. Other virtual displays, including Sidecar,
/// are part of the user's workspace. Screen names can change as macOS numbers duplicates.
pub fn is_agent_display(id: u32) -> bool {
    unsafe { is_ucu_desktop(CGDisplayVendorNumber(id), CGDisplayModelNumber(id)) }
}

fn is_ucu_desktop(vendor: u32, model: u32) -> bool {
    const UCU: u32 = 0x55c1;
    vendor == UCU && model == UCU
}

type DisplayQuery = unsafe extern "C" fn(u32, *mut u32, *mut u32) -> i32;

/// The user's displays that macOS returns for `query`.
fn user_displays(query: DisplayQuery) -> Vec<u32> {
    let mut ids = [0u32; 16];
    let mut n = 0u32;
    if unsafe { query(16, ids.as_mut_ptr(), &mut n) } != 0 {
        return Vec::new();
    }
    ids[..n as usize].iter().copied().filter(|&id| !is_agent_display(id)).collect()
}

/// User displays shared by the panel, input routing and the screens we advertise.
pub fn display_list() -> Vec<(u32, Rect, bool)> {
    let mut ids = user_displays(CGGetActiveDisplayList);
    if ids.is_empty() {
        // Sleeping displays aren't active, but they are still online and keep their place.
        ids = user_displays(CGGetOnlineDisplayList);
        ids.retain(|&id| unsafe { CGDisplayMirrorsDisplay(id) } == 0);
    }
    ids.into_iter()
        .map(|id| unsafe {
            let b = CGDisplayBounds(id);
            (id, Rect { x: b.origin.x, y: b.origin.y, w: b.size.width, h: b.size.height }, CGDisplayIsMain(id) != 0)
        })
        .filter(|(_, r, _)| r.w >= 1.0 && r.h >= 1.0)
        .collect()
}

/// No screen is on to show a pointer. Agent desktops don't count: nobody can see them.
pub fn displays_asleep() -> bool {
    user_displays(CGGetActiveDisplayList).into_iter().all(|id| unsafe { CGDisplayIsAsleep(id) } != 0)
}

/// Move a display in the arrangement, like dragging it in System Settings → Displays.
pub fn move_display(id: u32, x: f64, y: f64) -> Result<(), String> {
    if is_agent_display(id) {
        return Err("agent desktops cannot be moved".into());
    }
    unsafe {
        let mut config: Ref = null_mut();
        if CGBeginDisplayConfiguration(&mut config) != 0 {
            return Err("could not start display configuration".into());
        }
        if CGConfigureDisplayOrigin(config, id, x.round() as i32, y.round() as i32) != 0 {
            CGCancelDisplayConfiguration(config);
            return Err("could not move that display".into());
        }
        // 2 = kCGConfigurePermanently: keep it after restarts, like System Settings does.
        if CGCompleteDisplayConfiguration(config, 2) != 0 {
            return Err("macOS didn't accept the new arrangement".into());
        }
    }
    Ok(())
}

pub fn displays() -> Vec<Rect> {
    display_list().into_iter().map(|(_, rect, _)| rect).collect()
}

pub fn warp(x: f64, y: f64) {
    unsafe {
        CGWarpMouseCursorPosition(CGPoint { x, y });
        CGAssociateMouseAndMouseCursorPosition(1);
    }
    inject_move(x, y, 0.0, 0.0);
}

/// Freeze and hide our cursor while input goes to the other computer.
pub fn grab_begin() {
    unsafe {
        CGAssociateMouseAndMouseCursorPosition(0);
        if !HIDDEN.swap(true, Ordering::SeqCst) {
            CGDisplayHideCursor(CGMainDisplayID());
        }
    }
}

pub fn grab_end(x: f64, y: f64) {
    unsafe {
        CGWarpMouseCursorPosition(CGPoint { x, y });
        CGAssociateMouseAndMouseCursorPosition(1);
        if HIDDEN.swap(false, Ordering::SeqCst) {
            CGDisplayShowCursor(CGMainDisplayID());
        }
    }
}

unsafe fn post(e: Ref) {
    // Every CGEventPost autoreleases an object (about 0.5 KB). The threads that inject have no
    // pool of their own, so without this one they'd pile up for as long as the service runs.
    autoreleasepool(|_| unsafe {
        CGEventSetFlags(e, LOCAL_MODS.load(Ordering::Relaxed) | RECEIVED_MODS.load(Ordering::Relaxed));
        CGEventSetIntegerValueField(e, F_USER_DATA, MAGIC);
        CGEventPost(HID_TAP, e);
        CFRelease(e);
    })
}

pub fn inject_move(x: f64, y: f64, dx: f64, dy: f64) -> bool {
    let st = INJECT.lock().unwrap();
    let (ty, button) = match st.buttons.first() {
        Some(Button::Left) => (LEFT_DRAGGED, 0),
        Some(Button::Right) => (RIGHT_DRAGGED, 1),
        Some(_) => (OTHER_DRAGGED, 2),
        None => (MOUSE_MOVED, 0),
    };
    unsafe {
        let e = CGEventCreateMouseEvent(SOURCE.load(Ordering::SeqCst), ty, CGPoint { x, y }, button);
        if e.is_null() {
            return false;
        }
        CGEventSetIntegerValueField(e, F_DELTA_X, dx.round() as i64);
        CGEventSetIntegerValueField(e, F_DELTA_Y, dy.round() as i64);
        post(e);
    }
    true
}

pub fn inject_button(button: Button, down: bool, x: f64, y: f64) {
    let mut st = INJECT.lock().unwrap();
    let p = CGPoint { x, y };
    let (ty, num) = match (button, down) {
        (Button::Left, true) => (LEFT_DOWN, 0),
        (Button::Left, false) => (LEFT_UP, 0),
        (Button::Right, true) => (RIGHT_DOWN, 1),
        (Button::Right, false) => (RIGHT_UP, 1),
        (b, d) => {
            let n = match b {
                Button::Back => 3,
                Button::Forward => 4,
                _ => 2,
            };
            (if d { OTHER_DOWN } else { OTHER_UP }, n)
        }
    };
    // Double/triple clicks need a click count.
    let mut clicks = 1;
    if let Some((b, t, lp, n)) = st.last_click {
        let near = (lp.x - x).abs() < 5.0 && (lp.y - y).abs() < 5.0;
        if b == button && near && (t.elapsed() < Duration::from_millis(500) || !down) {
            clicks = if down { n + 1 } else { n };
        }
    }
    if down {
        st.last_click = Some((button, Instant::now(), p, clicks));
        if !st.buttons.contains(&button) {
            st.buttons.push(button);
        }
    } else {
        st.buttons.retain(|b| *b != button);
    }
    unsafe {
        let e = CGEventCreateMouseEvent(SOURCE.load(Ordering::SeqCst), ty, p, num);
        CGEventSetIntegerValueField(e, F_BUTTON_NUMBER, num as i64);
        CGEventSetIntegerValueField(e, F_CLICK_STATE, clicks);
        post(e);
    }
}

pub fn inject_wheel(dx: f64, dy: f64) {
    let mut st = INJECT.lock().unwrap();
    let k = PX_PER_NOTCH / 120.0;
    let y = dy * k + st.scroll_rem.1;
    let x = -dx * k + st.scroll_rem.0;
    let (iy, ix) = (y.trunc(), x.trunc());
    st.scroll_rem = (x - ix, y - iy);
    if iy == 0.0 && ix == 0.0 {
        return;
    }
    unsafe {
        let e = CGEventCreateScrollWheelEvent2(SOURCE.load(Ordering::SeqCst), 0, 2, iy as i32, ix as i32, 0);
        post(e);
    }
}

pub fn inject_key(hid: u16, down: bool) {
    let Some(code) = keymap::mac_from_hid(hid) else { return };
    let _guard = INJECT.lock().unwrap();
    let is_mod = modifier_device_mask(hid).is_some();
    if is_mod {
        set_modifier(&RECEIVED_MODS, hid, down);
    }
    unsafe {
        let e = CGEventCreateKeyboardEvent(SOURCE.load(Ordering::SeqCst), code, down);
        if is_mod {
            CGEventSetType(e, FLAGS_CHANGED);
        }
        post(e);
    }
}

/// How long ago (ms) this computer's own keyboard, mouse or trackpad was last used.
pub fn idle_ms() -> u64 {
    // HID system state, any input event type.
    (unsafe { CGEventSourceSecondsSinceLastEventType(1, u32::MAX) } * 1000.0) as u64
}

/// The drag pasteboard's revision when the button went down, or `NOT_YET`.
static DRAG_BEFORE: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(NOT_YET);
const NOT_YET: isize = -1;

/// A button went down, which may start a drag. Asking the pasteboard takes too long for the
/// input thread, and until it has answered an earlier drag could pass for a new one.
pub fn note_press() {
    DRAG_BEFORE.store(NOT_YET, Ordering::SeqCst);
    std::thread::spawn(|| DRAG_BEFORE.store(clipboard::latest_drag().0, Ordering::SeqCst));
}

/// Whether files are being dragged since the button went down.
pub fn dragging_files() -> bool {
    let (revision, files) = clipboard::latest_drag();
    let before = DRAG_BEFORE.load(Ordering::SeqCst);
    files && before != NOT_YET && revision != before
}

/// Whether macOS lets MagicInput record the screen. Never asks.
pub fn may_record_screen() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() }
}

/// A file name the way Windows writes it. The Mac splits é into e and an accent, which some
/// Windows programs take for another name.
pub fn composed(name: &str) -> String {
    objc2_foundation::NSString::from_str(name).precomposedStringWithCanonicalMapping().to_string()
}

/// Open AirDrop's own window to choose who gets these files. Only on the main thread.
pub fn airdrop(paths: &[std::path::PathBuf]) -> bool {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{NSApplication, NSSharingService, NSSharingServiceNameSendViaAirDrop};
    use objc2_foundation::{NSArray, NSString, NSURL};
    thread_local! {
        // They have to outlive the window.
        static SERVICE: std::cell::RefCell<Option<(Retained<NSSharingService>, Retained<Sharing>)>> = const { std::cell::RefCell::new(None) };
    }
    let Some(main) = objc2::MainThreadMarker::new() else { return false };
    let Some(service) = NSSharingService::sharingServiceNamed(unsafe { NSSharingServiceNameSendViaAirDrop }) else { return false };
    let files: Vec<Retained<AnyObject>> = paths.iter().map(|p| NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy())).into()).collect();
    let files = NSArray::from_retained_slice(&files);
    if !unsafe { service.canPerformWithItems(Some(&files)) } {
        return false;
    }
    #[allow(deprecated)] // the panel is no regular app, and the window would open behind others
    NSApplication::sharedApplication(main).activateIgnoringOtherApps(true);
    *AIRDROP.lock().unwrap() = (None, None);
    let sharing = Sharing::new(main);
    service.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*sharing)));
    unsafe { service.performWithItems(&files) };
    SERVICE.set(Some((service, sharing)));
    true
}

/// How the AirDrop window's last choice went, and what it was.
static AIRDROP: Mutex<(Option<bool>, Option<String>)> = Mutex::new((None, None));

objc2::define_class!(
    #[unsafe(super(objc2_foundation::NSObject))]
    #[thread_kind = objc2::MainThreadOnly]
    #[name = "MagicInputSharing"]
    struct Sharing;

    unsafe impl NSObjectProtocol for Sharing {}

    unsafe impl NSSharingServiceDelegate for Sharing {
        #[unsafe(method(sharingService:didShareItems:))]
        fn shared(&self, _: &objc2_app_kit::NSSharingService, _: &objc2_foundation::NSArray) {
            AIRDROP.lock().unwrap().0 = Some(true);
        }

        #[unsafe(method(sharingService:didFailToShareItems:error:))]
        fn failed(&self, _: &objc2_app_kit::NSSharingService, _: &objc2_foundation::NSArray, _: &objc2_foundation::NSError) {
            AIRDROP.lock().unwrap().0 = Some(false);
        }
    }
);

impl Sharing {
    fn new(main: objc2::MainThreadMarker) -> objc2::rc::Retained<Self> {
        unsafe { objc2::msg_send![<Self as objc2::MainThreadOnly>::alloc(main), init] }
    }
}

pub fn airdrop_result() -> Option<bool> {
    AIRDROP.lock().unwrap().0
}

pub fn airdrop_chosen() -> Option<String> {
    AIRDROP.lock().unwrap().1.clone()
}

/// Who's in our AirDrop window, as its circles say. `None` while there's no such window. Not on
/// the main thread, which has to answer.
pub fn airdrop_circles() -> Option<Vec<crate::proto::Device>> {
    autoreleasepool(|_| {
        let window = airdrop_window()?;
        let device = |b: &objc2::runtime::AnyObject| {
            let said = [ax_text(b, "AXTitle"), ax_text(b, "AXDescription"), ax_text(b, "AXValue")];
            let name = said[..2].iter().flatten().find(|t| !t.is_empty())?.clone();
            // The name comes first, then how it goes, if it says so at all.
            let (name, status) = match name.split_once(", ") {
                Some((n, s)) => (n.to_string(), s.to_string()),
                None => (name, said[2].clone().unwrap_or_default()),
            };
            Some(crate::proto::Device { name, status })
        };
        Some(ax_find(&window, "AXScrollArea").iter().flat_map(|area| ax_find(area, "AXButton")).filter_map(|b| device(&b)).collect())
    })
}

/// Click on one of its circles.
pub fn airdrop_to(name: &str) {
    AIRDROP.lock().unwrap().1 = Some(name.into());
    let name = name.to_string();
    std::thread::spawn(move || {
        autoreleasepool(|_| {
            let Some(window) = airdrop_window() else { return };
            let all: Vec<_> = ax_find(&window, "AXScrollArea").iter().flat_map(|area| ax_find(area, "AXButton")).collect();
            let named = |b: &&objc2::rc::Retained<objc2::runtime::AnyObject>| {
                ["AXTitle", "AXDescription"].iter().filter_map(|a| ax_text(b, a)).any(|t| t == name || t.starts_with(&format!("{name}, ")))
            };
            if let Some(b) = all.iter().find(named) {
                ax_press(b);
            }
        });
    });
}

/// Close it without sending anything.
pub fn airdrop_cancel() {
    autoreleasepool(|_| {
        let Some(window) = airdrop_window() else { return };
        let circles: Vec<_> = ax_find(&window, "AXScrollArea").iter().flat_map(|area| ax_find(area, "AXButton")).collect();
        if let Some(b) = ax_find(&window, "AXButton").iter().find(|b| !circles.iter().any(|c| unsafe { objc2::msg_send![&***b, isEqual: &**c] })) {
            ax_press(b);
        }
    });
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> *mut objc2::runtime::AnyObject;
    fn AXUIElementCopyAttributeValue(element: *const objc2::runtime::AnyObject, name: *const objc2_foundation::NSString, value: *mut *mut objc2::runtime::AnyObject) -> i32;
    fn AXUIElementPerformAction(element: *const objc2::runtime::AnyObject, name: *const objc2_foundation::NSString) -> i32;
}

fn ax_value(element: &objc2::runtime::AnyObject, name: &str) -> Option<objc2::rc::Retained<objc2::runtime::AnyObject>> {
    let mut value = null_mut();
    let e = unsafe { AXUIElementCopyAttributeValue(element, &*objc2_foundation::NSString::from_str(name), &mut value) };
    if e == 0 { unsafe { objc2::rc::Retained::from_raw(value) } } else { None }
}

fn ax_text(element: &objc2::runtime::AnyObject, name: &str) -> Option<String> {
    Some(ax_value(element, name)?.downcast_ref::<objc2_foundation::NSString>()?.to_string())
}

fn ax_children(element: &objc2::runtime::AnyObject, name: &str) -> Vec<objc2::rc::Retained<objc2::runtime::AnyObject>> {
    let list = ax_value(element, name);
    list.as_ref().and_then(|l| l.downcast_ref::<objc2_foundation::NSArray>()).map(|l| l.to_vec()).unwrap_or_default()
}

/// Everything with this role inside.
fn ax_find(element: &objc2::runtime::AnyObject, role: &str) -> Vec<objc2::rc::Retained<objc2::runtime::AnyObject>> {
    let mut found = Vec::new();
    let mut left = ax_children(element, "AXChildren");
    for _ in 0..2000 {
        let Some(e) = left.pop() else { break };
        left.extend(ax_children(&e, "AXChildren"));
        if ax_text(&e, "AXRole").as_deref() == Some(role) {
            found.insert(0, e);
        }
    }
    found
}

fn ax_press(element: &objc2::runtime::AnyObject) {
    unsafe { AXUIElementPerformAction(element, &*objc2_foundation::NSString::from_str("AXPress")) };
}

fn airdrop_window() -> Option<objc2::rc::Retained<objc2::runtime::AnyObject>> {
    let app = unsafe { objc2::rc::Retained::from_raw(AXUIElementCreateApplication(std::process::id() as i32)) }?;
    ax_children(&app, "AXWindows").into_iter().find(|w| ax_text(w, "AXTitle").as_deref() == Some("AirDrop"))
}

/// Show a file in Finder.
pub fn reveal(path: &std::path::Path) {
    let _ = std::process::Command::new("open").arg("-R").arg(path).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_recognizes_modifiers_held_before_crossing() {
        let modifier_flags = |keys: &[u16]| {
            let mods = AtomicU64::new(0);
            for &hid in keys {
                set_modifier(&mods, hid, true);
            }
            mods.into_inner()
        };
        for keys in [[0xE0, 0xE2], [0xE4, 0xE6], [0xE0, 0xE6]] {
            assert!(escape_chord(0x35, modifier_flags(&keys)));
        }
        assert!(!escape_chord(0x35, modifier_flags(&[0xE0])));
        assert!(!escape_chord(0x35, modifier_flags(&[0xE2])));
        assert!(!escape_chord(0x00, modifier_flags(&[0xE0, 0xE2])));
    }

    #[test]
    fn modifier_presses_are_recognized_with_or_without_left_and_right_flags() {
        const CONTROL: u64 = 0x0004_0000;
        let (left, right) = (0xE0, 0xE4);
        assert_eq!(modifier_is_down(left, CONTROL | 0x0001), Some(true));
        assert_eq!(modifier_is_down(left, CONTROL | 0x2000), Some(false), "only the right one is still held");
        assert_eq!(modifier_is_down(right, CONTROL | 0x2000), Some(true));
        assert_eq!(modifier_is_down(left, CONTROL), Some(true), "a keyboard that sets only the shared flag");
        assert_eq!(modifier_is_down(left, 0x0002_0000), Some(false), "shift is still held");
        assert_eq!(modifier_is_down(right, 0), Some(false));
        assert_eq!(modifier_is_down(0x04, CONTROL), None);
    }

    #[test]
    fn modifier_masks_combine_keyboards_and_preserve_the_other_shift() {
        let local = AtomicU64::new(0);
        let peer = AtomicU64::new(0);
        set_modifier(&local, 0xE3, true);
        set_modifier(&peer, 0xE1, true);
        set_modifier(&peer, 0xE5, true);
        set_modifier(&peer, 0xE1, false);
        assert_eq!(local.load(Ordering::Relaxed) | peer.load(Ordering::Relaxed), 0x0012_000c);
        set_modifier(&peer, 0xE5, false);
        assert_eq!(peer.load(Ordering::Relaxed), 0);
        assert_eq!(local.load(Ordering::Relaxed), 0x0010_0008);
    }

    #[test]
    fn accents_arrive_in_one_piece() {
        assert_eq!(composed("Cotizacio\u{301}n.pdf"), "Cotizaci\u{f3}n.pdf");
    }

    #[test]
    fn only_ucu_desktops_are_excluded() {
        assert!(is_ucu_desktop(0x55c1, 0x55c1));
        assert!(!is_ucu_desktop(0x55c1, 1));
        assert!(!is_ucu_desktop(1, 0x55c1));
        assert!(!is_ucu_desktop(0, 0));
    }
}
