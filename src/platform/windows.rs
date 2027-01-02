//! Windows backend: low-level hooks for capture, SendInput for injection.

use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use windows_sys::Win32::Foundation::{LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, SetProcessDpiAwarenessContext};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::{MAGIC, core};
use crate::core::LocalEvent;
use crate::geom::Rect;
use crate::keymap;
use crate::proto::Button;

const MAGIC_INFO: usize = MAGIC as usize;
const LLKHF_EXTENDED_BIT: u32 = 0x01;

static GRABBED: AtomicBool = AtomicBool::new(false);
static CENTER_X: AtomicI32 = AtomicI32::new(0);
static CENTER_Y: AtomicI32 = AtomicI32::new(0);
static HIDDEN: AtomicBool = AtomicBool::new(false);
static SCROLL_REM: Mutex<(f64, f64)> = Mutex::new((0.0, 0.0));

pub mod clipboard {
    use std::borrow::Cow;

    use crate::net::files::MAX_COPY;
    use crate::platform::{Arriving, Clip};

    /// Nearby Apple devices only reach a Mac.
    pub fn offer() -> Option<u64> {
        None
    }

    pub fn fetch(_: u64) -> Option<Clip> {
        None
    }

    pub fn revision() -> Option<u64> {
        let n = unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() };
        (n != 0).then_some(u64::from(n))
    }

    pub fn read(last: Option<u64>) -> Option<(u64, Clip)> {
        let before = revision()?;
        if Some(before) == last {
            return None;
        }
        // Files first, then text, which apps like Word accompany with a picture of it.
        let mut cb = arboard::Clipboard::new().ok()?;
        let files = cb.get().file_list().ok().filter(|f| !f.is_empty()).map(Clip::Files);
        let clip = files.or_else(|| cb.get_text().ok().map(Clip::Text)).or_else(|| encode(cb.get_image().ok()?).map(Clip::Picture))?;
        let after = revision()?;
        // Rendering a delayed copy can advance the sequence. Retry that sample.
        (before == after && Some(after) != last).then_some((after, clip))
    }

    pub fn encode(image: arboard::ImageData) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        let mut png = png::Encoder::new(&mut out, image.width as u32, image.height as u32);
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        png.set_compression(png::Compression::Fast);
        png.write_header().ok()?.write_image_data(&image.bytes).ok()?;
        // Empty if it's too big to bring along.
        Some(if out.len() as u64 <= MAX_COPY { out } else { Vec::new() })
    }

    fn decode(bytes: &[u8]) -> Option<arboard::ImageData<'static>> {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        // Whatever the Mac's PNG uses (palette, grey, 16 bits), as 8-bit RGBA.
        decoder.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
        let mut reader = decoder.read_info().ok()?;
        let mut buf = vec![0; reader.output_buffer_size()?];
        let info = reader.next_frame(&mut buf).ok()?;
        buf.truncate(info.buffer_size());
        if info.color_type == png::ColorType::GrayscaleAlpha {
            buf = buf.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect();
        }
        Some(arboard::ImageData { width: info.width as usize, height: info.height as usize, bytes: Cow::Owned(buf) })
    }

    pub fn write(clip: &Clip, _: Arriving, current: &dyn Fn() -> bool) -> Option<u64> {
        // Decoding a big screenshot takes a moment: do it before taking the clipboard.
        let picture = match clip {
            Clip::Picture(png) => Some(decode(png)?),
            _ => None,
        };
        let mut cb = arboard::Clipboard::new().ok()?;
        if !current() {
            return None;
        }
        match clip {
            Clip::Text(text) => cb.set_text(text),
            Clip::Files(paths) => cb.set().file_list(paths),
            Clip::Picture(_) => cb.set_image(picture?),
        }
        .ok()?;
        revision()
    }

    #[test]
    #[ignore = "uses the real clipboard"]
    fn pictures_and_files_go_through_the_clipboard() {
        let tray = include_bytes!("../../assets/tray.png");
        let size = |png: &[u8]| decode(png).map(|i| (i.width, i.height, i.bytes.into_owned()));
        let n = write(&Clip::Picture(tray.to_vec()), Arriving::default(), &|| true).unwrap();
        assert!(read(Some(n)).is_none(), "what we put there isn't news");
        let Some((_, Clip::Picture(back))) = read(None) else { panic!("no picture") };
        assert_eq!(size(&back), size(tray));
        let file = std::env::temp_dir().join("Cotizaci\u{f3}n 1.txt");
        std::fs::write(&file, "x").unwrap();
        write(&Clip::Files(vec![file.clone()]), Arriving::default(), &|| true).unwrap();
        let Some((_, Clip::Files(files))) = read(None) else { panic!("no files") };
        assert_eq!(files[0].file_name(), file.file_name());
        std::fs::remove_file(file).unwrap();
        assert!(write(&Clip::Text("newer".into()), Arriving::default(), &|| false).is_none());
    }

    #[test]
    fn a_picture_survives_the_trip_as_a_png() {
        let bytes: Vec<u8> = (0..4 * 6).map(|i| i as u8 * 9).collect();
        let png = encode(arboard::ImageData { width: 3, height: 2, bytes: Cow::Borrowed(&bytes) }).unwrap();
        let back = decode(&png).unwrap();
        assert_eq!((back.width, back.height, back.bytes.as_ref()), (3, 2, bytes.as_slice()));
        assert_eq!(decode(include_bytes!("../../assets/tray.png")).unwrap().bytes.len() % 4, 0);
        assert!(decode(b"not a picture").is_none());
    }
}

