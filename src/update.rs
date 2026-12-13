//! Release notices for the settings panel. No downloads or installs in the background.

use std::process::Command;

/// Only this fixed URL can open in a browser, never the redirect returned by the check.
pub const RELEASES_URL: &str = "https://github.com/betoxf/Magicinput/releases/latest";
const TAG_URL: &str = "https://github.com/betoxf/Magicinput/releases/tag/";

#[derive(Debug, PartialEq, serde::Serialize)]
#[serde(tag = "state", content = "version", rename_all = "snake_case")]
pub enum State {
    Store,
    Idle,
    Checking,
    Current,
    Available(String),
    Failed,
}

impl State {
    /// Automatic checks are opt-in and limited to once a day per panel process.
    pub fn can_check(&self, manual: bool, enabled: bool, last: Option<u64>, now: u64) -> bool {
        !matches!(self, Self::Store | Self::Checking)
            && (manual || (enabled && last.is_none_or(|t| now.saturating_sub(t) >= 86_400)))
    }
}

fn version(tag: &str) -> Option<[u32; 3]> {
    let mut parts = tag.strip_prefix('v').unwrap_or(tag).split('.');
    let mut numbers = [0; 3];
    for n in &mut numbers {
        let part = parts.next()?;
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *n = part.parse().ok()?;
    }
    parts.next().is_none().then_some(numbers)
}

fn compare(installed: &str, redirect: &str) -> State {
    let Some(latest) = redirect.strip_prefix(TAG_URL).and_then(version) else { return State::Failed };
    let Some(current) = version(installed) else { return State::Failed };
    if latest > current {
        let [major, minor, patch] = latest;
        State::Available(format!("{major}.{minor}.{patch}"))
    } else {
        State::Current
    }
}

/// Use the system client even when another executable is on the search path.
pub(crate) fn system_curl() -> Option<Command> {
    #[cfg(target_os = "macos")]
    let cmd = Command::new("/usr/bin/curl");
    #[cfg(windows)]
    let cmd = {
        use std::os::windows::process::CommandExt;
        let root = std::env::var_os("SystemRoot")?;
        let mut cmd = Command::new(std::path::PathBuf::from(root).join("System32/curl.exe"));
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        cmd
    };
    Some(cmd)
}

/// Ask GitHub for the redirect only. Ignore local curl preferences and never follow it.
pub fn check() -> State {
    let Some(mut cmd) = system_curl() else { return State::Failed };
    let sink = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let result = cmd.args(["-q", "-fsSI", "--max-time", "10", "-o", sink, "-w", "%{redirect_url}", RELEASES_URL]).output();
    match result {
        Ok(out) if out.status.success() => compare(env!("CARGO_PKG_VERSION"), &String::from_utf8_lossy(&out.stdout)),
        _ => State::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_newer_stable_releases_are_offered() {
        let check = |tag| compare("0.8.2", &format!("{TAG_URL}{tag}"));
        assert_eq!(check("v0.8.10"), State::Available("0.8.10".into()));
        assert_eq!(check("1.0.0"), State::Available("1.0.0".into()));
        assert_eq!(check("v0.8.2"), State::Current);
        assert_eq!(check("0.7.99"), State::Current);
        for bad in ["", "v1.0", "v1.0.0-beta", "v1.0.0.1", "v1.0.0?x", "v+1.2.3"] {
            assert_eq!(check(bad), State::Failed);
        }
        assert_eq!(compare("0.8.2", "https://example.org/releases/tag/v9.0.0"), State::Failed);
        assert_eq!(compare("0.8.2", ""), State::Failed);
    }

    #[test]
    fn manual_checks_bypass_the_schedule_but_never_overlap_or_run_for_store_installs() {
        assert!(!State::Idle.can_check(false, false, None, 0));
        assert!(State::Idle.can_check(false, true, None, 0));
        assert!(!State::Current.can_check(false, true, Some(100), 86_499));
        assert!(State::Current.can_check(false, true, Some(100), 86_500));
        assert!(State::Failed.can_check(true, false, Some(100), 101));
        for state in [State::Store, State::Checking] {
            assert!(!state.can_check(true, true, None, 0));
            assert!(!state.can_check(false, true, None, 0));
        }
    }
}
