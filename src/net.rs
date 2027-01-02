//! Encrypted peer connection (SPAKE2 pairing, then Noise NNpsk0 over TCP) plus LAN discovery (mDNS).

use std::collections::{HashMap, HashSet, VecDeque};
use std::error::Error;
use std::fs::File;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use log::{debug, info, warn};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use sha2::Sha256;
use snow::TransportState;
use ml_kem::{Decapsulate, Encapsulate, Kem, KeyExport, MlKem768};
use spake2::{Ed25519Group, Identity, Password, Spake2};

use crate::config::{Config, normalize_code};
use crate::core::{Core, Peer};
use crate::proto::{Link, Msg, Os, PROTOCOL_VERSION};

pub mod files;

type Res<T> = Result<T, Box<dyn Error + Send + Sync>>;

const NOISE: &str = "Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s";
/// Starts the first frame each side sends, followed by its `PROTOCOL_VERSION` (big-endian u32).
const MAGIC: &[u8; 8] = b"MagicInp";
/// Labels binding the pairing exchange and the key it yields to this protocol.
const PAKE_ID: &str = "magicinput/pake";
const PSK_INFO: &[u8] = b"magicinput/noise-psk/spake2+mlkem768";
/// Sizes of the pairing message parts: a symmetric SPAKE2 message, and the ML-KEM-768
/// encapsulation key (dialer) or ciphertext (listener) that follows it.
const SPAKE2_LEN: usize = 33;
const ENCAPSULATION_KEY_LEN: usize = 1184;
const CIPHERTEXT_LEN: usize = 1088;
/// At most this many incoming connections may be pairing at once.
const MAX_PENDING: usize = 8;
/// At most this many discovered computers are remembered (and dialed).
const MAX_FOUND: usize = 16;
const SERVICE: &str = "_magicinput._tcp.local.";
const MAX_FRAME: usize = 65535;
const TIMEOUT: Duration = Duration::from_secs(5);
/// Retry quietly while the other computer is offline. Changes can wake the dialer sooner.
const RETRY: Duration = Duration::from_secs(3);
/// Bound reconnect attempts even if a peer repeatedly pairs and immediately disconnects.
const MIN_DIAL_INTERVAL: Duration = Duration::from_millis(250);
/// File connections wait longer: saving the end of a big file can take a while.
const FILE_TIMEOUT: Duration = Duration::from_secs(30);
// Only Macs send files (AirDrops) for now.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
/// File data per message (a frame holds 65535 bytes, minus encryption and message overhead).
const CHUNK: usize = 60_000;

struct Active {
    generation: u64,
    peer_id: String,
    /// Id of the computer that dialed; used to break ties when both dial at once.
    dialer_id: String,
    stream: Arc<TcpStream>,
}

#[derive(PartialEq)]
struct Found {
    host: String,
    port: u16,
    addrs: Vec<SocketAddr>,
}

pub struct Net {
    cfg: RwLock<Config>,
    core: &'static Core,
    active: Mutex<Option<Active>>,
    next_gen: AtomicU64,
    /// Peers found via mDNS, by id.
    found: Mutex<HashMap<String, Found>>,
    /// Multiple changes before the next scan only need one wakeup.
    wake_dialer: Sender<()>,
    mdns: Mutex<Option<ServiceDaemon>>,
    /// Full name of our current mDNS registration.
    registered: Mutex<Option<String>>,
    /// Paces pairing attempts from other computers, and to them.
    inbound: Mutex<Throttle>,
    outbound: Mutex<Throttle>,
    /// Incoming connections still pairing.
    pending: AtomicUsize,
}

static RUNNING: OnceLock<Arc<Net>> = OnceLock::new();

/// The running service's network side.
pub fn running() -> Option<&'static Arc<Net>> {
    RUNNING.get()
}

pub fn start(cfg: Config, core: &'static Core) -> Res<Arc<Net>> {
    // Retry briefly: right after a restart the previous copy may still hold the port.
    let mut tries = 0;
    let listener = loop {
        match TcpListener::bind(("0.0.0.0", cfg.port)) {
            Ok(l) => break l,
            Err(e) if tries < 20 => {
                debug!("port {} busy ({e}), retrying", cfg.port);
                tries += 1;
                thread::sleep(Duration::from_millis(500));
            }
            Err(e) => return Err(format!("can't listen on port {} (is magicinput already running?): {e}", cfg.port).into()),
        }
    };
    let (net, changes) = Net::new(cfg, core);

    let n = net.clone();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let Ok(addr) = stream.peer_addr() else { continue };
            if !same_lan(addr.ip()) {
                debug!("Ignoring connection from {addr}: not on this local network");
                continue;
            }
            if n.pending.load(Ordering::SeqCst) >= MAX_PENDING {
                debug!("Ignoring connection from {addr}: too many computers pairing at once");
                continue;
            }
            if !n.inbound.lock().unwrap().try_begin(addr.ip(), Instant::now()) {
                debug!("Ignoring connection from {addr}: waiting after failed pairing attempts");
                continue;
            }
            n.pending.fetch_add(1, Ordering::SeqCst);
            let n = n.clone();
            thread::spawn(move || {
                if let Err(e) = n.clone().establish(stream, false) {
                    let wait = n.inbound.lock().unwrap().waiting(addr.ip());
                    warn!("Incoming connection from {addr} failed: {e}{}", pause(wait));
                }
            });
        }
    });

    if let Err(e) = net.clone().discovery() {
        warn!("Auto-discovery unavailable ({e}); set peer_addr with `magicinput peer <ip>`");
    }

    let n = net.clone();
    thread::spawn(move || n.dialer(changes));
    let _ = RUNNING.set(net.clone());
    Ok(net)
}

impl Net {
    fn new(cfg: Config, core: &'static Core) -> (Arc<Self>, Receiver<()>) {
        let (wake_dialer, changes) = crossbeam_channel::bounded(1);
        let net = Arc::new(Net {
            cfg: RwLock::new(cfg),
            core,
            active: Mutex::new(None),
            next_gen: AtomicU64::new(1),
            found: Mutex::new(HashMap::new()),
            wake_dialer,
            mdns: Mutex::new(None),
            registered: Mutex::new(None),
            inbound: Mutex::new(Throttle::new(true)),
            outbound: Mutex::new(Throttle::new(false)),
            pending: AtomicUsize::new(0),
        });
        (net, changes)
    }

    /// Apply settings changed while running. A new pairing code takes effect right away:
    /// we re-advertise under the new code and drop the current connection.
    pub fn reload(&self, new: Config) {
        let old = std::mem::replace(&mut *self.cfg.write().unwrap(), new.clone());
        if old.code != new.code || old.name != new.name {
            // Attempts that failed with the previous code don't count against anyone.
            self.inbound.lock().unwrap().clear();
            self.outbound.lock().unwrap().clear();
            if let Err(e) = self.register() {
                warn!("Could not re-advertise: {e}");
            }
            if let Some(a) = self.active.lock().unwrap().as_ref() {
                let _ = a.stream.shutdown(std::net::Shutdown::Both);
            }
            info!("Pairing code changed");
        }
        if old.peer_addr != new.peer_addr || old.code != new.code || old.name != new.name {
            let _ = self.wake_dialer.try_send(());
        }
    }

    /// Advertise ourselves on the local network (replacing any previous advertisement).
    fn register(&self) -> Res<()> {
        let cfg = self.cfg.read().unwrap().clone();
        let mdns = self.mdns.lock().unwrap();
        let Some(mdns) = mdns.as_ref() else { return Ok(()) };
        if let Some(old) = self.registered.lock().unwrap().take() {
            let _ = mdns.unregister(&old);
        }
        let instance = format!("{}-{}", cfg.name, cfg.id);
        let host = format!("magicinput-{}.local.", cfg.id);
        let props = txt_properties(&cfg);
        let info = ServiceInfo::new(SERVICE, &instance, &host, "", cfg.port, &props[..])?.enable_addr_auto();
        *self.registered.lock().unwrap() = Some(info.get_fullname().to_string());
        mdns.register(info)?;
        Ok(())
    }

