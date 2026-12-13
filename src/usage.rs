//! Optional aggregate counts of connected computers. A build needs a deployed receiver,
//! and the user must opt in on this computer. No identifiers or session data leave it.

use crate::config::Config;
use std::fs;
use std::process::Stdio;

const DAY: u64 = 86_400;

pub fn available() -> bool {
    #[cfg(windows)]
    if crate::packaged() {
        return false;
    }
    option_env!("MAGICINPUT_USAGE") == Some("1")
}

#[derive(Default)]
pub struct Counter {
    next: u64,
}

impl Counter {
    // Called on the status writer, never the input or network threads.
    pub fn tick(&mut self, now: u64, connected: bool) {
        if let Some(day) = self.due(now, connected, || {
            available() && Config::read().is_some_and(|c| c.share_usage)
        }) {
            // Reserve before sending. A timeout may already have incremented the counter.
            if reserve(&Config::path().with_file_name("usage-day"), day) {
                std::thread::spawn(report);
            }
        }
    }

    fn due(&mut self, now: u64, connected: bool, allowed: impl FnOnce() -> bool) -> Option<u64> {
        if !connected || now < self.next {
            return None;
        }
        let day = now / DAY;
        if !allowed() {
            self.next = now + 60;
            return None;
        }
        self.next = (day + 1) * DAY;
        Some(day)
    }
}

fn reserve(path: &std::path::Path, day: u64) -> bool {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .is_ok_and(|file| reserve_file(file, day))
}

fn reserve_file(mut file: fs::File, day: u64) -> bool {
    use std::io::{Read, Seek, Write};
    if file.try_lock().is_err() {
        return false;
    }
    let mut previous = String::new();
    let reserved = if file.read_to_string(&mut previous).is_err()
        || previous.parse::<u64>().is_ok_and(|last| last >= day)
    {
        false
    } else {
        file.rewind()
            .and_then(|_| file.set_len(0))
            .and_then(|_| write!(file, "{day}"))
            .is_ok()
    };
    // A concurrent process launch can keep a duplicate descriptor alive on macOS.
    // Release the lock explicitly, including when this day was already reserved.
    let _ = file.unlock();
    reserved
}

fn report() {
    let Some(mut curl) = crate::update::system_curl() else {
        return;
    };
    let os = if cfg!(windows) { "windows" } else { "mac" };
    let url = format!("https://usage.bullfighterstudio.com/v1/{os}");
    // No request body, redirects, cookies, custom headers or local curl preferences.
    let _ = curl
        .args([
            "-q",
            "-fs",
            "--max-time",
            "5",
            "-A",
            "MagicInput",
            "-X",
            "POST",
            &url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_count_connected_days_with_current_consent() {
        let mut counter = Counter::default();
        assert_eq!(counter.due(DAY, false, || unreachable!()), None);
        assert_eq!(counter.due(DAY, true, || false), None);
        assert_eq!(counter.due(DAY + 60, true, || true), Some(1));
        assert_eq!(counter.due(DAY + 61, true, || unreachable!()), None);
        assert_eq!(counter.due(2 * DAY, true, || false), None);
        assert_eq!(counter.due(3 * DAY, false, || true), None);
    }

    #[test]
    fn one_attempt_per_utc_day_survives_restarts_and_clock_rollback() {
        let path =
            std::env::temp_dir().join(format!("magicinput-test-{}", crate::config::new_code()));
        assert!(reserve(&path, 100));
        assert!(!reserve(&path, 100));
        assert!(!reserve(&path, 99));
        assert!(reserve(&path, 101));
        assert_eq!(fs::read_to_string(&path).unwrap(), "101");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn reservation_releases_lock_while_another_handle_is_open() {
        let path =
            std::env::temp_dir().join(format!("magicinput-test-{}", crate::config::new_code()));
        {
            // Keep a duplicate handle alive, as a concurrent process launch can do on macOS.
            let first = fs::File::create_new(&path).unwrap();
            assert!(reserve_file(first.try_clone().unwrap(), 100));
            assert!(reserve(&path, 101));

            let duplicate = fs::File::options()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap();
            assert!(!reserve_file(duplicate.try_clone().unwrap(), 101));
            assert!(reserve(&path, 102));

            duplicate.try_lock().unwrap();
            assert!(!reserve(&path, 103));
            duplicate.unlock().unwrap();
            assert!(reserve(&path, 103));
        }
        fs::remove_file(path).unwrap();
    }
}
