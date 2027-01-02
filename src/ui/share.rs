//! AirDrop on both computers. On the PC: the card at the top of the screen when a nearby Apple
//! device sends something, and the window that sends files from the PC, with everyone nearby. The
//! Mac does the sending, in its own AirDrop window, and reports who's in there.

use std::path::PathBuf;
use std::sync::mpsc::Sender;

use super::*;
use crate::net::files::{self, Batch};
use crate::proto::{Device, Purpose};

const HTML: &str = include_str!("airdrop.html");
/// Explorer starts us once for every selected file.
const TOGETHER: Duration = Duration::from_millis(450);

pub struct Share {
    window: Option<(Window, WebView)>,
    ready: bool,
    waiting: Vec<String>,
    doing: Doing,
    /// Files picked in Explorer, until all of them are here.
    picked: Vec<PathBuf>,
}

enum Doing {
    Nothing,
    /// Someone wants to send something here.
    Asked { talk: u64, accepted: bool },
    /// Files go out from here. The Mac learns about a choice through `choose`, and that the window
    /// was closed from its end.
    #[cfg_attr(not(windows), allow(dead_code))]
    Sending { paths: Vec<PathBuf>, choose: Option<Sender<String>> },
}

impl Share {
    pub fn new() -> Share {
        Share { window: None, ready: false, waiting: Vec::new(), doing: Doing::Nothing, picked: Vec::new() }
    }

    /// Something the service, Explorer or one of our threads said. Whether it was meant for us.
    pub fn hear(&mut self, v: &Value, target: &tao::event_loop::EventLoopWindowTarget<UserEvent>, proxy: &EventLoopProxy<UserEvent>, st: &Option<status::Status>) -> bool {
        match v["t"].as_str().unwrap_or("") {
            "offered" => {
                let Some(talk) = v["talk"].as_u64() else { return true };
                // One question at a time.
                if !matches!(self.doing, Doing::Nothing) {
                    talk::end(talk);
                    return true;
                }
                self.doing = Doing::Asked { talk, accepted: false };
                let names: Vec<String> = Vec::deserialize(&v["names"]).unwrap_or_default();
                self.show(target, proxy, format!("offer({})", json!({ "from": v["from"], "name": names.first(), "count": names.len() })));
            }
            "hung_up" => match self.doing {
                Doing::Asked { talk, .. } if v["talk"] == talk => self.close(),
                _ => {}
            },
            // The files themselves are here: the light from the top takes over.
            "arriving" => {
                if matches!(self.doing, Doing::Asked { accepted: true, .. }) {
                    self.close();
                }
                return false;
            }
            "share" => {
                let paths: Vec<PathBuf> = Vec::deserialize(&v["paths"]).unwrap_or_default();
                if self.picked.is_empty() {
                    let p = proxy.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(TOGETHER);
                        let _ = p.send_event(UserEvent::Files(json!({ "t": "share_all" })));
                    });
                }
                self.picked.extend(paths.into_iter().filter(|p| p.exists()));
            }
            "share_all" => {
                let paths = std::mem::take(&mut self.picked);
                if paths.is_empty() || !matches!(self.doing, Doing::Nothing) {
                    return true;
                }
                #[cfg(target_os = "macos")]
                platform::airdrop(&paths);
                #[cfg(windows)]
                self.send(paths, target, proxy, st);
            }
            #[cfg(target_os = "macos")]
            "airdrop" => watch(v),
            #[cfg(target_os = "macos")]
            "choice" => {
                if let Some(name) = v["name"].as_str() {
                    platform::airdrop_to(name);
                }
            }
            "share_thumb" if matches!(self.doing, Doing::Sending { .. }) => self.tell(format!("picture({})", v["v"])),
            "nearby" if matches!(self.doing, Doing::Sending { .. }) => self.tell(format!("nearby({})", v["devices"])),
            "share_over" if matches!(self.doing, Doing::Sending { .. }) => self.tell(format!("over({})", v["ok"])),
            "share_sent" if matches!(self.doing, Doing::Sending { .. }) => self.tell(format!("sent({})", v["ok"])),
            _ => return false,
        }
        let _ = st;
        true
    }

    /// Something the page said. Whether it was meant for us.
    pub fn answer(&mut self, t: &str, v: &Value, proxy: &EventLoopProxy<UserEvent>, st: &Option<status::Status>) -> bool {
        match t {
            "air_ready" => {
                self.ready = true;
                for script in std::mem::take(&mut self.waiting) {
                    self.tell(script);
                }
            }
            "air_fits" => {
                let (Some((w, wv)), Ok((width, height))) = (&self.window, <(f64, f64)>::deserialize(v)) else { return true };
                let displays = platform::displays();
                let Some(d) = displays.iter().find(|d| d.contains(0.0, 0.0)).or(displays.first()) else { return true };
                let k = platform::pointer_scale();
                let (width, height) = (width * k, height * k);
                let y = if matches!(self.doing, Doing::Asked { .. }) { d.y } else { d.y + (d.h - height) * 0.42 };
                flight::set_bounds(w, Rect { x: d.x + (d.w - width) / 2.0, y, w: width, h: height });
                w.set_visible(true);
                let _ = wv.evaluate_script("enter()");
            }
            "air_answer" => {
                if let Doing::Asked { talk, accepted } = &mut self.doing {
                    *accepted = v == true;
                    talk::say(*talk, &json!({ "accept": v == true }));
                }
            }
            "air_choose" => {
                let Doing::Sending { paths, choose } = &self.doing else { return true };
                let Some(name) = v.as_str() else {
                    // The Mac itself: straight to its Downloads.
                    let (paths, p) = (paths.clone(), proxy.clone());
                    let address = st.as_ref().and_then(|s| s.peer_address.as_ref()?.parse().ok());
                    let linked = st.as_ref().is_some_and(|s| s.about.is_some());
                    std::thread::spawn(move || {
                        let sent = address.ok_or("not connected".into()).and_then(|a| files::send(a, &Config::load().code, Purpose::Drop, Batch::of_files(&paths, None)?, linked, &mut |_| {}));
                        let _ = p.send_event(UserEvent::Files(json!({ "t": "share_sent", "ok": sent.unwrap_or(false) })));
                    });
                    return true;
                };
                if let Some(c) = choose {
                    let _ = c.send(name.into());
                }
            }
            "air_gone" => self.close(),
            _ => return false,
        }
        true
    }

    fn close(&mut self) {
        if let Doing::Asked { talk, .. } = self.doing {
            talk::end(talk);
        }
        *self = Share { picked: std::mem::take(&mut self.picked), ..Share::new() };
    }

    fn show(&mut self, target: &tao::event_loop::EventLoopWindowTarget<UserEvent>, proxy: &EventLoopProxy<UserEvent>, script: String) {
        self.ready = false;
        self.waiting.clear();
        self.window = flight::open(target, proxy, HTML);
        self.tell(script);
    }

    fn tell(&mut self, script: String) {
        match &self.window {
            Some((_, wv)) if self.ready => {
                let _ = wv.evaluate_script(&script);
            }
            _ => self.waiting.push(script),
        }
    }

    /// The PC's AirDrop window. The Mac gets the files right away, so that its own window can find
    /// out who's nearby.
    #[cfg(windows)]
    fn send(&mut self, paths: Vec<PathBuf>, target: &tao::event_loop::EventLoopWindowTarget<UserEvent>, proxy: &EventLoopProxy<UserEvent>, st: &Option<status::Status>) {
        let peer = st.as_ref().filter(|s| s.peer_os.as_deref() == Some("Mac")).and_then(|s| s.peer.clone());
        let can = st.as_ref().and_then(|s| s.about.as_ref()).is_some_and(|a| !update::newer("0.13.0", &a.version));
        let address = st.as_ref().and_then(|s| s.peer_address.as_ref()?.parse().ok());
        let name = paths.first().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
        let about = json!({ "mac": peer, "able": can, "name": name, "count": paths.len() });
        let (tx, choices) = std::sync::mpsc::channel();
        self.doing = Doing::Sending { paths: paths.clone(), choose: Some(tx) };
        self.show(target, proxy, format!("share({about})"));
        let p = proxy.clone();
        if let [path] = &paths[..] {
            let (path, p) = (path.clone(), proxy.clone());
            std::thread::spawn(move || {
                if let Some(url) = shot::thumb(&path, 200) {
                    let _ = p.send_event(UserEvent::Files(json!({ "t": "share_thumb", "v": url })));
                }
            });
        }
        let Some(address) = address.filter(|_| can && peer.is_some()) else { return };
        std::thread::spawn(move || {
            let say = |v: Value| {
                let _ = p.send_event(UserEvent::Files(v));
            };
            let over = Batch::of_files(&paths, None)
                .and_then(|batch| files::airdrop(address, &Config::load().code, batch, &mut |devices: Vec<Device>| say(json!({ "t": "nearby", "devices": devices })), &choices));
            if let Err(e) = &over {
                eprintln!("AirDrop: {e}");
            }
            say(json!({ "t": "share_over", "ok": over.is_ok() }));
        });
    }
}

