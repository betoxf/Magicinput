//! The Mac's menu bar icon: the app icon's two overlapping squares, the overlap cut out. They
//! slide together when MagicInput starts, and when sharing pauses or resumes.

use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::runtime::Bool;
use objc2_app_kit::{NSBezierPath, NSColor, NSImage, NSWindingRule, NSWorkspace};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use tray_icon::TrayIcon;

/// The same for every frame, so the icons next to it never move.
const SIZE: (f64, f64) = (18.0, 16.0);
/// A new icon takes a moment to show up in the menu bar.
const SHOWS_UP: Duration = Duration::from_millis(350);
/// How long the squares take to move apart, and then to settle together.
const APART: f64 = 0.16;
const TOGETHER: f64 = 0.6;
const FRAME: Duration = Duration::from_millis(16);

/// The squares on their way: how far apart they were, and since when they move.
#[derive(Clone, Copy)]
struct Slide {
    from: f64,
    began: Instant,
}

impl Slide {
    /// How far apart they are, from 1 down to 0 and a little past it. `None` once they rest.
    fn at(&self, now: Instant) -> Option<f64> {
        let t = now.saturating_duration_since(self.began).as_secs_f64();
        if t < APART {
            let k = t / APART;
            return Some(self.from + (1.0 - self.from) * k * k * (3.0 - 2.0 * k));
        }
        let t = t - APART;
        (t < TOGETHER).then(|| (-9.5 * t).exp() * ((11.0 * t).cos() + 0.86 * (11.0 * t).sin()))
    }
}

pub struct Squares {
    paused: bool,
    slide: Option<Slide>,
    next: Instant,
}

impl Squares {
    /// For an icon that was just made.
    pub fn new(icon: &TrayIcon, paused: bool) -> Squares {
        let began = Instant::now() + SHOWS_UP;
        let slide = (!calm()).then_some(Slide { from: 1.0, began });
        draw(icon, if slide.is_some() { 1.0 } else { 0.0 });
        Squares { paused, slide, next: began }
    }

    /// Whether sharing is paused, on either computer's say.
    pub fn paused(&mut self, paused: bool) {
        if std::mem::replace(&mut self.paused, paused) != paused && !calm() {
            let now = Instant::now();
            let from = self.slide.and_then(|s| s.at(now)).unwrap_or(0.0);
            self.slide = Some(Slide { from, began: now });
            self.next = now;
        }
    }

    /// Draw the next frame if it's time for it. When to come back, unless the squares rest.
    pub fn step(&mut self, icon: &TrayIcon) -> Option<Instant> {
        let slide = self.slide?;
        let now = Instant::now();
        if now >= self.next {
            let apart = slide.at(now);
            draw(icon, apart.unwrap_or(0.0));
            if apart.is_none() {
                self.slide = None;
                return None;
            }
            self.next = now + FRAME;
        }
        Some(self.next)
    }
}

/// "Reduce motion" in the Mac's Accessibility settings.
fn calm() -> bool {
    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// The lower left corner and the side of both squares. y grows upwards, so the first (left) one
/// is the higher one.
fn squares(apart: f64) -> [(f64, f64, f64); 2] {
    // The proportions of installer/make-icons.py (a square of 360 and a second one 154 right and
    // 52 down), with 12-point squares. Side by side they have to be smaller to fit.
    let (w, h) = SIZE;
    let (dx, dy) = (12.0 * 154.0 / 360.0, 12.0 * 52.0 / 360.0);
    let half = |v: f64| (v * 2.0).round() / 2.0;
    let (x, y) = (half((w - 12.0 - dx) / 2.0), half((h - 12.0 - dy) / 2.0));
    let mix = |together: f64, side_by_side: f64| together + (side_by_side - together) * apart;
    let s = mix(12.0, 7.5);
    [(mix(x, 0.5), mix(y + dy, 5.0), s), (mix(x + dx, 10.0), mix(y, 3.5), s)]
}

/// A live vector image, so macOS draws it at the screen's exact resolution like its own icons.
fn image(apart: f64) -> objc2::rc::Retained<NSImage> {
    // Runs whenever macOS draws the icon, at whatever resolution it needs.
    let handler = RcBlock::new(move |_: NSRect| -> Bool {
        let path = NSBezierPath::new();
        for (x, y, s) in squares(apart) {
            let r = s * 86.0 / 360.0;
            path.appendBezierPath(&NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(NSRect::new(NSPoint::new(x, y), NSSize::new(s, s)), r, r));
        }
        path.setWindingRule(NSWindingRule::EvenOdd);
        NSColor::blackColor().setFill();
        path.fill();
        Bool::YES
    });
    let image = NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(SIZE.0, SIZE.1), false, &handler);
    // Follows the menu bar's light or dark look.
    image.setTemplate(true);
    image
}

fn draw(icon: &TrayIcon, apart: f64) -> Option<()> {
    let button = icon.ns_status_item()?.button(MainThreadMarker::new()?)?;
    button.setImage(Some(&image(apart)));
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn squares_slide_together_and_rest() {
        let began = Instant::now();
        let at = |from: f64, ms: u64| Slide { from, began }.at(began + Duration::from_millis(ms));
        assert_eq!(at(1.0, 0), Some(1.0));
        assert_eq!(at(0.0, 0), Some(0.0), "from rest without a jump");
        assert!(at(0.0, 160).unwrap() > 0.99, "apart first");
        assert!(at(0.0, 400).unwrap().abs() < 0.1, "then together");
        assert!(at(0.0, 755).unwrap().abs() < 0.01, "no jump at the end");
        assert_eq!(at(0.0, 800), None);
        // Before it begins, they wait where they are.
        assert_eq!(Slide { from: 1.0, began: began + SHOWS_UP }.at(began), Some(1.0));
    }

    #[test]
    fn squares_always_fit_the_icon() {
        for ms in (0..800).step_by(5) {
            let began = Instant::now();
            let Some(apart) = (Slide { from: 0.0, began }).at(began + Duration::from_millis(ms)) else { continue };
            for (x, y, s) in squares(apart) {
                assert!(x >= 0.0 && y >= 0.0 && x + s <= SIZE.0 && y + s <= SIZE.1, "{ms} ms: {x} {y} {s}");
            }
        }
    }
}
