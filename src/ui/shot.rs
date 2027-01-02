//! A screenshot of the other computer, shown in the corner like one of our own.

use std::path::{Path, PathBuf};

use super::*;

const HTML: &str = include_str!("shot.html");
/// The widest a picture is shown, in points (`max-width` in the page).
const WIDTH: f64 = 190.0;

pub struct Corner {
    window: Option<(Window, WebView)>,
    ready: bool,
    waiting: Option<String>,
    /// What's shown, for a click or a drag.
    path: PathBuf,
    /// The small picture under the pointer while it's dragged.
    picture: Vec<u8>,
    dragging: bool,
}

impl Corner {
    pub fn new() -> Corner {
        Corner { window: None, ready: false, waiting: None, path: PathBuf::new(), picture: Vec::new(), dragging: false }
    }

    pub fn active(&self) -> bool {
        self.window.is_some()
    }

    /// Something the service said. Whether it was meant for us.
    pub fn hear(&mut self, v: &Value, target: &tao::event_loop::EventLoopWindowTarget<UserEvent>, proxy: &EventLoopProxy<UserEvent>) -> bool {
        match v["t"].as_str().unwrap_or("") {
            // The shortcut was just pressed: have the page ready by the time the picture comes.
            "shot_soon" => self.prepare(target, proxy),
            "shot" => {
                let Ok(path) = PathBuf::deserialize(&v["path"]) else { return true };
                let p = proxy.clone();
                std::thread::spawn(move || {
                    let video = is_video(&path);
                    // As sharp as the screen: a Mac's has two pixels to a point.
                    let width = (WIDTH * if cfg!(windows) { platform::pointer_scale() } else { 2.0 }) as u32;
                    let message = json!({ "t": "shot_shown", "path": path, "thumb": thumb(&path, width), "video": video });
                    let _ = p.send_event(UserEvent::Files(message));
                });
            }
            "shot_shown" => {
                self.prepare(target, proxy);
                self.path = PathBuf::deserialize(&v["path"]).unwrap_or_default();
                self.picture = v["thumb"].as_str().and_then(picture_of).unwrap_or_else(|| include_bytes!("../../assets/tray.png").to_vec());
                self.tell(format!("arrive({})", json!({ "thumb": v["thumb"], "video": v["video"] })));
            }
            "shot_dropped" => {
                self.dragging = false;
                if v["v"] == true {
                    *self = Corner::new();
                } else {
                    self.tell("back()".into());
                }
            }
            // It's in the corner next to the edge. Lifting it isn't an offer to send it back.
            "near" if self.dragging => {}
            _ => return false,
        }
        true
    }

    /// Something the page said. Whether it was meant for us.
    pub fn answer(&mut self, t: &str, v: &Value, proxy: &EventLoopProxy<UserEvent>) -> bool {
        match t {
            "shot_ready" => {
                self.ready = true;
                if let Some(script) = self.waiting.take() {
                    self.tell(script);
                }
            }
            "shot_fits" => {
                let (Some((w, wv)), Ok((width, height))) = (&self.window, <(f64, f64)>::deserialize(v)) else { return true };
                let displays = platform::displays();
                let Some(d) = displays.iter().find(|d| d.contains(0.0, 0.0)).or(displays.first()) else { return true };
                let k = platform::pointer_scale();
                // Clear of the taskbar; the Mac puts its own next to the Dock.
                let above = if cfg!(windows) { 52.0 * k } else { 0.0 };
                let (width, height) = (width * k, height * k);
                flight::set_bounds(w, Rect { x: d.right() - width, y: d.bottom() - height - above, w: width, h: height });
                w.set_visible(true);
                let _ = wv.evaluate_script("enter()");
            }
            "shot_drag" => {
                let Some((w, _)) = &self.window else { return true };
                self.dragging = true;
                let p = proxy.clone();
                let ended = move |dropped| {
                    let _ = p.send_event(UserEvent::Files(json!({ "t": "shot_dropped", "v": dropped })));
                };
                let failed = ended.clone();
                let (files, picture) = (drag::DragItem::Files(vec![self.path.clone()]), drag::Image::Raw(self.picture.clone()));
                let over = move |result, _| ended(matches!(result, drag::DragResult::Dropped));
                // Windows comes back from this once the file has been let go.
                if let Err(e) = drag::start_drag(w, files, picture, over, drag::Options::default()) {
                    eprintln!("drag a screenshot: {e}");
                    failed(false);
                }
            }
            "shot_open" => open_url(&self.path.to_string_lossy()),
            "shot_gone" => *self = Corner::new(),
            _ => return false,
        }
        true
    }

    fn prepare(&mut self, target: &tao::event_loop::EventLoopWindowTarget<UserEvent>, proxy: &EventLoopProxy<UserEvent>) {
        if self.window.is_none() {
            self.ready = false;
            self.window = flight::open(target, proxy, HTML);
        }
    }

