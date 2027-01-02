//! The PC's own place in AirDrop (Mac). Windows can't use AirDrop, so this Mac announces a second
//! AirDrop device that carries the PC's name. An iPhone, an iPad or this Mac's own share menu can
//! choose it, and what they send goes on to the PC, where someone accepts it first.
//!
//! It speaks the receiving half of AirDrop: HTTPS on Apple's device-to-device Wi-Fi, found
//! through Bonjour. `/Discover` asks who's there, `/Ask` whether files are welcome, and `/Upload`
//! brings them as an archive.
//!
//! The owner's devices get through without a question, everyone else has to be accepted. What a
//! sender says about its Apple Account is no proof: it tells that to every receiver nearby. With
//! the files, though, it sends a token that only receivers it chose have seen. A device with this
//! Mac's account is known by that token once it has been accepted.

use std::collections::HashMap;
use std::ffi::{CString, c_char, c_void};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::path::{Component, Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use plist::{Dictionary, Value};
use rustls::{ServerConfig, ServerConnection, StreamOwned};

use crate::config::Config;
use crate::net::files::Offering;

type Res<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
type Stream = BufReader<StreamOwned<ServerConnection, TcpStream>>;

/// The most a sender may say about its files, previews included.
const MAX_WORDS: u64 = 16 << 20;
const MAX_FILES: usize = 5000;
/// An accepted offer waits this long for its files.
const PATIENCE: Duration = Duration::from_secs(600);

/// The PC that's shown, while there is one.
#[derive(Clone, PartialEq)]
pub struct Pc {
    pub name: String,
    pub address: SocketAddr,
}

static PC: Mutex<Option<Pc>> = Mutex::new(None);
static PORT: AtomicU16 = AtomicU16::new(0);
/// Offers that got a yes, by the address they came from.
static OFFERS: Mutex<Option<HashMap<IpAddr, (Offer, Instant)>>> = Mutex::new(None);

enum Offer {
    /// The PC said yes. `own`: it's one of the owner's devices, and will be known from now on.
    Accepted { offering: Offering, own: bool, files: Vec<Named> },
    /// Probably a known device. Its token comes with the files.
    Unasked { from: String, files: Vec<Named> },
}

/// A file's name, and where it is in the archive.
struct Named {
    name: String,
    place: String,
}

/// Show this PC in AirDrop, or none. Cheap if nothing changed.
pub fn show(pc: Option<Pc>) {
    static ANNOUNCED: Mutex<Option<Announcement>> = Mutex::new(None);
    let mut announced = ANNOUNCED.lock().unwrap();
    let mut shown = PC.lock().unwrap();
    if *shown == pc {
        return;
    }
    let was = shown.is_some();
    *shown = pc;
    match (&*shown, was) {
        (Some(_), false) => {
            if PORT.load(Ordering::SeqCst) == 0 && let Err(e) = listen() {
                eprintln!("AirDrop for the PC: {e}");
                return;
            }
            *announced = Announcement::new(PORT.load(Ordering::SeqCst));
        }
        (None, _) => *announced = None,
        _ => {}
    }
}

fn listen() -> Res<()> {
    let listener = TcpListener::bind((Ipv6Addr::UNSPECIFIED, 0))?;
    unsafe extern "C" {
        fn setsockopt(fd: i32, level: i32, name: i32, value: *const c_void, len: u32) -> i32;
    }
    let on = 1i32;
    // SO_RECV_ANYIF: without it, macOS keeps connections over the device-to-device Wi-Fi away.
    if unsafe { setsockopt(listener.as_raw_fd(), 0xffff, 0x1104, (&raw const on).cast(), 4) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    // Apple devices take any certificate from a receiver that isn't a contact.
    let made = rcgen::generate_simple_self_signed(vec!["magicinput.local".into()])?;
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
    #[allow(deprecated)] // no post-quantum keys: this is AirDrop, and the phone decides
    let provider = rustls::crypto::ring::default_provider();
    let config = ServerConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key.into())?;
    let config = Arc::new(config);
    PORT.store(listener.local_addr()?.port(), Ordering::SeqCst);
    std::thread::spawn(move || {
        static BUSY: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        for stream in listener.incoming().flatten() {
            if BUSY.fetch_add(1, Ordering::SeqCst) >= 16 {
                BUSY.fetch_sub(1, Ordering::SeqCst);
                continue;
            }
            let config = config.clone();
            std::thread::spawn(move || {
                if let Err(e) = serve(stream, config) {
                    eprintln!("AirDrop for the PC: {e}");
                }
                BUSY.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });
    Ok(())
}

fn serve(stream: TcpStream, config: Arc<ServerConfig>) -> Res<()> {
    stream.set_read_timeout(Some(Duration::from_secs(60)))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    let (peer, here) = (stream.peer_addr()?.ip(), stream.local_addr()?.ip());
    let mut stream = BufReader::new(StreamOwned::new(ServerConnection::new(config)?, stream));
    while let Some(head) = Head::read(&mut stream)? {
        let Some(pc) = PC.lock().unwrap().clone() else { return reply(&mut stream, 503, None) };
        let known = |mut more: Dictionary| {
            more.insert("ReceiverComputerName".into(), pc.name.clone().into());
            // The code Apple devices know a PC by, for its icon.
            more.insert("ReceiverModelName".into(), "Windows".into());
            more
        };
        match head.path.as_str() {
            "/Discover" => {
                let asked = words(&mut stream, &head)?;
                let account = asked.get("SenderRecordData").and_then(Value::as_data).and_then(account);
                let mut answer = Dictionary::new();
                // Version 1 without any formats: photos come as JPEG, which Windows opens.
                answer.insert("ReceiverMediaCapabilities".into(), Value::Data(br#"{"Version":1}"#.to_vec()));
                let answer = if welcome(account, peer == here) { known(answer) } else { answer };
                reply(&mut stream, 200, Some(answer))?;
            }
            "/Ask" => {
                let asked = words(&mut stream, &head)?;
                let account = asked.get("SenderRecordData").and_then(Value::as_data).and_then(account);
                let this_mac = peer == here;
                if !welcome(account.clone(), this_mac) {
                    return reply(&mut stream, 403, None);
                }
                let cfg = Config::load();
                let own = this_mac || (account.is_some() && account == cfg.airdrop_account);
                let from = asked.get("SenderComputerName").and_then(Value::as_string).unwrap_or_default().to_string();
                let files: Vec<Named> = list(&asked, "Files")
                    .filter_map(|f| {
                        let text = |k: &str| f.as_dictionary()?.get(k)?.as_string().map(String::from);
                        let name = text("FileName")?;
                        Some(Named { place: text("FileBomPath").unwrap_or_else(|| name.clone()), name })
                    })
                    .collect();
                let names: Vec<String> = files.iter().map(|f| f.name.clone()).collect();
                let links: Vec<String> = list(&asked, "Items").filter_map(Value::as_string).filter(|l| l.starts_with("https://") || l.starts_with("http://")).map(String::from).collect();
                if names.is_empty() && links.is_empty() {
                    return reply(&mut stream, 403, None);
                }
                let yes = known(Dictionary::new());
                if !names.is_empty() && own && (this_mac || !cfg.airdrop_devices.is_empty()) {
                    keep(peer, Offer::Unasked { from, files });
                    reply(&mut stream, 200, Some(yes))?;
                    continue;
                }
                let shown = if names.is_empty() { links.clone() } else { names.clone() };
                let offering = Offering::new(pc.address, &cfg.code, &from, &shown, this_mac)?;
                // Wait for an answer on the PC. Giving up on the phone takes the question back.
                let sock = stream.get_ref().sock.try_clone()?;
                let Some(mut offering) = offering.wait(|| quiet(&sock))? else {
                    // Keep the line open: hanging up looks like a bad connection, and they'd wait.
                    reply(&mut stream, 401, None)?;
                    continue;
                };
                if names.is_empty() {
                    // Links come with the question. Windows opens them from a small file.
                    let dir = Folder::new()?;
                    for (i, link) in links.iter().enumerate() {
                        std::fs::write(dir.0.join(format!("Link{}.url", if i == 0 { String::new() } else { format!(" {}", i + 1) })), format!("[InternetShortcut]\r\nURL={}\r\n", link.replace(['\r', '\n'], "")))?;
                    }
                    offering.send(&dir.tops()?)?;
                } else {
                    keep(peer, Offer::Accepted { offering, own, files });
                }
                reply(&mut stream, 200, Some(yes))?;
            }
            "/Upload" => {
                let offer = OFFERS.lock().unwrap().as_mut().and_then(|a| a.remove(&peer));
                let Some((offer, _)) = offer.filter(|(_, at)| at.elapsed() < PATIENCE) else {
                    return reply(&mut stream, 403, None);
                };
                let cfg = Config::load();
                let (mut offering, own, files) = match offer {
                    Offer::Accepted { offering, own, files } => (offering, own, files),
                    Offer::Unasked { from, files } => {
                        let names: Vec<String> = files.iter().map(|f| f.name.clone()).collect();
                        let known = peer == here || head.token.as_ref().is_some_and(|t| cfg.airdrop_devices.contains(t));
                        // The files wait on the phone in the meantime.
                        match Offering::new(pc.address, &cfg.code, &from, &names, known)?.wait(|| true)? {
                            Some(offering) => (offering, true, files),
                            None => return reply(&mut stream, 403, None),
                        }
                    }
                };
                let dir = Folder::new()?;
                {
                    let body = Body::new(&mut stream, &head);
                    let mut body = BufReader::new(body);
                    let zipped = body.fill_buf()?.starts_with(&[0x1f, 0x8b]);
                    let mut archive: Box<dyn Read> = if head.kind.ends_with("x-dvzip") {
                        Box::new(Pieces { from: &mut body, piece: Vec::new(), at: 0 })
                    } else if zipped {
                        Box::new(flate2::read::GzDecoder::new(&mut body))
                    } else {
                        Box::new(&mut body)
                    };
                    unpack(&mut BufReader::new(&mut archive), &dir.0)?;
                    std::io::copy(&mut archive, &mut std::io::sink())?;
                    drop(archive);
                    std::io::copy(&mut body, &mut std::io::sink())?;
                }
                let ready = Folder::new()?;
                gather(&dir.0, &files, &ready.0)?;
                // macOS can leave out what's in a folder. Better "Failed" than half of it.
                if ready.tops()?.iter().any(|p| p.is_dir() && !holds_files(p)) {
                    return Err("a folder came without its files".into());
                }
                // Only what the PC has saved counts as sent.
                offering.send(&ready.tops()?)?;
                if let Some(token) = head.token.filter(|t| own && peer != here && !cfg.airdrop_devices.contains(t)) {
                    crate::ui::save(|c| {
                        c.airdrop_devices.push(token);
                        // A device can get a new token. The oldest make room.
                        let many = c.airdrop_devices.len().saturating_sub(20);
                        c.airdrop_devices.drain(..many);
                    });
                }
                reply(&mut stream, 200, None)?;
            }
            _ => return reply(&mut stream, 404, None),
        }
    }
    Ok(())
}

fn list<'a>(d: &'a Dictionary, key: &str) -> impl Iterator<Item = &'a Value> {
    d.get(key).and_then(Value::as_array).into_iter().flatten()
}

/// Whether the other end is still waiting for its answer: it hasn't said anything else or left.
fn quiet(sock: &TcpStream) -> bool {
    let _ = sock.set_read_timeout(Some(Duration::from_millis(200)));
    let silent = matches!(sock.peek(&mut [0]), Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut));
    let _ = sock.set_read_timeout(Some(Duration::from_secs(60)));
    silent
}

fn keep(from: IpAddr, offer: Offer) {
    let mut offers = OFFERS.lock().unwrap();
    let offers = offers.get_or_insert_default();
    offers.retain(|_, (_, at)| at.elapsed() < PATIENCE);
    offers.insert(from, (offer, Instant::now()));
}

/// Everyone nearby who opens AirDrop asks who's here. The PC goes by this Mac's own setting: with
/// "Everyone" it's there for everyone, or else only for the owner's devices. Those are the ones
/// with the Apple Account that this Mac itself shows when it opens AirDrop.
fn welcome(account: Option<String>, this_mac: bool) -> bool {
    let own = Config::load().airdrop_account;
    if this_mac {
        if account.is_some() && own != account {
            crate::ui::save(|c| c.airdrop_account = account);
        }
        return true;
    }
    own.is_none() || own == account || for_everyone()
}

/// What the Mac's AirDrop is set to, looked up now and then.
fn for_everyone() -> bool {
    static LAST: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap();
    if let Some((_, everyone)) = last.filter(|(at, _)| at.elapsed() < Duration::from_secs(15)) {
        return everyone;
    }
    let set = std::process::Command::new("/usr/bin/defaults").args(["read", "com.apple.sharingd", "DiscoverableMode"]).output();
    let everyone = set.is_ok_and(|o| o.stdout.starts_with(b"Everyone"));
    *last = Some((Instant::now(), everyone));
    everyone
}

fn hash(what: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(what.as_bytes()).iter().take(12).map(|b| format!("{b:02x}")).collect()
}

/// Which Apple Account a sender's record belongs to, as a hash.
fn account(record: &[u8]) -> Option<String> {
    let find = |what: &[u8]| record.windows(what.len()).position(|w| w == what);
    let (from, to) = (find(b"<?xml")?, find(b"</plist>")? + 8);
    let Value::Dictionary(d) = Value::from_reader_xml(record.get(from..to)?).ok()? else { return None };
    let id = d.get("encDsID").or(d.get("altDsID"))?.as_string()?;
    Some(hash(id))
}

/// A request's first lines.
struct Head {
    path: String,
    kind: String,
    chunked: bool,
    length: u64,
    /// What only the sender and those it has sent something to know, as a hash.
    token: Option<String>,
}

impl Head {
    fn read(from: &mut Stream) -> Res<Option<Head>> {
        let mut lines = Vec::new();
        let mut left = 64 << 10;
        loop {
            let mut line = String::new();
            let n = match from.by_ref().take(left).read_line(&mut line) {
                Ok(n) => n as u64,
                // They just close the line when they're done.
                Err(_) if lines.is_empty() => 0,
                Err(e) => return Err(e.into()),
            };
            left -= n;
            if n == 0 && lines.is_empty() {
                return Ok(None);
            }
            if !line.ends_with('\n') {
                return Err("a request broke off".into());
            }
            let line = line.trim_end().to_string();
            if line.is_empty() {
                break;
            }
            lines.push(line);
        }
        let value = |name: &str| {
            lines[1..].iter().filter_map(|l| l.split_once(':')).find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_ascii_lowercase())
        };
        let mut first = lines[0].split(' ');
        if first.next() != Some("POST") {
            return Err("not a request AirDrop makes".into());
        }
        let head = Head {
            path: first.next().unwrap_or_default().into(),
            kind: value("content-type").unwrap_or_default().split(';').next().unwrap_or_default().trim().into(),
            chunked: value("transfer-encoding").is_some_and(|v| v.contains("chunked")),
            length: value("content-length").and_then(|v| v.parse().ok()).unwrap_or(0),
            token: value("senderpushtoken").filter(|t| t.len() >= 32).map(|t| hash(&t)),
        };
        if value("expect").is_some() {
            from.get_mut().write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        }
        Ok(Some(head))
    }
}

/// A request's body.
struct Body<'a, R: BufRead> {
    from: &'a mut R,
    chunked: bool,
    left: u64,
    done: bool,
}

impl<'a, R: BufRead> Body<'a, R> {
    fn new(from: &'a mut R, head: &Head) -> Self {
        Body { from, chunked: head.chunked, left: if head.chunked { 0 } else { head.length }, done: !head.chunked && head.length == 0 }
    }

    fn line(&mut self) -> std::io::Result<String> {
        let mut line = String::new();
        self.from.by_ref().take(1024).read_line(&mut line)?;
        Ok(line.trim_end().to_string())
    }
}

impl<R: BufRead> Read for Body<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use std::io::{Error, ErrorKind};
        if self.done || buf.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            let size = self.line()?;
            self.left = u64::from_str_radix(size.split(';').next().unwrap_or_default().trim(), 16).map_err(|_| Error::new(ErrorKind::InvalidData, "bad chunk"))?;
            if self.left == 0 {
                while !self.line()?.is_empty() {}
                self.done = true;
                return Ok(0);
            }
        }
        let most = buf.len().min(self.left.min(1 << 20) as usize);
        let n = self.from.read(&mut buf[..most])?;
        if n == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        self.left -= n as u64;
        if self.left == 0 {
            if self.chunked {
                self.line()?;
            } else {
                self.done = true;
            }
        }
        Ok(n)
    }
}

