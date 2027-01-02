use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::geom::{self, Placement, Rect};
use crate::proto::{Inputs, Setting, Side};

/// Where the other computer's screen sits, as arranged in the settings window. It's kept in the
/// coordinates of the computer it was arranged on (`owner`); the other one mirrors it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Layout {
    pub side: Side,
    pub offset: f64,
    pub length: f64,
    /// Id of the computer whose screen coordinates these are.
    pub owner: String,
    /// That computer's screens (logical units) when it was arranged.
    pub owner_screens: Vec<Rect>,
}

impl Layout {
    /// Resolve both sides against the owner's current displays. Older saved arrangements
    /// can include an agent desktop which used to be the only screen touching this edge.
    pub fn placement_here(&self, id: &str, mine: &[Rect], peer: &[Rect]) -> Option<Placement> {
        let local = self.owner == id;
        let owner = if local { mine } else if peer.is_empty() { &self.owner_screens } else { peer };
        let mut p = Placement { side: self.side, offset: self.offset, length: self.length };
        let touches = |r: &Rect| {
            let (start, length) = geom::along_extent(r, p.side);
            p.offset < start + length && p.offset + p.length > start
        };
        if !owner.iter().any(touches) {
            // Keep the saved side and fit the crossing back to the main display, without
            // overwriting the user's layout when a screen is temporarily unavailable.
            let main = owner.iter().find(|r| r.contains(0.0, 0.0)).or_else(|| owner.first())?;
            let (start, length) = geom::along_extent(main, p.side);
            let end_aligned = start + length - p.length;
            p.offset = if p.offset < start { start.min(end_aligned) } else { start.max(end_aligned) };
        }
        if local {
            Some(p)
        } else {
            Some(p.mirrored(&geom::union(owner)?, &geom::union(mine)?))
        }
    }
}

/// Where files AirDropped to this Mac go.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum AirDrop {
    /// To the computer you were working on: they move to the other computer's Downloads folder
    /// when that's the one you used last. Only to a PC: between two Macs they stay put.
    #[default]
    Auto,
    /// Always to the other computer.
    Always,
    /// They stay on this Mac.
    Never,
}

pub const DEFAULT_PORT: u16 = 24842;
const CODE_ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";

/// A one-shot panel command. The service changes the ticket after applying it, on
/// emergency return and on disconnect, so a saved command can never grab input later.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct InputRequest {
    pub ticket: String,
    pub send: Inputs,
    pub return_all: bool,
}

