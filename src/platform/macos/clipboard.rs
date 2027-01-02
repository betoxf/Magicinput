//! Let the foreground app handle Universal Clipboard. Asking for a promised string
//! can start an iPhone transfer, and clearing the board can interrupt one.

use std::path::PathBuf;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2::{ClassType, msg_send};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardContentsOptions, NSPasteboardNameDrag, NSPasteboardTypeFileURL,
    NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF, NSPasteboardWriting,
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSString, NSURL, ns_string};

use crate::net::files::MAX_COPY;
use crate::platform::Clip;

fn with_local<T>(f: impl FnOnce(LocalCopy<'_>) -> Option<T>) -> Option<T> {
    autoreleasepool(|_| {
        // A service without a GUI session can get nil even though AppKit declares nonnull.
        let board: Option<Retained<NSPasteboard>> = unsafe { msg_send![NSPasteboard::class(), generalPasteboard] };
        let board = board?;
        f(LocalCopy::inspect(&board)?)
    })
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

pub fn write(clip: &Clip, current: &dyn Fn() -> bool) -> Option<u64> {
    with_local(|copy| {
        if !current() {
            return None;
        }
        copy.write(clip)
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
        if board.types()?.containsObject(ns_string!("com.apple.is-remote-clipboard")) {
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
        let png = self.board.dataForType(unsafe { NSPasteboardTypePNG }).or_else(|| {
            let tiff = self.board.dataForType(unsafe { NSPasteboardTypeTIFF })?;
            let picture = NSBitmapImageRep::imageRepWithData(&tiff)?;
            unsafe { picture.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) }
        })?;
        // Empty if it's too big to bring along.
        Some(if png.len() as u64 <= MAX_COPY { png.to_vec() } else { Vec::new() })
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

    fn write(&self, clip: &Clip) -> Option<u64> {
        if self.board.changeCount() != self.change {
            return None;
        }
        // Peer text belongs on this Mac. Don't advertise it back to nearby Apple devices.
        let revision = self.board.prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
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
                LocalCopy::inspect(board).unwrap().write(clip).unwrap();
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
            let version = LocalCopy::inspect(board).unwrap().write(&text("Mac → PC ✨")).unwrap();
            assert_eq!(version, board.changeCount() as u64);
            let old = LocalCopy::inspect(board).unwrap();
            assert_eq!(old.read(), Some(text("Mac → PC ✨")));
            assert!(LocalCopy::inspect(board).unwrap().write(&text("newer")).is_some());
            assert!(old.read().is_none());
            assert!(old.write(&text("late")).is_none());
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
            assert!(old.write(&text("from PC")).is_none());

            // The remote marker must still take priority once the text is readable.
            assert!(board.setString_forType(ns_string!("phone"), unsafe { NSPasteboardTypeString }));
            assert!(board.setString_forType(ns_string!(""), ns_string!("com.apple.is-remote-clipboard")));
            let change = board.changeCount();
            assert!(LocalCopy::inspect(board).is_none());
            assert!(old.read().is_none());
            assert!(old.write(&text("from PC")).is_none());
            assert_eq!(board.changeCount(), change);
            board.clearContents();
            assert!(LocalCopy::inspect(board).unwrap().write(&text("fresh PC copy")).is_some());
        });
    }
}
