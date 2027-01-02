//! Files and pictures between the two computers: dragged over the edge, or copied here and
//! pasted there. Each batch gets a connection of its own, opened with `Link::Carry` instead of
//! a hello, so it never holds up the pointer.

use std::collections::HashSet;

use super::*;
use crate::platform::Clip;
use crate::proto::{Carry, Device, Link, Purpose, Side};
use crate::ui::{Panel, Talk};

/// Copies travel as soon as the pointer crosses, whether they get pasted or not. Anything
/// bigger has to be dragged.
pub const MAX_COPY: u64 = 25 << 20;
const MAX_FILES: usize = 500;

enum Source {
    File(PathBuf),
    Bytes(Vec<u8>),
}

/// What travels together. Names are relative, with `/` between folders.
pub struct Batch(Vec<(String, u64, Source)>);

impl Batch {
    /// Files, and folders with everything in them.
    pub fn of_files(paths: &[PathBuf], max: Option<u64>) -> Res<Batch> {
        let mut batch = Batch(Vec::new());
        let mut names = HashSet::new();
        for path in paths {
            let name = path.file_name().and_then(|n| n.to_str()).ok_or("a file name isn't text")?;
            // Two files from different folders can share a name.
            let name = &crate::platform::composed(name);
            let mut unique = name.clone();
            let mut n = 2;
            while !names.insert(unique.clone()) {
                unique = numbered(name, n);
                n += 1;
            }
            batch.add(path, unique, max)?;
        }
        if batch.0.is_empty() { Err("nothing to send".into()) } else { Ok(batch) }
    }

    pub fn of_picture(png: Vec<u8>) -> Batch {
        Batch(vec![("Picture.png".into(), png.len() as u64, Source::Bytes(png))])
    }

    fn add(&mut self, path: &Path, name: String, max: Option<u64>) -> Res<()> {
        let meta = std::fs::metadata(path)?;
        if meta.is_dir() {
            for entry in std::fs::read_dir(path)? {
                let entry = entry?;
                // A link inside a folder could lead anywhere, even back into it.
                if let Some(child) = entry.file_name().to_str().filter(|_| entry.file_type().is_ok_and(|t| !t.is_symlink())) {
                    self.add(&entry.path(), format!("{name}/{}", crate::platform::composed(child)), max)?;
                }
            }
            return Ok(());
        }
        self.0.push((name, meta.len(), Source::File(path.into())));
        if self.0.len() > MAX_FILES {
            return Err(format!("more than {MAX_FILES} files").into());
        }
        if max.is_some_and(|m| self.size() > m) {
            return Err("too big to copy across".into());
        }
        Ok(())
    }

    pub fn size(&self) -> u64 {
        self.0.iter().map(|f| f.1).sum()
    }
}

/// Send a batch to the other computer. `linked`: it's on 0.12 or later; an older one takes
/// dropped files one by one, like AirDrops. Returns whether it has all of them.
pub fn send(addr: SocketAddr, code: &str, purpose: Purpose, batch: Batch, linked: bool, progress: &mut dyn FnMut(f64)) -> Res<bool> {
    if !linked {
        if purpose != Purpose::Drop {
            return Ok(false);
        }
        let count = batch.0.len() as f64;
        for (i, (_, _, source)) in batch.0.into_iter().enumerate() {
            let Source::File(path) = source else { continue };
            let (mut stream, mut noise) = connect(addr, code)?;
            if !offer_file(&mut stream, &mut noise, &path, true, 0)? {
                return Ok(false);
            }
            progress((i + 1) as f64 / count);
        }
        return Ok(true);
    }
    let (mut stream, mut noise) = connect(addr, code)?;
    carry(&mut stream, &mut noise, purpose, batch, progress)
}

fn connect(addr: SocketAddr, code: &str) -> Res<(TcpStream, TransportState)> {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(FILE_TIMEOUT))?;
    stream.set_write_timeout(Some(FILE_TIMEOUT))?;
    let mut noise = secure(&mut stream, code, true)?;
    match read_msg(&mut stream, &mut noise)? {
        Msg::Hello { version: PROTOCOL_VERSION, .. } => Ok((stream, noise)),
        _ => Err("expected hello".into()),
    }
}

fn carry(stream: &mut TcpStream, noise: &mut TransportState, purpose: Purpose, batch: Batch, progress: &mut dyn FnMut(f64)) -> Res<bool> {
    deliver(stream, noise, |files| Link::Carry(Carry { purpose, files }), batch, progress)
}