/// The picture of whoever is signed in, or the one Windows shows for everybody else.
pub fn account_picture() -> Option<Vec<u8>> {
    let chosen = own_sid().and_then(|sid| {
        use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let key = wide(&format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\AccountPicture\Users\{sid}"));
        let mut path = [0u16; 1024];
        let mut size = size_of_val(&path) as u32;
        let e = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), wide("Image192").as_ptr(), RRF_RT_REG_SZ, null_mut(), path.as_mut_ptr().cast(), &mut size) };
        let path = String::from_utf16(path.split(|c| *c == 0).next()?).ok()?;
        if e == 0 { std::fs::read(path).ok() } else { None }
    });
    chosen.or_else(|| std::fs::read(std::path::Path::new(&std::env::var_os("ProgramData")?).join(r"Microsoft\User Account Pictures\user-192.png")).ok())
}

fn own_sid() -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut user = [0u64; 32];
        let mut size = 0;
        let ok = GetTokenInformation(token, TokenUser, user.as_mut_ptr().cast(), size_of_val(&user) as u32, &mut size);
        CloseHandle(token);
        let mut text = null_mut();
        if ok == 0 || ConvertSidToStringSidW((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut text) == 0 {
            return None;
        }
        let len = (0..200).take_while(|&i| *text.add(i) != 0).count();
        let sid = String::from_utf16(std::slice::from_raw_parts(text, len)).ok();
        LocalFree(text.cast());
        sid
    }
}

pub fn init() -> Result<(), String> {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // In case a previous run was killed while the cursor was hidden.
        SystemParametersInfoW(SPI_SETCURSORS, 0, null_mut(), 0);
    }
    Ok(())
}

