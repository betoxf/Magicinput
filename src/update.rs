//! New releases: looking for them, and installing one when the user asks or, if they turned that
//! on, when MagicInput starts.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Only this fixed URL can open in a browser, never the redirect returned by the check.
pub const RELEASES_URL: &str = "https://github.com/betoxf/Magicinput/releases/latest";
const TAG_URL: &str = "https://github.com/betoxf/Magicinput/releases/tag/";
const DOWNLOAD_URL: &str = "https://github.com/betoxf/Magicinput/releases/download/";
/// The release file that updates this computer.
const DOWNLOAD: &str = if cfg!(windows) { "MagicInput-Setup.exe" } else { "MagicInput-macOS.zip" };
/// Who signs the Mac app. An update from anyone else is refused, and macOS keeps the
/// Accessibility and Input Monitoring permissions because the signature stays the same.
#[cfg(target_os = "macos")]
const SIGNED_BY_US: &str = "=anchor apple generic and identifier \"io.github.magicinput\" and certificate leaf[subject.OU] = \"GK29QW288K\"";
const ISSUE_URL: &str = "https://github.com/betoxf/Magicinput/issues/new";

/// How long after starting still counts as a restart, while waiting for the network.
pub const START: Duration = Duration::from_secs(600);

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(tag = "state", content = "version", rename_all = "snake_case")]
pub enum State {
    Store,
    Idle,
    Checking,
    Current,
    Available(String),
    Installing(String),
    InstallFailed(String),
    /// This is the first run of a version the user just updated to.
    Updated,
    Failed,
}

impl State {
    /// Automatic checks can be turned off and are limited to once a day per panel process.
    pub fn can_check(&self, manual: bool, enabled: bool, last: Option<u64>, now: u64) -> bool {
        !matches!(self, Self::Store | Self::Checking | Self::Installing(_))
            && (manual || (enabled && last.is_none_or(|t| now.saturating_sub(t) >= 86_400)))
    }

    /// Update on restart: only right after starting, and never under the user's hands.
    pub fn installs_at_start(&self, running: Duration, in_use: bool) -> bool {
        matches!(self, Self::Available(_)) && running < START && !in_use
    }