fn deliver(stream: &mut TcpStream, noise: &mut TransportState, opening: impl Fn(Vec<(String, u64)>) -> Link, batch: Batch, progress: &mut dyn FnMut(f64)) -> Res<bool> {
    let total = batch.size().max(1) as f64;
    let files = batch.0.iter().map(|(name, size, _)| (name.clone(), *size)).collect();
    write_msg(stream, noise, &Msg::Link(opening(files)))?;
    let Msg::Answer { accept } = read_msg(stream, noise)? else {
        return Err("expected an answer".into());
    };
    if !accept {
        return Ok(false);
    }
    let (mut sent, mut buf) = (0u64, vec![0u8; CHUNK]);
    for (name, size, source) in batch.0 {
        let mut reader: Box<dyn Read> = match source {
            Source::File(path) => Box::new(File::open(path)?),
            Source::Bytes(bytes) => Box::new(std::io::Cursor::new(bytes)),
        };
        let mut left = size;
        while left > 0 {
            let most = buf.len().min(left as usize);
            let n = reader.read(&mut buf[..most])?;
            if n == 0 {
                return Err(format!("{name} changed while it was being sent").into());
            }
            write_msg(stream, noise, &Msg::Data(buf[..n].to_vec()))?;
            left -= n as u64;
            sent += n as u64;
            progress(sent as f64 / total);
        }
    }
    match read_msg(stream, noise)? {
        Msg::Received => Ok(true),
        _ => Err("expected a receipt".into()),
    }
}

/// The other computer brings something.
pub(super) fn receive(stream: &mut TcpStream, noise: &mut TransportState, carry: Carry, core: &'static Core) -> Res<()> {
    stream.set_read_timeout(Some(FILE_TIMEOUT))?;
    stream.set_write_timeout(Some(FILE_TIMEOUT))?;
    let size: u64 = carry.files.iter().map(|f| f.1).sum();
    let copied = matches!(carry.purpose, Purpose::CopiedFiles | Purpose::CopiedPicture);
    let accept = !core.paused() && carry.files.len() <= MAX_FILES && (!copied || (core.shares_clipboard() && size <= MAX_COPY));
    write_msg(stream, noise, &Msg::Answer { accept })?;
    if !accept {
        return Ok(());
    }
    if copied {
        let before = crate::platform::clipboard::revision();
        let dir = copies_folder()?;
        let paths = save(stream, noise, &carry.files, &dir, &mut |_| {})?;
        let clip = match carry.purpose {
            Purpose::CopiedPicture => Clip::Picture(std::fs::read(paths.first().ok_or("no picture")?)?),
            _ => Clip::Files(paths),
        };
        core.clip_arrived(&clip, before);
        return Ok(());
    }
    let mut panel = Panel::connect();
    if carry.purpose == Purpose::Screenshot {
        let dir = crate::shot::own_folder();
        std::fs::create_dir_all(&dir)?;
        let paths = save(stream, noise, &carry.files, &dir, &mut |_| {})?;
        panel.say(&serde_json::json!({ "t": "shot", "kind": "screenshot", "paths": paths }));
        return Ok(());
    }
    land(stream, noise, &carry, None, &mut panel, core)
}

/// Save files to Downloads, where the panel shows them landing. `from`: the Apple device they came
/// from, if that's known.
fn land(stream: &mut TcpStream, noise: &mut TransportState, carry: &Carry, from: Option<&str>, panel: &mut Panel, core: &Core) -> Res<()> {
    // What came by AirDrop arrives like on an iPhone, from the top.
    let airdrop = carry.purpose == Purpose::AirDropped;
    let side = if airdrop { Some(Side::Top) } else { core.peer_side() };
    let dir = directories::UserDirs::new().and_then(|d| d.download_dir().map(Path::to_path_buf)).ok_or("no Downloads folder")?;
    let names: Vec<&str> = carry.files.iter().map(|f| f.0.split('/').next().unwrap_or_default()).collect();
    panel.say(&serde_json::json!({ "t": "arriving", "name": names.first(), "count": names.iter().collect::<HashSet<_>>().len(), "side": side, "airdrop": airdrop, "from": from }));
    let saved = save(stream, noise, &carry.files, &dir, &mut |p| {
        panel.say(&serde_json::json!({ "t": "progress", "v": p }));
    });
    match saved {
        Ok(paths) => {
            info!("Saved {} dropped here to Downloads", if paths.len() == 1 { "1 item".into() } else { format!("{} items", paths.len()) });
            // The panel shows it landing, then opens the folder.
            if !panel.say(&serde_json::json!({ "t": "landed", "paths": paths }))
                && let Some(path) = paths.first()
            {
                crate::platform::reveal(path);
            }
            Ok(())
        }
        Err(e) => {
            panel.say(&serde_json::json!({ "t": "lost" }));
            Err(e)
        }
    }
}