pub fn run_capture() -> Result<(), String> {
    unsafe {
        let module = GetModuleHandleW(null());
        let m = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0);
        let k = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), module, 0);
        if m.is_null() || k.is_null() {
            return Err("could not install input hooks".into());
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

pub fn cleanup() {
    show_cursor();
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if code < 0 {
            return CallNextHookEx(null_mut(), code, wparam, lparam);
        }
        let info = &*(lparam as *const MSLLHOOKSTRUCT);
        if info.dwExtraInfo == MAGIC_INFO {
            return CallNextHookEx(null_mut(), code, wparam, lparam);
        }
        let hi = (info.mouseData >> 16) as u16;
        let button = |b, down| Some(LocalEvent::Button { button: b, down });
        let ev = match wparam as u32 {
            WM_MOUSEMOVE => {
                let (bx, by) = if GRABBED.load(Ordering::SeqCst) {
                    (CENTER_X.load(Ordering::SeqCst), CENTER_Y.load(Ordering::SeqCst))
                } else {
                    let mut cur = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut cur);
                    (cur.x, cur.y)
                };
                Some(LocalEvent::Move {
                    x: info.pt.x as f64,
                    y: info.pt.y as f64,
                    dx: (info.pt.x - bx) as f64,
                    dy: (info.pt.y - by) as f64,
                })
            }
            WM_LBUTTONDOWN => button(Button::Left, true),
            WM_LBUTTONUP => button(Button::Left, false),
            WM_RBUTTONDOWN => button(Button::Right, true),
            WM_RBUTTONUP => button(Button::Right, false),
            WM_MBUTTONDOWN => button(Button::Middle, true),
            WM_MBUTTONUP => button(Button::Middle, false),
            WM_XBUTTONDOWN | WM_XBUTTONUP => button(
                if hi == 1 { Button::Back } else { Button::Forward },
                wparam as u32 == WM_XBUTTONDOWN,
            ),
            WM_MOUSEWHEEL => Some(LocalEvent::Wheel { dx: 0.0, dy: hi as i16 as f64 }),
            WM_MOUSEHWHEEL => Some(LocalEvent::Wheel { dx: hi as i16 as f64, dy: 0.0 }),
            _ => None,
        };
        let swallow = match ev {
            Some(e) if info.flags & LLMHF_INJECTED != 0 => core().on_program_mouse(e),
            Some(e) => core().on_local_input(e),
            None => core().forwards_input(false),
        };
        if swallow { 1 } else { CallNextHookEx(null_mut(), code, wparam, lparam) }
    }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if code < 0 {
            return CallNextHookEx(null_mut(), code, wparam, lparam);
        }
        let info = &*(lparam as *const KBDLLHOOKSTRUCT);
        if info.dwExtraInfo == MAGIC_INFO {
            return CallNextHookEx(null_mut(), code, wparam, lparam);
        }
        let down = matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        let ext = info.flags & LLKHF_EXTENDED_BIT != 0;
        let swallow = match hid_from_hook(info.vkCode as u16, info.scanCode as u16, ext) {
            Some(hid) => core().on_local_input(LocalEvent::Key { hid, down }),
            None => core().forwards_input(true),
        };
        if swallow { 1 } else { CallNextHookEx(null_mut(), code, wparam, lparam) }
    }
}

fn hid_from_hook(vk: u16, sc: u16, ext: bool) -> Option<u16> {
    match vk {
        // Left Ctrl that Windows adds around AltGr, which is a key of its own on many layouts.
        VK_LCONTROL if sc == 0x21D => None,
        // "Fake shift" the keyboard sends around navigation keys when NumLock is on.
        _ if sc == 0x2A && ext => None,
        VK_PAUSE => Some(keymap::HID_PAUSE),
        // Input methods and remapping tools can release a modifier without a scan code.
        VK_LCONTROL => Some(0xE0),
        VK_LSHIFT => Some(0xE1),
        VK_LMENU => Some(0xE2),
        VK_LWIN => Some(0xE3),
        VK_RCONTROL => Some(0xE4),
        VK_RSHIFT => Some(0xE5),
        VK_RMENU => Some(0xE6),
        VK_RWIN => Some(0xE7),
        _ if sc == 0 => None,
        _ => keymap::hid_from_win(if ext { 0xE000 | sc } else { sc }),
    }
}

/// Pixels per logical point for pointer movement (the display scaling, e.g. 1.5 at 150%).
pub fn pointer_scale() -> f64 {
    (unsafe { GetDpiForSystem() } as f64 / 96.0).max(1.0)
}

pub fn displays() -> Vec<Rect> {
    unsafe extern "system" fn each(mon: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> windows_sys::core::BOOL {
        unsafe {
            let out = &mut *(data as *mut Vec<Rect>);
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(mon, &mut mi) != 0 {
                let r = mi.rcMonitor;
                out.push(Rect {
                    x: r.left as f64,
                    y: r.top as f64,
                    w: (r.right - r.left) as f64,
                    h: (r.bottom - r.top) as f64,
                });
            }
            1
        }
    }
    let mut out: Vec<Rect> = Vec::new();
    unsafe {
        EnumDisplayMonitors(null_mut(), null(), Some(each), &mut out as *mut _ as LPARAM);
    }
    out
}

/// Only macOS is known to stop reporting its screens while they're off.
pub fn displays_asleep() -> bool {
    false
}

pub fn cursor_position() -> (f64, f64) {
    let mut cur = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut cur) };
    (cur.x as f64, cur.y as f64)
}

pub fn warp(x: f64, y: f64) {
    unsafe {
        SetCursorPos(x as i32, y as i32);
    }
    inject_move(x, y, 0.0, 0.0);
}

/// Park and hide our cursor while input goes to the other computer.
pub fn grab_begin() {
    unsafe {
        let cx = GetSystemMetrics(SM_CXSCREEN) / 2;
        let cy = GetSystemMetrics(SM_CYSCREEN) / 2;
        CENTER_X.store(cx, Ordering::SeqCst);
        CENTER_Y.store(cy, Ordering::SeqCst);
        SetCursorPos(cx, cy);
    }
    GRABBED.store(true, Ordering::SeqCst);
    hide_cursor();
}