    fn dialer(self: Arc<Self>, changes: Receiver<()>) {
        loop {
            let mut next_dial = Instant::now();
            if self.active.lock().unwrap().is_none() {
                let cfg = self.cfg.read().unwrap().clone();
                let mut targets: Vec<SocketAddr> = Vec::new();
                if let Some(addr) = &cfg.peer_addr {
                    let with_port = if addr.contains(':') { addr.clone() } else { format!("{addr}:{}", cfg.port) };
                    targets.extend(with_port.to_socket_addrs().into_iter().flatten().filter(|a| same_lan(a.ip())));
                }
                // For discovered peers only the smaller id dials, so we don't race each other. Any
                // MagicInput computer is dialed: pairing decides whether it's ours.
                let peers: Vec<(Vec<SocketAddr>, String, u16)> = self
                    .found
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(id, _)| cfg.id < **id)
                    .map(|(_, f)| (f.addrs.clone(), f.host.clone(), f.port))
                    .collect();
                for (addrs, host, port) in peers {
                    // mDNS sometimes reports the service before its address; ask the system resolver.
                    let addrs = if addrs.is_empty() {
                        (host.trim_end_matches('.'), port).to_socket_addrs().map(|a| a.collect()).unwrap_or_default()
                    } else {
                        addrs
                    };
                    targets.extend(addrs.into_iter().filter(|a| a.is_ipv4() && same_lan(a.ip())));
                }
                // The configured address can also appear in discovery. Try it only once.
                let mut seen = HashSet::new();
                for addr in targets.into_iter().filter(|a| seen.insert(*a)) {
                    if self.active.lock().unwrap().is_some() {
                        break;
                    }
                    if !self.outbound.lock().unwrap().try_begin(addr.ip(), Instant::now()) {
                        debug!("{addr}: waiting after failed pairing attempts");
                        continue;
                    }
                    next_dial = Instant::now() + MIN_DIAL_INTERVAL;
                    match TcpStream::connect_timeout(&addr, Duration::from_secs(2)) {
                        Ok(s) => match self.clone().establish(s, true) {
                            Ok(()) => break,
                            Err(e) => {
                                let wait = self.outbound.lock().unwrap().waiting(addr.ip());
                                warn!("Connecting to {addr} failed: {e}{}", pause(wait));
                            }
                        },
                        Err(e) => {
                            // Nobody answered, so no pairing was attempted.
                            self.outbound.lock().unwrap().not_attempted(addr.ip());
                            debug!("{addr}: {e}");
                        }
                    }
                }
            }
            // A signal sent while establish() was reading the old session is still pending.
            let _ = changes.recv_timeout(RETRY);
            if let Some(delay) = next_dial.checked_duration_since(Instant::now()) {
                thread::sleep(delay);
            }
        }
    }

    fn discovery(self: Arc<Self>) -> Res<()> {
        let mdns = ServiceDaemon::new()?;
        let rx = mdns.browse(SERVICE)?;
        *self.mdns.lock().unwrap() = Some(mdns);
        self.register()?;
        thread::spawn(move || {
            let mut other_versions = HashSet::new();
            while let Ok(ev) = rx.recv() {
                if let ServiceEvent::ServiceRemoved(_, fullname) = &ev {
                    // Forget addresses of computers that went away, so we stop dialing them.
                    self.found.lock().unwrap().retain(|id, _| !fullname.contains(id.as_str()));
                }
                if let ServiceEvent::ServiceResolved(s) = ev {
                    let Some(id) = s.get_property_val_str("id") else { continue };
                    if id == self.cfg.read().unwrap().id {
                        continue;
                    }
                    // Older versions can't pair with this one; their computers don't advertise `v`.
                    if s.get_property_val_str("v") != Some(PROTOCOL_VERSION.to_string().as_str()) {
                        if other_versions.insert(id.to_string()) {
                            warn!("{} runs a different version of MagicInput: update MagicInput on both computers", s.host);
                        }
                        continue;
                    }
                    let addrs: Vec<SocketAddr> = s
                        .get_addresses_v4()
                        .into_iter()
                        .map(|ip| SocketAddr::new(ip.into(), s.get_port()))
                        .collect();
                    debug!("Discovered {id} ({}) at {addrs:?}", s.host);
                    let peer = Found { host: s.host.clone(), port: s.get_port(), addrs };
                    if remember(&mut self.found.lock().unwrap(), id, peer)
                        && self.cfg.read().unwrap().id.as_str() < id
                    {
                        let _ = self.wake_dialer.try_send(());
                    }
                }
            }
        });
        Ok(())
    }

    /// Handshake, exchange hellos, then run the reader until the connection drops.
    fn establish(self: Arc<Self>, mut stream: TcpStream, dialer: bool) -> Res<()> {
        let paired = (|| {
            stream.set_nodelay(true)?;
            prioritize(&stream);
            stream.set_read_timeout(Some(TIMEOUT))?;
            stream.set_write_timeout(Some(TIMEOUT))?;
            self.pair(&mut stream, dialer)
        })();
        if !dialer {
            self.pending.fetch_sub(1, Ordering::SeqCst);
        }
        let mut noise = paired?;

        let cfg = self.cfg.read().unwrap().clone();
        let hello = Msg::Hello {
            id: cfg.id.clone(),
            name: cfg.name.clone(),
            os: Os::current(),
            version: PROTOCOL_VERSION,
            peer_side: cfg.peer_side,
            screens: crate::platform::logical_displays(),
            layout: cfg.layout.clone(),
            layout_time: cfg.layout_time,
            access: true,
        };
        write_msg(&mut stream, &mut noise, &hello)?;
        let (first, can_pin) = read_intro(&mut stream, &mut noise)?;
        if let Msg::Offer { name, size, force, idle_ms } = first {
            return receive_offer(&mut stream, &mut noise, &name, size, force, idle_ms);
        }
        if let Msg::Link(Link::Carry(carry)) = first {
            return files::receive(&mut stream, &mut noise, carry, self.core);
        }
        if let Msg::Link(Link::Offered { from, names, known }) = first {
            return files::offered(&mut stream, &mut noise, &from, &names, known, self.core);
        }
        if let Msg::Link(Link::AirDrop(list)) = first {
            return files::pass_on(&mut stream, &mut noise, &list, self.core);
        }
        let Msg::Hello { id, name, os, version, peer_side, screens, layout, layout_time, .. } = first else {
            return Err("expected hello".into());
        };
        if version != PROTOCOL_VERSION {
            return Err(format!("{name} runs protocol v{version}, this computer v{PROTOCOL_VERSION}: update MagicInput on both computers").into());
        }
        if id == cfg.id {
            return Err("connected to myself".into());
        }

        let generation = self.next_gen.fetch_add(1, Ordering::SeqCst);
        let noise = Arc::new(Mutex::new(noise));
        let addr = stream.peer_addr()?;
        let writer = Arc::new(stream.try_clone()?);
        let (tx, rx) = crossbeam_channel::unbounded();
        {
            let mut active = self.active.lock().unwrap();
            let dialer_id = if dialer { cfg.id.clone() } else { id.clone() };
            if let Some(old) = active.as_ref() {
                // Keep exactly one connection: the one dialed by the smaller id.
                if old.peer_id == id && dialer_id < old.dialer_id {
                    let _ = old.stream.shutdown(std::net::Shutdown::Both);
                    self.core.on_disconnect();
                } else {
                    return Ok(());
                }
            }
            *active = Some(Active {
                generation,
                peer_id: id.clone(),
                dialer_id,
                stream: writer.clone(),
            });
            // Keep the socket and input state in sync if two sessions finish at once.
            info!("Secure connection with {name} ({addr})");
            self.core.on_connect(Peer { name, os, side_hint: peer_side, screens, layout, layout_time, can_pin }, tx);
        }

        let sender = noise.clone();
        thread::spawn(move || Self::writer(writer, sender, rx));
        let r = (|| -> Res<()> {
            loop {
                let frame = read_frame(&mut stream)?;
                let mut buf = vec![0u8; frame.len()];
                let n = noise.lock().unwrap().read_message(&frame, &mut buf)?;
                self.core.heard();
                match decode_msg(&buf[..n])? {
                    Msg::Ping => {}
                    m => {
                        // A reader can finish decrypting after a replacement has taken over.
                        let active = self.active.lock().unwrap();
                        if !active.as_ref().is_some_and(|a| a.generation == generation) {
                            return Ok(());
                        }
                        self.core.on_remote(m);
                    }
                }
            }
        })();
        debug!("reader ended: {r:?}");

        let mut active = self.active.lock().unwrap();
        if active.as_ref().is_some_and(|a| a.generation == generation) {
            let _ = stream.shutdown(std::net::Shutdown::Both);
            *active = None;
            self.core.on_disconnect();
            let _ = self.wake_dialer.try_send(());
        }
        Ok(())
    }

    /// Pair over a fresh connection with the current code; success clears earlier failed attempts
    /// from (or to) that address.
    fn pair(&self, stream: &mut TcpStream, initiator: bool) -> Res<TransportState> {
        let code = self.cfg.read().unwrap().code.clone();
        let noise = secure(stream, &code, initiator)?;
        let ip = stream.peer_addr()?.ip();
        let throttle = if initiator { &self.outbound } else { &self.inbound };
        throttle.lock().unwrap().succeeded(ip);
        Ok(noise)
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    /// Offer a file to the other computer over a connection of its own. `force`: our user is
    /// working on the other computer. Returns whether it took the file and saved all of it.
    pub fn send_file(&self, path: &Path, force: bool) -> Res<bool> {
        let Some(addr) = self.peer_address() else { return Ok(false) };
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(FILE_TIMEOUT))?;
        stream.set_write_timeout(Some(FILE_TIMEOUT))?;
        let mut noise = self.pair(&mut stream, true)?;
        let Msg::Hello { version, .. } = read_msg(&mut stream, &mut noise)? else {
            return Err("expected hello".into());
        };
        if version != PROTOCOL_VERSION {
            return Err(format!("the other computer runs protocol v{version}, this one v{PROTOCOL_VERSION}: update MagicInput on both computers").into());
        }
        offer_file(&mut stream, &mut noise, path, force, crate::platform::idle_ms())
    }

    /// Sends queued messages, and a ping every second so both sides notice a dead link.
    fn writer(stream: Arc<TcpStream>, noise: Arc<Mutex<TransportState>>, out: Receiver<Msg>) {
        loop {
            let mut msg = match out.recv_timeout(Duration::from_secs(1)) {
                Ok(m) => m,
                Err(RecvTimeoutError::Timeout) => Msg::Ping,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            // Merge a burst of pointer movement (e.g. a 1000 Hz mouse) into one message.
            let mut next = None;
            if let Msg::Move { dx, dy, t } = &mut msg {
                while let Ok(m) = out.try_recv() {
                    match m {
                        Msg::Move { dx: x, dy: y, t: newer } => {
                            *dx += x;
                            *dy += y;
                            *t = newer;
                        }
                        other => {
                            next = Some(other);
                            break;
                        }
                    }
                }
            }
            for m in std::iter::once(msg).chain(next) {
                // A stalled socket must not block decryption, shutdown or a new session.
                let frame = encrypt_msg(&mut noise.lock().unwrap(), &m);
                if let Err(e) = frame.and_then(|bytes| write_frame(&stream, &bytes)) {
                    warn!("Send failed: {e}");
                    let _ = stream.shutdown(std::net::Shutdown::Both);
                    return;
                }
            }
        }
    }
}

