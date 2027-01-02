//! A back-and-forth between the service and this process, over the panel's local port: one line of
//! JSON at a time. `Talk` is the service's end. Here, each one has a number.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, TryRecvError};

use super::*;

pub struct Talk {
    out: TcpStream,
    lines: Receiver<Value>,
}

impl Talk {
    /// `None` if the panel isn't there.
    pub fn open(first: &Value) -> Option<Talk> {
        if cfg!(test) {
            return None;
        }
        let out = TcpStream::connect_timeout(&([127, 0, 0, 1], UI_PORT).into(), Duration::from_millis(300)).ok()?;
        let (tx, lines) = std::sync::mpsc::channel();
        let heard = out.try_clone().ok()?;
        std::thread::spawn(move || {
            for line in BufReader::new(heard).lines().map_while(Result::ok) {
                let Ok(v) = serde_json::from_str(&line) else { return };
                if tx.send(v).is_err() {
                    return;
                }
            }
        });
        let mut talk = Talk { out, lines };
        talk.say(first).then_some(talk)
    }

    pub fn say(&mut self, v: &Value) -> bool {
        self.out.write_all(format!("{v}\n").as_bytes()).is_ok()
    }

    /// `Disconnected` once the panel is done with it.
    pub fn heard(&self) -> Result<Value, TryRecvError> {
        self.lines.try_recv()
    }
}

impl Drop for Talk {
    fn drop(&mut self) {
        let _ = self.out.shutdown(std::net::Shutdown::Both);
    }
}

static TALKS: Mutex<Option<HashMap<u64, TcpStream>>> = Mutex::new(None);

/// This process's end: keep the line open under a number.
pub fn begin(stream: &TcpStream) -> Option<u64> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    TALKS.lock().unwrap().get_or_insert_default().insert(n, stream.try_clone().ok()?);
    Some(n)
}

pub fn say(talk: u64, v: &Value) {
    if let Some(s) = TALKS.lock().unwrap().as_mut().and_then(|t| t.get_mut(&talk)) {
        let _ = s.write_all(format!("{v}\n").as_bytes());
    }
}

/// Whether the service still listens (`end` is called when it stops).
#[cfg(target_os = "macos")]
pub fn alive(talk: u64) -> bool {
    TALKS.lock().unwrap().as_ref().is_some_and(|t| t.contains_key(&talk))
}

pub fn end(talk: u64) {
    if let Some(s) = TALKS.lock().unwrap().as_mut().and_then(|t| t.remove(&talk)) {
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
}