pub fn grab_end(x: f64, y: f64) {
    GRABBED.store(false, Ordering::SeqCst);
    unsafe {
        SetCursorPos(x as i32, y as i32);
    }
    show_cursor();
}

const CURSOR_IDS: [u32; 13] = [
    32512, 32513, 32514, 32515, 32516, 32642, 32643, 32644, 32645, 32646, 32648, 32649, 32650,
];

/// Swap every system cursor for a blank one (Windows has no "hide everywhere" call).
fn hide_cursor() {
    if HIDDEN.swap(true, Ordering::SeqCst) {
        return;
    }
    let and_mask = [0xFFu8; 128];
    let xor_mask = [0u8; 128];
    unsafe {
        let module = GetModuleHandleW(null());
        for id in CURSOR_IDS {
            let c = CreateCursor(module, 0, 0, 32, 32, and_mask.as_ptr().cast(), xor_mask.as_ptr().cast());
            // Windows takes over the cursor only if this succeeds.
            if !c.is_null() && SetSystemCursor(c, id) == 0 {
                DestroyCursor(c);
            }
        }
    }
}

fn show_cursor() {
    if HIDDEN.swap(false, Ordering::SeqCst) {
        unsafe {
            SystemParametersInfoW(SPI_SETCURSORS, 0, null_mut(), 0);
        }
    }
}

fn send(inputs: &[INPUT]) -> bool {
    unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) == inputs.len() as u32 }
}

fn mouse(dx: i32, dy: i32, data: u32, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx, dy, mouseData: data, dwFlags: flags, time: 0, dwExtraInfo: MAGIC_INFO },
        },
    }
}

pub fn inject_move(x: f64, y: f64, _dx: f64, _dy: f64) -> bool {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN) as f64;
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN) as f64;
        let vw = (GetSystemMetrics(SM_CXVIRTUALSCREEN) as f64 - 1.0).max(1.0);
        let vh = (GetSystemMetrics(SM_CYVIRTUALSCREEN) as f64 - 1.0).max(1.0);
        let nx = ((x - vx) * 65535.0 / vw).round() as i32;
        let ny = ((y - vy) * 65535.0 / vh).round() as i32;
        if !send(&[mouse(nx, ny, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK)]) {
            return false;
        }
        // A VM can confine the cursor to its window even if SendInput succeeds.
        // Respect that boundary and let the controller reclaim its own pointer.
        let mut clip = RECT::default();
        GetClipCursor(&mut clip) == 0
            || (x >= clip.left as f64 && x < clip.right as f64 && y >= clip.top as f64 && y < clip.bottom as f64)
    }
}

