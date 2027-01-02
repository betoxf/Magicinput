//! New releases. Updating has two steps, so nothing stops while someone works: get the release
//! ready, then install it and restart. `magicinput update` does both in a process of its own,
//! started by the service, which asks the other computer to do the same (`Link` in proto.rs).
//! Each computer finds, downloads and verifies its own release.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::config::Config;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Only this fixed URL can open in a browser, never the redirect returned by the check.
pub const RELEASES_URL: &str = "https://github.com/betoxf/Magicinput/releases/latest";
const TAG_URL: &str = "https://github.com/betoxf/Magicinput/releases/tag/";
const DOWNLOAD_URL: &str = "https://github.com/betoxf/Magicinput/releases/download/";
/// The release file that updates this computer.
const DOWNLOAD: &str = if cfg!(windows) { "MagicInput-Setup.exe" } else { "MagicInput-macOS.zip" };
const SUMS: &str = "SHA256SUMS.txt";
/// Who signs the Mac app. An update from anyone else is refused, and macOS keeps the
/// Accessibility and Input Monitoring permissions because the signature stays the same.
#[cfg(target_os = "macos")]
const SIGNED_BY_US: &str = "=anchor apple generic and identifier \"io.github.magicinput\" and certificate leaf[subject.OU] = \"GK29QW288K\"";
const ISSUE_URL: &str = "https://github.com/betoxf/Magicinput/issues/new";
/// How long after starting still counts as a restart, while waiting for the network.
pub const START: Duration = Duration::from_secs(600);
/// A download gets this long. Nothing takes longer, so a step that looks older was cut off.
const TIMEOUT_S: u64 = 600;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// No update under way.
    #[default]
    None,
    Downloading,
    Ready,
    Installing,
    Failed,
}

/// How far along this computer's update is, in `update.toml` next to the settings.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Progress {
    pub step: Step,
    pub version: String,
    /// When this step began (unix seconds).
    pub at: u64,
    /// Why it failed.
    pub reason: String,
}

impl Progress {
    fn path() -> PathBuf {
        Config::path().with_file_name("update.toml")
    }

    fn read() -> Progress {
        std::fs::read_to_string(Self::path()).ok().and_then(|s| toml::from_str(&s).ok()).unwrap_or_default()
    }

    fn save(step: Step, version: &str, reason: &str) {
        let p = Progress { step, version: version.into(), at: crate::license::now(), reason: reason.into() };
        if let Err(e) = std::fs::write(Self::path(), toml::to_string(&p).unwrap()) {
            eprintln!("Could not save {}: {e}", Self::path().display());
        }
    }

    /// What's left of it for a program of this version.
    fn current(mut self, installed: &str, now: u64) -> Progress {
        if !self.version.is_empty() && !newer(&self.version, installed) {
            return Progress::default(); // done
        }
        if matches!(self.step, Step::Downloading | Step::Installing) && now.saturating_sub(self.at) > TIMEOUT_S + 60 {
            self.step = Step::Failed;
        }
        self
    }
}

/// This computer's update. `None` if the Microsoft Store takes care of it.
pub fn progress() -> Option<Progress> {
    #[cfg(windows)]
    if crate::packaged() {
        return None;
    }
    Some(Progress::read().current(VERSION, crate::license::now()))
}

/// Whether this is the first start of a version the user just updated to (`Some(true)`), the
/// first one after an update that didn't work (`Some(false)`), or an ordinary one.
pub fn after_update() -> Option<bool> {
    let p = Progress::read();
    (p.step == Step::Installing || p.step == Step::Failed).then(|| p.version == VERSION)
}

/// The new version has said it's there: nothing to remember.
pub fn finished() {
    let _ = std::fs::remove_file(Progress::path());
}

/// Remove what a finished update leaves behind, once its installer is done, too.
pub fn clean_up() {
    let p = Progress::read();
    if p.step == Step::Installing && p.version != VERSION {
        // Still the old version: the installer didn't get through.
        Progress::save(Step::Failed, &p.version, "the new version didn't start");
    } else if after_update() == Some(true) {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(60));
            let _ = std::fs::remove_dir_all(folder());
            #[cfg(windows)]
            crate::service::forget_setup();
        });
    }
}