/// Ignore repeated announcements and retain known addresses during a partial mDNS refresh.
fn remember(found: &mut HashMap<String, Found>, id: &str, mut peer: Found) -> bool {
    peer.addrs.sort_unstable();
    if let Some(old) = found.get(id) {
        if peer.addrs.is_empty() && peer.host == old.host && peer.port == old.port {
            return false;
        }
        if old == &peer {
            return false;
        }
    } else if found.len() >= MAX_FOUND {
        debug!("Ignoring {id}: too many computers nearby");
        return false;
    }
    found.insert(id.to_owned(), peer);
    true
}

/// Another computer running MagicInput on this network.
pub struct Nearby {
    pub name: String,
    pub address: Option<String>,
    /// Runs a version of MagicInput that can pair with this one. Whether it uses the same code
    /// is only known once it connects.
    pub compatible: bool,
}

/// What we advertise over mDNS. Nothing here depends on the pairing code.
fn txt_properties(cfg: &Config) -> Vec<(&'static str, String)> {
    vec![("id", cfg.id.clone()), ("n", cfg.name.clone()), ("v", PROTOCOL_VERSION.to_string())]
}

/// Look for other computers running MagicInput on the local network (for `magicinput status`).
pub fn discover(cfg: &Config, wait: Duration) -> Vec<Nearby> {
    let Ok(mdns) = ServiceDaemon::new() else { return Vec::new() };
    let Ok(rx) = mdns.browse(SERVICE) else { return Vec::new() };
    let deadline = std::time::Instant::now() + wait;
    let mut found: HashMap<String, Nearby> = HashMap::new();
    while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(ServiceEvent::ServiceResolved(s)) => {
                let Some(id) = s.get_property_val_str("id") else { continue };
                if id == cfg.id {
                    continue;
                }
                // Older versions don't advertise the name; it's also the start of the instance name.
                let name = s.get_property_val_str("n").map(str::to_string).unwrap_or_else(|| {
                    let instance = s.fullname.split("._magicinput").next().unwrap_or(&s.fullname);
                    instance.strip_suffix(&format!("-{id}")).unwrap_or(instance).to_string()
                });
                let address = s.get_addresses_v4().into_iter().next().map(|ip| ip.to_string());
                let compatible = s.get_property_val_str("v") == Some(PROTOCOL_VERSION.to_string().as_str());
                found.insert(id.to_string(), Nearby { name, address, compatible });
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = mdns.shutdown();
    found.into_values().collect()
}

/// Ask Wi-Fi to treat our packets as interactive (voice-class) traffic: lower latency on busy air.
#[cfg(target_os = "macos")]
fn prioritize(stream: &TcpStream) {
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn setsockopt(fd: i32, level: i32, name: i32, value: *const std::ffi::c_void, len: u32) -> i32;
    }
    const SOL_SOCKET: i32 = 0xffff;
    const SO_NET_SERVICE_TYPE: i32 = 0x1116;
    const NET_SERVICE_TYPE_VO: i32 = 4;
    let v = NET_SERVICE_TYPE_VO;
    unsafe {
        setsockopt(stream.as_raw_fd(), SOL_SOCKET, SO_NET_SERVICE_TYPE, (&v as *const i32).cast(), 4);
    }
}

#[cfg(not(target_os = "macos"))]
fn prioritize(_stream: &TcpStream) {}

