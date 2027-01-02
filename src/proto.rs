//! Wire protocol shared by every platform.

use serde::{Deserialize, Serialize};

use crate::config::Layout;
use crate::geom::Rect;
use crate::shot::Shot;
use crate::update::Progress;

pub const PROTOCOL_VERSION: u32 = 7;

/// Which edge of *this* computer's screens the other computer sits on.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

impl Side {
    pub fn opposite(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
            Side::Top => Side::Bottom,
            Side::Bottom => Side::Top,
        }
    }

    pub fn parse(s: &str) -> Option<Side> {
        match s.trim().to_ascii_lowercase().as_str() {
            "left" | "l" => Some(Side::Left),
            "right" | "r" => Some(Side::Right),
            "top" | "up" | "above" | "t" => Some(Side::Top),
            "bottom" | "down" | "below" | "b" => Some(Side::Bottom),
            _ => None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Mac,
    Windows,
    Other,
}

impl Os {
    pub fn current() -> Os {
        if cfg!(target_os = "macos") {
            Os::Mac
        } else if cfg!(windows) {
            Os::Windows
        } else {
            Os::Other
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Button {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

/// Local input groups sent exclusively to the other computer for this connection.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Inputs {
    pub pointer: bool,
    pub keyboard: bool,
}

impl Inputs {
    pub fn any(self) -> bool {
        self.pointer || self.keyboard
    }
}

/// On/off settings of the pair: changing one on either computer changes it on both.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Setting {
    Paused,
    Clipboard,
    SwapCtrlCmd,
    CheckUpdates,
    AutoUpdate,
}

/// What a computer tells the other one about itself.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct About {
    pub version: String,
    /// How far along an update is; `None` if something else updates it (the Microsoft Store).
    pub update: Option<Progress>,
}

/// Looking after both computers from either one. These travel behind a `Ping` (`LINK_MARK` in
/// net.rs), so a version that doesn't know them, or only some of them, ignores them.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum Link {
    About(About),
    /// The settings changed so far, each with when that was (unix ms). The newest change wins.
    Settings(Vec<(Setting, bool, u64)>),
    /// Get the newest release ready. Never says which or from where: the receiver finds,
    /// downloads and verifies it by itself.
    Update,
    /// Install it and restart.
    Restart,
    /// Opens a file connection, instead of a hello. The files follow as `Data`, one after another.
    Carry(Carry),
    /// Take a screenshot there, and send it here.
    Screenshot(Shot),
    // From 0.13 on, each on a connection of its own:
    /// Mac -> PC: a nearby Apple device wants to send these. Whoever uses the PC answers, unless
    /// it's `known` as one of the owner's. Then they follow as a `Carry`.
    Offered { from: String, names: Vec<String>, known: bool },
    /// PC -> Mac: files for AirDrop, as in a `Carry`. The Mac answers with who's `Nearby`, as
    /// often as that changes, until the PC makes its `Choice` or hangs up.
    AirDrop(Vec<(String, u64)>),
    Nearby(Vec<Device>),
    Choice(String),
    /// Mac -> PC, once, before `Nearby`: a small picture of that Mac, as a data URL.
    Look(String),
}

/// A device in the Mac's AirDrop window, and how sending to it goes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub name: String,
    pub status: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Carry {
    pub purpose: Purpose,
    /// Relative names, with `/` between folders, and sizes.
    pub files: Vec<(String, u64)>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// Dragged over the edge: they go to Downloads and are shown there.
    Drop,
    /// Copied: they go onto the clipboard.
    CopiedFiles,
    CopiedPicture,
    /// Kept with the receiver's own screenshots and shown in the corner.
    Screenshot,
    /// Came by AirDrop, for the PC (0.13 and later). Like `Drop`, from the top of the screen.
    AirDropped,
}

/// Scroll amounts use the Windows convention: 120 units = one wheel notch,
/// `dy > 0` scrolls up (away from the user), `dx > 0` scrolls right.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum Msg {
    Hello {
        id: String,
        name: String,
        os: Os,
        version: u32,
        /// The sender's configured side, so the other end can infer its own.
        peer_side: Option<Side>,
        /// The sender's screens, in logical units (points).
        screens: Vec<Rect>,
        layout: Option<Layout>,
        layout_time: u64,
        /// Always true: MagicInput 0.4 had a trial and needed this to connect.
        access: bool,
    },
    /// The arrangement changed on the sender.
    Layout { layout: Option<Layout>, time: u64 },
    /// Controller -> target: the cursor crossed over the controller's `side` edge;
    /// `ratio` is the position along that edge (0..1).
    Enter { ratio: f64, side: Side },
    /// Target -> controller: the cursor crossed back. `edge`: it was pushed over the edge, so the
    /// target's keyboard goes along (see `EDGE_MARK` in net.rs for how it travels).
    Leave {
        ratio: f64,
        #[serde(skip)]
        edge: bool,
    },
    /// `t`: sender clock in microseconds, used to spot movement that arrived late.
    Move { dx: f64, dy: f64, t: u64 },
    Button { button: Button, down: bool },
    Wheel { dx: f64, dy: f64 },
    /// USB HID usage (page 7) so keys survive the trip between operating systems.
    Key { hid: u16, down: bool },
    Clipboard { text: String },
    /// The sender was just clicked with its own mouse or trackpad, or its pointer came back over
    /// the edge: send your keyboard here.
    Focus,
    /// Only sent by MagicInput 0.4 (its trial status); ignored.
    Access { ok: bool },
    Ping,
    /// The rest travel on a connection of their own (so a big file never holds up the pointer).
    /// Sender -> receiver, instead of a hello: a file that arrived by AirDrop. The receiver takes
    /// it if `force` (the sender's user is working on the receiver) or if it was used more
    /// recently than the sender (`idle_ms` ago).
    Offer { name: String, size: u64, force: bool, idle_ms: u64 },
    /// Receiver -> sender: whether it takes the file.
    Answer { accept: bool },
    /// Sender -> receiver: the next piece of the file.
    Data(Vec<u8>),
    /// Receiver -> sender: the whole file is saved, so the sender can remove its copy.
    Received,
    // Optional v7 extension, sent only after both Hellos advertise support. A computer can
    // volunteer its own inputs or return borrowed ones, never request a new input remotely.
    Pin(Inputs),
    ReturnInputs,
    #[serde(skip)]
    Link(Link),
}