    /// What the small notice next to the icon says, if anything. `seen`: what the user already
    /// answered or saw in the panel. `said`: what the notice says now.
    pub fn notice(&self, seen: &Self, said: Option<&Self>) -> Option<Self> {
        match self {
            Self::Checking => said.cloned(),
            Self::Installing(_) => said.is_some().then(|| self.clone()),
            Self::Available(_) | Self::InstallFailed(_) | Self::Updated if self != seen => Some(self.clone()),
            _ => None,
        }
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

/// Download a release and install it over this copy. On Windows, Setup closes this program; on a
/// Mac the caller starts the new one (`service::restart_updated`).
pub fn install(version: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let (app, dir) = {
        let app = installed_app().ok_or("this copy isn't an app")?;
        // Next to the app, so putting the new one in place is a rename on the same disk.
        let dir = app.with_file_name(".MagicInput-update");
        (app, dir)
    };
    #[cfg(windows)]
    let dir = download_dir();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let result = download(version, &dir).and_then(|(file, _held)| {
        #[cfg(target_os = "macos")]
        return replace_app(&app, &file, &dir);
        #[cfg(windows)]
        return run_setup(&file);
    });
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// Get this computer's release file and compare it with the release's published checksum. While
/// the returned file stays open, Windows doesn't let anyone change it.
fn download(version: &str, dir: &Path) -> Result<(PathBuf, std::fs::File), String> {
    use std::io::Read;
    let sums = dir.join("SHA256SUMS.txt");
    let file = dir.join(DOWNLOAD);
    fetch(version, "SHA256SUMS.txt", &sums)?;
    fetch(version, DOWNLOAD, &file)?;
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 1); // FILE_SHARE_READ
    let mut held = options.open(&file).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    held.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    verify(&std::fs::read_to_string(sums).map_err(|e| e.to_string())?, &bytes)?;
    Ok((file, held))
}

fn fetch(version: &str, name: &str, to: &Path) -> Result<(), String> {
    let out = system_curl()
        .ok_or("curl isn't available")?
        .args(["-q", "-fsSL", "--proto", "=https", "--connect-timeout", "15", "--max-time", "600", "-o"])
        .arg(to)
        .arg(format!("{DOWNLOAD_URL}v{version}/{name}"))
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() { Ok(()) } else { Err(format!("{name}: {}", String::from_utf8_lossy(&out.stderr).trim())) }
}

fn verify(sums: &str, file: &[u8]) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    let listed = sums.lines().filter_map(|l| l.split_once("  ")).find(|(_, name)| *name == DOWNLOAD);
    let (expected, _) = listed.ok_or("the release doesn't list this download")?;
    let actual: String = Sha256::digest(file).iter().map(|b| format!("{b:02x}")).collect();
    if actual == expected { Ok(()) } else { Err("the download doesn't match the release".into()) }
}

/// The app bundle this program runs from.
#[cfg(target_os = "macos")]
fn installed_app() -> Option<PathBuf> {
    // Homebrew's command is a link into the app.
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let app = exe.ancestors().nth(3)?;
    (app.extension()? == "app").then(|| app.to_path_buf())
}

#[cfg(target_os = "macos")]
fn replace_app(app: &Path, zip: &Path, dir: &Path) -> Result<(), String> {
    let run = |cmd: &mut Command| match cmd.output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
        Err(e) => Err(e.to_string()),
    };
    run(Command::new("/usr/bin/ditto").args(["-x", "-k"]).arg(zip).arg(dir))?;
    let new = dir.join("MagicInput.app");
    run(Command::new("/usr/bin/codesign").args(["--verify", "--strict", "--deep", "-R", SIGNED_BY_US]).arg(&new))?;
    let old = dir.join("Previous.app");
    std::fs::rename(app, &old).map_err(|e| e.to_string())?;
    std::fs::rename(&new, app).map_err(|e| {
        let _ = std::fs::rename(&old, app);
        e.to_string()
    })
}

#[cfg(windows)]
fn download_dir() -> PathBuf {
    std::env::temp_dir().join("MagicInput-update")
}

/// Setup replaces the installed copy, restarts the service and its tray icon, and ends this
/// program on the way, so this only returns if it couldn't.
#[cfg(windows)]
fn run_setup(setup: &Path) -> Result<(), String> {
    match crate::service::run_elevated(setup, "/S")? {
        0 => Ok(()),
        code => Err(format!("Setup failed ({code})")),
    }
}

/// A new bug report on GitHub, with this computer's MagicInput and system versions filled in.
/// Nothing else (no names, pairing code or logs) goes into the link.
pub fn report_url() -> String {
    format!(
        "{ISSUE_URL}?template=bug_report.yml&version={}&systems={}",
        encode(env!("CARGO_PKG_VERSION")),
        encode(&system())
    )
}

#[cfg(target_os = "macos")]
fn system() -> String {
    let v = Command::new("/usr/bin/sw_vers").arg("-productVersion").output().ok();
    let v = v.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    format!("macOS {v}").trim().to_string()
}

#[cfg(windows)]
fn system() -> String {
    use std::os::windows::process::CommandExt;
    // "Microsoft Windows [Version 10.0.22631.4317]"
    let out = Command::new("cmd").args(["/c", "ver"]).creation_flags(0x0800_0000).output().ok();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let build: String = text.chars().filter(|c| c.is_ascii_digit() || *c == '.').collect();
    let build = build.trim_matches('.');
    // Windows 11 still reports 10.0; builds from 22000 on are Windows 11.
    let name = match build.split('.').nth(2).and_then(|b| b.parse::<u32>().ok()) {
        Some(b) if b >= 22000 => "Windows 11",
        Some(_) => "Windows 10",
        None => "Windows",
    };
    if build.is_empty() { name.into() } else { format!("{name} ({build})") }
}