/// What the panel and the notice show, for both computers together.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", content = "version", rename_all = "snake_case")]
pub enum State {
    Store,
    Idle,
    Checking,
    Current,
    /// The check didn't work.
    Failed,
    Available(String),
    Downloading(String),
    /// Downloaded: restarting installs it.
    Ready(String),
    Restarting(String),
    UpdateFailed(String),
    /// This is the first run of a version the user just updated to.
    Updated,
}

impl State {
    /// Automatic checks can be turned off and are limited to once a day per panel process.
    pub fn can_check(&self, manual: bool, enabled: bool, last: Option<u64>, now: u64) -> bool {
        !matches!(self, Self::Store | Self::Checking)
            && (manual || (enabled && last.is_none_or(|t| now.saturating_sub(t) >= 86_400)))
    }

    /// `check`: how looking for a release went, and the `latest` one it found. `here` and
    /// `there`: each computer's version and progress; `there` only if it can update along.
    pub fn of_both(check: &Self, latest: Option<&str>, here: (&str, &Progress), there: Option<(&str, &Progress)>) -> Self {
        if *check == Self::Store {
            return Self::Store;
        }
        let at = |step| [Some(here), there].into_iter().flatten().find(|(_, p)| p.step == step);
        let version = |p: &Progress| if p.version.is_empty() { latest.unwrap_or_default().into() } else { p.version.clone() };
        // The one that's furthest behind decides: both restart together.
        if let Some((_, p)) = at(Step::Downloading) {
            Self::Downloading(version(p))
        } else if let Some((_, p)) = at(Step::Installing) {
            Self::Restarting(version(p))
        } else if let Some((_, p)) = at(Step::Ready) {
            Self::Ready(version(p))
        } else if let Some((_, p)) = at(Step::Failed) {
            Self::UpdateFailed(version(p))
        } else if let Some(latest) = latest.filter(|l| newer(l, here.0) || there.is_some_and(|(v, _)| newer(l, v))) {
            Self::Available(latest.into())
        } else {
            check.clone()
        }
    }

    /// What the small notice next to the icon says, if anything. `seen`: what the user already
    /// answered or saw in the panel. `said`: what the notice says now.
    pub fn notice(&self, seen: &Self, said: Option<&Self>) -> Option<Self> {
        match self {
            Self::Checking => said.cloned(),
            Self::Downloading(_) | Self::Restarting(_) => said.is_some().then(|| self.clone()),
            Self::Available(_) | Self::Ready(_) | Self::UpdateFailed(_) | Self::Updated if self != seen => Some(self.clone()),
            _ => None,
        }
    }
}