/// The panel asks the service to update both computers, or to restart them into the update.
/// Only a change while the service runs counts, so a saved request never repeats.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct UpdateRequest {
    pub restart: bool,
    pub at: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    /// Friendly name shown on the other computer.
    pub name: String,
    /// Random id, unique per computer.
    pub id: String,
    /// Fingerprint of the computer `id` was made on (Mac only). A config copied to another Mac
    /// (Migration Assistant, a restored backup) gets a new id there, or the two would ignore
    /// each other as "itself".
    pub machine: String,
    /// Pairing code; both computers must have the same one.
    pub code: String,
    /// Where the other computer's screen is, relative to this one.
    pub peer_side: Option<Side>,
    /// Fixed address of the other computer ("192.168.1.20" or "host:port") if auto-discovery fails.
    pub peer_addr: Option<String>,
    pub port: u16,
    /// Swap Ctrl and Cmd/Win between Mac and Windows so Cmd+C copies on the PC (and Ctrl+C on the Mac).
    pub swap_ctrl_cmd: bool,
    /// Multiplier for pointer movement arriving from the other computer.
    pub mouse_speed: f64,
    /// Multiplier for scrolling arriving from the other computer.
    pub scroll_speed: f64,
    /// Share copied text between the computers.
    pub clipboard: bool,
    /// Show the icon in the menu bar (Mac) / notification area (Windows).
    pub show_tray: bool,
    /// List UCU desktops separately in the Mac panel. They never participate in sharing.
    pub show_agent_screens: bool,
    /// Check GitHub for releases once a day and tell the user. Manual checks work either way.
    pub check_updates: bool,
    /// Install a new release when MagicInput starts (at sign-in), instead of only telling.
    pub auto_update: bool,
    /// The release the user said "Later" to; only a newer one brings the notice back.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub update_later: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_request: Option<UpdateRequest>,
    /// Connected, but everything stays on its own computer until either one resumes.
    pub paused: bool,
    /// When each setting of the pair was last changed (unix ms), so both keep the newest.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub shared_at: BTreeMap<Setting, u64>,
    /// Hide the local, dismissible link to other studio apps.
    pub hide_studio_apps: bool,
    /// Send a daily platform count when connected, only in builds with a receiver.
    pub share_usage: bool,
    /// The keyboard follows the last click: after clicking with one computer's own mouse,
    /// the other computer's keyboard types there too (unless this one has its own keyboard).
    /// It also follows a pointer that crosses back over the edge, whoever has a keyboard.
    pub keyboard_follows_click: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_request: Option<InputRequest>,
    /// This computer's own keyboard has been used, so clicking here never borrows the other
    /// computer's keyboard: each keyboard types on its own computer until the pointer crosses.
    pub has_keyboard: bool,
    /// Where files AirDropped to this Mac go (Mac only).
    pub airdrop: AirDrop,
    /// The Apple Account (as a hash) whose devices see the PC in AirDrop (Mac only).
    pub airdrop_account: Option<String>,
    /// Those of them that may send to the PC without asking, as hashes of what only they know.
    pub airdrop_devices: Vec<String>,
    /// Arrangement from the settings window; `None` = auto / `peer_side`.
    pub layout: Option<Layout>,
    /// When `layout` last changed (unix ms), so both computers keep the newest.
    pub layout_time: u64,
    /// Business license key from the download page at bullfighterstudio.com.
    pub license: String,
    /// When a subscription key was last refreshed (unix seconds).
    pub license_checked: u64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            name: hostname(),
            id: new_id(),
            // Filled in when the service starts (`claim_machine`).
            machine: String::new(),
            code: String::new(),
            peer_side: None,
            peer_addr: None,
            port: DEFAULT_PORT,
            swap_ctrl_cmd: true,
            mouse_speed: 1.0,
            scroll_speed: 1.0,
            clipboard: true,
            show_tray: false,
            show_agent_screens: false,
            check_updates: true,
            auto_update: false,
            update_later: String::new(),
            update_request: None,
            paused: false,
            shared_at: BTreeMap::new(),
            hide_studio_apps: false,
            share_usage: false,
            keyboard_follows_click: true,
            input_request: None,
            has_keyboard: false,
            airdrop: AirDrop::Auto,
            airdrop_account: None,
            airdrop_devices: Vec::new(),
            layout: None,
            layout_time: 0,
            license: String::new(),
            license_checked: 0,
        }
    }
}

