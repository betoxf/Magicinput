//! The switching state machine, shared by every platform.
//!
//! Automatic switching has a controller and a target. With pins, each computer can
//! independently send and receive a keyboard, a pointer, or both.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Condvar, Mutex, MutexGuard, RwLock};
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use log::{info, warn};

use crate::config::Config;
use crate::geom::{self, Rect};
use crate::keymap;
use crate::license;
#[cfg(not(test))]
use crate::platform;
#[cfg(test)]
#[path = "core/test_platform.rs"]
mod platform;
use crate::platform::{Arriving, Clip};
use crate::proto::{About, Button, Inputs, Link, Msg, Os, Setting, Side};
use crate::shot;
use crate::update::{self, Progress};

mod pinning;
use pinning::Pins;

const LOCAL: u8 = 0;
/// Our input is going to the other computer.
const REMOTE: u8 = 1;
/// The other computer's input is driving us.
const CONTROLLED: u8 = 2;

const MAX_CLIPBOARD: usize = 60_000;
/// Movement arriving later than this (beyond the usual network delay) is replayed as a glide.
const LATE_MS: f64 = 12.0;
/// Spend at most about one 60 Hz frame smoothing a backlog, including timer overshoot.
const REPLAY_BUDGET: Duration = Duration::from_millis(16);
/// How far (points) this computer's own mouse has to get within half a second to take control
/// back while the other computer is driving it (and bring this computer's keyboard back).
const TAKE_OVER_MOTION: f64 = 24.0;
/// The most a single event counts for. Windows measures a move against the pointer, which the
/// other computer may be moving at that moment, so a tremble can read as a leap.
const TAKE_OVER_STEP: f64 = 8.0;
/// Screens sit this far apart (points): the pointer has to travel the gap after touching the
/// edge. A normal move crosses it within a frame or two; just reaching the edge doesn't.
const EDGE_GAP: f64 = 40.0;
/// In auto mode (no side configured) both outer edges lead away, so the gap is wider.
const AUTO_GAP: f64 = 120.0;
/// A pause this long puts the pointer back at the start of the gap, so nudges don't add up.
const GAP_RESET: Duration = Duration::from_millis(300);
/// How close (points) dragged files have to get to the edge for the light to come up there.
pub const DRAG_REACH: f64 = 320.0;
/// Give the user time to move away from the edge after an emergency return.
const RECOVERY_PAUSE: Duration = Duration::from_secs(2);
/// The other computer sends something at least every second. After this long without a word it
/// isn't answering, and shaking the pointer brings it back.
const SILENT: Duration = Duration::from_secs(2);

/// The pointer's way through the gap between the two screens.
#[derive(Default)]
struct EdgePush {
    /// Latest movement at the edge, on the clock of the computer with the mouse.
    last: Option<Duration>,
    distance: f64,
}

impl EdgePush {
    /// Movement at the edge, in points. True once it has crossed a gap this wide.
    fn moved(&mut self, outward: f64, along: f64, gap: f64, now: Duration) -> bool {
        // The movement that reaches the edge was mostly spent getting there, so it doesn't count.
        if let Some(last) = self.last.replace(now) {
            if now.saturating_sub(last) > GAP_RESET {
                self.distance = 0.0;
            }
            // Sliding along the edge (a scroll bar, a window corner) drifts outward a little.
            self.distance = (self.distance + outward - along.abs() / 2.0).max(0.0);
        }
        outward > 0.0 && self.distance >= gap
    }
}

/// Where the left button is held, for `WATCHER`.
enum Held {
    At(Side, (f64, f64), Rect),
    Gone,
}

/// Finds out whether files are being dragged near the edge and tells the panel. Asking the system
/// takes too long for the input thread.
static WATCHER: std::sync::LazyLock<Sender<Held>> = std::sync::LazyLock::new(|| {
    let (tx, rx) = crossbeam_channel::unbounded();
    std::thread::spawn(move || {
        let mut files = false;
        while let Ok(first) = rx.recv() {
            // Only the latest position matters.
            match rx.try_iter().last().unwrap_or(first) {
                Held::At(side, at, display) => {
                    files = files || platform::dragging_files();
                    if files {
                        crate::ui::files_near_edge(side, at, display);
                    } else {
                        // Selecting text, or a scroll bar: look again in a moment.
                        std::thread::sleep(Duration::from_millis(120));
                    }
                }
                Held::Gone => {
                    if std::mem::take(&mut files) {
                        crate::ui::files_gone();
                    }
                }
            }
        }
    });
    tx
});

/// Split a movement into how far it goes out through `side` and how far along it.
fn across(side: Side, dx: f64, dy: f64) -> (f64, f64) {
    match side {
        Side::Left => (-dx, dy),
        Side::Right => (dx, dy),
        Side::Top => (-dy, dx),
        Side::Bottom => (dy, dx),
    }
}

/// Five deliberate horizontal strokes, independent of the remote mouse position.
/// A small reversal must not count as a stroke or restart the timer.
#[derive(Default)]
struct Shake {
    started: Option<Instant>,
    distance: f64,
    strokes: u8,
    direction: f64,
}

impl Shake {
    fn moved(&mut self, dx: f64, now: Instant) -> bool {
        if self.started.is_some_and(|start| now.duration_since(start) > Duration::from_millis(1400)) {
            *self = Self::default();
        }
        if self.strokes == 0 {
            self.distance += dx;
        } else {
            self.distance = (self.distance - dx * self.direction).max(0.0);
        }
        if self.distance.abs() < 100.0 {
            return false;
        }
        self.started.get_or_insert(now);
        self.direction = dx.signum();
        self.distance = 0.0;
        self.strokes += 1;
        self.strokes >= 5
    }
}

/// Input captured from this computer's own keyboard and mouse.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LocalEvent {
    /// Position after the move, plus the raw delta.
    Move { x: f64, y: f64, dx: f64, dy: f64 },
    Button { button: Button, down: bool },
    Wheel { dx: f64, dy: f64 },
    Key { hid: u16, down: bool },
}

pub struct Peer {
    pub name: String,
    pub os: Os,
    pub can_pin: bool,
    pub side_hint: Option<Side>,
    /// Its screens, in logical units.
    pub screens: Vec<Rect>,
    pub layout: Option<crate::config::Layout>,
    pub layout_time: u64,
}

struct State {
    /// Each connection owns its queue. Old input cannot spill into the next session.
    out: Option<Sender<Msg>>,
    peer: Option<Peer>,
    last_peer: Option<crate::status::LastPeer>,
    /// What the other computer said about itself (0.12 and later), and this one's own update.
    about: Option<About>,
    progress: Option<Progress>,
    /// Where the other computer sits, from the arrangement (in this computer's units).
    placement: Option<geom::Placement>,
    /// `layout_time` last applied, and the last one that came from the other computer.
    layout_seen: u64,
    layout_synced: u64,
    /// Configured (or inferred) side of the other computer; `None` = auto (left or right).
    side: Option<Side>,
    /// The edge the current crossing went through, on this computer.
    active_side: Side,
    /// How far into the gap the pointer is, whichever computer's pointer it is.
    push: EdgePush,
    /// Own-mouse movement while being controlled (see `TAKE_OVER_MOTION`).
    local_motion: (f64, f64),
    local_motion_at: Instant,
    local_buttons: HashSet<Button>,
    /// The left button is held close to the edge, and when we last looked for files there.
    drag_near: bool,
    drag_looked: Instant,
    // A press stays with the computer that received it, even when routing changes.
    local_keys: HashSet<u16>,
    pins: Pins,
    /// Keys we are forwarding (controller side), to spot the escape hotkey.
    forwarded_keys: HashSet<u16>,
    /// The other computer was clicked last, or its pointer went back there from here: our
    /// keyboard types there (see `claim_keyboard` and `borrow_keyboard`).
    keys_to_peer: bool,
    /// We told the other computer that its keyboard types here now.
    keyboard_claimed: bool,
    /// Keys and buttons we injected (target side), released when control leaves.
    injected_keys: HashMap<u16, u16>,
    injected_buttons: HashSet<Button>,
    cur: (f64, f64),
    last_switch: Instant,
    recovery_until: Instant,
    shake: Shake,
    blocked_since: Option<Instant>,
    displays: Vec<Rect>,
    displays_at: Instant,
    /// OS change counter, so a fresh copy of the same text can be sent again.
    last_clipboard: Option<u64>,
    clipboard_generation: u64,
}

impl State {
    fn send(&self, msg: Msg) {
        if let Some(tx) = &self.out {
            let _ = tx.send(msg);
        }
    }
}

/// Spread a late burst across the remaining time. Never insert a pause before a click or key.
fn replay_gap(msg: &Msg, pending: &VecDeque<Msg>, remaining: Duration) -> Duration {
    match (msg, pending.front()) {
        (Msg::Move { t, .. }, Some(Msg::Move { t: next, .. })) => {
            Duration::from_micros(next.saturating_sub(*t) / 2)
                .min(Duration::from_millis(8))
                .min(remaining / pending.len() as u32)
        }
        _ => Duration::ZERO,
    }
}

/// Tracks the usual delay of movement messages, to tell when some arrive late.
struct Delay {
    min_cur: i64,
    min_prev: i64,
    window_start: Instant,
}

pub struct Core {
    cfg: RwLock<Config>,
    mode: AtomicU8,
    st: Mutex<State>,
    /// Only clipboard workers take this lock. Never wait for a pasteboard owner on the input thread.
    clipboard_io: Mutex<()>,
    start: Instant,
    delay: Mutex<Delay>,
    /// When the other computer last sent anything.
    heard: Mutex<Instant>,
    replay: Mutex<VecDeque<Msg>>,
    replay_cv: Condvar,
}

impl Core {
    pub fn new(cfg: Config) -> Core {
        let long_ago = Instant::now() - Duration::from_secs(60);
        let layout_seen = cfg.layout_time;
        Core {
            cfg: RwLock::new(cfg),
            mode: AtomicU8::new(LOCAL),
            clipboard_io: Mutex::new(()),
            start: Instant::now(),
            delay: Mutex::new(Delay { min_cur: i64::MAX, min_prev: i64::MAX, window_start: Instant::now() }),
            heard: Mutex::new(Instant::now()),
            replay: Mutex::new(VecDeque::new()),
            replay_cv: Condvar::new(),
            st: Mutex::new(State {
                out: None,
                peer: None,
                last_peer: None,
                about: None,
                progress: None,
                placement: None,
                layout_seen,
                layout_synced: 0,
                side: None,
                active_side: Side::Right,
                push: EdgePush::default(),
                local_motion: (0.0, 0.0),
                local_motion_at: long_ago,
                local_buttons: HashSet::new(),
                drag_near: false,
                drag_looked: long_ago,
                local_keys: HashSet::new(),
                pins: Pins::default(),
                forwarded_keys: HashSet::new(),
                keys_to_peer: false,
                keyboard_claimed: false,
                injected_keys: HashMap::new(),
                injected_buttons: HashSet::new(),
                cur: (0.0, 0.0),
                last_switch: long_ago,
                recovery_until: long_ago,
                shake: Shake::default(),
                blocked_since: None,
                displays: Vec::new(),
                displays_at: long_ago,
                last_clipboard: None,
                clipboard_generation: 0,
            }),
        }
    }

    /// Run the Mac's backup recovery check for any active pin, even keyboard only.
    #[cfg(any(target_os = "macos", test))]
    pub fn is_remote(&self) -> bool {
        let st = self.st.lock().unwrap();
        self.mode.load(Ordering::SeqCst) == REMOTE || st.pins.active() || st.keys_to_peer
    }