/// Save a batch into `dir`, each top item under a free name, and confirm. Everything lands at
/// once: nothing is left behind if the transfer breaks off.
fn save(stream: &mut TcpStream, noise: &mut TransportState, files: &[(String, u64)], dir: &Path, progress: &mut dyn FnMut(f64)) -> Res<Vec<PathBuf>> {
    let part = dir.join(format!(".{}.magicinput", crate::config::new_id()));
    std::fs::create_dir_all(&part)?;
    let saved = (|| -> Res<Vec<PathBuf>> {
        let total = files.iter().map(|f| f.1).sum::<u64>().max(1) as f64;
        let (mut got, mut tops) = (0u64, Vec::new());
        for (name, size) in files {
            let parts: Vec<String> = name.split('/').map(safe_name).collect();
            if !tops.contains(&parts[0]) {
                tops.push(parts[0].clone());
            }
            let path = parts.iter().fold(part.clone(), |p, n| p.join(n));
            std::fs::create_dir_all(path.parent().ok_or("no folder")?)?;
            let mut file = File::create_new(&path)?;
            let mut left = *size;
            while left > 0 {
                let Msg::Data(d) = read_msg(stream, noise)? else {
                    return Err("expected file data".into());
                };
                left = left.checked_sub(d.len() as u64).ok_or("more data than announced")?;
                file.write_all(&d)?;
                got += d.len() as u64;
                progress(got as f64 / total);
            }
        }
        let mut paths = Vec::new();
        for top in tops {
            let dest = free_path(dir, &top);
            std::fs::rename(part.join(&top), &dest)?;
            paths.push(dest);
        }
        write_msg(stream, noise, &Msg::Received)?;
        Ok(paths)
    })();
    let _ = std::fs::remove_dir_all(&part);
    saved
}

/// Whether the other end has said something, or left.
fn speaks(stream: &TcpStream, wait: Duration) -> bool {
    let _ = stream.set_read_timeout(Some(wait));
    let silent = matches!(stream.peek(&mut [0]), Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut));
    let _ = stream.set_read_timeout(Some(FILE_TIMEOUT));
    !silent
}

/// Mac: files that a nearby Apple device offers the PC. First the question, then the files.
#[cfg_attr(windows, allow(dead_code))]
pub struct Offering {
    stream: TcpStream,
    noise: TransportState,
}

#[cfg_attr(windows, allow(dead_code))]
impl Offering {
    pub fn new(addr: SocketAddr, code: &str, from: &str, names: &[String], known: bool) -> Res<Offering> {
        let (mut stream, mut noise) = connect(addr, code)?;
        let names = names.iter().take(MAX_FILES).cloned().collect();
        write_msg(&mut stream, &mut noise, &Msg::Link(Link::Offered { from: from.into(), names, known }))?;
        Ok(Offering { stream, noise })
    }

    /// Wait for the answer, as long as `still` says someone wants it.
    pub fn wait(mut self, still: impl Fn() -> bool) -> Res<Option<Offering>> {
        while !speaks(&self.stream, Duration::from_millis(100)) {
            if !still() {
                return Ok(None);
            }
        }
        match read_msg(&mut self.stream, &mut self.noise)? {
            Msg::Answer { accept } => Ok(accept.then_some(self)),
            _ => Err("expected an answer".into()),
        }
    }

    pub fn send(&mut self, paths: &[PathBuf]) -> Res<()> {
        let batch = Batch::of_files(paths, None)?;
        if carry(&mut self.stream, &mut self.noise, Purpose::AirDropped, batch, &mut |_| {})? { Ok(()) } else { Err("the PC didn't take the files".into()) }
    }
}

