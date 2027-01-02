//! What an iPhone or another Apple device copied is only an offer here until something asks for
//! it. Asking starts a transfer, and clearing the board can interrupt one. So crossing over to the
//! other computer leaves an offer alone, and `fetch` gets it when it's wanted there.

use std::path::PathBuf;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2::{ClassType, msg_send};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardContentsOptions, NSPasteboardNameDrag, NSPasteboardTypeFileURL,
    NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF, NSPasteboardTypeURL, NSPasteboardWriting,
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSString, NSURL, ns_string};

use crate::net::files::MAX_COPY;
use crate::platform::{Arriving, Clip};

const REMOTE: &str = "com.apple.is-remote-clipboard";

fn with_board<T>(f: impl FnOnce(&NSPasteboard) -> Option<T>) -> Option<T> {
    autoreleasepool(|_| {
        // A service without a GUI session can get nil even though AppKit declares nonnull.
        let board: Option<Retained<NSPasteboard>> = unsafe { msg_send![NSPasteboard::class(), generalPasteboard] };
        f(&*board?)
    })
}

fn with_local<T>(f: impl FnOnce(LocalCopy<'_>) -> Option<T>) -> Option<T> {
    with_board(|board| f(LocalCopy::inspect(board)?))
}

/// The revision of what a nearby Apple device offers, if that's the latest copy.
pub fn offer() -> Option<u64> {
    with_board(offer_on)
}

/// Get what's offered. Takes as long as the other device does.
pub fn fetch(offer: u64) -> Option<Clip> {
    with_board(|board| fetch_from(board, offer))
}

fn offer_on(board: &NSPasteboard) -> Option<u64> {
    let change = board.changeCount();
    board.types()?.containsObject(&NSString::from_str(REMOTE)).then_some(change as u64)
}

/// Ask only for what's there, and for one thing: everything asked for travels here first.
fn fetch_from(board: &NSPasteboard, offer: u64) -> Option<Clip> {
    if offer_on(board) != Some(offer) {
        return None;
    }
    let types = board.types()?;
    let text = [unsafe { NSPasteboardTypeString }, unsafe { NSPasteboardTypeURL }];
    let pictures = [unsafe { NSPasteboardTypePNG }, ns_string!("public.jpeg"), ns_string!("public.heic"), unsafe { NSPasteboardTypeTIFF }];
    let clip = if let Some(t) = text.into_iter().find(|t| types.containsObject(t)) {
        Clip::Text(board.stringForType(t)?.to_string())
    } else {
        let t = pictures.into_iter().find(|t| types.containsObject(t))?;
        Clip::Picture(as_png(board.dataForType(t)?)?)
    };
    // Something else was copied in the meantime.
    (board.changeCount() as u64 == offer).then_some(clip)
}

/// Empty if it's too big to bring along.
fn as_png(data: Retained<NSData>) -> Option<Vec<u8>> {
    let bytes = data.to_vec();
    let png = if bytes.starts_with(b"\x89PNG") {
        bytes
    } else {
        let picture = NSBitmapImageRep::imageRepWithData(&data)?;
        unsafe { picture.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) }?.to_vec()
    };
    Some(if png.len() as u64 <= MAX_COPY { png } else { Vec::new() })
}

pub fn revision() -> Option<u64> {
    with_local(|copy| Some(copy.change as u64))
}

/// The pasteboard of the latest drag, which stays as it was after the drag ends: its revision,
/// and whether it has files.
pub fn latest_drag() -> (isize, bool) {
    autoreleasepool(|_| unsafe {
        let board = NSPasteboard::pasteboardWithName(NSPasteboardNameDrag);
        let files = board.types().is_some_and(|t| t.containsObject(NSPasteboardTypeFileURL));
        (board.changeCount(), files)
    })
}

pub fn read(last: Option<u64>) -> Option<(u64, Clip)> {
    with_local(|copy| {
        let revision = copy.change as u64;
        if last == Some(revision) {
            return None;
        }
        Some((revision, copy.read()?))
    })
}