    fn tell(&mut self, script: String) {
        match &self.window {
            Some((_, wv)) if self.ready => {
                let _ = wv.evaluate_script(&script);
            }
            _ => self.waiting = Some(script),
        }
    }
}

fn is_video(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| ["mov", "mp4"].contains(&e.to_ascii_lowercase().as_str()))
}

/// A small copy of a picture (or a video's first frame, on a Mac) as a data URL, at most `max`
/// pixels wide or high. Takes a moment: not for the thread that draws.
#[cfg(target_os = "macos")]
pub fn thumb(path: &Path, max: u32) -> Option<String> {
    let kind = path.extension()?.to_str()?.to_ascii_lowercase();
    let dir = std::env::temp_dir().join(format!("magicinput-{}", config::new_id()));
    std::fs::create_dir(&dir).ok()?;
    let out = dir.join("thumb.jpg");
    if ["png", "jpg", "jpeg", "heic", "gif", "webp", "tiff", "tif", "bmp"].contains(&kind.as_str()) {
        let _ = Command::new("/usr/bin/sips").args(["-s", "format", "jpeg", "-s", "formatOptions", "80", "-s", "dpiWidth", "144", "-s", "dpiHeight", "144", "-Z", &max.to_string()]).arg(path).arg("--out").arg(&out).output();
    } else if is_video(path) {
        let _ = Command::new("/usr/bin/qlmanage").args(["-t", "-s", &max.to_string(), "-o"]).arg(&dir).arg(path).output();
    }
    // Quick Look adds its own name and makes a PNG, without saying it's for a Retina screen.
    let made = std::fs::read_dir(&dir).ok().and_then(|mut d| d.next()?.ok()).map(|e| e.path());
    if let Some(p) = made.as_ref().filter(|p| **p != out) {
        let _ = Command::new("/usr/bin/sips").args(["-s", "dpiWidth", "144", "-s", "dpiHeight", "144"]).arg(p).output();
    }
    let url = made.and_then(|p| data_url(if p == out { "jpeg" } else { "png" }, &std::fs::read(p).ok()?));
    let _ = std::fs::remove_dir_all(dir);
    url
}

#[cfg(windows)]
pub fn thumb(path: &Path, max: u32) -> Option<String> {
    let kind = path.extension()?.to_str()?.to_ascii_lowercase();
    match kind.as_str() {
        "png" => data_url("png", &smaller(&std::fs::read(path).ok()?, max)?),
        // Small enough to show as they are.
        "jpg" | "jpeg" | "gif" | "webp" if std::fs::metadata(path).ok()?.len() < 3 << 20 => {
            data_url(if kind == "jpg" { "jpeg" } else { &kind }, &std::fs::read(path).ok()?)
        }
        _ => None,
    }
}

fn data_url(kind: &str, bytes: &[u8]) -> Option<String> {
    use base64::Engine;
    Some(format!("data:image/{kind};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

/// The picture in a data URL.
fn picture_of(url: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(url.split_once(",")?.1).ok()
}

/// Shrink a PNG by averaging whole blocks of pixels.
#[cfg(any(windows, test))]
fn smaller(png: &[u8], max: u32) -> Option<Vec<u8>> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let channels = info.color_type.samples();
    let (w, h) = (info.width as usize, info.height as usize);
    let step = info.width.max(info.height).div_ceil(max).max(1) as usize;
    let (sw, sh) = ((w / step).max(1), (h / step).max(1));
    let mut out = Vec::with_capacity(sw * sh * channels);
    for y in 0..sh {
        for x in 0..sw {
            for c in 0..channels {
                let (mut sum, mut n) = (0usize, 0usize);
                for yy in y * step..((y + 1) * step).min(h) {
                    for xx in x * step..((x + 1) * step).min(w) {
                        sum += buf[(yy * w + xx) * channels + c] as usize;
                        n += 1;
                    }
                }
                out.push((sum / n.max(1)) as u8);
            }
        }
    }
    let mut made = Vec::new();
    let mut encoder = png::Encoder::new(&mut made, sw as u32, sh as u32);
    encoder.set_color(info.color_type);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().ok()?.write_image_data(&out).ok()?;
    Some(made)
}

#[test]
fn a_thumbnail_keeps_its_shape_and_colors() {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, 200, 100);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().unwrap().write_image_data(&[10, 200, 30, 255].repeat(200 * 100)).unwrap();
    let small = smaller(&png, 50).unwrap();
    let mut reader = png::Decoder::new(std::io::Cursor::new(&small)).read_info().unwrap();
    let mut buf = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buf).unwrap();
    assert_eq!((info.width, info.height, &buf[..4]), (50, 25, &[10, 200, 30, 255][..]));
    assert!(smaller(b"nope", 50).is_none());
    assert_eq!(picture_of(&data_url("png", &small).unwrap()), Some(small));
}