fn numbers(tag: &str) -> Option<[u32; 3]> {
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

/// Whether `version` is a newer release than `than`. Never for something that isn't a release.
pub fn newer(version: &str, than: &str) -> bool {
    matches!((numbers(version), numbers(than)), (Some(a), Some(b)) if a > b)
}

fn released(redirect: &str) -> Option<String> {
    let [major, minor, patch] = redirect.strip_prefix(TAG_URL).and_then(numbers)?;
    Some(format!("{major}.{minor}.{patch}"))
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

/// The newest release. Asks GitHub for the redirect only. Ignores local curl preferences and
/// never follows it.
pub fn latest() -> Option<String> {
    let sink = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let out = system_curl()?.args(["-q", "-fsSI", "--max-time", "10", "-o", sink, "-w", "%{redirect_url}", RELEASES_URL]).output().ok()?;
    if out.status.success() { released(&String::from_utf8_lossy(&out.stdout)) } else { None }
}

/// Start `magicinput update` in the background.
pub fn spawn(restart: bool) {
    if cfg!(test) {
        return;
    }
    std::thread::spawn(move || {
        // The same request is on its way to the other computer: let it leave before restarting.
        if restart {
            std::thread::sleep(Duration::from_millis(500));
        }
        let Ok(exe) = std::env::current_exe() else { return };
        let exe = if cfg!(windows) { exe.with_file_name("magicinputw.exe") } else { exe };
        let mut cmd = Command::new(exe);
        cmd.arg("update");
        if restart {
            cmd.arg("--restart");
        }
        // Of its own group: launchd also ends what the service started when it restarts it.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        if let Err(e) = cmd.status() {
            log::warn!("update: {e}");
        }
    });
}

/// `magicinput update`: get the newest release ready and, with `restart`, install it.
pub fn run(restart: bool) -> Result<String, String> {
    if progress().is_none() {
        return Err("The Microsoft Store keeps this copy up to date.".into());
    }
    let lock = std::fs::File::create(Config::path().with_file_name("update.lock")).map_err(|e| e.to_string())?;
    lock.try_lock().map_err(|_| "Another update is under way.")?;

    let before = progress().unwrap_or_default();
    let ready = before.step == Step::Ready && folder().join(DOWNLOAD).exists();
    let version = match latest() {
        Some(v) => v,
        None if ready => before.version.clone(),
        None => {
            Progress::save(Step::Failed, &before.version, "couldn't reach GitHub");
            return Err("Couldn't check for updates.".into());
        }
    };
    if !newer(&version, VERSION) {
        finished();
        return Ok(format!("MagicInput {VERSION} is the newest version."));
    }
    let result = (|| -> Result<(), String> {
        if !ready || before.version != version {
            Progress::save(Step::Downloading, &version, "");
            download(&version)?;
        }
        Progress::save(Step::Ready, &version, "");
        if restart {
            Progress::save(Step::Installing, &version, "");
            install(&version)?;
        }
        Ok(())
    })();
    match result {
        Ok(()) if restart => Ok(format!("Updated to {version}.")),
        Ok(()) => Ok(format!("MagicInput {version} is ready: run this again with --restart.")),
        Err(e) => {
            Progress::save(Step::Failed, &version, &e);
            Err(e)
        }
    }
}

/// Where a release waits for the restart.
fn folder() -> PathBuf {
    Config::path().with_file_name("update")
}

fn download(version: &str) -> Result<(), String> {
    let (dir, file) = (folder(), fetch(version, DOWNLOAD)?);
    verify(&fetch(version, SUMS)?, &file)?;
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(dir.join(DOWNLOAD), file)).map_err(|e| format!("{}: {e}", dir.display()))
}

fn fetch(version: &str, name: &str) -> Result<Vec<u8>, String> {
    let out = system_curl()
        .ok_or("curl isn't available")?
        .args(["-q", "-fsSL", "--proto", "=https", "--connect-timeout", "15", "--max-time", &TIMEOUT_S.to_string()])
        .arg(format!("{DOWNLOAD_URL}v{version}/{name}"))
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() { Ok(out.stdout) } else { Err(format!("{name}: {}", String::from_utf8_lossy(&out.stderr).trim())) }
}

/// Compare a download with the release's published checksum.
fn verify(sums: &[u8], file: &[u8]) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    let sums = String::from_utf8_lossy(sums);
    let listed = sums.lines().filter_map(|l| l.split_once("  ")).find(|(_, name)| *name == DOWNLOAD);
    let (expected, _) = listed.ok_or("the release doesn't list this download")?;
    let actual: String = Sha256::digest(file).iter().map(|b| format!("{b:02x}")).collect();
    if actual == expected { Ok(()) } else { Err("the download doesn't match the release".into()) }
}