pub fn write(clip: &Clip, arriving: Arriving, current: &dyn Fn() -> bool) -> Option<u64> {
    with_board(|board| {
        let copy = if arriving.newest { LocalCopy { board, change: board.changeCount() } } else { LocalCopy::inspect(board)? };
        if !current() {
            return None;
        }
        copy.write(clip, arriving.share)
    })
}

struct LocalCopy<'a> {
    board: &'a NSPasteboard,
    change: isize,
}

impl<'a> LocalCopy<'a> {
    fn inspect(board: &'a NSPasteboard) -> Option<Self> {
        let change = board.changeCount();
        // Check advertised types before requesting any data. The remote marker
        // is a convention, not a guarantee on every macOS release.
        if board.types()?.containsObject(&NSString::from_str(REMOTE)) {
            return None;
        }
        Some(Self { board, change })
    }

    /// Files first: the Finder adds their names as text and their icons as pictures. Then text,
    /// which apps like Word accompany with a picture of it.
    fn read(&self) -> Option<Clip> {
        let clip = self.files().map(Clip::Files).or_else(|| self.text().map(Clip::Text)).or_else(|| self.picture().map(Clip::Picture))?;
        // Drop it if another copy arrived meanwhile.
        (self.board.changeCount() == self.change).then_some(clip)
    }

    fn files(&self) -> Option<Vec<PathBuf>> {
        let path = |url: Retained<NSString>| Some(PathBuf::from(NSURL::URLWithString(&url)?.filePathURL()?.path()?.to_string()));
        let items = self.board.pasteboardItems()?;
        let files: Vec<PathBuf> = items.into_iter().filter_map(|i| i.stringForType(unsafe { NSPasteboardTypeFileURL })).filter_map(path).collect();
        (!files.is_empty()).then_some(files)
    }

    fn picture(&self) -> Option<Vec<u8>> {
        let data = self.board.dataForType(unsafe { NSPasteboardTypePNG });
        as_png(data.or_else(|| self.board.dataForType(unsafe { NSPasteboardTypeTIFF }))?)
    }

    fn text(&self) -> Option<String> {
        if self.board.changeCount() != self.change {
            return None;
        }
        let items = self.board.pasteboardItems()?;
        if self.board.changeCount() != self.change {
            return None;
        }
        // Keep the first plain text item, as before. Drop a delayed read
        // if another copy arrived while its owner was providing the text.
        let text = items.into_iter().find_map(|item| item.stringForType(unsafe { NSPasteboardTypeString }))?;
        (self.board.changeCount() == self.change).then(|| text.to_string())
    }