/// Only talk to computers on the same local network: loopback, or an address inside the subnet
/// of one of our own network interfaces. VPN/Tailscale (100.64.0.0/10) and the internet are refused.
fn same_lan(ip: IpAddr) -> bool {
    let ip = match ip {
        IpAddr::V4(v4) => v4,
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4,
            None => return v6.is_loopback(),
        },
    };
    if ip.is_loopback() {
        return true;
    }
    let cgnat = |a: Ipv4Addr| a.octets()[0] == 100 && (a.octets()[1] & 0xC0) == 64;
    if cgnat(ip) {
        return false;
    }
    let Ok(ifaces) = if_addrs::get_if_addrs() else { return false };
    ifaces.iter().any(|i| match &i.addr {
        if_addrs::IfAddr::V4(a) if !a.ip.is_loopback() && !cgnat(a.ip) => {
            let m = u32::from(a.netmask);
            m != 0 && u32::from(a.ip) & m == u32::from(ip) & m
        }
        _ => false,
    })
}

/// Pair with the computer on the other end of `stream` and open the encrypted channel.
///
/// Each side first sends `MAGIC` and its protocol version, then a symmetric SPAKE2 message
/// for the normalized pairing code. HKDF of the SPAKE2 key (salted with everything sent so
/// far) is the Noise pre-shared key, and the same transcript is the Noise prologue. Only a
/// computer with the same code and protocol version completes the Noise handshake; the code
/// itself is never sent.
fn secure(stream: &mut TcpStream, code: &str, initiator: bool) -> Res<TransportState> {
    let mut intro = MAGIC.to_vec();
    intro.extend_from_slice(&PROTOCOL_VERSION.to_be_bytes());
    write_frame(stream, &intro)?;
    let theirs = read_frame(stream).map_err(|e| {
        format!("the other computer closed the connection before pairing ({e}); it may run an older MagicInput (update MagicInput on both computers), or be waiting after failed attempts")
    })?;
    if theirs.len() != intro.len() || theirs[..MAGIC.len()] != MAGIC[..] {
        return Err("the other computer runs an older MagicInput: update MagicInput on both computers".into());
    }
    let version = u32::from_be_bytes(theirs[MAGIC.len()..].try_into()?);
    if version != PROTOCOL_VERSION {
        return Err(format!("the other computer runs protocol v{version}, this one v{PROTOCOL_VERSION}: update MagicInput on both computers").into());
    }

    // The dialer's message carries a fresh ML-KEM-768 encapsulation key after its SPAKE2 part;
    // the listener reads it first and answers with its SPAKE2 part plus the ML-KEM ciphertext.
    let id = format!("{PAKE_ID}/v{PROTOCOL_VERSION}");
    let (pake, spake) = Spake2::<Ed25519Group>::start_symmetric(&Password::new(normalize_code(code).as_bytes()), &Identity::new(id.as_bytes()));
    let stopped = |e| format!("the other computer stopped pairing ({e}); check both use the same code");
    let (ours, peer, kem_secret) = if initiator {
        let (dk, ek) = MlKem768::generate_keypair();
        let ours = [spake.as_slice(), ek.to_bytes().as_slice()].concat();
        write_frame(stream, &ours)?;
        let peer = read_frame(stream).map_err(stopped)?;
        let ct = kem_part(&peer, CIPHERTEXT_LEN)?;
        let ct = ml_kem::Ciphertext::<MlKem768>::try_from(ct).map_err(|_| "invalid pairing message")?;
        let secret = dk.decapsulate(&ct);
        (ours, peer, secret)
    } else {
        let peer = read_frame(stream).map_err(stopped)?;
        let ek = kem_part(&peer, ENCAPSULATION_KEY_LEN)?;
        let ek = ml_kem::Key::<ml_kem::EncapsulationKey768>::try_from(ek).map_err(|_| "invalid pairing message")?;
        let ek = ml_kem::EncapsulationKey768::new(&ek).map_err(|_| "invalid pairing message")?;
        let (ct, secret) = ek.encapsulate();
        let ours = [spake.as_slice(), ct.as_slice()].concat();
        write_frame(stream, &ours)?;
        (ours, peer, secret)
    };
    let kem_len = if initiator { CIPHERTEXT_LEN } else { ENCAPSULATION_KEY_LEN };
    let key = pake.finish(&peer[..peer.len() - kem_len]).map_err(|e| format!("invalid pairing message: {e:?}"))?;

    let (first, second) = if initiator { (&ours, &peer) } else { (&peer, &ours) };
    let mut transcript = intro;
    transcript.extend_from_slice(first);
    transcript.extend_from_slice(second);
    let psk = derive_psk(&transcript, &key, &kem_secret)?;

    let builder = snow::Builder::new(NOISE.parse()?).psk(0, &psk)?.prologue(&transcript)?;
    let mut buf = vec![0u8; MAX_FRAME];
    let mismatch = "the pairing codes don't match";
    let mut hs = if initiator { builder.build_initiator()? } else { builder.build_responder()? };
    if initiator {
        let n = hs.write_message(&[], &mut buf)?;
        write_frame(stream, &buf[..n])?;
        let reply = read_frame(stream).map_err(|_| mismatch)?;
        hs.read_message(&reply, &mut buf).map_err(|_| mismatch)?;
    } else {
        hs.read_message(&read_frame(stream)?, &mut buf).map_err(|_| mismatch)?;
        let n = hs.write_message(&[], &mut buf)?;
        write_frame(stream, &buf[..n])?;
    }
    Ok(hs.into_transport_mode()?)
}

/// The ML-KEM part at the end of a pairing message (`len` bytes after the SPAKE2 part).
fn kem_part(msg: &[u8], len: usize) -> Res<&[u8]> {
    if msg.len() != SPAKE2_LEN + len {
        return Err("invalid pairing message".into());
    }
    Ok(&msg[SPAKE2_LEN..])
}

/// The Noise pre-shared key: HKDF-SHA256 over the SPAKE2 key and the ML-KEM shared secret,
/// salted with the transcript. Recorded traffic stays secret unless both are broken: SPAKE2
/// (with X25519 in Noise) falls to a quantum computer, ML-KEM is designed not to.
fn derive_psk(transcript: &[u8], spake_key: &[u8], kem_secret: &[u8]) -> Res<[u8; 32]> {
    let mut psk = [0u8; 32];
    hkdf::Hkdf::<Sha256>::new(Some(transcript), &[spake_key, kem_secret].concat())
        .expand(PSK_INFO, &mut psk)
        .map_err(|_| "key derivation failed")?;
    Ok(psk)
}

/// Log text for how long an address waits before its next pairing attempt.
fn pause(wait: Duration) -> String {
    if wait.is_zero() { String::new() } else { format!(" (next pairing attempt allowed in {} s)", wait.as_secs()) }
}

/// Paces pairing attempts per address so codes can't be tried quickly. Each address gets a
/// few attempts in a row, then waits longer before each next one (up to ten seconds); waiting
/// is forgotten after ten quiet minutes. An attempt counts as failed from the moment it
/// starts until it succeeds, so parallel attempts are paced too. Inbound, addresses that
/// never paired also share an overall budget per minute.
struct Throttle {
    peers: HashMap<IpAddr, Strikes>,
    /// Whether the overall budget applies.
    overall: bool,
    /// Starts of recent attempts from addresses that never paired.
    recent: VecDeque<Instant>,
    /// Addresses that paired since MagicInput started.
    paired: HashSet<IpAddr>,
}

#[derive(Clone, Copy)]
struct Strikes {
    count: u32,
    last: Instant,
}

impl Throttle {
    /// Attempts in a row before waiting starts.
    const FREE: u32 = 3;
    const MAX_WAIT: Duration = Duration::from_secs(10);
    const FORGET: Duration = Duration::from_secs(600);
    const MINUTE: Duration = Duration::from_secs(60);
    /// Attempts per minute from addresses that never paired, all together.
    const OVERALL: usize = 30;