pub fn inject_button(button: Button, down: bool, _x: f64, _y: f64) {
    let (flags, data) = match (button, down) {
        (Button::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
        (Button::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
        (Button::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
        (Button::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
        (Button::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
        (Button::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
        (Button::Back, d) => (if d { MOUSEEVENTF_XDOWN } else { MOUSEEVENTF_XUP }, 1),
        (Button::Forward, d) => (if d { MOUSEEVENTF_XDOWN } else { MOUSEEVENTF_XUP }, 2),
    };
    send(&[mouse(0, 0, data, flags)]);
}

pub fn inject_wheel(dx: f64, dy: f64) {
    let mut rem = SCROLL_REM.lock().unwrap();
    let x = dx + rem.0;
    let y = dy + rem.1;
    let (ix, iy) = (x.trunc(), y.trunc());
    *rem = (x - ix, y - iy);
    if iy != 0.0 {
        send(&[mouse(0, 0, iy as i32 as u32, MOUSEEVENTF_WHEEL)]);
    }
    if ix != 0.0 {
        send(&[mouse(0, 0, ix as i32 as u32, MOUSEEVENTF_HWHEEL)]);
    }
}

pub fn inject_key(hid: u16, down: bool) {
    let up = if down { 0 } else { KEYEVENTF_KEYUP };
    let ki = if hid == keymap::HID_PAUSE {
        KEYBDINPUT { wVk: VK_PAUSE, wScan: 0, dwFlags: up, time: 0, dwExtraInfo: MAGIC_INFO }
    } else {
        let Some(sc) = keymap::win_from_hid(hid) else { return };
        let ext = if sc & 0xFF00 == 0xE000 { KEYEVENTF_EXTENDEDKEY } else { 0 };
        KEYBDINPUT { wVk: 0, wScan: sc & 0xFF, dwFlags: KEYEVENTF_SCANCODE | ext | up, time: 0, dwExtraInfo: MAGIC_INFO }
    };
    if !send(&[INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }]) && !down && keymap::is_modifier(hid) {
        log::warn!("Windows refused to release modifier {hid:#x}; it may stay held until it's pressed again");
    }
}

/// How long ago (ms) this computer's own keyboard or mouse was last used.
pub fn idle_ms() -> u64 {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        if GetLastInputInfo(&mut info) == 0 {
            return u64::MAX;
        }
        windows_sys::Win32::System::SystemInformation::GetTickCount().wrapping_sub(info.dwTime) as u64
    }
}

/// Nothing to remember when a button goes down: `dragging_files` can tell by itself.
pub fn note_press() {}

/// Whether something is being dragged from one program to another, as opposed to a window being
/// moved or text selected: a window of the system's own then has the mouse. What it is, files or
/// text, only shows once it's let go.
pub fn dragging_files() -> bool {
    unsafe {
        let mut info: GUITHREADINFO = std::mem::zeroed();
        info.cbSize = size_of::<GUITHREADINFO>() as u32;
        if GetGUIThreadInfo(0, &mut info) == 0 || info.hwndCapture.is_null() {
            return false;
        }
        let mut class = [0u16; 32];
        let n = GetClassNameW(info.hwndCapture, class.as_mut_ptr(), class.len() as i32);
        String::from_utf16_lossy(&class[..n.max(0) as usize]) == "CLIPBRDWNDCLASS"
    }
}

/// The screen the pointer is on, as a PNG.
pub fn picture_of_screen() -> Option<Vec<u8>> {
    use windows_sys::Win32::Graphics::Gdi::*;
    let (x, y) = cursor_position();
    let screens = displays();
    let d = screens.iter().find(|d| d.contains(x, y)).or(screens.first())?;
    let (w, h) = (d.w as i32, d.h as i32);
    let mut bytes = vec![0u8; w as usize * h as usize * 4];
    let copied = unsafe {
        let screen = GetDC(null_mut());
        let memory = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, w, h);
        let before = SelectObject(memory, bitmap);
        let drawn = BitBlt(memory, 0, 0, w, h, screen, d.x as i32, d.y as i32, SRCCOPY | CAPTUREBLT);
        SelectObject(memory, before);
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h; // from the top
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let lines = GetDIBits(memory, bitmap, 0, h as u32, bytes.as_mut_ptr().cast(), &mut info, DIB_RGB_COLORS);
        DeleteObject(bitmap);
        DeleteDC(memory);
        ReleaseDC(null_mut(), screen);
        drawn != 0 && lines == h
    };
    for p in bytes.chunks_exact_mut(4) {
        p.swap(0, 2);
        p[3] = 255;
    }
    if copied { clipboard::encode(arboard::ImageData { width: w as usize, height: h as usize, bytes: bytes.into() }) } else { None }
}

/// Names are in one piece here already (see the Mac's).
pub fn composed(name: &str) -> String {
    name.into()
}

/// Show a file in Explorer.
pub fn reveal(path: &std::path::Path) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", path.display())).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifiers_are_recognized_without_a_scan_code_but_not_the_ones_windows_makes_up() {
        assert_eq!(hid_from_hook(VK_LCONTROL, 0x1D, false), Some(0xE0));
        assert_eq!(hid_from_hook(VK_LCONTROL, 0, false), Some(0xE0));
        assert_eq!(hid_from_hook(VK_RWIN, 0, true), Some(0xE7));
        assert_eq!(hid_from_hook(VK_RSHIFT, 0x36, true), Some(0xE5));
        assert_eq!(hid_from_hook(VK_LCONTROL, 0x21D, false), None, "added around AltGr");
        assert_eq!(hid_from_hook(VK_RMENU, 0x38, true), Some(0xE6), "AltGr itself");
        assert_eq!(hid_from_hook(VK_LSHIFT, 0x2A, true), None, "fake shift");
        assert_eq!(hid_from_hook(0x41, 0x1E, false), Some(0x04));
        assert_eq!(hid_from_hook(0x41, 0, false), None);
    }
}