impl Config {
    pub fn path() -> PathBuf {
        directories::ProjectDirs::from("", "", "magicinput")
            .map(|d| d.config_dir().to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."))
            .join("config.toml")
    }

    /// Like `load`, but `None` if the file is missing or unreadable (never writes).
    pub fn read() -> Option<Config> {
        toml::from_str(&std::fs::read_to_string(Self::path()).ok()?).ok()
    }

    pub fn load() -> Config {
        let path = Self::path();
        match std::fs::read_to_string(&path) {
            Ok(s) => toml::from_str(&s).unwrap_or_else(|e| {
                eprintln!("Ignoring invalid {}: {e}", path.display());
                Config::default()
            }),
            Err(_) => {
                let c = Config::default();
                c.save();
                c
            }
        }
    }

    pub fn save(&self) {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // In one step: the panel and the service both read and write this file.
        let new = path.with_extension(format!("{}.tmp", std::process::id()));
        let saved = std::fs::write(&new, toml::to_string_pretty(self).unwrap()).and_then(|()| std::fs::rename(&new, &path));
        if let Err(e) = saved {
            let _ = std::fs::remove_file(&new);
            eprintln!("Could not save {}: {e}", path.display());
        }
    }

    fn shared(&mut self, setting: Setting) -> &mut bool {
        match setting {
            Setting::Paused => &mut self.paused,
            Setting::Clipboard => &mut self.clipboard,
            Setting::SwapCtrlCmd => &mut self.swap_ctrl_cmd,
            Setting::CheckUpdates => &mut self.check_updates,
            Setting::AutoUpdate => &mut self.auto_update,
        }
    }

    /// Change a setting of the pair on this computer.
    pub fn set_shared(&mut self, setting: Setting, on: bool) {
        *self.shared(setting) = on;
        // Newer than the change it replaces, even if the other computer's clock runs ahead.
        let at = self.shared_at.entry(setting).or_default();
        *at = now_ms().max(*at + 1);
    }

    /// The settings of the pair that were ever changed. One that wasn't stays as it is on each.
    pub fn shared_settings(&self) -> Vec<(Setting, bool, u64)> {
        let mut c = self.clone();
        self.shared_at.iter().map(|(&s, &at)| (s, *c.shared(s), at)).collect()
    }

    /// Take over the other computer's newer changes. Whether there were any.
    pub fn adopt_shared(&mut self, theirs: &[(Setting, bool, u64)]) -> bool {
        let mut changed = false;
        for &(setting, on, at) in theirs {
            if at > self.shared_at.get(&setting).copied().unwrap_or(0) {
                self.shared_at.insert(setting, at);
                *self.shared(setting) = on;
                changed = true;
            }
        }
        changed
    }

    /// Give this computer its own id if the config was made on another computer (see `machine`).
    /// Returns whether it changed; the caller saves.
    pub fn claim_machine(&mut self) -> bool {
        let Some(here) = machine_fingerprint() else { return false };
        self.adopt_machine(here)
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn adopt_machine(&mut self, here: String) -> bool {
        if self.machine == here {
            return false;
        }
        // First start of a version that records it: keep the id (the other computer knows it).
        if self.machine.is_empty() {
            self.machine = here;
            return true;
        }
        let old = std::mem::replace(&mut self.id, new_id());
        self.machine = here;
        self.share_usage = false;
        // An arrangement made here keeps pointing at this computer.
        if let Some(l) = self.layout.as_mut().filter(|l| l.owner == old) {
            l.owner = self.id.clone();
        }
        true
    }

}

pub fn new_code() -> String {
    let s = random_string(8, CODE_ALPHABET);
    format!("{}-{}", &s[..4], &s[4..])
}

/// Uppercase, drop separators and map look-alike characters so codes are easy to type.
pub fn normalize_code(code: &str) -> String {
    code.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect()
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn new_id() -> String {
    random_string(12, b"abcdefghijklmnopqrstuvwxyz0123456789")
}

/// A short fingerprint of this Mac's hardware UUID (hashed, so the config never holds the UUID).
#[cfg(target_os = "macos")]
fn machine_fingerprint() -> Option<String> {
    let out = std::process::Command::new("/usr/sbin/ioreg").args(["-rd1", "-c", "IOPlatformExpertDevice"]).output().ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let uuid = text.lines().find(|l| l.contains("\"IOPlatformUUID\""))?.split('"').nth(3)?.to_string();
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(format!("magicinput/v1/machine/{uuid}"));
    Some(h[..8].iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(not(target_os = "macos"))]
fn machine_fingerprint() -> Option<String> {
    None
}

fn random_string(len: usize, alphabet: &[u8]) -> String {
    let mut out = String::with_capacity(len);
    let mut buf = [0u8; 32];
    while out.len() < len {
        getrandom::fill(&mut buf).expect("no system randomness");
        out.extend(buf.iter().filter_map(|&b| pick(b, alphabet)).take(len - out.len()));
    }
    out
}

/// The character for one random byte, or `None` for the few top byte values that would make
/// some characters more likely than others (they are skipped and another byte is drawn).
fn pick(b: u8, alphabet: &[u8]) -> Option<char> {
    let n = alphabet.len();
    let usable = 256 - 256 % n;
    ((b as usize) < usable).then(|| alphabet[b as usize % n] as char)
}

fn hostname() -> String {
    if let Ok(name) = std::env::var("COMPUTERNAME") {
        return name;
    }
    std::process::Command::new("hostname")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().trim_end_matches(".local").to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "computer".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_consent_is_per_computer_and_studio_dismissal_persists() {
        let mut cfg: Config = toml::from_str("machine = 'first'").unwrap();
        assert!(!cfg.share_usage && !cfg.hide_studio_apps);
        cfg.share_usage = true;
        cfg.hide_studio_apps = true;
        let mut back: Config = toml::from_str(&toml::to_string(&cfg).unwrap()).unwrap();
        assert!(back.share_usage && back.hide_studio_apps);
        back.adopt_machine("second".into());
        assert!(!back.share_usage && back.hide_studio_apps);
    }

    #[test]
    fn the_newest_change_to_a_shared_setting_wins_on_both_computers() {
        let (mut mac, mut pc) = (Config::default(), Config { clipboard: false, ..Config::default() });
        assert!(mac.shared_settings().is_empty());
        mac.set_shared(Setting::Paused, true);
        assert!(pc.adopt_shared(&mac.shared_settings()));
        assert!(pc.paused && !pc.clipboard, "a setting nobody changed stays as it is");
        assert!(!mac.adopt_shared(&pc.shared_settings()), "nothing to send back");
        // The PC's clock is an hour ahead; the Mac can still undo what was changed there.
        pc.shared_at.insert(Setting::Paused, now_ms() + 3_600_000);
        assert!(mac.adopt_shared(&pc.shared_settings()));
        mac.set_shared(Setting::Paused, false);
        assert!(pc.adopt_shared(&mac.shared_settings()) && !pc.paused);
        let saved: Config = toml::from_str(&toml::to_string_pretty(&pc).unwrap()).unwrap();
        assert_eq!(saved.shared_settings(), pc.shared_settings());
    }

    #[test]
    fn automatic_checks_are_on_by_default_and_installing_is_opt_in() {
        let mut cfg: Config = toml::from_str("show_tray = true").unwrap();
        assert!(cfg.check_updates && !cfg.auto_update);
        cfg.check_updates = false;
        let back: Config = toml::from_str(&toml::to_string(&cfg).unwrap()).unwrap();
        assert!(!back.check_updates, "stays off once turned off");
    }

    #[test]
    fn agent_screens_are_hidden_by_default_and_opt_in_persists() {
        let mut cfg: Config = toml::from_str("show_tray = true").unwrap();
        assert!(!cfg.show_agent_screens);
        cfg.show_agent_screens = true;
        let back: Config = toml::from_str(&toml::to_string(&cfg).unwrap()).unwrap();
        assert!(back.show_agent_screens);
    }

    #[test]
    fn a_crossing_on_a_removed_desktop_uses_the_real_edge_on_both_computers() {
        let mac = Rect { x: 0.0, y: 0.0, w: 1512.0, h: 982.0 };
        let ipad = Rect { x: -1314.0, y: 982.0, w: 1314.0, h: 985.0 };
        let agent = Rect { x: -1920.0, y: -1200.0, w: 1920.0, h: 1200.0 };
        let pc = Rect { x: 0.0, y: 0.0, w: 1600.0, h: 1000.0 };
        let layout = Layout {
            side: Side::Left, offset: -1200.0, length: pc.h,
            owner: "mac".into(), owner_screens: vec![mac, agent, ipad],
        };
        let here = layout.placement_here("mac", &[mac, ipad], &[pc]).unwrap();
        assert_eq!(here, Placement { side: Side::Left, offset: -18.0, length: pc.h });
        assert!(here.contains(0.0) && here.contains(mac.h - 1.0));
        let there = layout.placement_here("pc", &[pc], &[mac, ipad]).unwrap();
        assert_eq!(there, here.mirrored(&geom::union(&[mac, ipad]).unwrap(), &pc));
        assert_eq!(layout.offset, -1200.0, "the saved arrangement stays intact");

        let pinned = Layout { offset: ipad.y, ..layout };
        assert_eq!(pinned.placement_here("mac", &[mac, ipad], &[]).unwrap().offset, ipad.y);
        assert!(pinned.placement_here("mac", &[], &[]).is_none());
    }

    #[test]
    fn layout_survives_save_and_load() {
        let c = Config {
            layout: Some(Layout {
                side: Side::Right,
                offset: -40.5,
                length: 1067.0,
                owner: "abc".into(),
                owner_screens: vec![Rect { x: 0.0, y: 0.0, w: 1512.0, h: 982.0 }],
            }),
            layout_time: 42,
            ..Default::default()
        };
        let text = toml::to_string_pretty(&c).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.layout, c.layout);
        assert_eq!(back.layout_time, 42);
    }

    #[test]
    fn a_config_copied_to_another_computer_gets_a_new_id() {
        let mut c = Config { id: "abc".into(), machine: "mac-a".into(), ..Default::default() };
        c.layout = Some(Layout { side: Side::Right, offset: 0.0, length: 1.0, owner: "abc".into(), owner_screens: vec![] });
        assert!(!c.adopt_machine("mac-a".into()), "same computer: nothing changes");
        assert_eq!(c.id, "abc");

        assert!(c.adopt_machine("mac-b".into()));
        assert_ne!(c.id, "abc");
        assert_eq!(c.machine, "mac-b");
        assert_eq!(c.layout.as_ref().unwrap().owner, c.id, "its own arrangement follows the new id");

        // An arrangement the other computer made keeps its owner.
        let mut c = Config { id: "abc".into(), machine: "mac-a".into(), ..Default::default() };
        c.layout = Some(Layout { side: Side::Left, offset: 0.0, length: 1.0, owner: "peer".into(), owner_screens: vec![] });
        assert!(c.adopt_machine("mac-b".into()));
        assert_eq!(c.layout.unwrap().owner, "peer");

        // Upgrading from a version that didn't record the computer keeps the id.
        let mut c = Config { id: "abc".into(), machine: String::new(), ..Default::default() };
        assert!(c.adopt_machine("mac-a".into()));
        assert_eq!((c.id.as_str(), c.machine.as_str()), ("abc", "mac-a"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn this_mac_has_a_steady_fingerprint() {
        let f = machine_fingerprint().expect("hardware UUID");
        assert_eq!(f.len(), 16);
        assert_eq!(machine_fingerprint().as_deref(), Some(f.as_str()));
    }

    #[test]
    fn codes_normalize_the_same() {
        let a = Config { code: "k7qp-3mzd".into(), ..Default::default() };
        let b = Config { code: "K7QP 3MZD".into(), ..Default::default() };
        assert_eq!(normalize_code(&a.code), normalize_code(&b.code));
        assert_eq!(normalize_code("o0-il1"), "00111");
        let code = new_code();
        assert_eq!(code.len(), 9);
        assert_eq!(code.as_bytes()[4], b'-');
        assert!(code.bytes().filter(|&c| c != b'-').all(|c| CODE_ALPHABET.contains(&c)));
    }

    #[test]
    fn every_code_character_is_equally_likely() {
        for alphabet in [CODE_ALPHABET, b"abcdefghijklmnopqrstuvwxyz0123456789".as_slice()] {
            let mut counts = std::collections::HashMap::new();
            for b in 0..=255u8 {
                if let Some(c) = pick(b, alphabet) {
                    *counts.entry(c).or_insert(0) += 1;
                }
            }
            assert_eq!(counts.len(), alphabet.len());
            let per_char = 256 / alphabet.len();
            assert!(counts.values().all(|&n| n == per_char), "{counts:?}");
        }
        assert_eq!(random_string(500, CODE_ALPHABET).len(), 500);
    }
}