/// PC: the other half. Whoever uses it is asked at the top of the screen, or only told about a
/// `known` device.
pub(super) fn offered(stream: &mut TcpStream, noise: &mut TransportState, from: &str, names: &[String], known: bool, core: &'static Core) -> Res<()> {
    const DECIDE: Duration = Duration::from_secs(90);
    const PATIENCE: Duration = Duration::from_secs(600);
    let asked = Instant::now();
    let mut accept = known && !core.paused();
    let talk = if core.paused() { None } else { Talk::open(&serde_json::json!({ "t": "offered", "from": from, "names": names, "known": known })) };
    while let Some(talk) = &talk
        && !known
        && asked.elapsed() < DECIDE
    {
        // Taken back on the phone.
        if speaks(stream, Duration::from_millis(80)) {
            return Ok(());
        }
        match talk.heard() {
            Ok(v) => {
                accept = v["accept"] == true;
                break;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(_) => break,
        }
    }
    info!("{from} offered {} item(s) with AirDrop: {}", names.len(), if known { "a known device" } else if accept { "accepted" } else { "not accepted" });
    write_msg(stream, noise, &Msg::Answer { accept })?;
    if !accept {
        return Ok(());
    }
    // The Mac has to get them from the phone first.
    while !speaks(stream, Duration::from_secs(1)) {
        if asked.elapsed() > PATIENCE {
            return Err("the files never came".into());
        }
    }
    let Msg::Link(Link::Carry(carry)) = read_msg(stream, noise)? else { return Err("expected files".into()) };
    write_msg(stream, noise, &Msg::Answer { accept: carry.files.len() <= MAX_FILES })?;
    if carry.files.len() > MAX_FILES {
        return Ok(());
    }
    let mut panel = Panel::connect();
    drop(talk);
    land(stream, noise, &carry, Some(from), &mut panel, core)
}

/// PC: hand files to the Mac for AirDrop, hear who's nearby, and say who gets them. Ends when
/// `choices` is gone or the Mac's AirDrop window is.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn airdrop(addr: SocketAddr, code: &str, batch: Batch, heard: &mut dyn FnMut(Link), choices: &std::sync::mpsc::Receiver<String>) -> Res<()> {
    let (mut stream, mut noise) = connect(addr, code)?;
    if !deliver(&mut stream, &mut noise, Link::AirDrop, batch, &mut |_| {})? {
        return Err("the Mac didn't take the files".into());
    }
    loop {
        match choices.try_recv() {
            Ok(name) => write_msg(&mut stream, &mut noise, &Msg::Link(Link::Choice(name)))?,
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(_) => return Ok(()),
        }
        if speaks(&stream, Duration::from_millis(80)) {
            match read_msg(&mut stream, &mut noise) {
                Ok(Msg::Link(link @ (Link::Nearby(_) | Link::Look(_)))) => heard(link),
                _ => return Ok(()),
            }
        }
    }
}

/// Mac: the other half. The panel process opens the AirDrop window and looks into it.
pub(super) fn pass_on(stream: &mut TcpStream, noise: &mut TransportState, files: &[(String, u64)], core: &'static Core) -> Res<()> {
    stream.set_read_timeout(Some(FILE_TIMEOUT))?;
    stream.set_write_timeout(Some(FILE_TIMEOUT))?;
    let accept = cfg!(target_os = "macos") && !core.paused() && files.len() <= MAX_FILES;
    write_msg(stream, noise, &Msg::Answer { accept })?;
    if !accept {
        return Ok(());
    }
    let dir = passing_folder()?;
    let paths = save(stream, noise, files, &dir, &mut |_| {})?;
    #[cfg(target_os = "macos")]
    let paths = for_airdrop(paths);
    let talked = (|| -> Res<()> {
        let mut talk = Talk::open(&serde_json::json!({ "t": "airdrop", "paths": paths })).ok_or("the panel isn't there")?;
        loop {
            match talk.heard() {
                Ok(v) if v["look"].is_string() => write_msg(stream, noise, &Msg::Link(Link::Look(v["look"].as_str().unwrap_or_default().into())))?,
                Ok(v) => write_msg(stream, noise, &Msg::Link(Link::Nearby(serde_json::from_value::<Vec<Device>>(v["devices"].clone())?)))?,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(_) => return Ok(()),
            }
            if speaks(stream, Duration::from_millis(80)) {
                match read_msg(stream, noise) {
                    Ok(Msg::Link(Link::Choice(name))) => talk.say(&serde_json::json!({ "t": "choice", "name": name })),
                    // The PC's window was closed.
                    _ => return Ok(()),
                };
            }
        }
    })();
    // AirDrop may still be reading them.
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(300));
        let _ = std::fs::remove_dir_all(dir);
    });
    talked
}

