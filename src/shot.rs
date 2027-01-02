//! Screenshots of the computer being controlled, with the shortcuts of the one in front of you.
//! The controlled computer uses its own tools, keeps the result in Downloads and sends it along.
//! The other one keeps it where its own screenshots go and shows it in the corner (`ui/shot.rs`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use log::{info, warn};
use serde::{Deserialize, Serialize};

use crate::keymap;
use crate::platform;
use crate::proto::Purpose;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shot {
    Screen,
    Area,
    /// The tool that also records the screen.
    Video,
}

const GUI: [u16; 2] = [0xE3, 0xE7];
const SHIFT: [u16; 2] = [0xE1, 0xE5];
const DIGIT_3: u16 = 0x20;
const DIGIT_4: u16 = 0x21;
const DIGIT_5: u16 = 0x22;
const KEY_R: u16 = 0x15;
const KEY_S: u16 = 0x16;
const PRINT_SCREEN: u16 = 0x46;

/// What this key asks for together with the modifiers already `held`, on a Mac's keyboard
/// (⌘⇧3, 4 and 5) or a PC's (PrtSc, Win+Shift+S and Win+Shift+R).
pub fn shortcut(hid: u16, held: &HashSet<u16>, mac: bool) -> Option<Shot> {
    let has = |keys: [u16; 2]| keys.iter().any(|k| held.contains(k));
    if held.iter().any(|k| keymap::is_alt(*k)) {
        return None;
    }
    match hid {
        PRINT_SCREEN if !mac && !has(GUI) => Some(Shot::Screen),
        _ if !has(GUI) || !has(SHIFT) => None,
        DIGIT_3 if mac => Some(Shot::Screen),
        DIGIT_4 if mac => Some(Shot::Area),
        DIGIT_5 if mac => Some(Shot::Video),
        KEY_S if !mac => Some(Shot::Area),
        KEY_R if !mac => Some(Shot::Video),
        _ => None,
    }
}

enum Taken {
    Picture(Vec<u8>),
    /// Saved by the system's own tool.
    File(PathBuf),
}

/// The other computer asks for a screenshot of this one. Choosing an area or recording can take
/// a while; asking again starts over.
pub fn take(shot: Shot) {
    static TURN: AtomicU64 = AtomicU64::new(0);
    if cfg!(test) {
        return;
    }
    let turn = TURN.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        // The modifiers of the shortcut are on their way up.
        std::thread::sleep(Duration::from_millis(60));
        let Some(taken) = capture(shot, &|| TURN.load(Ordering::SeqCst) == turn) else { return };
        let sent = keep(taken).and_then(|path| match crate::net::running() {
            Some(net) => net.send_files(Purpose::Screenshot, &[path]),
            None => Ok(false),
        });
        match sent {
            Ok(true) => info!("Took a screenshot for the other computer"),
            Ok(false) => info!("Took a screenshot; the other computer didn't take it"),
            Err(e) => warn!("Screenshot: {e}"),
        }
    });
}

/// This computer's own copy.
fn keep(taken: Taken) -> Result<PathBuf, Box<dyn std::error::Error + Send + Sync>> {
    let dir = directories::UserDirs::new().and_then(|d| d.download_dir().map(Path::to_path_buf)).ok_or("no Downloads folder")?;
    match taken {
        Taken::Picture(png) => {
            let path = crate::net::free_path(&dir, &format!("Screenshot {}.png", local_time()));
            std::fs::write(&path, png)?;
            Ok(path)
        }
        Taken::File(from) => {
            let name = from.file_name().and_then(|n| n.to_str()).ok_or("file name isn't text")?;
            let path = crate::net::free_path(&dir, name);
            std::fs::copy(&from, &path)?;
            Ok(path)
        }
    }
}

/// Wait for the system's own tool to save something new in `dir`, and to finish writing it.
fn appears_in(dir: &Path, before: &HashSet<PathBuf>, patience: Duration, wanted: &dyn Fn() -> bool) -> Option<PathBuf> {
    let (start, mut last) = (Instant::now(), None);
    while wanted() && start.elapsed() < patience {
        std::thread::sleep(Duration::from_millis(400));
        let new = files_in(dir).into_iter().find(|p| !before.contains(p));
        let now = new.and_then(|p| Some((std::fs::metadata(&p).ok()?.len(), p)));
        match now {
            Some((size, path)) if size > 0 && last == Some((size, path.clone())) => return Some(path),
            other => last = other,
        }
    }
    None
}

fn files_in(dir: &Path) -> HashSet<PathBuf> {
    let visible = |p: &PathBuf| p.is_file() && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'));
    std::fs::read_dir(dir).map(|d| d.flatten().map(|e| e.path()).filter(visible).collect()).unwrap_or_default()
}

/// Press a shortcut of this computer's own system.
fn press(keys: &[u16]) {
    for (down, keys) in [(true, keys.to_vec()), (false, keys.iter().rev().copied().collect())] {
        for key in keys {
            platform::inject_key(key, down);
            std::thread::sleep(Duration::from_millis(12));
        }
    }
}

#[cfg(target_os = "macos")]
fn capture(shot: Shot, wanted: &dyn Fn() -> bool) -> Option<Taken> {
    // Without permission to record the screen, the system's own shortcut still works. It saves
    // once its thumbnail is gone.
    if shot == Shot::Video || !platform::may_record_screen() {
        let dir = own_folder();
        let before = files_in(&dir);
        let digit = match shot {
            Shot::Screen => DIGIT_3,
            Shot::Area => DIGIT_4,
            Shot::Video => DIGIT_5,
        };
        press(&[GUI[0], SHIFT[0], digit]);
        let patience = Duration::from_secs(if shot == Shot::Video { 3600 } else { 90 });
        return appears_in(&dir, &before, patience, wanted).map(Taken::File);
    }
    let file = std::env::temp_dir().join(format!("magicinput-{}.png", crate::config::new_id()));
    let mut cmd = Command::new("/usr/sbin/screencapture");
    cmd.arg("-x");
    if shot == Shot::Area {
        cmd.arg("-i");
    }
    let _ = cmd.arg(&file).status();
    let png = std::fs::read(&file).ok();
    let _ = std::fs::remove_file(file);
    png.map(Taken::Picture)
}