    fn new(overall: bool) -> Throttle {
        Throttle { peers: HashMap::new(), overall, recent: VecDeque::new(), paired: HashSet::new() }
    }

    /// How long to wait after `count` attempts that didn't succeed.
    fn wait(count: u32) -> Duration {
        match count.checked_sub(Self::FREE + 1) {
            None => Duration::ZERO,
            Some(n) => Duration::from_secs(1 << n.min(6)).min(Self::MAX_WAIT),
        }
    }

    /// How long `ip` has to wait before its next attempt.
    fn waiting(&self, ip: IpAddr) -> Duration {
        self.peers.get(&ip).map_or(Duration::ZERO, |s| Self::wait(s.count))
    }

    /// Whether an attempt with `ip` may start now; if so it's counted.
    fn try_begin(&mut self, ip: IpAddr, now: Instant) -> bool {
        self.peers.retain(|_, s| now.duration_since(s.last) < Self::FORGET);
        if self.peers.get(&ip).is_some_and(|s| now < s.last + Self::wait(s.count)) {
            return false;
        }
        if self.overall && !self.paired.contains(&ip) {
            while self.recent.front().is_some_and(|t| now.duration_since(*t) >= Self::MINUTE) {
                self.recent.pop_front();
            }
            if self.recent.len() >= Self::OVERALL {
                return false;
            }
            self.recent.push_back(now);
        }
        let s = self.peers.entry(ip).or_insert(Strikes { count: 0, last: now });
        s.count += 1;
        s.last = now;
        true
    }

    fn succeeded(&mut self, ip: IpAddr) {
        self.peers.remove(&ip);
        self.paired.insert(ip);
    }

    /// The attempt never reached the other computer.
    fn not_attempted(&mut self, ip: IpAddr) {
        if let Some(s) = self.peers.get_mut(&ip) {
            s.count = s.count.saturating_sub(1);
        }
    }

    fn clear(&mut self) {
        self.peers.clear();
        self.recent.clear();
    }
}

/// The other computer offers a file: take it into Downloads if its user is working here (or
/// this computer was used more recently), and show it.
fn receive_offer(stream: &mut TcpStream, noise: &mut TransportState, name: &str, size: u64, force: bool, idle_ms: u64) -> Res<()> {
    stream.set_read_timeout(Some(FILE_TIMEOUT))?;
    stream.set_write_timeout(Some(FILE_TIMEOUT))?;
    let here = crate::platform::idle_ms();
    let accept = force || here < idle_ms;
    info!("Offered {name} ({size} bytes): {} (used {here} ms ago here, {idle_ms} ms ago there)", if accept { "taking it" } else { "leaving it there" });
    let dir = directories::UserDirs::new().and_then(|d| d.download_dir().map(Path::to_path_buf)).ok_or("no Downloads folder")?;
    if let Some(path) = receive_file(stream, noise, name, size, accept, &dir)? {
        info!("Saved {}", path.display());
        crate::platform::reveal(&path);
    }
    Ok(())
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
/// Sender side of a file connection, after the hello.
fn offer_file(stream: &mut TcpStream, noise: &mut TransportState, path: &Path, force: bool, idle_ms: u64) -> Res<bool> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let name = path.file_name().and_then(|n| n.to_str()).ok_or("file name isn't text")?.to_string();
    write_msg(stream, noise, &Msg::Offer { name, size, force, idle_ms })?;
    let Msg::Answer { accept } = read_msg(stream, noise)? else {
        return Err("expected an answer".into());
    };
    if !accept {
        return Ok(false);
    }
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        write_msg(stream, noise, &Msg::Data(buf[..n].to_vec()))?;
    }
    match read_msg(stream, noise)? {
        Msg::Received => Ok(true),
        _ => Err("expected a receipt".into()),
    }
}

/// Receiver side: answer, then save the file into `dir` under a free name. Nothing is left
/// behind if the transfer breaks off.
fn receive_file(stream: &mut TcpStream, noise: &mut TransportState, name: &str, size: u64, accept: bool, dir: &Path) -> Res<Option<PathBuf>> {
    write_msg(stream, noise, &Msg::Answer { accept })?;
    if !accept {
        return Ok(None);
    }
    static PART: AtomicU64 = AtomicU64::new(0);
    let name = safe_name(name);
    let part = dir.join(format!("{name}.{}.magicinput", PART.fetch_add(1, Ordering::SeqCst)));
    let r = (|| -> Res<PathBuf> {
        let mut file = File::create(&part)?;
        let mut got = 0u64;
        while got < size {
            let Msg::Data(d) = read_msg(stream, noise)? else {
                return Err("expected file data".into());
            };
            got += d.len() as u64;
            if got > size {
                return Err("more data than announced".into());
            }
            file.write_all(&d)?;
        }
        file.sync_all()?;
        drop(file);
        let dest = free_path(dir, &name);
        std::fs::rename(&part, &dest)?;
        write_msg(stream, noise, &Msg::Received)?;
        Ok(dest)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r.map(Some)
}

/// A file name that is safe on Windows and macOS: no folders, no reserved characters.
fn safe_name(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '_' } else { c }).collect();
    let s = s.trim_matches(|c: char| c == '.' || c.is_whitespace());
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
    match s {
        "" => "file".into(),
        s if reserved => format!("_{s}"),
        s => s.into(),
    }
}

/// `dir/name`, or `dir/name (2).ext` and so on if that's taken.
pub(crate) fn free_path(dir: &Path, name: &str) -> PathBuf {
    let mut path = dir.join(name);
    let mut n = 2;
    while path.exists() {
        path = dir.join(numbered(name, n));
        n += 1;
    }
    path
}

/// `name (2).ext`
fn numbered(name: &str, n: u32) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({n}).{ext}"),
        _ => format!("{name} ({n})"),
    }
}

fn write_msg(stream: &mut TcpStream, noise: &mut TransportState, msg: &Msg) -> Res<()> {
    write_frame(stream, &encrypt_msg(noise, msg)?)
}

// A v7 reader decodes just the postcard value and ignores trailing bytes. Advertise
// support inside the encrypted Hello so older peers can still pair and cross normally.
const PIN_CAPABILITY: &[u8] = b"pin1";
/// Follows a `Leave` whose pointer crossed the edge. Older peers ignore it, like the above.
const EDGE_MARK: &[u8] = b"edge";
/// Follows a `Ping` that carries a `Link`, for the same reason. Nothing to negotiate: a new
/// message type of its own would end the session with an older peer.
const LINK_MARK: &[u8] = b"link";

fn encode_msg(msg: &Msg) -> Res<Vec<u8>> {
    if let Msg::Link(link) = msg {
        let mut plain = postcard::to_stdvec(&Msg::Ping)?;
        plain.extend_from_slice(LINK_MARK);
        plain.extend(postcard::to_stdvec(link)?);
        return Ok(plain);
    }
    let mut plain = postcard::to_stdvec(msg)?;
    if matches!(msg, Msg::Hello { .. }) {
        plain.extend_from_slice(PIN_CAPABILITY);
    } else if matches!(msg, Msg::Leave { edge: true, .. }) {
        plain.extend_from_slice(EDGE_MARK);
    }
    Ok(plain)
}

fn encrypt_msg(noise: &mut TransportState, msg: &Msg) -> Res<Vec<u8>> {
    let plain = encode_msg(msg)?;
    if plain.len() + 16 > MAX_FRAME {
        return Err("message too large".into());
    }
    let mut buf = vec![0u8; plain.len() + 16];
    let n = noise.write_message(&plain, &mut buf)?;
    buf.truncate(n);
    Ok(buf)
}