/// Percent-encode a query value.
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_link_carries_only_versions() {
        let url = report_url();
        assert!(url.starts_with("https://github.com/betoxf/Magicinput/issues/new?template=bug_report.yml&version="));
        assert!(url.contains(&format!("version={}", env!("CARGO_PKG_VERSION"))));
        assert_eq!(encode("macOS 15.5 & more"), "macOS%2015.5%20%26%20more");
    }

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
    fn only_the_published_download_is_installed() {
        let hash = "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881";
        let other = format!("{hash}  MagicInput.dmg\n");
        assert!(verify(&other, b"setup").is_err(), "not listed");
        assert!(verify(&format!("{other}{hash}  {DOWNLOAD}\n"), b"setup").is_err(), "another file");
        // printf setup | shasum -a 256
        let real = "8fb6d5f37e8055ce720bd0b1d56587f88c0071f285966ba17e72b2b12672aa73";
        assert!(verify(&format!("{other}{real}  {DOWNLOAD}\n"), b"setup").is_ok());
        assert!(verify(&format!("{other}{real}  {DOWNLOAD}\n"), b"setup ").is_err(), "changed on the way");
    }

    #[test]
    #[ignore = "downloads a real release"]
    fn a_published_release_downloads_and_checks_out() {
        let dir = std::env::temp_dir().join(format!("magicinput-{}", crate::config::new_code()));
        std::fs::create_dir(&dir).unwrap();
        let (file, held) = download("0.11.2", &dir).unwrap();
        if cfg!(windows) {
            assert!(std::fs::write(&file, "changed").is_err(), "nobody can swap it before Setup runs");
        }
        drop(held);
        assert!(download("0.0.0", &dir).is_err(), "no such release");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_notice_speaks_up_once_per_release_and_follows_the_update() {
        let new = |v: &str| State::Available(v.into());
        let later = new("1.0.0");
        assert_eq!(new("1.0.0").notice(&later, None), None, "answered with Later");
        assert_eq!(new("1.1.0").notice(&later, None), Some(new("1.1.0")));
        assert_eq!(State::Checking.notice(&later, Some(&new("1.1.0"))), Some(new("1.1.0")), "the daily check doesn't close it");
        assert_eq!(State::Checking.notice(&later, None), None);
        let installing = State::Installing("1.1.0".into());
        assert_eq!(installing.notice(&later, Some(&new("1.1.0"))), Some(installing.clone()));
        assert_eq!(installing.notice(&later, None), None, "started from the panel");
        let failed = State::InstallFailed("1.1.0".into());
        assert_eq!(failed.notice(&installing, None), Some(failed.clone()), "the panel was closed meanwhile");
        assert_eq!(failed.notice(&failed, None), None);
        assert_eq!(State::Updated.notice(&later, None), Some(State::Updated));
        for quiet in [State::Idle, State::Current, State::Failed, State::Store] {
            assert_eq!(quiet.notice(&later, Some(&new("1.1.0"))), None);
        }
    }

    #[test]
    fn update_on_restart_waits_for_the_next_one_if_it_would_interrupt() {
        let new = State::Available("1.1.0".into());
        let minute = Duration::from_secs(60);
        assert!(new.installs_at_start(minute, false));
        assert!(!new.installs_at_start(minute, true), "the other computer is being used");
        assert!(!new.installs_at_start(START, false), "released while running");
        assert!(!State::Current.installs_at_start(minute, false));
        assert!(!State::InstallFailed("1.1.0".into()).installs_at_start(minute, false));
    }

    #[test]
    fn manual_checks_bypass_the_schedule_but_never_overlap_or_run_for_store_installs() {
        assert!(!State::Idle.can_check(false, false, None, 0));
        assert!(State::Idle.can_check(false, true, None, 0));
        assert!(!State::Current.can_check(false, true, Some(100), 86_499));
        assert!(State::Current.can_check(false, true, Some(100), 86_500));
        assert!(State::Failed.can_check(true, false, Some(100), 101));
        for state in [State::Store, State::Checking, State::Installing("1.0.0".into())] {
            assert!(!state.can_check(true, true, None, 0));
            assert!(!state.can_check(false, true, None, 0));
        }
    }
}
