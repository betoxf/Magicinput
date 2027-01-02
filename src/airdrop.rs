//! AirDrop relay (Mac): files AirDropped to this Mac move on to the other computer's Downloads
//! folder when that's where you're working (`airdrop` in the config: auto, always or never).
//!
//! AirDrop always saves into ~/Downloads and marks the file as coming from `sharingd`. We watch
//! for new files with that mark, wait until they stop growing, then offer them to the other
//! computer; once it has saved one, the copy here is removed. Files that stay show up in the
//! corner, where a click still sends them on.

use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use log::{info, warn};

use crate::config::{AirDrop, Config};
use crate::core::Core;
use crate::net::Net;
use crate::proto::{Os, Purpose};

/// A new file that hasn't shown the AirDrop mark by then isn't an AirDrop.
const MARK_WAIT: Duration = Duration::from_secs(60);

/// A new file in Downloads, until it's known whether it's a finished AirDrop.
struct Arrival {
    since: Instant,
    size: u64,
    /// Checks in a row its size stayed the same.
    steady: u32,
}

pub fn watch(core: &'static Core, net: Arc<Net>) {
    let Some(dir) = directories::UserDirs::new().and_then(|d| d.download_dir().map(Path::to_path_buf)) else { return };
    let mut seen: Option<HashSet<PathBuf>> = None;
    let mut arrivals: HashMap<PathBuf, Arrival> = HashMap::new();
    let mut dir_changed: Option<SystemTime> = None;
    let mut warned = false;
    let mut ready: Vec<PathBuf> = Vec::new();
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let changed = std::fs::metadata(&dir).and_then(|m| m.modified()).ok();
        if changed != dir_changed || seen.is_none() {
            let entries = match std::fs::read_dir(&dir) {
                Ok(rd) => rd.flatten().map(|e| e.path()).collect::<HashSet<_>>(),
                Err(e) => {
                    if !warned {
                        warn!("Can't read {} for AirDrops ({e}): allow MagicInput to access the Downloads folder", dir.display());
                        warned = true;
                    }
                    continue;
                }
            };
            dir_changed = changed;
            // Files that were there before we started stay put; only new arrivals move.
            if let Some(seen) = &seen {
                for p in entries.difference(seen) {
                    arrivals.insert(p.clone(), Arrival { since: Instant::now(), size: u64::MAX, steady: 0 });
                }
            }
            seen = Some(entries);
        }

        // Photos sent together also move on together.
        let mut more = false;
        arrivals.retain(|p, a| {
            let Some(size) = std::fs::metadata(p).ok().filter(|m| m.is_file()).map(|m| m.len()) else { return false };
            if !airdropped(p) {
                return a.since.elapsed() < MARK_WAIT;
            }
            a.steady = if size == a.size { a.steady + 1 } else { 0 };
            a.size = size;
            if a.steady >= 2 {
                ready.push(p.clone());
                return false;
            }
            more = true;
            true
        });
        if more || ready.is_empty() {
            continue;
        }

        let ready = std::mem::take(&mut ready);
        let setting = Config::read().map(|c| if c.paused { AirDrop::Never } else { c.airdrop }).unwrap_or_default();
        let force = offer(setting, core.peer_os(), core.using_peer());
        if force == Some(true) && core.linked() {
            match net.send_files(if core.peer_has("0.13.0") { Purpose::AirDropped } else { Purpose::Drop }, &ready) {
                Ok(true) => {
                    info!("{} AirDropped file(s) moved to the other computer's Downloads", ready.len());
                    for p in &ready {
                        if let Err(e) = std::fs::remove_file(p) {
                            warn!("Couldn't remove an AirDropped file here after sending it: {e}");
                        }
                    }
                }
                other => {
                    warn!("Couldn't send {} AirDropped file(s) to the other computer ({other:?}); they stay on this Mac", ready.len());
                    crate::ui::airdrop_stays(&ready);
                }
            }
            continue;
        }
        let mut stay = Vec::new();
        for p in ready {
            let Some(force) = force else {
                stay.push(p);
                continue;
            };
            let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
            match net.send_file(&p, force) {
                Ok(true) => {
                    info!("AirDrop {name} moved to the other computer's Downloads");
                    if let Err(e) = std::fs::remove_file(&p) {
                        warn!("Couldn't remove {name} here after sending it: {e}");
                    }
                }
                Ok(false) => {
                    info!("AirDrop {name} stays on this Mac");
                    stay.push(p);
                }
                Err(e) => {
                    warn!("Couldn't send AirDrop {name} to the other computer ({e}); it stays on this Mac");
                    stay.push(p);
                }
            }
        }
        // Sent from a phone, they may have been meant for the PC all the same.
        if setting == AirDrop::Auto && core.peer_os() == Some(Os::Windows) && !stay.is_empty() {
            crate::ui::airdrop_stays(&stay);
        }
    }
}

/// Whether to offer an AirDropped file to the other computer, and if so whether it must take it
/// (`Some(true)`) or only if it was used more recently (`Some(false)`). `None`: it stays here.
///
/// In `Auto`, files move on only to a PC: a Mac can receive AirDrop itself, so a file sent to
/// this Mac was meant for it.
fn offer(setting: AirDrop, peer_os: Option<Os>, using_peer: Option<bool>) -> Option<bool> {
    match setting {
        AirDrop::Never => None,
        AirDrop::Always => Some(true),
        AirDrop::Auto if peer_os == Some(Os::Mac) => None,
        AirDrop::Auto => match using_peer {
            Some(false) => None,
            Some(true) => Some(true),
            // The other computer takes it if it was used more recently.
            None => Some(false),
        },
    }
}

/// The file was saved by AirDrop (its quarantine mark names `sharingd`).
pub fn airdropped(path: &Path) -> bool {
    unsafe extern "C" {
        fn getxattr(path: *const i8, name: *const i8, value: *mut u8, size: usize, position: u32, options: i32) -> isize;
    }
    let Ok(p) = CString::new(path.as_os_str().as_bytes()) else { return false };
    let mut buf = [0u8; 256];
    let n = unsafe { getxattr(p.as_ptr(), c"com.apple.quarantine".as_ptr(), buf.as_mut_ptr(), buf.len(), 0, 0) };
    n > 0 && String::from_utf8_lossy(&buf[..n as usize]).split(';').nth(2) == Some("sharingd")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_moves_airdrops_on_to_a_pc_but_not_to_another_mac() {
        assert_eq!(offer(AirDrop::Auto, Some(Os::Windows), Some(true)), Some(true));
        assert_eq!(offer(AirDrop::Auto, Some(Os::Windows), None), Some(false));
        assert_eq!(offer(AirDrop::Auto, Some(Os::Windows), Some(false)), None);
        assert_eq!(offer(AirDrop::Auto, Some(Os::Mac), Some(true)), None, "the other Mac takes AirDrops itself");
        assert_eq!(offer(AirDrop::Always, Some(Os::Mac), None), Some(true));
        assert_eq!(offer(AirDrop::Never, Some(Os::Windows), Some(true)), None);
    }
}