/// Open the Mac's AirDrop window for the PC, and keep telling it who's there.
#[cfg(target_os = "macos")]
fn watch(v: &Value) {
    let paths: Vec<PathBuf> = Vec::deserialize(&v["paths"]).unwrap_or_default();
    let Some(talk) = v["talk"].as_u64() else { return };
    if !platform::airdrop(&paths) {
        return talk::end(talk);
    }
    std::thread::spawn(move || {
        let began = std::time::Instant::now();
        let (mut last, mut seen): (Vec<Device>, bool) = (Vec::new(), false);
        loop {
            std::thread::sleep(Duration::from_millis(400));
            let result = platform::airdrop_result();
            let there = platform::airdrop_circles();
            if let Some(devices) = &there {
                seen = true;
                if *devices != last && !devices.is_empty() {
                    last = devices.clone();
                    talk::say(talk, &json!({ "devices": last }));
                }
            }
            if let Some(ok) = result {
                let done = last.iter().map(|d| Device { status: if ok && platform::airdrop_chosen().as_ref() == Some(&d.name) { "Sent".into() } else { d.status.clone() }, ..d.clone() });
                talk::say(talk, &json!({ "devices": done.collect::<Vec<_>>() }));
                break;
            }
            // Closed by hand, or it never came up. The PC hanging up closes it, too.
            if (seen && there.is_none()) || (!seen && began.elapsed() > Duration::from_secs(8)) || !talk::alive(talk) {
                platform::airdrop_cancel();
                break;
            }
        }
        talk::end(talk);
    });
}