    fn write(&self, clip: &Clip, share: bool) -> Option<u64> {
        if self.board.changeCount() != self.change {
            return None;
        }
        // Another Mac has its own Universal Clipboard: what was copied there already is wherever
        // its owner wants it.
        let options = if share { NSPasteboardContentsOptions::empty() } else { NSPasteboardContentsOptions::CurrentHostOnly };
        let revision = self.board.prepareForNewContentsWithOptions(options);
        let written = match clip {
            Clip::Text(text) => self.board.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString }),
            Clip::Picture(png) => self.board.setData_forType(Some(&NSData::with_bytes(png)), unsafe { NSPasteboardTypePNG }),
            Clip::Files(paths) => {
                let urls: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = paths
                    .iter()
                    .map(|p| ProtocolObject::from_retained(NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy()))))
                    .collect();
                self.board.writeObjects(&NSArray::from_retained_slice(&urls))
            }
        };
        written.then_some(revision as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Never use the user's general pasteboard in tests.
    fn with_board(test: impl FnOnce(&NSPasteboard)) {
        // AppKit shares its type cache across named boards. Mirror the service's
        // clipboard_io lock even when the test harness runs these in parallel.
        static BOARD_IO: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = BOARD_IO.lock().unwrap();
        autoreleasepool(|_| {
            let board = NSPasteboard::pasteboardWithUniqueName();
            test(&board);
            unsafe {
                let _: () = msg_send![&*board, releaseGlobally];
            }
        });
    }

    fn text(s: &str) -> Clip {
        Clip::Text(s.into())
    }

    #[test]
    fn pictures_and_files_round_trip_and_text_wins_over_a_picture_of_it() {
        let tray = include_bytes!("../../../assets/tray.png").to_vec();
        with_board(|board| {
            let round = |clip: &Clip| {
                LocalCopy::inspect(board).unwrap().write(clip, false).unwrap();
                LocalCopy::inspect(board).unwrap().read()
            };
            let picture = Clip::Picture(tray.clone());
            assert_eq!(round(&picture), Some(picture));
            let files = Clip::Files(vec!["/Applications".into(), "/tmp/a b#1 %20.txt".into()]);
            assert_eq!(round(&files), Some(files));

            // Most apps offer TIFF only.
            let tiff = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(&tray)).unwrap().TIFFRepresentation().unwrap();
            board.clearContents();
            board.setData_forType(Some(&tiff), unsafe { NSPasteboardTypeTIFF });
            let Some(Clip::Picture(png)) = LocalCopy::inspect(board).unwrap().read() else { panic!("no picture") };
            assert!(png.starts_with(b"\x89PNG"));
            board.setString_forType(ns_string!("a table"), unsafe { NSPasteboardTypeString });
            assert_eq!(LocalCopy::inspect(board).unwrap().read(), Some(text("a table")));
        });
    }

    #[test]
    fn local_text_round_trips_and_a_new_copy_wins() {
        with_board(|board| {
            let version = LocalCopy::inspect(board).unwrap().write(&text("Mac → PC ✨"), false).unwrap();
            assert_eq!(version, board.changeCount() as u64);
            let old = LocalCopy::inspect(board).unwrap();
            assert_eq!(old.read(), Some(text("Mac → PC ✨")));
            assert!(LocalCopy::inspect(board).unwrap().write(&text("newer"), false).is_some());
            assert!(old.read().is_none());
            assert!(old.write(&text("late"), false).is_none());
            assert_eq!(LocalCopy::inspect(board).unwrap().read(), Some(text("newer")));
        });
    }

    #[test]
    fn universal_clipboard_is_left_to_the_pasting_app() {
        with_board(|board| {
            let old = LocalCopy::inspect(board).unwrap();
            // An offer arrives before any of its promised data is available.
            let types = objc2_foundation::NSArray::from_slice(&[unsafe { NSPasteboardTypeString }, ns_string!("com.apple.is-remote-clipboard")]);
            unsafe { board.declareTypes_owner(&types, None) };
            assert!(LocalCopy::inspect(board).is_none());
            assert!(old.write(&text("from PC"), false).is_none());

            // The remote marker must still take priority once the text is readable.
            assert!(board.setString_forType(ns_string!("phone"), unsafe { NSPasteboardTypeString }));
            assert!(board.setString_forType(ns_string!(""), ns_string!("com.apple.is-remote-clipboard")));
            let change = board.changeCount();
            assert!(LocalCopy::inspect(board).is_none());
            assert!(old.read().is_none());
            assert!(old.write(&text("from PC"), false).is_none());
            assert_eq!(board.changeCount(), change);

            // Wanted on the other computer, it's fetched as long as it's still the latest copy.
            let offer = offer_on(board).unwrap();
            assert_eq!(fetch_from(board, offer), Some(text("phone")));
            assert_eq!(fetch_from(board, offer + 1), None);
            // A picture, which iPhones send as a photo.
            let photo = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(include_bytes!("../../../assets/tray.png"))).unwrap();
            let jpeg = unsafe { photo.representationUsingType_properties(NSBitmapImageFileType::JPEG, &NSDictionary::new()) }.unwrap();
            let types = objc2_foundation::NSArray::from_slice(&[ns_string!("public.jpeg"), ns_string!("com.apple.is-remote-clipboard")]);
            unsafe { board.declareTypes_owner(&types, None) };
            board.setData_forType(Some(&jpeg), ns_string!("public.jpeg"));
            let Some(Clip::Picture(png)) = fetch_from(board, offer_on(board).unwrap()) else { panic!("no photo") };
            assert!(png.starts_with(b"\x89PNG"));

            board.clearContents();
            assert_eq!(offer_on(board), None);
            assert!(LocalCopy::inspect(board).unwrap().write(&text("fresh PC copy"), false).is_some());
        });
    }
}