/// AirDrop sends nothing of a folder but its name when a program asks for it. So folders go zipped.
#[cfg(target_os = "macos")]
pub fn for_airdrop(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let zipped = |folder: &Path| {
        let mut name = folder.file_name()?.to_os_string();
        name.push(".zip");
        let zip = passing_folder().ok()?.join(name);
        let done = std::process::Command::new("/usr/bin/ditto").args(["-c", "-k", "--norsrc", "--keepParent"]).arg(folder).arg(&zip).status();
        done.is_ok_and(|s| s.success()).then_some(zip)
    };
    paths.into_iter().map(|p| if p.is_dir() { zipped(&p).unwrap_or(p) } else { p }).collect()
}

/// A new folder for files that only pass through this Mac. Whatever was left behind goes.
pub fn passing_folder() -> Res<PathBuf> {
    let all = passing_folders().ok_or("no cache folder")?;
    for old in std::fs::read_dir(&all).into_iter().flatten().flatten() {
        let age = old.metadata().and_then(|m| m.modified()).ok().and_then(|m| m.elapsed().ok());
        if age.is_some_and(|a| a > Duration::from_secs(86_400)) {
            let _ = std::fs::remove_dir_all(old.path());
        }
    }
    let dir = all.join(crate::config::new_id());
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn passing_folders() -> Option<PathBuf> {
    Some(directories::ProjectDirs::from("", "", "magicinput")?.cache_dir().join("passing"))
}

/// Where copied files wait to be pasted. The last few copies stay, in case one is being pasted
/// while the next arrives.
fn copies_folder() -> Res<PathBuf> {
    let all = directories::ProjectDirs::from("", "", "magicinput").ok_or("no cache folder")?.cache_dir().join("copied");
    let mut old: Vec<PathBuf> = std::fs::read_dir(&all).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    old.sort();
    for dir in old.iter().rev().skip(2) {
        let _ = std::fs::remove_dir_all(dir);
    }
    let dir = all.join(format!("{:015}", crate::config::now_ms()));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

impl Net {
    /// Where the other computer takes file connections, while connected.
    pub fn peer_address(&self) -> Option<SocketAddr> {
        let active = self.active.lock().unwrap();
        let a = active.as_ref()?;
        let found = self.found.lock().unwrap().get(&a.peer_id).map(|f| f.port);
        let cfg = self.cfg.read().unwrap();
        // A fixed address can name a port, too.
        let fixed = || cfg.peer_addr.as_ref()?.rsplit_once(':')?.1.parse().ok();
        Some(SocketAddr::new(a.stream.peer_addr().ok()?.ip(), found.or_else(fixed).unwrap_or(cfg.port)))
    }

    pub fn send_files(&self, purpose: Purpose, paths: &[PathBuf]) -> Res<bool> {
        let addr = self.peer_address().ok_or("not connected")?;
        let code = self.cfg.read().unwrap().code.clone();
        send(addr, &code, purpose, Batch::of_files(paths, None)?, true, &mut |_| {})
    }

    /// Bring a copied picture or copied files along to the other computer's clipboard.
    pub fn send_copied(&self, clip: Clip) -> Res<bool> {
        let (purpose, batch) = match clip {
            Clip::Picture(png) if png.len() as u64 <= MAX_COPY => (Purpose::CopiedPicture, Batch::of_picture(png)),
            Clip::Files(paths) => (Purpose::CopiedFiles, Batch::of_files(&paths, Some(MAX_COPY))?),
            _ => return Err("too big to copy across".into()),
        };
        let addr = self.peer_address().ok_or("not connected")?;
        let code = self.cfg.read().unwrap().code.clone();
        send(addr, &code, purpose, batch, true, &mut |_| {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::tests::pair;

    fn folder() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("magicinput-{}", crate::config::new_id()));
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    /// Carry a batch from one end of a paired connection to a folder on the other.
    fn carried(batch: Batch, dir: &Path) -> (Res<bool>, Res<Vec<PathBuf>>, Vec<f64>) {
        let (a, b, mut sa, mut sb) = pair("KGN7-8A2P", "KGN7-8A2P");
        let (mut a, mut b) = (a.unwrap(), b.unwrap());
        let sender = thread::spawn(move || {
            let mut seen = Vec::new();
            let sent = carry(&mut sa, &mut a, Purpose::Drop, batch, &mut |p| seen.push(p));
            (sent, seen)
        });
        let Msg::Link(Link::Carry(c)) = read_msg(&mut sb, &mut b).unwrap() else { panic!("expected files") };
        write_msg(&mut sb, &mut b, &Msg::Answer { accept: true }).unwrap();
        let saved = save(&mut sb, &mut b, &c.files, dir, &mut |_| {});
        drop((sb, b));
        let (sent, seen) = sender.join().unwrap();
        (sent, saved, seen)
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn folders_go_to_airdrop_zipped() {
        let from = folder();
        std::fs::create_dir(from.join("Trip ñ")).unwrap();
        std::fs::write(from.join("Trip ñ/a.txt"), "hi").unwrap();
        std::fs::write(from.join("b.txt"), "there").unwrap();
        let ready = for_airdrop(vec![from.join("Trip ñ"), from.join("b.txt")]);
        assert_eq!(ready[1], from.join("b.txt"));
        assert_eq!(ready[0].file_name().unwrap(), "Trip ñ.zip");
        let listed = std::process::Command::new("/usr/bin/zipinfo").arg("-1").arg(&ready[0]).output().unwrap();
        assert_eq!(listed.stdout.iter().filter(|b| **b == b'\n').count(), 2, "the folder and its file");
        std::fs::remove_dir_all(ready[0].parent().unwrap()).unwrap();
        std::fs::remove_dir_all(from).unwrap();
    }

    #[test]
    fn files_and_folders_arrive_together_under_free_names() {
        let (from, to) = (folder(), folder());
        let big = vec![7u8; CHUNK * 2 + 5];
        std::fs::write(from.join("shot.png"), &big).unwrap();
        std::fs::create_dir_all(from.join("Trip/day 1")).unwrap();
        std::fs::write(from.join("Trip/day 1/shot.png"), "nested").unwrap();
        std::fs::write(from.join("Trip/empty.txt"), "").unwrap();
        std::fs::write(to.join("shot.png"), "already here").unwrap();
        let paths = [from.join("shot.png"), from.join("Trip"), from.join("Trip/day 1/shot.png")];
        let (sent, saved, seen) = carried(Batch::of_files(&paths, None).unwrap(), &to);
        assert!(sent.unwrap());
        let mut names: Vec<String> = saved.unwrap().iter().map(|p| p.file_name().unwrap().to_str().unwrap().into()).collect();
        names.sort();
        assert_eq!(names, ["Trip", "shot (2) (2).png", "shot (2).png"], "nothing here is overwritten");
        assert_eq!(std::fs::read(to.join("shot.png")).unwrap(), b"already here");
        assert_eq!(std::fs::read(to.join("Trip/day 1/shot.png")).unwrap(), b"nested");
        assert_eq!(std::fs::read(to.join("Trip/empty.txt")).unwrap(), b"");
        assert_eq!(std::fs::read(to.join("shot (2).png")).unwrap(), big);
        assert!(seen.windows(2).all(|w| w[0] <= w[1]) && seen.last() == Some(&1.0));
        assert_eq!(std::fs::read_dir(&to).unwrap().count(), 4, "no leftovers");
        for dir in [from, to] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_batch_cannot_reach_outside_the_folder() {
        let (from, to) = (folder(), folder());
        std::fs::write(from.join("a"), "x").unwrap();
        for evil in ["../../escaped", "/etc/escaped", r"..\..\escaped", "C:/escaped"] {
            let batch = Batch(vec![(evil.into(), 1, Source::File(from.join("a")))]);
            for path in carried(batch, &to).1.unwrap() {
                assert_eq!(path.parent(), Some(to.as_path()), "{evil}");
            }
        }
        assert!(!to.parent().unwrap().join("escaped").exists());
        for dir in [from, to] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_broken_transfer_leaves_nothing() {
        let (from, to) = (folder(), folder());
        std::fs::write(from.join("a"), "abc").unwrap();
        // It shrank after its size was announced.
        let (sent, saved, _) = carried(Batch(vec![("a".into(), 10, Source::File(from.join("a")))]), &to);
        assert!(sent.is_err() && saved.is_err());
        assert_eq!(std::fs::read_dir(&to).unwrap().count(), 0);
        for dir in [from, to] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn only_small_copies_travel_by_themselves() {
        let dir = folder();
        std::fs::write(dir.join("a"), vec![0; 600]).unwrap();
        std::fs::write(dir.join("b"), vec![0; 600]).unwrap();
        assert!(Batch::of_files(&[dir.join("a")], Some(1000)).is_ok());
        assert!(Batch::of_files(&[dir.join("a"), dir.join("b")], Some(1000)).is_err());
        assert!(Batch::of_files(&[dir.join("a"), dir.join("b")], None).is_ok());
        assert!(Batch::of_files(&[dir.join("missing")], None).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