/// Put the downloaded app in place of this one and start it.
#[cfg(target_os = "macos")]
fn install(_version: &str) -> Result<(), String> {
    // Homebrew's command is a link into the app.
    let exe = std::env::current_exe().and_then(|p| p.canonicalize()).map_err(|e| e.to_string())?;
    let app = exe.ancestors().nth(3).filter(|a| a.extension().is_some_and(|e| e == "app")).ok_or("this copy isn't an app")?;
    // Next to the app, so putting the new one in place is a rename on the same disk.
    let dir = app.with_file_name(".MagicInput-update");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let replaced = replace_app(app, &folder().join(DOWNLOAD), &dir);
    let _ = std::fs::remove_dir_all(&dir);
    replaced?;
    crate::service::restart_updated(&exe);
    Ok(())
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

/// Setup replaces the installed copy, restarts the service and its tray icon, and ends this
/// program on the way.
#[cfg(windows)]
fn install(version: &str) -> Result<(), String> {
    let setup = folder().join(DOWNLOAD);
    // It waited in a folder any program can write to, and is about to run as administrator:
    // compare it with GitHub's checksum again, and let nobody change it from then on.
    let sums = fetch(version, SUMS)?;
    let (_held, bytes) = hold(&setup).map_err(|e| e.to_string())?;
    verify(&sums, &bytes)?;
    crate::service::run_setup(&setup)
}

/// Read a file and keep it from being changed while the handle is open.
#[cfg(windows)]
fn hold(path: &Path) -> std::io::Result<(std::fs::File, Vec<u8>)> {
    use std::io::Read;
    use std::os::windows::fs::OpenOptionsExt;
    let mut file = std::fs::File::options().read(true).share_mode(1).open(path)?; // FILE_SHARE_READ
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok((file, bytes))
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
pub fn system() -> String {
    let v = Command::new("/usr/bin/sw_vers").arg("-productVersion").output().ok();
    let v = v.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    format!("macOS {v}").trim().to_string()
}

#[cfg(windows)]
pub fn system() -> String {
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
        let found = |tag: &str| released(&format!("{TAG_URL}{tag}"));
        assert_eq!(found("v0.8.10").as_deref(), Some("0.8.10"));
        assert_eq!(found("1.0.0").as_deref(), Some("1.0.0"));
        for bad in ["", "v1.0", "v1.0.0-beta", "v1.0.0.1", "v1.0.0?x", "v+1.2.3", "v1.0.0/../../evil"] {
            assert_eq!(found(bad), None);
        }
        assert_eq!(released("https://example.org/releases/tag/v9.0.0"), None);
        assert!(newer("0.8.10", "0.8.2") && newer("1.0.0", "0.8.2"));
        assert!(!newer("0.8.2", "0.8.2") && !newer("0.7.99", "0.8.2"));
        assert!(!newer("latest", "0.8.2") && !newer("9.0.0", ""));
    }

    #[test]
    fn only_the_published_download_is_installed() {
        let hash = "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881";
        let other = format!("{hash}  MagicInput.dmg\n");
        let check = |sums: String, file: &[u8]| verify(sums.as_bytes(), file);
        assert!(check(other.clone(), b"setup").is_err(), "not listed");
        assert!(check(format!("{other}{hash}  {DOWNLOAD}\n"), b"setup").is_err(), "another file");
        // printf setup | shasum -a 256
        let real = "8fb6d5f37e8055ce720bd0b1d56587f88c0071f285966ba17e72b2b12672aa73";
        assert!(check(format!("{other}{real}  {DOWNLOAD}\n"), b"setup").is_ok());
        assert!(check(format!("{other}{real}  {DOWNLOAD}\n"), b"setup ").is_err(), "changed on the way");
    }

    #[test]
    #[ignore = "downloads a real release"]
    fn a_published_release_downloads_and_checks_out() {
        let file = fetch("0.11.2", DOWNLOAD).unwrap();
        verify(&fetch("0.11.2", SUMS).unwrap(), &file).unwrap();
        assert!(fetch("0.0.0", SUMS).is_err(), "no such release");
    }

    #[cfg(windows)]
    #[test]
    fn nobody_can_swap_the_installer_once_it_is_checked() {
        let path = std::env::temp_dir().join(format!("magicinput-{}", crate::config::new_code()));
        std::fs::write(&path, "setup").unwrap();
        let (held, bytes) = hold(&path).unwrap();
        assert_eq!(bytes, b"setup");
        assert!(std::fs::write(&path, "changed").is_err());
        assert!(std::fs::remove_file(&path).is_err());
        assert!(std::fs::read(&path).is_ok(), "Windows can still run it");
        drop(held);
        std::fs::remove_file(&path).unwrap();
    }

    fn step(step: Step, version: &str) -> Progress {
        Progress { step, version: version.into(), ..Default::default() }
    }

    #[test]
    fn progress_ends_with_the_new_version_or_when_it_was_cut_off() {
        let p = |s| Progress { at: 1000, ..step(s, "1.1.0") };
        assert_eq!(p(Step::Ready).current("1.0.0", 9_999_999), p(Step::Ready), "a download waits for the restart");
        assert_eq!(p(Step::Installing).current("1.1.0", 1001), Progress::default());
        assert_eq!(p(Step::Ready).current("1.2.0", 1001), Progress::default());
        assert_eq!(p(Step::Downloading).current("1.0.0", 1300).step, Step::Downloading);
        assert_eq!(p(Step::Downloading).current("1.0.0", 1000 + TIMEOUT_S + 61).step, Step::Failed);
        assert_eq!(step(Step::Failed, "").current("1.0.0", 1), step(Step::Failed, ""), "GitHub was out of reach");
    }

    #[test]
    fn both_computers_update_and_restart_together() {
        let (none, v) = (Progress::default(), "1.1.0");
        let both = |here: &Progress, there: &Progress| State::of_both(&State::Current, Some(v), ("1.0.0", here), Some(("1.0.0", there)));
        assert_eq!(both(&none, &none), State::Available(v.into()));
        let (loading, ready) = (step(Step::Downloading, v), step(Step::Ready, v));
        assert_eq!(both(&ready, &loading), State::Downloading(v.into()), "wait for the other one");
        assert_eq!(both(&ready, &ready), State::Ready(v.into()));
        let failed = step(Step::Failed, "");
        assert_eq!(both(&ready, &failed), State::Ready(v.into()), "one can go ahead alone");
        assert_eq!(both(&none, &failed), State::UpdateFailed(v.into()));
        assert_eq!(both(&step(Step::Installing, v), &ready), State::Restarting(v.into()));

        // Only one of them is behind, and nobody to update along.
        let of = |here, there| State::of_both(&State::Current, Some(v), (here, &none), there);
        assert_eq!(of(v, Some(("1.0.0", &none))), State::Available(v.into()));
        assert_eq!(of(v, Some((v, &none))), State::Current);
        assert_eq!(of(v, None), State::Current);
        assert_eq!(of("1.0.0", None), State::Available(v.into()));
        assert_eq!(State::of_both(&State::Store, Some(v), ("1.0.0", &none), None), State::Store);
        assert_eq!(State::of_both(&State::Failed, None, (v, &none), None), State::Failed);
    }

    #[test]
    fn the_notice_speaks_up_once_per_release_and_follows_the_update() {
        let new = |v: &str| State::Available(v.into());
        let later = new("1.0.0");
        assert_eq!(new("1.0.0").notice(&later, None), None, "answered with Later");
        assert_eq!(new("1.1.0").notice(&later, None), Some(new("1.1.0")));
        assert_eq!(State::Checking.notice(&later, Some(&new("1.1.0"))), Some(new("1.1.0")), "the daily check doesn't close it");
        assert_eq!(State::Checking.notice(&later, None), None);
        let loading = State::Downloading("1.1.0".into());
        assert_eq!(loading.notice(&later, Some(&new("1.1.0"))), Some(loading.clone()));
        assert_eq!(loading.notice(&later, None), None, "started from the panel or the other computer");
        let ready = State::Ready("1.1.0".into());
        assert_eq!(ready.notice(&loading, None), Some(ready.clone()), "the panel was closed meanwhile");
        assert_eq!(ready.notice(&ready, None), None);
        let failed = State::UpdateFailed("1.1.0".into());
        assert_eq!(failed.notice(&loading, None), Some(failed.clone()));
        assert_eq!(State::Updated.notice(&later, None), Some(State::Updated));
        for quiet in [State::Idle, State::Current, State::Failed, State::Store] {
            assert_eq!(quiet.notice(&later, Some(&new("1.1.0"))), None);
        }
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