fn decode_msg(plain: &[u8]) -> Res<Msg> {
    let (mut msg, extra) = postcard::take_from_bytes(plain)?;
    if let Msg::Leave { edge, .. } = &mut msg {
        *edge = extra == EDGE_MARK;
    } else if matches!(msg, Msg::Ping)
        && let Some(Ok(link)) = extra.strip_prefix(LINK_MARK).map(postcard::from_bytes)
    {
        msg = Msg::Link(link);
    }
    Ok(msg)
}

fn read_msg(stream: &mut TcpStream, noise: &mut TransportState) -> Res<Msg> {
    Ok(read_intro(stream, noise)?.0)
}

fn read_intro(stream: &mut TcpStream, noise: &mut TransportState) -> Res<(Msg, bool)> {
    let frame = read_frame(stream)?;
    let mut buf = vec![0u8; frame.len()];
    let n = noise.read_message(&frame, &mut buf)?;
    let (_, extra) = postcard::take_from_bytes::<Msg>(&buf[..n])?;
    Ok((decode_msg(&buf[..n])?, extra == PIN_CAPABILITY))
}

fn write_frame(mut stream: &TcpStream, data: &[u8]) -> Res<()> {
    let mut v = Vec::with_capacity(data.len() + 2);
    v.extend_from_slice(&(data.len() as u16).to_be_bytes());
    v.extend_from_slice(data);
    stream.write_all(&v)?;
    Ok(())
}