/// How current Apple devices pack an upload: pieces, each with its length. They're compressed with
/// zlib, or not at all if the length's first bit is set.
struct Pieces<R: Read> {
    from: R,
    piece: Vec<u8>,
    at: usize,
}

impl<R: Read> Read for Pieces<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use std::io::{Error, ErrorKind};
        while self.at == self.piece.len() {
            let mut size = [0u8; 4];
            if self.from.read(&mut size[..1])? == 0 {
                return Ok(0);
            }
            self.from.read_exact(&mut size[1..])?;
            let size = u32::from_be_bytes(size);
            let (plain, size) = (size >> 31 == 1, (size & 0x7fff_ffff) as u64);
            if size > 64 << 20 {
                return Err(Error::new(ErrorKind::InvalidData, "a piece is too big"));
            }
            let mut packed = Vec::new();
            self.from.by_ref().take(size).read_to_end(&mut packed)?;
            if packed.len() as u64 != size {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            self.at = 0;
            if plain {
                self.piece = packed;
                continue;
            }
            self.piece.clear();
            flate2::read::ZlibDecoder::new(&packed[..]).take(256 << 20).read_to_end(&mut self.piece)?;
        }
        let n = buf.len().min(self.piece.len() - self.at);
        buf[..n].copy_from_slice(&self.piece[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// Take a cpio archive apart. Nothing in it can land outside `dir`.
fn unpack(from: &mut impl Read, dir: &Path) -> Res<()> {
    for _ in 0..MAX_FILES {
        let mut magic = [0u8; 6];
        from.read_exact(&mut magic)?;
        // (mode, name length, size) in the old (octal) or the new (hex) format.
        let (mode, name_len, size, pad) = match &magic {
            b"070707" => {
                let mut h = [0u8; 70];
                from.read_exact(&mut h)?;
                let n = |a: usize, b: usize| u64::from_str_radix(std::str::from_utf8(&h[a..b]).unwrap_or("?"), 8);
                (n(12, 18)?, n(53, 59)?, n(59, 70)?, 1)
            }
            b"070701" | b"070702" => {
                let mut h = [0u8; 104];
                from.read_exact(&mut h)?;
                let n = |i: usize| u64::from_str_radix(std::str::from_utf8(&h[i * 8..i * 8 + 8]).unwrap_or("?"), 16);
                (n(1)?, n(11)?, n(6)?, 4)
            }
            _ => return Err("not an archive AirDrop sends".into()),
        };
        if !(1..=4096).contains(&name_len) {
            return Err("a file name is too long".into());
        }
        let skip = |from: &mut dyn Read, len: u64| std::io::copy(&mut from.take((pad - len % pad) % pad), &mut std::io::sink());
        let mut name = vec![0u8; name_len as usize];
        from.read_exact(&mut name)?;
        skip(from, 110 + name_len)?;
        let name = String::from_utf8(name)?.trim_end_matches('\0').to_string();
        if name == "TRAILER!!!" {
            return Ok(());
        }
        let path = dir.join(inside(&name).ok_or("a file name leads elsewhere")?);
        let mut body = from.take(size);
        // What a Mac keeps about a file means nothing to Windows.
        let hidden = path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("._") || n == ".DS_Store");
        match mode & 0o170000 {
            _ if hidden => {}
            0o040000 => std::fs::create_dir_all(&path)?,
            0o100000 => {
                std::fs::create_dir_all(path.parent().ok_or("no folder")?)?;
                let copied = std::io::copy(&mut body, &mut std::fs::File::create_new(&path)?)?;
                if copied != size {
                    return Err("the files broke off".into());
                }
            }
            // Links could lead anywhere, and Windows has no use for the rest.
            _ => {}
        }
        std::io::copy(&mut body, &mut std::io::sink())?;
        skip(from, size)?;
    }
    Err(format!("more than {MAX_FILES} files").into())
}

/// Files from several folders come with the whole path they had. Take out just what was sent,
/// under the names it was announced with.
fn gather(from: &Path, files: &[Named], to: &Path) -> Res<()> {
    for file in files {
        let place = inside(&file.place).map(|p| from.join(p)).filter(|p| p.exists() && p != from);
        let (Some(place), Some(name)) = (place, Path::new(&file.name).file_name()) else { continue };
        std::fs::rename(place, crate::net::free_path(to, &name.to_string_lossy()))?;
    }
    if std::fs::read_dir(to)?.next().is_none() { Err("the announced files aren't there".into()) } else { Ok(()) }
}

/// A path from an archive, if it stays inside.
fn inside(name: &str) -> Option<PathBuf> {
    Path::new(name)
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .map(|c| if let Component::Normal(c) = c { Some(c) } else { None })
        .collect()
}

fn holds_files(dir: &Path) -> bool {
    std::fs::read_dir(dir).into_iter().flatten().flatten().any(|e| if e.path().is_dir() { holds_files(&e.path()) } else { true })
}

/// Files on their way through this Mac, gone afterwards.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Res<Folder> {
        let dir = crate::net::files::passing_folder()?;
        Ok(Folder(dir))
    }

    fn tops(&self) -> Res<Vec<PathBuf>> {
        Ok(std::fs::read_dir(&self.0)?.flatten().map(|e| e.path()).collect())
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What a request says, as a property list.
fn words(stream: &mut Stream, head: &Head) -> Res<Dictionary> {
    let mut b = Vec::new();
    Body::new(stream, head).take(MAX_WORDS).read_to_end(&mut b)?;
    match Value::from_reader(std::io::Cursor::new(b))? {
        Value::Dictionary(d) => Ok(d),
        _ => Err("not what AirDrop says".into()),
    }
}

fn reply(stream: &mut Stream, status: u16, d: Option<Dictionary>) -> Res<()> {
    let mut body = Vec::new();
    if let Some(d) = d {
        Value::Dictionary(d).to_writer_binary(&mut body)?;
    }
    let out = stream.get_mut();
    write!(out, "HTTP/1.1 {status} {}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n", if status == 200 { "OK" } else { "No" }, body.len())?;
    out.write_all(&body)?;
    out.flush()?;
    Ok(())
}

/// The Bonjour entry, for as long as it lives.
struct Announcement(*mut c_void);

unsafe impl Send for Announcement {}

impl Announcement {
    fn new(port: u16) -> Option<Announcement> {
        unsafe extern "C" {
            fn DNSServiceRegister(
                service: *mut *mut c_void, flags: u32, interface: u32, name: *const c_char, kind: *const c_char, domain: *const c_char,
                host: *const c_char, port: u16, txt_len: u16, txt: *const c_void, callback: *const c_void, context: *mut c_void,
            ) -> i32;
        }
        // Also over the device-to-device Wi-Fi (kDNSServiceFlagsIncludeAWDL).
        const INCLUDE_AWDL: u32 = 0x100000;
        // AirDrop devices go by a random number, and say what they can take: several kinds of files
        // at once, and a name only for those who should see it. The number stays for a day, so the
        // PC isn't there twice after a restart.
        let id = {
            use sha2::{Digest, Sha256};
            let today = crate::config::now_ms() / 86_400_000;
            let b = Sha256::digest(format!("{} {today}", Config::load().id));
            CString::new(b.iter().take(6).map(|b| format!("{b:02x}")).collect::<String>()).ok()?
        };
        let flags = b"\x09flags=136";
        let mut service = null_mut();
        let e = unsafe {
            DNSServiceRegister(&mut service, INCLUDE_AWDL, 0, id.as_ptr(), c"_airdrop._tcp".as_ptr(), c"local".as_ptr(), null(), port.to_be(), flags.len() as u16, flags.as_ptr().cast(), null(), null_mut())
        };
        (e == 0).then_some(Announcement(service))
    }
}

impl Drop for Announcement {
    fn drop(&mut self) {
        unsafe extern "C" {
            fn DNSServiceRefDeallocate(service: *mut c_void);
        }
        unsafe { DNSServiceRefDeallocate(self.0) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, mode: u32, data: &[u8]) -> Vec<u8> {
        let mut e = format!("070707{:06o}{:06o}{mode:06o}{:06o}{:06o}{:06o}{:06o}{:011o}{:06o}{:011o}{name}\0", 0, 0, 501, 20, 1, 0, 0, name.len() + 1, data.len()).into_bytes();
        e.extend(data);
        e
    }

    fn packed(archive: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for (i, part) in archive.chunks(100).enumerate() {
            if i % 3 == 2 {
                out.extend((part.len() as u32 | 1 << 31).to_be_bytes());
                out.extend(part);
                continue;
            }
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            z.write_all(part).unwrap();
            let z = z.finish().unwrap();
            out.extend((z.len() as u32).to_be_bytes());
            out.extend(z);
        }
        out
    }

    #[test]
    fn an_upload_is_taken_apart_the_way_an_iphone_packs_it() {
        let photo = vec![7u8; 5000];
        let archive = [entry(".", 0o40700, b""), entry("./IMG ñ.JPG", 0o100644, &photo), entry("./Trip", 0o40755, b""), entry("./Trip/a.txt", 0o100644, b"hi"), entry("./link", 0o120777, b"/etc/hosts"), entry("./._a.txt", 0o100644, b"finder"), entry("TRAILER!!!", 0, b"")].concat();
        let packed = packed(&archive);
        let mut body = Vec::new();
        for c in packed.chunks(77) {
            body.extend(format!("{:x}\r\n", c.len()).bytes());
            body.extend(c);
            body.extend(b"\r\n");
        }
        body.extend(b"0\r\n\r\nPOST next");
        let head = Head { path: "/Upload".into(), kind: "application/x-dvzip".into(), chunked: true, length: 0, token: None };
        let mut from = BufReader::new(&body[..]);
        let dir = Folder::new().unwrap();
        let mut pieces = Pieces { from: Body::new(&mut from, &head), piece: Vec::new(), at: 0 };
        unpack(&mut pieces, &dir.0).unwrap();
        std::io::copy(&mut pieces, &mut std::io::sink()).unwrap();
        assert_eq!(std::fs::read(dir.0.join("IMG ñ.JPG")).unwrap(), photo);
        assert_eq!(std::fs::read(dir.0.join("Trip/a.txt")).unwrap(), b"hi");
        assert!(!dir.0.join("link").exists(), "links don't come along");
        assert_eq!(dir.tops().unwrap().len(), 2, "and neither do the Mac's own notes");
        let mut rest = String::new();
        from.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "POST next", "the next request on the same line");
        let gone = dir.0.clone();
        drop(dir);
        assert!(!gone.exists());
    }

    #[test]
    fn files_from_several_folders_lose_their_paths() {
        let (from, to) = (Folder::new().unwrap(), Folder::new().unwrap());
        for place in ["Users/me/a.txt", "private/tmp/a.txt", "private/tmp/other.txt"] {
            std::fs::create_dir_all(from.0.join(place).parent().unwrap()).unwrap();
            std::fs::write(from.0.join(place), place).unwrap();
        }
        let named = |name: &str, place: &str| Named { name: name.into(), place: place.into() };
        gather(&from.0, &[named("a.txt", "./Users/me/a.txt"), named("a.txt", "./private/tmp/a.txt"), named("x", "../../etc/hosts"), named("..", "./private/tmp/other.txt")], &to.0).unwrap();
        let mut got: Vec<_> = to.tops().unwrap().iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        got.sort();
        assert_eq!(got, ["a (2).txt", "a.txt"]);
        assert!(gather(&from.0, &[named("gone", "./gone")], &to.0).is_ok());
        assert!(gather(&from.0, &[named("gone", "./gone")], &Folder::new().unwrap().0).is_err());
    }

    #[test]
    fn an_archive_cannot_leave_its_folder() {
        for bad in ["../evil", "/etc/evil", "a/../../evil"] {
            let dir = Folder::new().unwrap();
            let archive = [entry(bad, 0o100644, b"x"), entry("TRAILER!!!", 0, b"")].concat();
            assert!(unpack(&mut &archive[..], &dir.0).is_err(), "{bad}");
            assert!(dir.tops().unwrap().is_empty());
        }
        let dir = Folder::new().unwrap();
        unpack(&mut &[entry("Trip", 0o40755, b""), entry("TRAILER!!!", 0, b"")].concat()[..], &dir.0).unwrap();
        assert!(!holds_files(&dir.0.join("Trip")), "only the shell of a folder");
        assert!(unpack(&mut &entry("cut", 0o100644, &[1; 50])[..120], &dir.0).is_err(), "it broke off");
        assert!(unpack(&mut &b"PK\x03\x04 a zip file"[..], &dir.0).is_err());
    }

    #[test]
    fn a_senders_account_is_read_from_its_record() {
        let record = |id: &str| [b"\x30\x82 signed ".as_slice(), format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>encDsID</key><string>{id}</string></dict></plist>").as_bytes(), b" more"].concat();
        assert_eq!(account(&record("me")), account(&record("me")));
        assert_ne!(account(&record("me")), account(&record("you")));
        assert_eq!(account(&record("me")).unwrap().len(), 24);
        assert_eq!(account(b"nothing"), None);
    }
}