    /// Unmapped input must follow its own group, too (e.g. media keys vs gestures).
    pub fn forwards_input(&self, keyboard: bool) -> bool {
        let st = self.st.lock().unwrap();
        self.mode.load(Ordering::SeqCst) == REMOTE
            || if keyboard { st.pins.sending.keyboard || st.keys_to_peer } else { st.pins.sending.pointer }
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))] // used by the AirDrop relay
    /// Whether the person is working on the other computer right now (`Some(true)`: this
    /// keyboard or mouse goes there), on this one (`Some(false)`: the other computer's input
    /// drives this one), or it isn't clear (`None`: each computer uses its own).
    pub fn using_peer(&self) -> Option<bool> {
        let st = self.st.lock().unwrap();
        // A borrowed device doesn't move the workspace or its AirDrop destination.
        if st.pins.active() {
            return Some(false);
        }
        match self.mode.load(Ordering::SeqCst) {
            REMOTE => Some(true),
            CONTROLLED => Some(false),
            _ if st.keys_to_peer => Some(true),
            _ => None,
        }
    }

    /// The kind of computer on the other end, while connected.
    pub fn peer_os(&self) -> Option<Os> {
        self.st.lock().unwrap().peer.as_ref().map(|p| p.os)
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))] // used by the AirDrop relay
    pub fn peer_has(&self, version: &str) -> bool {
        self.st.lock().unwrap().about.as_ref().is_some_and(|a| !crate::update::newer(version, &a.version))
    }

    /// Whether the other computer is on 0.12 or later.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))] // used by the AirDrop relay
    pub fn linked(&self) -> bool {
        self.st.lock().unwrap().about.is_some()
    }

    /// Called from the platform's input hook. Returns true if the event must be swallowed.
    pub fn on_local_input(&self, ev: LocalEvent) -> bool {
        let mut st = self.st.lock().unwrap();
        if matches!(ev, LocalEvent::Key { down: true, .. }) && !self.cfg.read().unwrap().has_keyboard {
            self.note_own_keyboard();
        }
        let mode = self.mode.load(Ordering::SeqCst);
        if let LocalEvent::Key { hid, down } = ev {
            if st.pins.released_keys.contains(&hid) {
                if !down {
                    st.pins.released_keys.remove(&hid);
                }
                return true;
            }
            let forward = mode == REMOTE || st.keys_to_peer || st.pins.sending.keyboard;
            // Watch both local and forwarded modifiers. A pointer-only pin leaves the
            // keyboard local, and the receiving computer can return borrowed inputs too.
            if down && hid == keymap::HID_ESCAPE && (forward || mode == CONTROLLED || st.pins.active()) {
                let held = || st.local_keys.iter().chain(&st.forwarded_keys);
                if held().any(|h| keymap::is_ctrl(*h)) && held().any(|h| keymap::is_alt(*h)) {
                    st.pins.released_keys.insert(hid);
                    self.recover(&mut st, "escape hotkey");
                    return true;
                }
            }
            if !down && st.local_keys.remove(&hid) {
                return false;
            }
            // This computer's screenshot keys take one of the other computer while it's controlled.
            if forward
                && down
                && st.about.is_some()
                && let Some(shot) = shot::shortcut(hid, &st.forwarded_keys, cfg!(target_os = "macos"))
            {
                let held: Vec<u16> = st.forwarded_keys.iter().copied().collect();
                self.release_forwarded(&mut st);
                // Their way up is nobody's business anymore.
                st.pins.released_keys.extend(held);
                st.pins.released_keys.insert(hid);
                st.send(Msg::Link(Link::Screenshot(shot)));
                std::thread::spawn(crate::ui::screenshot_soon);
                return true;
            }
            if forward {
                if down {
                    // Auto-repeat of a key that was already held when forwarding began.
                    if st.local_keys.contains(&hid) {
                        return false;
                    }
                    // Windows repeats a held modifier, which a Mac would take for more presses.
                    if !st.forwarded_keys.insert(hid) && keymap::is_modifier(hid) {
                        return true;
                    }
                } else if !st.forwarded_keys.remove(&hid) {
                    return false;
                }
                st.send(Msg::Key { hid, down });
                return true;
            }
            if down {
                st.local_keys.insert(hid);
            }
        }
        if let LocalEvent::Button { button, down: false } = ev {
            if st.local_buttons.remove(&button) {
                self.let_go(&mut st);
                return false;
            }
            if st.pins.forwarded_buttons.remove(&button) && !st.pins.sending.pointer {
                return true;
            }
        }
        if mode == REMOTE || st.pins.sending.pointer {
            match ev {
                LocalEvent::Move { dx, dy, .. } => {
                    let s = platform::pointer_scale();
                    // While it answers, this is just how people look for a pointer, play or draw.
                    if st.shake.moved(dx / s, Instant::now()) && self.heard.lock().unwrap().elapsed() >= SILENT {
                        self.recover(&mut st, "pointer shake");
                        return true;
                    }
                    let t = self.start.elapsed().as_micros() as u64;
                    st.send(Msg::Move { dx: dx / s, dy: dy / s, t });
                }
                LocalEvent::Button { button, down } => {
                    if down && st.pins.sending.pointer {
                        st.pins.forwarded_buttons.insert(button);
                    }
                    st.send(Msg::Button { button, down });
                }
                LocalEvent::Wheel { dx, dy } => st.send(Msg::Wheel { dx, dy }),
                LocalEvent::Key { .. } => return false,
            }
            return true;
        }
        if let LocalEvent::Button { button, down: true } = ev {
            st.local_buttons.insert(button);
            platform::note_press();
        }
        if st.pins.active() {
            // Local pointing devices and the pinned pointer share the target cursor.
            // Neither an edge nor a click changes the chosen destinations.
            if st.pins.receiving.pointer && let LocalEvent::Move { x, y, .. } = ev {
                self.refresh_displays(&mut st);
                st.cur = geom::clamp_near(&st.displays, (x, y), (x, y));
            }
            return false;
        }
        match mode {
            LOCAL => {
                match ev {
                    LocalEvent::Button { down: true, .. } => self.claim_keyboard(&mut st),
                    LocalEvent::Move { x, y, dx, dy } => {
                        if st.local_buttons.contains(&Button::Left) {
                            self.held_at(&mut st, x, y);
                        }
                        // Using this computer's own mouse again brings its keyboard back too, but
                        // not a palm on the trackpad mid-key.
                        if st.keys_to_peer && st.forwarded_keys.is_empty() && deliberate_motion(&mut st, dx, dy) {
                            self.keyboard_home(&mut st);
                        }
                        if st.peer.is_none()
                            || self.paused()
                            || !st.local_buttons.is_empty()
                            || Instant::now() < st.recovery_until
                            || st.last_switch.elapsed() < Duration::from_millis(300)
                        {
                            st.push = EdgePush::default();
                            return false;
                        }
                        self.refresh_displays(&mut st);
                        let ds = &st.displays;
                        let placement = st.placement;
                        let candidates: &[Side] = match placement.map(|p| p.side).or(st.side) {
                            Some(side) => &[side],
                            None => &[Side::Left, Side::Right],
                        };
                        // With an arrangement, only the stretch of edge that touches the other
                        // computer's screen leads there.
                        let touches = |s: Side| placement.is_none_or(|p| p.contains(geom::along(x, y, s)));
                        let hit = candidates.iter().copied().find(|&s| geom::at_edge(ds, x, y, s) && touches(s));
                        let Some(side) = hit else {
                            st.push = EdgePush::default();
                            return false;
                        };
                        // On Windows the hook may report positions already clamped to the screen, so a
                        // push against the edge can show up as a move of zero.
                        let (outward, along) = if cfg!(windows) && dx == 0.0 && dy == 0.0 {
                            (8.0, 0.0)
                        } else {
                            let k = platform::pointer_scale();
                            across(side, dx / k, dy / k)
                        };
                        let gap = if placement.is_none() && st.side.is_none() { AUTO_GAP } else { EDGE_GAP };
                        if !st.push.moved(outward, along, gap, self.start.elapsed()) {
                            return false;
                        }
                        let ratio = match placement {
                            Some(p) => ((geom::along(x, y, side) - p.offset) / p.length).clamp(0.0, 1.0),
                            None => geom::ratio_on_side(&st.displays, x, y, side),
                        };
                        self.mode.store(REMOTE, Ordering::SeqCst);
                        st.push = EdgePush::default();
                        st.local_buttons.clear();
                        st.keys_to_peer = false;
                        st.keyboard_claimed = false;
                        self.release_injected(&mut st);
                        st.active_side = side;
                        st.shake = Shake::default();
                        st.last_switch = Instant::now();
                        // The same peer may already be borrowing held keys via Focus.
                        // Keep tracking them so their physical key-ups reach it.
                        platform::grab_begin();
                        st.send(Msg::Enter { ratio, side });
                        let name = st.peer.as_ref().map(|p| p.name.clone()).unwrap_or_default();
                        info!("→ controlling {name} (via the {} edge)", format!("{side:?}").to_lowercase());
                        self.sync_clipboard(&mut st, None);
                        return true;
                    }
                    _ => {}
                }
                false
            }
            _ => {
                // Being controlled, and someone uses this computer's own mouse: they want it back.
                // Hand control home (the other computer's pointer returns to its edge), so from
                // here they can also cross over with this mouse. Small jitters of the mouse don't
                // count, nor does a palm on the trackpad while holding a key. Typing doesn't either:
                // this keyboard and the other computer's mouse work here together.
                let take_over = match ev {
                    LocalEvent::Move { x, y, dx, dy } => {
                        st.cur = (x, y);
                        st.local_keys.is_empty() && deliberate_motion(&mut st, dx, dy)
                    }
                    LocalEvent::Button { down: true, .. } => true,
                    _ => false,
                };
                if take_over {
                    self.refresh_displays(&mut st);
                    let ratio = geom::ratio_on_side(&st.displays, st.cur.0, st.cur.1, st.active_side);
                    self.release_injected(&mut st);
                    self.mode.store(LOCAL, Ordering::SeqCst);
                    st.last_switch = Instant::now();
                    st.local_motion = (0.0, 0.0);
                    st.send(Msg::Leave { ratio, edge: false });
                    // Clicking here (not just moving the mouse) also brings the other computer's
                    // keyboard here.
                    let clicked = matches!(ev, LocalEvent::Button { .. });
                    if clicked {
                        self.claim_keyboard(&mut st);
                    }
                    let name = st.peer.as_ref().map(|p| p.name.clone()).unwrap_or_default();
                    let used = if clicked { "clicked" } else { "moved" };
                    info!("This computer's own mouse {used}: taking control back from {name}");
                    self.sync_clipboard(&mut st, None);
                }
                // Either way the event goes through as usual.
                false
            }
        }
    }

    /// Mouse input that another program made. It isn't someone wanting this computer back, so
    /// while the other one is in control it only moves the pointer.
    pub fn on_program_mouse(&self, ev: LocalEvent) -> bool {
        if self.mode.load(Ordering::SeqCst) != CONTROLLED {
            return self.on_local_input(ev);
        }
        if let LocalEvent::Move { x, y, .. } = ev {
            self.st.lock().unwrap().cur = (x, y);
        }
        false
    }

    /// The other computer sent something, even if only a ping.
    pub fn heard(&self) {
        *self.heard.lock().unwrap() = Instant::now();
    }

    /// A message from the other computer.
    ///
    /// Wi-Fi sometimes holds packets back and then delivers a burst (on Macs, AWDL takes the radio
    /// away for ~85 ms twice a second). Applied at once, a burst makes the pointer jump; instead,
    /// late movement (and anything queued behind it, so clicks land in the right place) is
    /// replayed by `replay_loop` at double speed or faster. On-time input is applied immediately.
    pub fn on_remote(&self, msg: Msg) {
        // Keep Pin ordered with earlier up events when only one input group changes.
        if matches!(msg, Msg::Move { .. } | Msg::Button { .. } | Msg::Wheel { .. } | Msg::Key { .. } | Msg::Pin(_)) {
            let late = match &msg {
                Msg::Move { t, .. } => self.lateness_ms(*t) > LATE_MS,
                _ => false,
            };
            let mut q = self.replay.lock().unwrap();
            if late || !q.is_empty() {
                q.push_back(msg);
                if q.len() == 1 {
                    self.replay_cv.notify_one();
                }
                return;
            }
        } else if matches!(msg, Msg::Enter { .. } | Msg::Leave { .. }) {
            if self.st.lock().unwrap().pins.active() {
                return;
            }
            // A new crossing or the escape hotkey ends the previous input stream.
            self.replay.lock().unwrap().clear();
        }
        self.apply(msg);
    }

    /// How late (ms) a movement sent at `t` (sender clock) is, compared to the usual delay.
    fn lateness_ms(&self, t: u64) -> f64 {
        let d = self.start.elapsed().as_micros() as i64 - t as i64;
        let mut dl = self.delay.lock().unwrap();
        // Keep the minimum over the last 3-6 s, so the baseline follows slow changes.
        if dl.window_start.elapsed() > Duration::from_secs(3) {
            dl.min_prev = dl.min_cur;
            dl.min_cur = i64::MAX;
            dl.window_start = Instant::now();
        }
        dl.min_cur = dl.min_cur.min(d);
        let base = dl.min_cur.min(dl.min_prev);
        (d - base) as f64 / 1000.0
    }

    /// Absolute deadlines avoid adding scheduler delay to every movement in a burst.
    pub fn replay_loop(&self) {
        let mut q = self.replay.lock().unwrap();
        loop {
            while q.is_empty() {
                q = self.replay_cv.wait(q).unwrap();
            }
            let mut due = Instant::now();
            let deadline = due + REPLAY_BUDGET;
            while let Some(msg) = q.pop_front() {
                due += replay_gap(&msg, &q, deadline.saturating_duration_since(due));
                // Finish this item before allowing live input or a disconnect to overtake it.
                self.apply(msg);
                if !q.is_empty() && let Some(delay) = due.checked_duration_since(Instant::now()) {
                    drop(q);
                    std::thread::sleep(delay);
                    q = self.replay.lock().unwrap();
                }
            }
        }
    }

    fn apply(&self, msg: Msg) {
        let mut st = self.st.lock().unwrap();
        let mode = self.mode.load(Ordering::SeqCst);
        match msg {
            Msg::Pin(inputs) if st.pins.ticket.is_some() => {
                if inputs.any() && (self.paused() || Instant::now() < st.recovery_until) {
                    st.send(Msg::ReturnInputs);
                } else {
                    self.receive_inputs(&mut st, inputs);
                }
            }
            Msg::ReturnInputs if st.pins.ticket.is_some() => self.send_inputs(&mut st, Inputs::default()),
            Msg::Enter { .. } | Msg::Leave { .. } | Msg::Focus if st.pins.active() => {}
            Msg::Enter { ratio, side: their_side } => {
                if mode == REMOTE {
                    // Both pushed at once; let theirs win and give ours back.
                    self.release_forwarded(&mut st);
                    self.come_home(&mut st, 0.5);
                }
                // With the screens off, their pointer would be lost here: send it straight back.
                let asleep = platform::displays_asleep();
                if asleep || self.paused() || Instant::now() < st.recovery_until {
                    if asleep {
                        info!("The displays are asleep: sending the pointer back");
                    }
                    st.send(Msg::Leave { ratio, edge: false });
                    return;
                }
                st.clipboard_generation += 1;
                st.blocked_since = None;
                // Leaving their right edge means arriving at our left edge.
                let side = their_side.opposite();
                st.active_side = side;
                self.refresh_displays(&mut st);
                let p = geom::entry_point(&st.displays, side, ratio, 1.0);
                platform::warp(p.0, p.1);
                st.cur = p;
                st.last_switch = Instant::now();
                st.push = EdgePush::default();
                st.local_buttons.clear();
                st.local_motion = (0.0, 0.0);
                if st.keys_to_peer {
                    self.keyboard_home(&mut st);
                }
                st.keyboard_claimed = false;
                self.mode.store(CONTROLLED, Ordering::SeqCst);
                let name = st.peer.as_ref().map(|p| p.name.clone()).unwrap_or_default();
                info!("← {name} is controlling this computer");
            }
            Msg::Leave { ratio, edge } => match mode {
                REMOTE => {
                    st.clipboard_generation += 1;
                    self.come_home(&mut st, ratio);
                    info!("Back on this computer");
                    // Our pointer crossed back over the edge, so the other computer's keyboard
                    // comes along, as ours went there with it. Not if its own mouse sent us home.
                    if edge && self.cfg.read().unwrap().keyboard_follows_click {
                        self.borrow_keyboard(&mut st);
                    }
                }
                CONTROLLED => {
                    // The controller used its escape hotkey.
                    st.clipboard_generation += 1;
                    self.release_injected(&mut st);
                    self.mode.store(LOCAL, Ordering::SeqCst);
                    st.last_switch = Instant::now();
                }
                _ => {}
            },
            Msg::Move { dx, dy, t } if mode == CONTROLLED || st.pins.receiving.pointer => {
                let side = st.active_side;
                let (outward, along) = across(side, dx, dy);
                let k = self.cfg.read().unwrap().mouse_speed * platform::pointer_scale();
                let (dx, dy) = (dx * k, dy * k);
                self.refresh_displays(&mut st);
                let ds = &st.displays;
                let cur = st.cur;
                let p = (cur.0 + dx, cur.1 + dy);
                // Leave only where the screens touch in the arrangement.
                let touches = st.placement.is_none_or(|pl| pl.side != side || pl.contains(geom::along(cur.0, cur.1, side)));
                let next = geom::clamp_near(ds, cur, p);
                // Don't hand back mid-drag; the drag would be cut in half.
                let can_leave = !st.pins.receiving.pointer && touches && st.injected_buttons.is_empty();
                let at_edge = can_leave && geom::at_edge(ds, next.0, next.1, side);
                let past_edge = geom::step(ds, cur, p, side).is_none();
                if !at_edge {
                    st.push = EdgePush::default();
                }
                let leaving = at_edge && st.push.moved(outward, along, EDGE_GAP, Duration::from_micros(t)) && past_edge;
                if leaving {
                    let ratio = geom::ratio_on_side(&st.displays, cur.0, cur.1, side);
                    self.release_injected(&mut st);
                    self.mode.store(LOCAL, Ordering::SeqCst);
                    st.last_switch = Instant::now();
                    st.local_buttons.clear();
                    st.send(Msg::Leave { ratio, edge: true });
                    let name = st.peer.as_ref().map(|p| p.name.clone()).unwrap_or_default();
                    info!("→ back to {name}");
                    self.sync_clipboard(&mut st, None);
                } else {
                    st.cur = next;
                    if st.injected_buttons.contains(&Button::Left) {
                        self.held_at(&mut st, next.0, next.1);
                    }
                    let moved = platform::inject_move(next.0, next.1, dx, dy);
                    if blocked_motion(&mut st.blocked_since, moved, Instant::now()) {
                        self.recover(&mut st, "target blocked pointer movement");
                    }
                }
            }
            Msg::Button { button, down } if mode == CONTROLLED || st.pins.receiving.pointer => {
                if down {
                    st.injected_buttons.insert(button);
                    platform::note_press();
                } else if !st.injected_buttons.remove(&button) {
                    return;
                } else {
                    self.let_go(&mut st);
                }
                platform::inject_button(button, down, st.cur.0, st.cur.1);
            }
            Msg::Wheel { dx, dy } if mode == CONTROLLED || st.pins.receiving.pointer => {
                let s = self.cfg.read().unwrap().scroll_speed;
                platform::inject_wheel(dx * s, dy * s);
            }
            Msg::Key { hid, down } if mode == CONTROLLED || st.pins.receiving.keyboard || (mode == LOCAL && st.keyboard_claimed) => {
                // Keep the mapping from key-down even if the user toggles Ctrl/Command.
                let local = if down {
                    let os = st.peer.as_ref().map(|p| p.os);
                    *st.injected_keys.entry(hid).or_insert_with(|| key_here(hid, self.cfg.read().unwrap().swap_ctrl_cmd, os))
                } else if let Some(local) = st.injected_keys.remove(&hid) {
                    local
                } else {
                    return; // pressed before control arrived
                };
                platform::inject_key(local, down);
            }
            // MagicInput 0.4 announced its trial status; there's no trial anymore.
            Msg::Access { .. } => {}
            // The other computer was clicked: our keyboard types there now.
            Msg::Focus if mode == LOCAL && !st.keys_to_peer && !self.paused() && Instant::now() >= st.recovery_until => {
                self.release_injected(&mut st);
                st.keyboard_claimed = false;
                st.local_motion = (0.0, 0.0);
                st.keys_to_peer = self.cfg.read().unwrap().keyboard_follows_click;
                if st.keys_to_peer {
                    let name = st.peer.as_ref().map(|p| p.name.clone()).unwrap_or_default();
                    info!("Keyboard → {name}");
                }
            }
            Msg::Layout { layout, time } => {
                if time > self.cfg.read().unwrap().layout_time {
                    st.layout_synced = time;
                    save_layout(layout, time);
                }
            }
            Msg::Link(Link::About(about)) => st.about = Some(about),
            Msg::Link(Link::Settings(theirs)) => {
                let mut cfg = self.cfg.read().unwrap().clone();
                if cfg.adopt_shared(&theirs) {
                    self.replace_config(&mut st, cfg);
                    save_shared(&theirs);
                }
            }
            Msg::Link(Link::Carry(_)) => {} // only on a file connection
            Msg::Link(Link::Screenshot(shot)) => {
                if !self.paused() {
                    shot::take(shot);
                }
            }
            Msg::Link(link @ (Link::Update | Link::Restart)) => {
                info!("The other computer asked for an update");
                update::spawn(link == Link::Restart);
            }
            Msg::Clipboard { text } if !st.pins.active() && !self.paused() && Instant::now() >= st.recovery_until => self.sync_clipboard(&mut st, Some(text)),
            _ => {}
        }
    }

    pub fn on_connect(&self, peer: Peer, out: Sender<Msg>) {
        // New peer clock: start the delay baseline over.
        *self.delay.lock().unwrap() = Delay { min_cur: i64::MAX, min_prev: i64::MAX, window_start: Instant::now() };
        self.heard();
        let mut st = self.st.lock().unwrap();
        st.out = Some(out);
        st.side = self.cfg.read().unwrap().peer_side.or(peer.side_hint.map(Side::opposite));
        // Both computers keep the most recent arrangement.
        let (mine, my_time) = {
            let c = self.cfg.read().unwrap();
            (c.layout.clone(), c.layout_time)
        };
        if peer.layout_time > my_time {
            st.layout_synced = peer.layout_time;
            save_layout(peer.layout.clone(), peer.layout_time);
        } else if my_time > peer.layout_time {
            st.send(Msg::Layout { layout: mine, time: my_time });
        }
        info!("Connected to {} ({:?})", peer.name, peer.os);
        match st.side {
            Some(s) => info!(
                "Push the pointer off the {} edge of this screen to reach {}",
                format!("{s:?}").to_lowercase(),
                peer.name
            ),
            None => info!(
                "Push firmly past the left or right edge of the screen to reach {}",
                peer.name
            ),
        }
        st.last_peer = Some(crate::status::LastPeer {
            name: peer.name.clone(),
            os: peer.os,
            bounds: geom::union(&peer.screens),
        });
        st.pins.ticket = peer.can_pin.then(crate::config::new_id);
        st.peer = Some(peer);
        self.update_placement(&mut st);
        st.about = None;
        self.introduce(&st);
        let settings = self.cfg.read().unwrap().shared_settings();
        if !settings.is_empty() {
            st.send(Msg::Link(Link::Settings(settings)));
        }
    }

    fn introduce(&self, st: &State) {
        let about = About { version: update::VERSION.into(), update: st.progress.clone() };
        st.send(Msg::Link(Link::About(about)));
    }

    /// How far along this computer's update is, for the other one's panel.
    pub fn set_progress(&self, progress: Option<Progress>) {
        let mut st = self.st.lock().unwrap();
        if st.progress != progress {
            st.progress = progress;
            self.introduce(&st);
        }
    }

    /// Nothing crosses, in either direction, until either computer resumes.
    pub fn paused(&self) -> bool {
        self.cfg.read().unwrap().paused
    }

    fn replace_config(&self, st: &mut State, cfg: Config) {
        let pause = {
            let mut current = self.cfg.write().unwrap();
            if current.clipboard && !cfg.clipboard {
                st.clipboard_generation += 1;
                st.last_clipboard = None;
            }
            let pause = cfg.paused && !current.paused;
            if cfg.paused != current.paused {
                info!("{}", if cfg.paused { "Paused" } else { "Resumed" });
            }
            *current = cfg;
            pause
        };
        if pause {
            // Everything goes home, whoever has it.
            self.recover(st, "paused");
            self.release_injected(st);
            st.keyboard_claimed = false;
        }
    }

    /// Apply settings changed while running (from the settings window).
    pub fn reload(&self, cfg: Config) {
        let side = cfg.peer_side;
        let (layout, time) = (cfg.layout.clone(), cfg.layout_time);
        let mut st = self.st.lock().unwrap();
        if self.cfg.read().unwrap().code != cfg.code {
            if st.pins.active() {
                self.return_inputs(&mut st);
            }
            st.pins.ticket = None;
            st.last_peer = None;
        } else if let Some(request) = &cfg.input_request {
            self.input_request(&mut st, request);
        }
        let (settings, request) = {
            let old = self.cfg.read().unwrap();
            let settings = cfg.shared_settings();
            (
                (settings != old.shared_settings()).then_some(settings),
                cfg.update_request.clone().filter(|r| old.update_request.as_ref() != Some(r)),
            )
        };
        self.replace_config(&mut st, cfg);
        if let Some(settings) = settings {
            st.send(Msg::Link(Link::Settings(settings)));
        }
        if let Some(request) = request {
            st.send(Msg::Link(if request.restart { Link::Restart } else { Link::Update }));
            update::spawn(request.restart);
        }
        if !self.cfg.read().unwrap().keyboard_follows_click {
            if st.keys_to_peer {
                self.keyboard_home(&mut st);
            }
            st.keyboard_claimed = false;
        }
        if st.peer.is_some() {
            let hint = st.peer.as_ref().and_then(|p| p.side_hint);
            st.side = side.or(hint.map(Side::opposite));
        }
        // Arranged here: tell the other computer (unless it came from there).
        if time != st.layout_seen {
            st.layout_seen = time;
            if time != st.layout_synced && st.peer.is_some() {
                st.send(Msg::Layout { layout, time });
            }
        }
        self.update_placement(&mut st);
    }

    /// Where the other computer sits, in this computer's (native) coordinates.
    fn update_placement(&self, st: &mut State) {
        let cfg = self.cfg.read().unwrap();
        st.placement = cfg.layout.as_ref().and_then(|l| {
            let peer = st.peer.as_ref().map(|p| p.screens.as_slice()).unwrap_or_default();
            let p = l.placement_here(&cfg.id, &platform::logical_displays(), peer)?;
            Some(p.scaled(platform::pointer_scale()))
        });
        if let Some(p) = st.placement {
            st.side = Some(p.side);
        }
    }

    /// Snapshot for the settings window.
    pub fn status(&self) -> crate::status::Status {
        let license = license::verify(&self.cfg.read().unwrap().license).map(|l| l.plan);
        let st = self.st.lock().unwrap();
        let mode = self.mode.load(Ordering::SeqCst);
        crate::status::Status {
            peer: st.peer.as_ref().map(|p| p.name.clone()),
            peer_os: st.peer.as_ref().map(|p| format!("{:?}", p.os)),
            last_peer: if st.peer.is_none() { st.last_peer.clone() } else { None },
            side: st.side.map(|s| format!("{s:?}").to_lowercase()),
            controlling: mode == REMOTE,
            controlled: mode == CONTROLLED,
            keyboard_to_peer: st.keys_to_peer || st.pins.sending.keyboard,
            input_ticket: st.pins.ticket.clone(),
            sending: st.pins.sending,
            receiving: st.pins.receiving,
            license,
            paused: self.paused(),
            about: st.about.clone(),
            screens: platform::logical_displays(),
            peer_screens: st.peer.as_ref().map(|p| p.screens.clone()).unwrap_or_default(),
            ..Default::default()
        }
    }

    pub fn on_disconnect(&self) {
        self.replay.lock().unwrap().clear();
        let mut st = self.st.lock().unwrap();
        st.out = None;
        st.clipboard_generation += 1;
        st.last_clipboard = None;
        st.keys_to_peer = false;
        st.keyboard_claimed = false;
        if st.pins.sending.keyboard {
            let held = std::mem::take(&mut st.forwarded_keys);
            st.pins.released_keys.extend(held);
        }
        st.about = None;
        st.pins.ticket = None;
        st.pins.sending = Inputs::default();
        st.pins.receiving = Inputs::default();
        st.forwarded_keys.clear();
        match self.mode.load(Ordering::SeqCst) {
            REMOTE => {
                self.recover(&mut st, "connection lost");
            }
            CONTROLLED => {
                self.release_injected(&mut st);
                self.mode.store(LOCAL, Ordering::SeqCst);
            }
            // Keys the other computer was typing here.
            _ => self.release_injected(&mut st),
        }
        if let Some(p) = st.peer.take() {
            warn!("Disconnected from {}", p.name);
        }
    }

    /// Controller side: stop forwarding and put the cursor back at our edge.
    fn come_home(&self, st: &mut State, ratio: f64) {
        self.refresh_displays(st);
        let p = match st.placement {
            Some(pl) if pl.side == st.active_side => {
                geom::entry_point_at(&st.displays, pl.side, pl.offset + ratio * pl.length, 2.0)
            }
            _ => geom::entry_point(&st.displays, st.active_side, ratio, 2.0),
        };
        self.release_grab(st, p);
    }

    fn release_grab(&self, st: &mut State, p: (f64, f64)) {
        self.mode.store(LOCAL, Ordering::SeqCst);
        st.cur = p;
        st.last_switch = Instant::now();
        st.forwarded_keys.clear();
        st.local_buttons.clear();
        st.push = EdgePush::default();
        st.keys_to_peer = false;
        st.keyboard_claimed = false;
        // State-machine tests must never warp or hide the real pointer.
        if !cfg!(test) {
            platform::grab_end(p.0, p.1);
        }
    }

    #[cfg(target_os = "macos")]
    pub fn emergency_home(&self, reason: &str) -> bool {
        self.recover(&mut self.st.lock().unwrap(), reason)
    }

    /// No display query, clipboard access or peer response is needed for recovery.
    fn recover(&self, st: &mut State, reason: &str) -> bool {
        if st.pins.active() {
            self.return_inputs(st);
            warn!("Returning pinned inputs locally: {reason}");
            return true;
        }
        match self.mode.load(Ordering::SeqCst) {
            REMOTE => {
                let center = st.displays.first().map(|d| (d.x + d.w / 2.0, d.y + d.h / 2.0)).unwrap_or((0.0, 0.0));
                self.release_grab(st, center);
            }
            CONTROLLED => {
                self.mode.store(LOCAL, Ordering::SeqCst);
                self.release_injected(st);
                st.last_switch = Instant::now();
            }
            _ if st.keys_to_peer => {
                self.keyboard_home(st);
                return true;
            }
            _ => return false,
        }
        st.clipboard_generation += 1;
        st.recovery_until = Instant::now() + RECOVERY_PAUSE;
        // Leave releases the target's entire set of held keys and buttons, even mid-drag.
        st.send(Msg::Leave { ratio: 0.5, edge: false });
        warn!("Returning control locally: {reason}");
        true
    }

    /// This computer was clicked with its own mouse or trackpad: from now on the other computer's
    /// keyboard types here too, until it is clicked itself ("the keyboard follows the click").
    /// Not when this computer has a keyboard of its own: then a click here means working here
    /// with that keyboard, and the other computer's keyboard stays where it is.
    fn claim_keyboard(&self, st: &mut State) {
        if st.peer.is_none() || self.paused() || !self.cfg.read().unwrap().keyboard_follows_click {
            return;
        }
        if st.keys_to_peer {
            self.keyboard_home(st);
        }
        // The owner can take its keyboard back without sending a message. Renew the
        // request on every click here, even if the last one appeared to succeed.
        if !self.cfg.read().unwrap().has_keyboard {
            self.borrow_keyboard(st);
        }
    }

    /// Ask the other computer to type here, until its own mouse is used or a pointer crosses.
    fn borrow_keyboard(&self, st: &mut State) {
        st.keyboard_claimed = true;
        st.send(Msg::Focus);
    }

    /// A key was pressed on this computer's own keyboard for the first time: remember it, so
    /// clicking here keeps each keyboard on its own computer from now on.
    fn note_own_keyboard(&self) {
        self.cfg.write().unwrap().has_keyboard = true;
        info!("This computer has its own keyboard: clicking here won't borrow the other one's");
        std::thread::spawn(|| {
            let mut c = Config::load();
            c.has_keyboard = true;
            c.save();
        });
    }

    /// Stop sending our keyboard to the other computer (releasing any keys held there).
    fn keyboard_home(&self, st: &mut State) {
        self.release_forwarded(st);
        st.keys_to_peer = false;
        info!("Keyboard back on this computer");
    }

    fn release_forwarded(&self, st: &mut State) {
        for hid in modifiers_last(std::mem::take(&mut st.forwarded_keys)) {
            st.send(Msg::Key { hid, down: false });
        }
    }

    fn release_injected(&self, st: &mut State) {
        self.release_keys(st);
        self.release_buttons(st);
    }

    fn release_keys(&self, st: &mut State) {
        for hid in modifiers_last(std::mem::take(&mut st.injected_keys).into_values()) {
            platform::inject_key(hid, false);
        }
    }

    fn release_buttons(&self, st: &mut State) {
        for b in std::mem::take(&mut st.injected_buttons) {
            platform::inject_button(b, false, st.cur.0, st.cur.1);
        }
    }

    fn refresh_displays(&self, st: &mut State) {
        if st.displays.is_empty() || st.displays_at.elapsed() > Duration::from_secs(2) {
            let displays = platform::displays();
            // Without any, the pointer couldn't find the edge that leads back.
            if !displays.is_empty() && st.displays != displays {
                st.displays = displays;
                self.update_placement(st);
            }
            st.displays_at = Instant::now();
        }
    }

    /// Send on a crossing or apply incoming text. Clipboard owners can block, so keep
    /// all OS calls off the input thread and discard work superseded by a later switch.
    fn sync_clipboard(&self, st: &mut State, incoming: Option<String>) {
        if st.out.is_none() || !self.cfg.read().unwrap().clipboard {
            return;
        }
        st.clipboard_generation += 1;
        let generation = st.clipboard_generation;
        let core = platform::core();
        let arriving = self.arriving(st);
        std::thread::spawn(move || {
            core.transfer_clipboard(generation, incoming.map(Clip::Text), platform::clipboard::read, |clip, current| platform::clipboard::write(clip, arriving, current))
        });
    }

    fn arriving(&self, st: &State) -> Arriving {
        Arriving {
            share: st.peer.as_ref().is_some_and(|p| p.os == Os::Windows),
            // Otherwise it was copied some time before the pointer came back.
            newest: self.mode.load(Ordering::SeqCst) == REMOTE,
        }
    }

    /// Whether this is a Mac with a PC. Two Macs each have a Universal Clipboard: what's copied on
    /// one is offered to the other anyway, and would come back changed.
    fn bridges(&self) -> bool {
        cfg!(windows) || self.peer_os() == Some(Os::Windows)
    }

    /// While one computer drives the other, a copy doesn't wait until the pointer crosses back: it
    /// may be wanted on an iPhone next, which gets it from the Mac, or it comes from one.
    pub fn follow_clipboard(&self) {
        let mut follow = Follow::default();
        loop {
            std::thread::sleep(Duration::from_millis(if follow.mode == LOCAL { 500 } else { 250 }));
            let mode = if self.bridges() && self.shares_clipboard() && !self.paused() { self.mode.load(Ordering::SeqCst) } else { LOCAL };
            // One at a time on the clipboard. A slow iPhone holds up other copies, never input.
            let io = || self.clipboard_io.lock().unwrap();
            let revision = || {
                // Not while something that arrived is being written.
                let _io = io();
                platform::clipboard::revision()
            };
            let offer = || {
                let _io = io();
                platform::clipboard::offer()
            };
            let fetch = |offer| {
                let _io = io();
                platform::clipboard::fetch(offer)
            };
            if follow.copied(mode, revision) {
                let mut st = self.st.lock().unwrap();
                if st.last_clipboard != follow.seen {
                    self.sync_clipboard(&mut st, None);
                }
            }
            if let Some(clip) = follow.offered(mode, offer, fetch) {
                let st = self.st.lock().unwrap();
                if self.mode.load(Ordering::SeqCst) == REMOTE && fits(&clip) {
                    info!("Brought along what was copied on a nearby Apple device");
                    self.hand_over(st, clip);
                }
            }
        }
    }

    fn hand_over(&self, st: MutexGuard<State>, clip: Clip) {
        match clip {
            Clip::Text(text) => st.send(Msg::Clipboard { text }),
            // Too big for the connection that carries the pointer. An older version
            // wouldn't know what to do with them.
            clip if st.about.is_some() => {
                drop(st);
                match crate::net::running().map(|net| net.send_copied(clip)) {
                    Some(Ok(true)) => info!("The copied picture or files came along"),
                    Some(Err(e)) => info!("The copied picture or files stay here: {e}"),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn transfer_clipboard(
        &self,
        generation: u64,
        incoming: Option<Clip>,
        mut read: impl FnMut(Option<u64>) -> Option<(u64, Clip)>,
        write: impl FnOnce(&Clip, &dyn Fn() -> bool) -> Option<u64>,
    ) {
        let current = || self.st.lock().unwrap().clipboard_generation == generation;
        if let Some(clip) = incoming {
            let _io = self.clipboard_io.lock().unwrap();
            if !current() || !fits(&clip) {
                return;
            }
            let Some(revision) = write(&clip, &current) else {
                log::debug!("Clipboard write skipped or unavailable");
                return;
            };
            let mut st = self.st.lock().unwrap();
            if st.clipboard_generation == generation {
                st.last_clipboard = Some(revision);
            }
        } else {
            let sample = || {
                // Don't keep the clipboard lock across a retry delay. A new
                // crossing takes precedence even while Windows is busy.
                let _io = self.clipboard_io.lock().unwrap();
                let st = self.st.lock().unwrap();
                if st.clipboard_generation != generation {
                    return None;
                }
                let last = st.last_clipboard;
                drop(st);
                read(last)
            };
            let Some((revision, clip)) = read_after_copy(sample, current, std::thread::sleep, cfg!(windows)) else { return };
            let mut st = self.st.lock().unwrap();
            if st.clipboard_generation != generation {
                return;
            }
            // Also if it stays here: no need to look at it again with every crossing.
            st.last_clipboard = Some(revision);
            if fits(&clip) {
                self.hand_over(st, clip);
            }
        }
    }

    pub fn shares_clipboard(&self) -> bool {
        self.cfg.read().unwrap().clipboard
    }

    /// A copied picture or copied files have arrived. `before`: the clipboard's revision when
    /// they set out, so something copied here since then isn't lost.
    pub fn clip_arrived(&self, clip: &Clip, before: Option<u64>) {
        let _io = self.clipboard_io.lock().unwrap();
        let wanted = || self.shares_clipboard() && !self.paused() && platform::clipboard::revision() == before;
        let arriving = self.arriving(&self.st.lock().unwrap());
        if let Some(revision) = platform::clipboard::write(clip, arriving, &wanted) {
            self.st.lock().unwrap().last_clipboard = Some(revision);
        }
    }

    /// The side of this computer's screens where the other one is.
    pub fn peer_side(&self) -> Option<Side> {
        let st = self.st.lock().unwrap();
        st.placement.map(|p| p.side).or(st.side)
    }

    /// The left button is held down and the pointer is here. Close to the edge that leads to the
    /// other computer, someone dragging files is shown where to let go of them.
    fn held_at(&self, st: &mut State, x: f64, y: f64) {
        if st.peer.is_none() || self.paused() {
            return;
        }
        self.refresh_displays(st);
        let k = platform::pointer_scale();
        let sides: &[Side] = match st.placement.map(|p| p.side).or(st.side) {
            Some(side) => &[side],
            None => &[Side::Left, Side::Right],
        };
        let touches = |s: Side| st.placement.is_none_or(|p| p.contains(geom::along(x, y, s)));
        let reach = if st.drag_near { DRAG_REACH * 1.25 } else { DRAG_REACH };
        let near = sides.iter().find_map(|&s| Some((s, geom::near_edge(&st.displays, x, y, s, reach * k)?)).filter(|_| touches(s)));
        match near {
            // The drag itself starts a few points after the press, so look again now and then.
            Some((side, display)) if st.drag_looked.elapsed() > Duration::from_millis(14) => {
                st.drag_near = true;
                st.drag_looked = Instant::now();
                let _ = WATCHER.send(Held::At(side, (x, y), display));
            }
            None if st.drag_near => self.let_go(st),
            _ => {}
        }
    }

    /// The button is up again, or the pointer is away from the edge.
    fn let_go(&self, st: &mut State) {
        if std::mem::take(&mut st.drag_near) {
            let _ = WATCHER.send(Held::Gone);
        }
    }
}

fn fits(clip: &Clip) -> bool {
    match clip {
        Clip::Text(t) => !t.is_empty() && t.len() <= MAX_CLIPBOARD,
        Clip::Picture(png) => !png.is_empty(), // too big
        Clip::Files(paths) => !paths.is_empty(),
    }
}

/// What `follow_clipboard` has seen so far.
#[derive(Default)]
struct Follow {
    mode: u8,
    /// The clipboard here, and whether it changed since the last look.
    seen: Option<u64>,
    changed: bool,
    /// The last offer that was tried, and the last thing one brought.
    tried: Option<u64>,
    got: Option<(u64, Clip)>,
}

impl Follow {
    /// Something was copied here while the other computer drives this one. Windows programs take
    /// several steps to copy, so it has to stay the same for one look.
    fn copied(&mut self, mode: u8, revision: impl FnOnce() -> Option<u64>) -> bool {
        let began = std::mem::replace(&mut self.mode, mode) != mode;
        if mode != CONTROLLED {
            return false;
        }
        let now = revision();
        // What was there when it began crosses with the pointer, as always.
        let differs = now != std::mem::replace(&mut self.seen, now) && !began;
        std::mem::replace(&mut self.changed, differs) && !differs && !began && now.is_some()
    }

    /// Something was copied on a nearby Apple device, and is wanted on the computer this one drives.
    fn offered(&mut self, mode: u8, offer: impl FnOnce() -> Option<u64>, fetch: impl FnOnce(u64) -> Option<Clip>) -> Option<Clip> {
        if mode != REMOTE {
            self.tried = None;
            return None;
        }
        let offer = offer()?;
        if self.tried == Some(offer) || self.got.as_ref().is_some_and(|g| g.0 == offer) {
            return None;
        }
        self.tried = Some(offer);
        let clip = fetch(offer)?;
        // The same copy can be offered again, when the device comes back in range.
        let old = self.got.replace((offer, clip.clone()));
        old.is_none_or(|g| g.1 != clip).then_some(clip)
    }
}

/// A Windows app can still own the clipboard or be rendering Ctrl+C as the
/// pointer crosses. Only a worker waits, and a newer switch cancels the retry.
fn read_after_copy<T>(
    mut read: impl FnMut() -> Option<T>,
    current: impl Fn() -> bool,
    wait: impl Fn(Duration),
    retry: bool,
) -> Option<T> {
    let first = read();
    if first.is_some() || !retry {
        return first;
    }
    for ms in [40, 100, 180] {
        wait(Duration::from_millis(ms));
        if !current() {
            return None;
        }
        if let Some(copy) = read() {
            return Some(copy);
        }
    }
    None
}

/// Store an arrangement that came from the other computer; the config watcher applies it.
fn save_layout(layout: Option<crate::config::Layout>, time: u64) {
    let mut c = Config::load();
    c.layout = layout;
    c.layout_time = time;
    c.save();
}

/// Keep the other computer's newer settings, too.
fn save_shared(theirs: &[(Setting, bool, u64)]) {
    if cfg!(test) {
        return; // never the real settings
    }
    let mut c = Config::load();
    if c.adopt_shared(theirs) {
        c.save();
    }
}

/// A key from the other computer, as this one types it: Ctrl and Cmd/Win swap between a Mac and
/// a PC (if turned on), so each side's shortcuts do the native thing. Two Macs (or two PCs)
/// already share the same shortcuts, so their keys pass through unchanged.
fn key_here(hid: u16, swap_ctrl_cmd: bool, peer_os: Option<Os>) -> u16 {
    match peer_os {
        Some(os) if swap_ctrl_cmd && os != Os::current() => keymap::swap_ctrl_gui(hid),
        _ => hid,
    }
}

/// The order to release held keys in: letting go of Ctrl before C would leave a plain C held.
fn modifiers_last(keys: impl IntoIterator<Item = u16>) -> Vec<u16> {
    let mut keys: Vec<u16> = keys.into_iter().collect();
    keys.sort_by_key(|&hid| keymap::is_modifier(hid));
    keys
}

/// Ignore a single refused move during a focus change. A target that keeps
/// rejecting or confining input should give up control even during a drag.
fn blocked_motion(since: &mut Option<Instant>, moved: bool, now: Instant) -> bool {
    if moved {
        *since = None;
        return false;
    }
    now.duration_since(*since.get_or_insert(now)) >= Duration::from_millis(300)
}

/// This computer's own mouse moved on purpose (`TAKE_OVER_MOTION` within half a second), not
/// just a twitch. What counts is how far it got: a trembling sensor goes nowhere.
fn deliberate_motion(st: &mut State, dx: f64, dy: f64) -> bool {
    if st.local_motion_at.elapsed() > Duration::from_millis(500) {
        st.local_motion = (0.0, 0.0);
        st.local_motion_at = Instant::now();
    }
    let k = platform::pointer_scale();
    let step = |d: f64| (d / k).clamp(-TAKE_OVER_STEP, TAKE_OVER_STEP);
    st.local_motion.0 += step(dx);
    st.local_motion.1 += step(dy);
    st.local_motion.0.hypot(st.local_motion.1) > TAKE_OVER_MOTION
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn connected(has_keyboard: bool) -> (Core, crossbeam_channel::Receiver<Msg>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let core = Core::new(Config { has_keyboard, ..Config::default() });
        core.on_connect(Peer { can_pin: true, name: "PC".into(), os: Os::Windows, side_hint: None, screens: vec![], layout: None, layout_time: 0 }, tx);
        assert!(matches!(rx.try_recv(), Ok(Msg::Link(Link::About(_)))), "it introduces itself");
        (core, rx)
    }

    /// Change a shared setting the way the panel does.
    fn set(core: &Core, setting: Setting, on: bool) {
        let mut cfg = core.cfg.read().unwrap().clone();
        cfg.set_shared(setting, on);
        core.reload(cfg);
    }

    fn pass_on(rx: &crossbeam_channel::Receiver<Msg>, target: &Core) -> usize {
        rx.try_iter().map(|msg| target.on_remote(msg)).count()
    }

    #[test]
    fn either_computer_pauses_and_resumes_both() {
        let (mac, from_mac) = connected(true);
        let (pc, from_pc) = connected(true);
        for core in [&mac, &pc] {
            core.cfg.write().unwrap().clipboard = false;
        }
        mac.mode.store(REMOTE, Ordering::SeqCst);
        pc.on_remote(Msg::Enter { ratio: 0.5, side: Side::Right });
        pc.on_remote(Msg::Key { hid: 4, down: true });
        platform::events();

        // Paused on the PC while the Mac works on it: everything goes home, nothing stays held.
        set(&pc, Setting::Paused, true);
        assert_eq!(platform::events(), [LocalEvent::Key { hid: 4, down: false }]);
        pass_on(&from_pc, &mac);
        assert!(mac.paused() && mac.status().paused);
        assert!(!mac.is_remote() && !pc.is_remote());
        assert_eq!(pass_on(&from_mac, &pc), 0, "the Mac has nothing to answer");

        // Nothing crosses, whoever tries, even long after the emergency pause.
        for core in [&mac, &pc] {
            let mut st = core.st.lock().unwrap();
            st.recovery_until -= RECOVERY_PAUSE;
            st.last_switch -= Duration::from_secs(1);
        }
        nearly_across(&mac);
        let out = LocalEvent::Move { x: 799.0, y: 300.0, dx: 200.0, dy: 0.0 };
        assert!(!mac.on_local_input(out));
        mac.on_local_input(LocalEvent::Button { button: Button::Left, down: true });
        mac.on_local_input(LocalEvent::Button { button: Button::Left, down: false });
        assert!(from_mac.is_empty());
        // An older version doesn't know about pausing, but is sent back.
        pc.on_remote(Msg::Enter { ratio: 0.5, side: Side::Right });
        assert!(matches!(from_pc.try_recv(), Ok(Msg::Leave { .. })));
        assert_eq!(pc.mode.load(Ordering::SeqCst), LOCAL);
        pc.on_remote(Msg::Focus);
        assert!(!pc.on_local_input(LocalEvent::Key { hid: 5, down: true }));

        // Resumed on the other one.
        set(&mac, Setting::Paused, false);
        assert_eq!(pass_on(&from_mac, &pc), 1);
        assert!(!pc.paused());
        nearly_across(&mac);
        assert!(mac.on_local_input(out));
    }

    #[test]
    fn only_a_hand_on_this_computers_mouse_takes_control_back() {
        let (core, rx) = connected(true);
        core.cfg.write().unwrap().clipboard = false;
        core.on_remote(Msg::Enter { ratio: 0.5, side: Side::Right });
        let moved = |dx: f64| core.on_local_input(LocalEvent::Move { x: 400.0, y: 300.0, dx, dy: 0.0 });
        for i in 0..400 {
            moved(if i % 2 == 0 { 1.0 } else { -1.0 });
        }
        assert!(core.status().controlled, "a sensor that trembles");
        // Windows measures it against a pointer that the other computer is moving, too.
        core.st.lock().unwrap().local_motion_at -= Duration::from_secs(1);
        moved(300.0);
        assert!(core.status().controlled, "one odd reading");
        for down in [true, false] {
            assert!(!core.on_program_mouse(LocalEvent::Button { button: Button::Left, down }));
        }
        for _ in 0..50 {
            assert!(!core.on_program_mouse(LocalEvent::Move { x: 90.0, y: 80.0, dx: 20.0, dy: 0.0 }));
        }
        assert!(core.status().controlled, "another program");
        assert_eq!(core.st.lock().unwrap().cur, (90.0, 80.0));
        core.st.lock().unwrap().local_motion_at -= Duration::from_secs(1);
        for _ in 0..10 {
            moved(5.0);
        }
        assert!(!core.status().controlled);
        assert!(matches!(rx.try_recv(), Ok(Msg::Leave { .. })));
    }

    #[test]
    fn screenshot_keys_take_one_of_the_controlled_computer() {
        if !cfg!(target_os = "macos") {
            return; // the same with other keys
        }
        let (core, rx) = forwarding();
        let key = |hid, down| core.on_local_input(LocalEvent::Key { hid, down });
        // An older version gets the keys, as before.
        for (hid, down) in [(0xE3, true), (0xE1, true), (0x21, true), (0x21, false), (0xE1, false), (0xE3, false)] {
            assert!(key(hid, down));
        }
        assert!(rx.try_iter().all(|m| matches!(m, Msg::Key { .. })));

        core.on_remote(Msg::Link(Link::About(About { version: "9.9.9".into(), update: None })));
        for hid in [0xE3, 0xE1, 0x21] {
            assert!(key(hid, true));
        }
        let sent: Vec<Msg> = rx.try_iter().collect();
        assert_eq!(sent.last(), Some(&Msg::Link(Link::Screenshot(shot::Shot::Area))));
        let held = |hid| sent.iter().filter(|m| matches!(m, Msg::Key { hid: h, down: true } if *h == hid)).count()
            - sent.iter().filter(|m| matches!(m, Msg::Key { hid: h, down: false } if *h == hid)).count();
        assert_eq!((held(0xE3), held(0xE1), held(0x21)), (0, 0, 0), "nothing stays held there");
        for (hid, down) in [(0x21, true), (0x21, false), (0xE1, false), (0xE3, false)] {
            assert!(key(hid, down), "and nothing of it ends up here");
        }
        assert!(rx.is_empty());
        assert!(key(4, true));
        assert_eq!(rx.try_recv(), Ok(Msg::Key { hid: 4, down: true }));
    }

    #[test]
    fn a_setting_changed_while_apart_arrives_with_the_next_connection() {
        let (mac, _) = connected(true);
        let (pc, from_pc) = connected(true);
        mac.on_disconnect();
        set(&mac, Setting::Clipboard, false);
        let (tx, from_mac) = crossbeam_channel::unbounded();
        mac.on_connect(Peer { can_pin: true, name: "PC".into(), os: Os::Windows, side_hint: None, screens: vec![], layout: None, layout_time: 0 }, tx);
        pass_on(&from_mac, &pc);
        assert!(!pc.cfg.read().unwrap().clipboard);
        assert!(!pc.paused() && from_pc.is_empty());
        assert_eq!(pc.status().about.map(|a| a.version).as_deref(), Some(update::VERSION));
    }

    #[test]
    fn a_request_to_update_reaches_the_other_computer_once() {
        let (core, rx) = connected(true);
        let mut cfg = core.cfg.read().unwrap().clone();
        for restart in [false, true] {
            cfg.update_request = Some(crate::config::UpdateRequest { restart, at: 1 });
            core.reload(cfg.clone());
            core.reload(cfg.clone());
            let sent: Vec<Msg> = rx.try_iter().collect();
            assert_eq!(sent, [Msg::Link(if restart { Link::Restart } else { Link::Update })]);
        }
        let ready = Some(Progress { step: update::Step::Ready, version: "9.9.9".into(), ..Default::default() });
        core.set_progress(ready.clone());
        core.set_progress(ready.clone());
        let about = About { version: update::VERSION.into(), update: ready };
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [Msg::Link(Link::About(about))]);
    }

    // Simulate a peer that keeps its connection open but never hands back.
    // Don't start a system hook, hide the cursor, or write to a real clipboard.
    fn forwarding() -> (Core, crossbeam_channel::Receiver<Msg>) {
        let (core, rx) = connected(true);
        core.st.lock().unwrap().displays = vec![Rect { x: 0.0, y: 0.0, w: 1500.0, h: 900.0 }];
        core.mode.store(REMOTE, Ordering::SeqCst);
        (core, rx)
    }

    /// Put the pointer at the far end of the gap, so the next movement crosses.
    pub(super) fn nearly_across(core: &Core) {
        core.st.lock().unwrap().push = EdgePush { last: Some(core.start.elapsed()), distance: AUTO_GAP };
    }

    #[test]
    fn a_small_gap_separates_the_screens_without_a_wait() {
        let ms = Duration::from_millis;
        // (movement out, movement along, time between events) -> the event that crosses.
        let crosses = |outward: f64, along: f64, every: u64| {
            let mut push = EdgePush::default();
            (0..200).find(|i| push.moved(outward, along, EDGE_GAP, ms(i * every)))
        };
        assert_eq!(crosses(60.0, 5.0, 8), Some(1), "a normal move goes straight through");
        assert_eq!(crosses(4.0, 0.0, 8), Some(10), "a gentle one takes the gap");
        assert_eq!(crosses(3.0, 10.0, 8), None, "sliding along the edge");
        assert_eq!(crosses(20.0, 0.0, 400), None, "separate nudges");
        assert!(!EdgePush::default().moved(500.0, 0.0, EDGE_GAP, ms(0)), "only reaching the edge");
    }

    #[test]
    fn the_gap_works_in_both_directions_with_an_arranged_side() {
        let (core, rx) = connected(true);
        {
            let mut st = core.st.lock().unwrap();
            st.side = Some(Side::Right);
            st.placement = Some(geom::Placement { side: Side::Right, offset: 0.0, length: 600.0 });
        }
        core.cfg.write().unwrap().clipboard = false;
        let out = LocalEvent::Move { x: 799.0, y: 300.0, dx: 60.0, dy: 0.0 };
        assert!(!core.on_local_input(out), "reaching the edge stays here");
        assert!(rx.try_recv().is_err());
        assert!(core.on_local_input(out), "the next movement crosses");
        assert!(matches!(rx.try_recv(), Ok(Msg::Enter { side: Side::Right, .. })));

        // The other direction is decided by the computer being controlled.
        let (target, rx) = connected(true);
        target.cfg.write().unwrap().clipboard = false;
        target.apply(Msg::Enter { ratio: 0.5, side: Side::Right });
        let moved = |dx: f64, t: u64| target.apply(Msg::Move { dx, dy: 0.0, t: t * 1000 });
        moved(-60.0, 0);
        moved(-30.0, 8);
        assert_eq!(target.st.lock().unwrap().cur.0, 0.0);
        moved(50.0, 16); // moving away starts over
        moved(-60.0, 24);
        moved(-30.0, 32);
        target.apply(Msg::Button { button: Button::Left, down: true });
        moved(-200.0, 40);
        moved(-200.0, 48); // a drag never leaves
        target.apply(Msg::Button { button: Button::Left, down: false });
        moved(-60.0, 56);
        assert!(rx.try_recv().is_err());
        moved(-60.0, 64);
        assert!(matches!(rx.try_recv(), Ok(Msg::Leave { .. })));
        assert_eq!(target.mode.load(Ordering::SeqCst), LOCAL);
    }

    #[test]
    fn escape_returns_locally_even_when_the_peer_is_gone() {
        let (core, rx) = forwarding();
        drop(rx);
        for hid in [0xE4, 0xE6, keymap::HID_ESCAPE] {
            assert!(core.on_local_input(LocalEvent::Key { hid, down: true }));
        }
        assert!(!core.is_remote());
        let st = core.st.lock().unwrap();
        assert_eq!(st.cur, (750.0, 450.0));
        assert!(st.forwarded_keys.is_empty());
        assert!(st.recovery_until > Instant::now());
    }

    #[test]
    fn a_disconnect_releases_capture_and_keys_held_before_crossing_stay_local() {
        let (core, rx) = forwarding();
        assert!(!core.on_local_input(LocalEvent::Key { hid: 0xE3, down: false }));
        assert!(rx.try_recv().is_err());
        core.on_disconnect();
        assert!(!core.is_remote());
        assert!(!core.on_local_input(LocalEvent::Button { button: Button::Left, down: true }));
    }

    /// Five strokes side to side; whether the pointer is still on the other computer after them.
    fn shake(core: &Core) -> bool {
        for step in [1.0, -1.0, 1.0, -1.0, 1.0] {
            let dx = step * 130.0 * platform::pointer_scale();
            core.on_local_input(LocalEvent::Move { x: 0.0, y: 0.0, dx, dy: 0.0 });
        }
        core.is_remote()
    }

    #[test]
    fn a_shake_only_returns_when_the_other_computer_stopped_answering() {
        let (core, rx) = forwarding();
        assert!(shake(&core), "looking for the pointer, or a game");
        assert!(rx.try_iter().all(|m| matches!(m, Msg::Move { .. })), "the movement goes through");
        *core.heard.lock().unwrap() -= SILENT;
        assert!(!shake(&core));
        assert!(matches!(rx.try_iter().last(), Some(Msg::Leave { .. })));
    }

    #[test]
    fn shake_returns_mid_drag_without_waiting_for_windows_or_clipboard_io() {
        let (core, rx) = forwarding();
        let _busy = core.clipboard_io.lock().unwrap();
        *core.heard.lock().unwrap() -= SILENT;
        core.on_local_input(LocalEvent::Button { button: Button::Left, down: true });
        assert!(!shake(&core));
        assert!(matches!(rx.try_iter().last(), Some(Msg::Leave { .. })));
        // A delayed crossing must not immediately take over again.
        core.on_remote(Msg::Enter { ratio: 0.5, side: Side::Right });
        assert!(matches!(rx.try_recv(), Ok(Msg::Leave { .. })));
        assert_eq!(core.mode.load(Ordering::SeqCst), LOCAL);
        core.on_remote(Msg::Focus);
        assert!(!core.on_local_input(LocalEvent::Key { hid: 4, down: true }));
        assert!(!core.on_local_input(LocalEvent::Move { x: 0.0, y: 0.0, dx: -300.0, dy: 0.0 }));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn normal_motion_and_slow_reversals_do_not_trigger_recovery() {
        let mut shake = Shake::default();
        let now = Instant::now();
        for dx in [500.0, 300.0, -5.0, 250.0, -15.0, 250.0, -2.0, 150.0] {
            assert!(!shake.moved(dx, now));
        }
        for i in 1..20 {
            let dx = if i % 2 == 0 { -120.0 } else { 120.0 };
            assert!(!shake.moved(dx, now + Duration::from_millis(i * 600)));
        }
    }

    #[test]
    fn blocked_target_gives_back_after_repeated_refusals_but_ignores_a_transient_one() {
        let (core, rx) = connected(true);
        core.mode.store(CONTROLLED, Ordering::SeqCst);
        let now = Instant::now();
        let mut st = core.st.lock().unwrap();
        assert!(!blocked_motion(&mut st.blocked_since, false, now));
        assert!(!blocked_motion(&mut st.blocked_since, true, now + Duration::from_millis(100)));
        assert!(!blocked_motion(&mut st.blocked_since, false, now + Duration::from_millis(320)));
        assert!(blocked_motion(&mut st.blocked_since, false, now + Duration::from_millis(630)));
        assert!(core.recover(&mut st, "blocked"));
        assert_eq!(core.mode.load(Ordering::SeqCst), LOCAL);
        assert!(matches!(rx.try_recv(), Ok(Msg::Leave { .. })));
        assert!(!core.recover(&mut st, "already local"));
        assert!(rx.try_recv().is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn tap_interruption_recovers_without_any_forwarded_modifiers() {
        let (core, rx) = forwarding();
        assert!(core.emergency_home("tap disabled"));
        assert!(!core.is_remote());
        assert!(matches!(rx.try_recv(), Ok(Msg::Leave { .. })));
        assert!(!core.emergency_home("already home"));
    }

    #[test]
    fn clipboard_skips_remote_offers_and_resends_a_new_copy_of_identical_text() {
        let (core, rx) = connected(true);
        let generation = core.st.lock().unwrap().clipboard_generation;
        let incoming = Some(Clip::Text("PC".into()));
        core.transfer_clipboard(generation, incoming.clone(), |_| unreachable!(), |_, _| None);
        assert!(core.st.lock().unwrap().last_clipboard.is_none());
        assert!(rx.try_recv().is_err());

        core.transfer_clipboard(generation, incoming, |_| unreachable!(), |text, current| {
            assert!(current() && *text == Clip::Text("PC".into()));
            Some(40)
        });
        for revision in [40, 41, 42] {
            core.transfer_clipboard(generation, None, |last| {
                (last != Some(revision)).then(|| (revision, Clip::Text("PC".into())))
            }, |_, _| unreachable!());
        }
        // The received copy is never echoed. Both explicit copies are delivered.
        for _ in 0..2 {
            assert!(matches!(rx.try_recv(), Ok(Msg::Clipboard { text }) if text == "PC"));
        }
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn copies_made_on_a_driven_computer_go_over_once_they_settle() {
        let mut f = Follow::default();
        let looks = [(LOCAL, 1), (CONTROLLED, 2), (CONTROLLED, 2), (CONTROLLED, 3), (CONTROLLED, 5), (CONTROLLED, 5), (CONTROLLED, 5), (LOCAL, 6), (CONTROLLED, 7), (CONTROLLED, 7)];
        let sent: Vec<usize> = (0..looks.len()).filter(|&i| f.copied(looks[i].0, || Some(looks[i].1))).collect();
        assert_eq!(sent, [5], "only the finished copy, and nothing from before the pointer came");
    }

    #[test]
    fn two_macs_leave_universal_clipboard_to_macos() {
        let (core, _rx) = connected(true);
        assert!(core.bridges());
        let (tx, _rx) = crossbeam_channel::unbounded();
        core.on_connect(Peer { can_pin: true, name: "Mac mini".into(), os: Os::Mac, side_hint: None, screens: vec![], layout: None, layout_time: 0 }, tx);
        assert_eq!(core.bridges(), cfg!(windows));
    }

    #[test]
    fn an_iphone_copy_is_fetched_once_and_only_for_the_computer_being_driven() {
        let mut f = Follow::default();
        let text = |t: &str| Some(Clip::Text(t.into()));
        assert_eq!(f.offered(LOCAL, || unreachable!(), |_| unreachable!()), None, "left to the app that pastes it");
        assert_eq!(f.offered(CONTROLLED, || unreachable!(), |_| unreachable!()), None);
        assert_eq!(f.offered(REMOTE, || None, |_| unreachable!()), None);
        assert_eq!(f.offered(REMOTE, || Some(4), |_| text("phone")), text("phone"));
        assert_eq!(f.offered(REMOTE, || Some(4), |_| unreachable!()), None);
        assert_eq!(f.offered(REMOTE, || Some(5), |_| text("phone")), None, "the same copy, offered again");
        assert_eq!(f.offered(REMOTE, || Some(6), |_| None), None, "out of range");
        assert_eq!(f.offered(REMOTE, || Some(6), |_| unreachable!()), None);
        f.offered(LOCAL, || None, |_| None);
        assert_eq!(f.offered(REMOTE, || Some(6), |_| text("again")), text("again"), "another try after coming back");
    }

    #[test]
    fn clipboard_waits_for_a_busy_windows_copy_but_stops_when_superseded() {
        let mut samples = [None, None, Some(42)].into_iter();
        assert_eq!(read_after_copy(|| samples.next().unwrap(), || true, |_| {}, true), Some(42));
        let mut calls = 0;
        assert_eq!(read_after_copy(|| { calls += 1; None::<u64> }, || false, |_| {}, true), None);
        assert_eq!(calls, 1);
        let mut calls = 0;
        assert_eq!(read_after_copy(|| { calls += 1; None::<u64> }, || true, |_| {}, true), None);
        assert_eq!(calls, 4);
        assert_eq!(read_after_copy(|| None::<u64>, || true, |_| unreachable!(), false), None);
    }

    #[test]
    fn clipboard_drops_delayed_reads_and_queued_writes_after_a_switch_or_disconnect() {
        let (core, rx) = connected(true);
        let generation = core.st.lock().unwrap().clipboard_generation;
        core.mode.store(CONTROLLED, Ordering::SeqCst);
        core.transfer_clipboard(generation, None, |_| {
            core.on_remote(Msg::Leave { ratio: 0.5, edge: false });
            Some((12, Clip::Text("late".into())))
        }, |_, _| unreachable!());
        assert!(rx.try_recv().is_err());
        core.transfer_clipboard(generation, Some(Clip::Text("stale".into())), |_| unreachable!(), |_, _| unreachable!());

        let before_disable = core.st.lock().unwrap().clipboard_generation;
        let mut cfg = core.cfg.read().unwrap().clone();
        cfg.clipboard = false;
        core.reload(cfg);
        core.transfer_clipboard(before_disable, None, |_| unreachable!(), |_, _| unreachable!());
        let before_disconnect = core.st.lock().unwrap().clipboard_generation;
        core.on_disconnect();
        core.transfer_clipboard(before_disconnect, Some(Clip::Text("late".into())), |_| unreachable!(), |_, _| unreachable!());
    }

    #[test]
    fn movement_has_a_bounded_replay_budget_and_never_delays_a_following_key_or_click() {
        let movement = |t| Msg::Move { dx: 1.0, dy: 0.0, t };
        let mut pending: VecDeque<_> = (0..80).map(|i| movement(i * 1000)).collect();
        let mut budget = REPLAY_BUDGET;
        while let Some(m) = pending.pop_front() {
            let gap = replay_gap(&m, &pending, budget);
            assert!(gap <= Duration::from_micros(500));
            budget = budget.checked_sub(gap).expect("a burst exceeded the replay budget");
        }
        assert!(budget < REPLAY_BUDGET, "preserve the glide");
        for next in [Msg::Key { hid: 4, down: true }, Msg::Button { button: Button::Left, down: true }, movement(0)] {
            assert_eq!(replay_gap(&movement(10), &VecDeque::from([next]), REPLAY_BUDGET), Duration::ZERO);
        }
        assert_eq!(replay_gap(&movement(0), &VecDeque::from([movement(4_000)]), REPLAY_BUDGET), Duration::from_millis(2));
    }

    #[test]
    fn a_new_session_cannot_replay_old_input() {
        let (core, old) = connected(false);
        let key = Msg::Key { hid: 4, down: true };
        core.replay.lock().unwrap().push_back(key.clone());
        core.on_remote(Msg::Leave { ratio: 0.5, edge: false });
        assert!(core.replay.lock().unwrap().is_empty());

        core.replay.lock().unwrap().push_back(key);
        core.on_local_input(LocalEvent::Button { button: Button::Left, down: true });
        core.on_disconnect();
        assert!(core.replay.lock().unwrap().is_empty());
        assert_eq!(old.try_recv().unwrap(), Msg::Focus);
        assert_eq!(old.try_recv(), Err(crossbeam_channel::TryRecvError::Disconnected));
        let (tx, fresh) = crossbeam_channel::unbounded();
        core.on_connect(Peer { can_pin: true, name: "PC".into(), os: Os::Windows, side_hint: None, screens: vec![], layout: None, layout_time: 0 }, tx);
        assert!(matches!(fresh.try_recv(), Ok(Msg::Link(_))), "its introduction");
        assert!(fresh.is_empty());
    }

    #[test]
    fn keyboard_can_follow_a_second_click_after_its_owner_took_it_back() {
        let (target, requests) = connected(false);
        let (owner, forwarded) = connected(true);
        let click = |core: &Core| {
            for down in [true, false] {
                core.on_local_input(LocalEvent::Button { button: Button::Left, down });
            }
        };
        for _ in 0..2 {
            click(&target);
            owner.on_remote(requests.try_recv().expect("fresh keyboard request"));
            for down in [true, false] {
                assert!(owner.on_local_input(LocalEvent::Key { hid: 4, down }));
                assert_eq!(forwarded.try_recv().unwrap(), Msg::Key { hid: 4, down });
            }
            click(&owner);
            assert!(!owner.on_local_input(LocalEvent::Key { hid: 4, down: true }));
            assert!(!owner.on_local_input(LocalEvent::Key { hid: 4, down: false }));
        }
    }

    type Computer = (Core, crossbeam_channel::Receiver<Msg>);

    /// Deliver what `from` sent.
    fn relay(from: &Computer, to: &Computer) {
        for msg in from.1.try_iter() {
            to.0.on_remote(msg);
        }
    }

    /// Two computers with a keyboard each, and the first one's pointer on the second.
    fn visiting() -> (Computer, Computer) {
        let (pc, mac) = (connected(true), connected(true));
        for core in [&pc.0, &mac.0] {
            core.cfg.write().unwrap().clipboard = false;
        }
        nearly_across(&pc.0);
        assert!(pc.0.on_local_input(LocalEvent::Move { x: 799.0, y: 300.0, dx: 60.0, dy: 0.0 }));
        relay(&pc, &mac);
        assert!(pc.0.status().controlling && mac.0.status().controlled);
        platform::events();
        (pc, mac)
    }

    /// Push the visiting pointer back out over the edge it came in through.
    fn push_back(pc: &Computer, mac: &Computer) {
        for t in 0..3 {
            mac.0.apply(Msg::Move { dx: -60.0, dy: 0.0, t: t * 8000 });
        }
        relay(mac, pc);
        assert!(!pc.0.status().controlling && !mac.0.status().controlled);
        relay(pc, mac);
        platform::events();
    }

    #[test]
    fn typing_here_keeps_the_other_computers_mouse_here() {
        let (pc, mac) = visiting();
        let key = |down| LocalEvent::Key { hid: 0x1A, down };
        let own_mouse = |x| LocalEvent::Move { x, y: 300.0, dx: 100.0, dy: 0.0 };
        for down in [true, true, false, true] {
            assert!(!mac.0.on_local_input(key(down)), "types here");
        }
        for _ in 0..5 {
            assert!(!mac.0.on_local_input(own_mouse(300.0)));
        }
        assert!(mac.1.is_empty() && mac.0.status().controlled, "a palm on the trackpad while holding a key");
        assert!(!mac.0.on_local_input(key(false)));

        // Using this computer's own mouse still takes control back, and its keyboard stays.
        for i in 1..5 {
            assert!(!mac.0.on_local_input(own_mouse(300.0 + 100.0 * f64::from(i))));
        }
        relay(&mac, &pc);
        assert!(!pc.0.status().controlling && !mac.0.status().controlled);
        relay(&pc, &mac);
        assert!(!mac.0.on_local_input(key(true)));
    }

    #[test]
    fn the_keyboard_goes_along_when_the_pointer_crosses_back() {
        let (pc, mac) = visiting();
        // A key held while the pointer leaves is released where it was pressed.
        let (held, typed) = (0x1A, 4);
        assert!(!mac.0.on_local_input(LocalEvent::Key { hid: held, down: true }));
        push_back(&pc, &mac);
        assert!(mac.0.status().keyboard_to_peer);
        assert!(!mac.0.on_local_input(LocalEvent::Key { hid: held, down: false }));
        let key = |down| LocalEvent::Key { hid: typed, down };
        for down in [true, false] {
            assert!(mac.0.on_local_input(key(down)));
            if down {
                mac.0.on_local_input(LocalEvent::Move { x: 300.0, y: 300.0, dx: 100.0, dy: 0.0 });
            }
            relay(&mac, &pc);
            assert_eq!(platform::events(), [key(down)]);
            assert!(!pc.0.on_local_input(key(down)), "the PC's own keyboard types there, too");
        }
        // Clicking with the Mac's own mouse brings its keyboard back.
        for down in [true, false] {
            assert!(!mac.0.on_local_input(LocalEvent::Button { button: Button::Left, down }));
        }
        assert!(!mac.0.on_local_input(key(true)));

        let (pc, mac) = visiting();
        pc.0.cfg.write().unwrap().keyboard_follows_click = false;
        push_back(&pc, &mac);
        assert!(!mac.0.on_local_input(key(true)), "turned off");
    }

    #[test]
    fn escape_on_the_controlled_computer_sends_the_pointer_home() {
        let (pc, mac) = visiting();
        for hid in [0xE0, 0xE2] {
            assert!(!mac.0.on_local_input(LocalEvent::Key { hid, down: true }));
        }
        assert!(mac.0.on_local_input(LocalEvent::Key { hid: keymap::HID_ESCAPE, down: true }));
        relay(&mac, &pc);
        assert!(!pc.0.status().controlling && !mac.0.status().controlled);
        assert!(pc.1.is_empty(), "the keyboard stays");
    }

    #[test]
    fn keys_swap_ctrl_and_cmd_only_between_a_mac_and_a_pc() {
        let cmd = 0xE3; // left Cmd / Win (HID)
        let other = if Os::current() == Os::Mac { Os::Windows } else { Os::Mac };
        assert_ne!(key_here(cmd, true, Some(other)), cmd);
        assert_eq!(key_here(cmd, false, Some(other)), cmd, "swap turned off");
        assert_eq!(key_here(cmd, true, Some(Os::current())), cmd, "same kind of computer on both ends");
    }

    #[test]
    fn the_peer_os_is_known_while_connected() {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let core = Core::new(Config::default());
        assert_eq!(core.peer_os(), None);
        core.on_connect(Peer { can_pin: true, name: "Studio".into(), os: Os::Mac, side_hint: None, screens: vec![], layout: None, layout_time: 0 }, tx);
        assert_eq!(core.peer_os(), Some(Os::Mac));
    }

    #[test]
    fn disconnected_display_is_only_for_the_current_pairing() {
        let (core, _rx) = connected(false);
        assert!(core.status().last_peer.is_none());
        core.on_disconnect();
        let offline = core.status();
        assert!(offline.peer.is_none() && core.peer_os().is_none());
        assert_eq!(offline.last_peer.as_ref().unwrap().name, "PC");
        let saved = toml::to_string(&offline).unwrap();
        assert_eq!(toml::from_str::<crate::status::Status>(&saved).unwrap(), offline);

        let mut cfg = core.cfg.read().unwrap().clone();
        cfg.clipboard = !cfg.clipboard;
        core.reload(cfg.clone());
        assert_eq!(core.status().last_peer, offline.last_peer);

        let screen = Rect { x: 0.0, y: 0.0, w: 1512.0, h: 982.0 };
        let (tx, _rx) = crossbeam_channel::unbounded();
        core.on_connect(Peer { can_pin: true, name: "Studio".into(), os: Os::Mac, side_hint: None, screens: vec![screen], layout: None, layout_time: 0 }, tx);
        assert_eq!(core.status().peer.as_deref(), Some("Studio"));
        assert!(core.status().last_peer.is_none());
        core.on_disconnect();
        let last = core.status().last_peer.unwrap();
        assert_eq!((last.name.as_str(), last.os, last.bounds), ("Studio", Os::Mac, Some(screen)));

        cfg.code = crate::config::new_code();
        core.reload(cfg);
        assert!(core.status().last_peer.is_none());
    }

    #[test]
    fn a_held_modifier_is_sent_once_while_other_keys_repeat() {
        let (core, rx) = forwarding();
        for hid in [0xE0, 4] {
            for down in [true, true, true, false] {
                assert!(core.on_local_input(LocalEvent::Key { hid, down }));
            }
        }
        let sent: Vec<Msg> = rx.try_iter().collect();
        let key = |hid, down| Msg::Key { hid, down };
        assert_eq!(sent, [key(0xE0, true), key(0xE0, false), key(4, true), key(4, true), key(4, true), key(4, false)]);
    }

    #[test]
    fn sleeping_displays_send_the_pointer_back_and_never_trap_it() {
        let (pc, mac) = (connected(true), connected(true));
        for core in [&pc.0, &mac.0] {
            core.cfg.write().unwrap().clipboard = false;
        }
        let cross = || {
            pc.0.st.lock().unwrap().last_switch = Instant::now() - Duration::from_secs(1);
            nearly_across(&pc.0);
            assert!(pc.0.on_local_input(LocalEvent::Move { x: 799.0, y: 300.0, dx: 60.0, dy: 0.0 }));
        };
        cross();
        platform::sleep_displays(true);
        relay(&pc, &mac);
        assert!(!mac.0.status().controlled);
        relay(&mac, &pc);
        assert!(!pc.0.status().controlling);
        assert!(!pc.0.on_local_input(LocalEvent::Key { hid: 4, down: true }), "back to normal");
        assert!(pc.1.is_empty() && mac.1.is_empty(), "the Mac's keyboard stays, too");

        // The displays go to sleep while the pointer is already there.
        platform::sleep_displays(false);
        cross();
        relay(&pc, &mac);
        assert!(mac.0.status().controlled);
        platform::sleep_displays(true);
        mac.0.st.lock().unwrap().displays_at = Instant::now() - Duration::from_secs(5);
        push_back(&pc, &mac);
    }

    #[test]
    fn held_keys_are_released_before_their_modifiers() {
        let keys = [0xE0, 4, 0xE3, 5, 0xE1, 6];
        // Forwarded from here: both computers crossed at once, and the other one wins.
        let (core, rx) = forwarding();
        for hid in keys {
            core.on_local_input(LocalEvent::Key { hid, down: true });
        }
        assert_eq!(rx.try_iter().count(), keys.len());
        core.apply(Msg::Enter { ratio: 0.5, side: Side::Right });
        let sent: Vec<u16> = rx.try_iter().map(|m| match m {
            Msg::Key { hid, down: false } => hid,
            m => panic!("unexpected {m:?}"),
        }).collect();
        assert_eq!(sent.len(), keys.len());
        assert!(sent.is_sorted_by_key(|&h| keymap::is_modifier(h)), "{sent:x?}");

        // Typed here by the other computer.
        platform::events();
        for hid in keys {
            core.apply(Msg::Key { hid, down: true });
        }
        platform::events();
        core.apply(Msg::Leave { ratio: 0.5, edge: false });
        let released: Vec<u16> = platform::events().into_iter().map(|e| match e {
            LocalEvent::Key { hid, down: false } => hid,
            e => panic!("unexpected {e:?}"),
        }).collect();
        assert_eq!(released.len(), keys.len());
        assert!(released.is_sorted_by_key(|&h| keymap::is_modifier(h)), "{released:x?}");
    }

    #[test]
    fn a_click_borrows_the_other_keyboard_only_without_one_here() {
        let (core, rx) = connected(false);
        core.on_local_input(LocalEvent::Button { button: Button::Left, down: true });
        assert!(matches!(rx.try_recv(), Ok(Msg::Focus)));

        let (core, rx) = connected(true);
        core.on_local_input(LocalEvent::Button { button: Button::Left, down: true });
        assert!(rx.try_recv().is_err(), "each keyboard stays on its own computer");
    }
}