fn read_frame(stream: &mut TcpStream) -> Res<Vec<u8>> {
    let mut len = [0u8; 2];
    stream.read_exact(&mut len)?;
    let mut data = vec![0u8; u16::from_be_bytes(len) as usize];
    stream.read_exact(&mut data)?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pair a dialer using `code_a` with a listener using `code_b`.
    pub(super) fn pair(code_a: &'static str, code_b: &str) -> (Res<TransportState>, Res<TransportState>, TcpStream, TcpStream) {
        let (mut b, t) = dial(move |s| secure(s, code_a, true));
        let rb = secure(&mut b, code_b, false);
        if rb.is_err() {
            // As `establish` does: a failed connection is dropped.
            let _ = b.shutdown(std::net::Shutdown::Both);
        }
        let (ra, a) = t.join().unwrap();
        (ra, rb, a, b)
    }

    /// Run `f` on a connection to a local listener; returns the listener's end.
    fn dial<T: Send + 'static>(f: impl FnOnce(&mut TcpStream) -> T + Send + 'static) -> (TcpStream, thread::JoinHandle<(T, TcpStream)>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let t = thread::spawn(move || {
            let mut s = TcpStream::connect(addr).unwrap();
            s.set_read_timeout(Some(TIMEOUT)).unwrap();
            (f(&mut s), s)
        });
        let (b, _) = l.accept().unwrap();
        b.set_read_timeout(Some(TIMEOUT)).unwrap();
        (b, t)
    }

    #[test]
    fn dialer_wakes_on_endpoint_changes_and_after_each_encrypted_session_ends() {
        // Only a loopback transport, with no listener service, mDNS or input capture.
        let mut cfg = Config { code: crate::config::new_code(), ..Config::default() };
        let core = Box::leak(Box::new(Core::new(cfg.clone())));
        let (net, changes) = Net::new(cfg.clone(), core);
        cfg.mouse_speed = 1.5;
        net.reload(cfg.clone());
        assert!(changes.is_empty());
        cfg.peer_addr = Some("127.0.0.1".into());
        net.reload(cfg.clone());
        cfg.code = crate::config::new_code();
        net.reload(cfg.clone());
        assert_eq!(changes.len(), 1, "multiple changes coalesce");
        changes.try_recv().unwrap();

        for _ in 0..2 {
            let n = net.clone();
            let (mut peer, reader) = dial(move |s| n.establish(s.try_clone().unwrap(), true));
            let mut noise = secure(&mut peer, &cfg.code, false).unwrap();
            let mut hello = read_msg(&mut peer, &mut noise).unwrap();
            let Msg::Hello { id, .. } = &mut hello else { panic!("missing hello") };
            *id = "loopback-peer".into();
            write_msg(&mut peer, &mut noise, &hello).unwrap();
            // The peer can go away immediately after the handshake.
            peer.shutdown(std::net::Shutdown::Write).unwrap();
            reader.join().unwrap().0.unwrap();
            assert!(changes.try_recv().is_ok());
            assert!(net.active.lock().unwrap().is_none());
            assert!(core.peer_os().is_none());
            assert!(core.status().last_peer.is_some());
        }
    }

    #[test]
    fn older_versions_still_read_a_leave_over_the_edge() {
        for edge in [true, false] {
            let bytes = encode_msg(&Msg::Leave { ratio: 0.25, edge }).unwrap();
            assert_eq!(decode_msg(&bytes).unwrap(), Msg::Leave { ratio: 0.25, edge });
            // How 0.10 and earlier decode it, and what they send.
            assert_eq!(postcard::from_bytes::<Msg>(&bytes).unwrap(), Msg::Leave { ratio: 0.25, edge: false });
        }
    }

    #[test]
    fn older_versions_take_link_messages_for_a_ping() {
        use crate::proto::{About, Link, Setting};
        let about = About { version: "1.2.3".into(), update: Some(Default::default()) };
        for link in [Link::About(about), Link::Settings(vec![(Setting::Paused, true, 7)]), Link::Update, Link::Restart] {
            let bytes = encode_msg(&Msg::Link(link.clone())).unwrap();
            assert_eq!(decode_msg(&bytes).unwrap(), Msg::Link(link));
            // How 0.11.2 and earlier decode it.
            assert_eq!(postcard::take_from_bytes::<Msg>(&bytes).unwrap().0, Msg::Ping);
        }
        // And a message only a later version knows.
        let mut unknown = postcard::to_stdvec(&Msg::Ping).unwrap();
        unknown.extend_from_slice(b"link\x7f\x01");
        assert_eq!(decode_msg(&unknown).unwrap(), Msg::Ping);
        assert_eq!(decode_msg(&encode_msg(&Msg::Ping).unwrap()).unwrap(), Msg::Ping);
    }

    #[test]
    fn pinning_is_negotiated_and_returned_over_the_encrypted_connection() {
        use crate::config::InputRequest;
        use crate::core::LocalEvent;
        use crate::proto::Inputs;

        let mut cfg = Config { code: crate::config::new_code(), has_keyboard: true, ..Default::default() };
        let core = Box::leak(Box::new(Core::new(cfg.clone())));
        let (net, _) = Net::new(cfg.clone(), core);
        for supported in [false, true] {
            let n = net.clone();
            let (mut peer, reader) = dial(move |s| n.establish(s.try_clone().unwrap(), true));
            let mut noise = secure(&mut peer, &cfg.code, false).unwrap();
            // The existing v7 decoder must still be able to read the extended Hello.
            let frame = read_frame(&mut peer).unwrap();
            let mut buf = vec![0; frame.len()];
            let len = noise.read_message(&frame, &mut buf).unwrap();
            let mut hello = postcard::from_bytes::<Msg>(&buf[..len]).unwrap();
            let Msg::Hello { id, .. } = &mut hello else { panic!("missing hello") };
            *id = "test-peer".into();
            if supported {
                write_msg(&mut peer, &mut noise, &hello).unwrap();
            } else {
                let bytes = postcard::to_stdvec(&hello).unwrap();
                let len = noise.write_message(&bytes, &mut buf).unwrap();
                write_frame(&peer, &buf[..len]).unwrap();
            }
            let deadline = Instant::now() + TIMEOUT;
            while core.peer_os().is_none() {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(2));
            }
            let ticket = core.status().input_ticket;
            assert_eq!(ticket.is_some(), supported);
            if let Some(ticket) = ticket {
                let send = Inputs { pointer: false, keyboard: true };
                cfg.input_request = Some(InputRequest { ticket, send, return_all: false });
                core.reload(cfg.clone());
                assert!(core.on_local_input(LocalEvent::Key { hid: 4, down: true }));
                assert!(matches!(read_msg(&mut peer, &mut noise).unwrap(), Msg::Link(Link::About(_))), "its introduction");
                assert_eq!(read_msg(&mut peer, &mut noise).unwrap(), Msg::Pin(send));
                assert_eq!(read_msg(&mut peer, &mut noise).unwrap(), Msg::Key { hid: 4, down: true });
                write_msg(&mut peer, &mut noise, &Msg::ReturnInputs).unwrap();
                assert_eq!(read_msg(&mut peer, &mut noise).unwrap(), Msg::Pin(Inputs::default()));
                assert!(core.on_local_input(LocalEvent::Key { hid: 4, down: false }));
            }
            peer.shutdown(std::net::Shutdown::Write).unwrap();
            reader.join().unwrap().0.unwrap();
            assert!(core.status().input_ticket.is_none());
        }
    }

    #[test]
    fn discovery_only_wakes_for_new_or_changed_endpoints() {
        let mut found = HashMap::new();
        let endpoint = |ports: &[u16]| Found {
            host: "peer.local.".into(),
            port: 1234,
            addrs: ports.iter().map(|p| SocketAddr::from(([127, 0, 0, 1], *p))).collect(),
        };
        assert!(remember(&mut found, "peer", endpoint(&[1, 2])));
        assert!(!remember(&mut found, "peer", endpoint(&[2, 1])));
        assert!(!remember(&mut found, "peer", endpoint(&[])));
        assert_eq!(found["peer"].addrs.len(), 2);
        assert!(remember(&mut found, "peer", endpoint(&[3])));
        assert!(remember(&mut found, "peer", Found { port: 4321, ..endpoint(&[]) }));
        assert!(found["peer"].addrs.is_empty(), "do not dial a stale port");
    }

    #[test]
    fn writer_merges_only_adjacent_moves_and_keeps_keys_clicks_and_scroll_in_order() {
        use crate::proto::Button;
        let code = crate::config::new_code();
        let (mut b, thread) = {
            let code = code.clone();
            dial(move |s| secure(s, &code, true))
        };
        let mut receiver = secure(&mut b, &code, false).unwrap();
        let (sender, a) = thread.join().unwrap();
        let (tx, rx) = crossbeam_channel::unbounded();
        let movement = |dx, t| Msg::Move { dx, dy: 0.0, t };
        for t in 1..=1000 {
            tx.send(movement(1.0, t)).unwrap();
        }
        let tail = [
            Msg::Button { button: Button::Left, down: true }, movement(-5.0, 1001),
            Msg::Button { button: Button::Left, down: false }, Msg::Wheel { dx: 0.0, dy: 120.0 },
            Msg::Key { hid: 4, down: true }, Msg::Key { hid: 4, down: false },
        ];
        for msg in &tail {
            tx.send(msg.clone()).unwrap();
        }
        drop(tx);
        Net::writer(Arc::new(a), Arc::new(Mutex::new(sender.unwrap())), rx);
        assert_eq!(read_msg(&mut b, &mut receiver).unwrap(), movement(1000.0, 1000));
        for msg in tail {
            assert_eq!(read_msg(&mut b, &mut receiver).unwrap(), msg);
        }
    }

    #[test]
    fn encrypted_roundtrip() {
        let (ra, rb, mut a, mut b) = pair("K7QP-3MZD", "k7qp 3mzd");
        let (mut na, mut nb) = (ra.unwrap(), rb.unwrap());
        let m = Msg::Key { hid: 0x04, down: true };
        write_msg(&mut a, &mut na, &m).unwrap();
        assert_eq!(read_msg(&mut b, &mut nb).unwrap(), m);
        let big = Msg::Clipboard { text: "x".repeat(60_000) };
        write_msg(&mut b, &mut nb, &big).unwrap();
        assert_eq!(read_msg(&mut a, &mut na).unwrap(), big);
    }

    #[test]
    fn only_local_network() {
        assert!(same_lan("127.0.0.1".parse().unwrap()));
        assert!(!same_lan("100.100.1.1".parse().unwrap())); // Tailscale range
        assert!(!same_lan("8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn file_travels_in_pieces_and_lands_under_a_free_name() {
        let dir = std::env::temp_dir().join(format!("magicinput-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("out")).unwrap();
        let src = dir.join("photo.heic");
        let data: Vec<u8> = (0..150_000u32).map(|i| i as u8).collect();
        std::fs::write(&src, &data).unwrap();
        std::fs::write(dir.join("out/photo.heic"), b"already here").unwrap();

        let (ra, rb, mut a, mut b) = pair("AAAA-BBBB", "AAAA-BBBB");
        let (mut na, mut nb) = (ra.unwrap(), rb.unwrap());
        let sender = thread::spawn(move || offer_file(&mut a, &mut na, &src, true, 0).unwrap());
        let Msg::Offer { name, size, force, .. } = read_msg(&mut b, &mut nb).unwrap() else { panic!("expected an offer") };
        assert_eq!((name.as_str(), size, force), ("photo.heic", 150_000, true));
        let saved = receive_file(&mut b, &mut nb, &name, size, true, &dir.join("out")).unwrap().unwrap();
        assert!(sender.join().unwrap(), "sender saw the receipt");
        assert_eq!(saved, dir.join("out/photo (2).heic"));
        assert_eq!(std::fs::read(&saved).unwrap(), data);
        assert_eq!(std::fs::read_dir(dir.join("out")).unwrap().count(), 2, "no part file left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn declined_files_stay_with_the_sender() {
        let dir = std::env::temp_dir().join(format!("magicinput-test-decline-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("a.txt");
        std::fs::write(&src, b"hi").unwrap();
        let (ra, rb, mut a, mut b) = pair("AAAA-BBBB", "AAAA-BBBB");
        let (mut na, mut nb) = (ra.unwrap(), rb.unwrap());
        let sender = thread::spawn(move || offer_file(&mut a, &mut na, &src, false, 0).unwrap());
        let Msg::Offer { name, size, .. } = read_msg(&mut b, &mut nb).unwrap() else { panic!("expected an offer") };
        assert_eq!(receive_file(&mut b, &mut nb, &name, size, false, &dir).unwrap(), None);
        assert!(!sender.join().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_names_are_made_safe() {
        assert_eq!(safe_name("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(safe_name("a:b*c?.txt"), "a_b_c_.txt");
        assert_eq!(safe_name("con.txt"), "_con.txt");
        assert_eq!(safe_name(" ... "), "file");
        assert_eq!(safe_name("IMG_0001.HEIC"), "IMG_0001.HEIC");
    }

    #[test]
    fn wrong_code_is_rejected() {
        let (ra, rb, _a, _b) = pair("K7QP-3MZD", "K7QP-3MZE");
        assert!(rb.unwrap_err().to_string().contains("codes don't match"));
        assert!(ra.is_err());
    }

    /// Relay a pairing between two computers with the same code, flipping one bit of the
    /// listener's ML-KEM ciphertext when `tamper` is set.
    fn relay_pairing(tamper: bool) -> (Res<TransportState>, Res<TransportState>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let real = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(TIMEOUT)).unwrap();
            let r = secure(&mut s, "K7QP-3MZD", false);
            let _ = s.shutdown(std::net::Shutdown::Both);
            r
        });
        let (mut d, t) = dial(|s| secure(s, "K7QP-3MZD", true));
        let mut l = TcpStream::connect(addr).unwrap();
        l.set_read_timeout(Some(TIMEOUT)).unwrap();
        // Frames alternate: intros, pairing messages, Noise handshake.
        for round in 0..3 {
            let Ok(f) = read_frame(&mut d) else { break };
            if write_frame(&l, &f).is_err() {
                break;
            }
            let Ok(mut f) = read_frame(&mut l) else { break };
            if tamper && round == 1 {
                let n = f.len();
                f[n - 1] ^= 1;
            }
            if write_frame(&d, &f).is_err() {
                break;
            }
        }
        let _ = d.shutdown(std::net::Shutdown::Both);
        (t.join().unwrap().0, real.join().unwrap())
    }

    #[test]
    fn relayed_pairing_works_untouched() {
        let (ra, rb) = relay_pairing(false);
        assert!(ra.is_ok() && rb.is_ok());
    }

    #[test]
    fn tampered_key_exchange_fails_even_with_the_right_code() {
        let (ra, rb) = relay_pairing(true);
        assert!(ra.is_err());
        assert!(rb.is_err());
    }

    #[test]
    fn both_secrets_shape_the_key() {
        let base = derive_psk(b"transcript", &[1; 32], &[2; 32]).unwrap();
        assert_ne!(base, derive_psk(b"transcript", &[9; 32], &[2; 32]).unwrap(), "SPAKE2 key");
        assert_ne!(base, derive_psk(b"transcript", &[1; 32], &[9; 32]).unwrap(), "ML-KEM secret");
        assert_ne!(base, derive_psk(b"other", &[1; 32], &[2; 32]).unwrap(), "transcript");
    }

    #[test]
    fn malformed_pairing_messages_are_errors() {
        assert!(kem_part(&[0; 10], CIPHERTEXT_LEN).is_err());
        assert!(kem_part(&vec![0; SPAKE2_LEN + ENCAPSULATION_KEY_LEN + 1], ENCAPSULATION_KEY_LEN).is_err());
        assert!(kem_part(&vec![0; SPAKE2_LEN + CIPHERTEXT_LEN], CIPHERTEXT_LEN).is_ok());
        // A listener sent garbage of the right size as an encapsulation key gives up cleanly.
        let (mut b, t) = dial(|s| {
            let mut intro = MAGIC.to_vec();
            intro.extend_from_slice(&PROTOCOL_VERSION.to_be_bytes());
            write_frame(s, &intro).unwrap();
            read_frame(s).unwrap();
            write_frame(s, &vec![0xff; SPAKE2_LEN + ENCAPSULATION_KEY_LEN]).unwrap();
        });
        assert!(secure(&mut b, "K7QP-3MZD", false).is_err());
        t.join().unwrap();
    }

    #[test]
    fn older_versions_are_told_to_update() {
        // MagicInput 0.6.2 and older open with a bare Noise message.
        let (mut b, t) = dial(|s| {
            let psk = [9; 32];
            let mut hs = snow::Builder::new(NOISE.parse().unwrap()).psk(0, &psk).unwrap().build_initiator().unwrap();
            let mut buf = vec![0u8; MAX_FRAME];
            let n = hs.write_message(&[], &mut buf).unwrap();
            write_frame(s, &buf[..n]).unwrap();
        });
        let e = secure(&mut b, "K7QP-3MZD", false).unwrap_err().to_string();
        assert!(e.contains("update MagicInput on both computers"), "{e}");
        t.join().unwrap();

        // A future version with the same opening.
        let (mut b, t) = dial(|s| {
            let mut intro = MAGIC.to_vec();
            intro.extend_from_slice(&(PROTOCOL_VERSION + 1).to_be_bytes());
            write_frame(s, &intro).unwrap();
        });
        let e = secure(&mut b, "K7QP-3MZD", false).unwrap_err().to_string();
        assert!(e.contains("update MagicInput on both computers"), "{e}");
        t.join().unwrap();
    }

    #[test]
    fn advertisement_has_nothing_from_the_pairing_code() {
        let a = Config { code: "K7QP-3MZD".into(), ..Default::default() };
        let b = Config { code: "ABCD-EFGH".into(), ..a.clone() };
        assert_eq!(txt_properties(&a), txt_properties(&b));
        let keys: Vec<&str> = txt_properties(&a).iter().map(|(k, _)| *k).collect();
        assert_eq!(keys, ["id", "n", "v"]);
        for (_, v) in txt_properties(&a) {
            assert!(!v.contains("K7QP") && !v.contains("3MZD"));
        }
    }

    #[test]
    fn failed_attempts_are_paced() {
        let ip: IpAddr = "192.168.1.20".parse().unwrap();
        let other: IpAddr = "192.168.1.21".parse().unwrap();
        let t0 = Instant::now();
        let mut th = Throttle::new(true);
        for _ in 0..=Throttle::FREE {
            assert!(th.try_begin(ip, t0));
        }
        // Waiting starts, and grows with each further attempt.
        assert!(!th.try_begin(ip, t0));
        assert!(th.try_begin(other, t0), "other addresses aren't held up");
        assert!(th.try_begin(ip, t0 + Duration::from_secs(1)));
        assert!(!th.try_begin(ip, t0 + Duration::from_secs(2)));
        assert!(th.try_begin(ip, t0 + Duration::from_secs(3)));
        let mut t = t0 + Duration::from_secs(3);
        for _ in 0..20 {
            t += Throttle::MAX_WAIT;
            assert!(th.try_begin(ip, t), "the wait stops growing");
        }
        assert!(!th.try_begin(ip, t + Throttle::MAX_WAIT - Duration::from_secs(1)));
        assert!(th.try_begin(ip, t + Throttle::FORGET + Throttle::MAX_WAIT), "forgotten after a quiet while");

        // Pairing clears the count.
        th.succeeded(ip);
        for _ in 0..=Throttle::FREE {
            assert!(th.try_begin(ip, t0));
        }
        // Outgoing attempts that reached nobody don't count.
        let mut out = Throttle::new(false);
        for _ in 0..10 {
            assert!(out.try_begin(ip, t0));
            out.not_attempted(ip);
        }
    }

    #[test]
    fn computers_that_never_paired_share_a_budget() {
        let t0 = Instant::now();
        let mut th = Throttle::new(true);
        let known: IpAddr = "10.0.0.1".parse().unwrap();
        assert!(th.try_begin(known, t0));
        th.succeeded(known);
        // The known computer's first attempt used up part of the budget.
        for i in 1..Throttle::OVERALL {
            assert!(th.try_begin(IpAddr::V4(Ipv4Addr::new(10, 0, 1, i as u8)), t0));
        }
        assert!(!th.try_begin("10.0.2.1".parse().unwrap(), t0));
        assert!(th.try_begin(known, t0), "a computer that paired before still gets in");
        assert!(th.try_begin("10.0.2.1".parse().unwrap(), t0 + Throttle::MINUTE));
    }

    #[test]
    fn right_code_pairs_after_failed_attempts() {
        let net_ip: IpAddr = "127.0.0.1".parse().unwrap();
        let mut th = Throttle::new(true);
        let t0 = Instant::now();
        for _ in 0..Throttle::FREE {
            assert!(th.try_begin(net_ip, t0));
            let (_, rb, _, _) = pair("WRNG-C0DE", "K7QP-3MZD");
            assert!(rb.is_err());
        }
        assert!(th.try_begin(net_ip, t0));
        let (ra, rb, _, _) = pair("K7QP-3MZD", "K7QP-3MZD");
        assert!(ra.is_ok() && rb.is_ok());
        th.succeeded(net_ip);
        assert!(th.try_begin(net_ip, t0));
    }
}