#[cfg(windows)]
fn capture(shot: Shot, wanted: &dyn Fn() -> bool) -> Option<Taken> {
    use crate::platform::{Clip, clipboard};
    match shot {
        Shot::Screen => platform::picture_of_screen().map(Taken::Picture),
        Shot::Area => {
            // The Snipping Tool copies what it takes.
            let mut before = clipboard::revision();
            press(&[GUI[0], SHIFT[0], KEY_S]);
            let start = Instant::now();
            while wanted() && start.elapsed() < Duration::from_secs(90) {
                std::thread::sleep(Duration::from_millis(60));
                if clipboard::revision() == before {
                    continue;
                }
                match clipboard::read(None) {
                    Some((_, Clip::Picture(png))) if !png.is_empty() => return Some(Taken::Picture(png)),
                    Some((revision, _)) => before = Some(revision),
                    None => {} // still being written
                }
            }
            None
        }
        Shot::Video => {
            let dir = directories::UserDirs::new()?.video_dir()?.join("Screen Recordings");
            let before = files_in(&dir);
            press(&[GUI[0], SHIFT[0], KEY_R]);
            appears_in(&dir, &before, Duration::from_secs(3600), wanted).map(Taken::File)
        }
    }
}

/// Where this computer keeps the screenshots it takes itself.
pub fn own_folder() -> PathBuf {
    let dirs = directories::UserDirs::new();
    let home = || dirs.as_ref().map(|d| d.home_dir().to_path_buf()).unwrap_or_default();
    #[cfg(target_os = "macos")]
    {
        let set = Command::new("/usr/bin/defaults").args(["read", "com.apple.screencapture", "location"]).output().ok();
        let set = set.filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
        let set = set.map(|s| s.strip_prefix("~/").map(|rest| home().join(rest)).unwrap_or_else(|| s.into()));
        set.filter(|p| p.is_dir()).unwrap_or_else(|| home().join("Desktop"))
    }
    #[cfg(windows)]
    {
        dirs.as_ref().and_then(|d| d.picture_dir()).map(Path::to_path_buf).unwrap_or_else(home).join("Screenshots")
    }
}

/// For a file name, like the Mac's own screenshots.
#[cfg(target_os = "macos")]
fn local_time() -> String {
    let out = Command::new("/bin/date").arg("+%Y-%m-%d at %H.%M.%S").output().ok();
    out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

#[cfg(windows)]
fn local_time() -> String {
    let t = unsafe {
        let mut t = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        t
    };
    format!("{}-{:02}-{:02} at {:02}.{:02}.{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_keyboard_keeps_its_own_screenshot_shortcuts() {
        let held = |keys: &[u16]| keys.iter().copied().collect::<HashSet<_>>();
        let (cmd_shift, win_shift) = (held(&[0xE3, 0xE5]), held(&[0xE7, 0xE1]));
        assert_eq!(shortcut(DIGIT_3, &cmd_shift, true), Some(Shot::Screen));
        assert_eq!(shortcut(DIGIT_4, &cmd_shift, true), Some(Shot::Area));
        assert_eq!(shortcut(DIGIT_4, &held(&[0xE0, 0xE3, 0xE1]), true), Some(Shot::Area), "with Control, too");
        assert_eq!(shortcut(DIGIT_5, &cmd_shift, true), Some(Shot::Video));
        assert_eq!(shortcut(PRINT_SCREEN, &held(&[]), false), Some(Shot::Screen));
        assert_eq!(shortcut(KEY_S, &win_shift, false), Some(Shot::Area));
        assert_eq!(shortcut(KEY_R, &win_shift, false), Some(Shot::Video));
        // Anything else types on the other computer as usual.
        assert_eq!(shortcut(DIGIT_4, &held(&[0xE3]), true), None);
        assert_eq!(shortcut(DIGIT_4, &held(&[0xE1]), true), None);
        assert_eq!(shortcut(KEY_S, &cmd_shift, true), None, "Save As");
        assert_eq!(shortcut(KEY_S, &held(&[0xE0, 0xE1]), false), None);
        assert_eq!(shortcut(DIGIT_4, &win_shift, false), None);
        assert_eq!(shortcut(PRINT_SCREEN, &held(&[0xE2]), false), None, "Alt+PrtSc");
    }

    #[test]
    fn a_recording_counts_once_it_is_finished() {
        let dir = std::env::temp_dir().join(format!("magicinput-{}", crate::config::new_id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("old.mp4"), "x").unwrap();
        let before = files_in(&dir);
        let d = dir.clone();
        let writer = std::thread::spawn(move || {
            for i in 1..4 {
                std::fs::write(d.join("new.mp4"), "x".repeat(i)).unwrap();
                std::thread::sleep(Duration::from_millis(250));
            }
        });
        let found = appears_in(&dir, &before, Duration::from_secs(5), &|| true).unwrap();
        writer.join().unwrap();
        assert_eq!((found.file_name().unwrap(), std::fs::read(&found).unwrap().len()), ("new.mp4".as_ref(), 3));
        assert!(appears_in(&dir, &files_in(&dir), Duration::from_secs(5), &|| false).is_none(), "asked again");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
