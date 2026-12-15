//! Let the foreground app handle Universal Clipboard. Asking for a promised string
//! can start an iPhone transfer, and clearing the board can interrupt one.

use objc2::rc::{Retained, autoreleasepool};
use objc2::{ClassType, msg_send};
use objc2_app_kit::{NSPasteboard, NSPasteboardContentsOptions, NSPasteboardTypeString};
use objc2_foundation::{NSString, ns_string};

fn with_local<T>(f: impl FnOnce(LocalCopy<'_>) -> Option<T>) -> Option<T> {
    autoreleasepool(|_| {
        // A service without a GUI session can get nil even though AppKit declares nonnull.
        let board: Option<Retained<NSPasteboard>> = unsafe { msg_send![NSPasteboard::class(), generalPasteboard] };
        let board = board?;
        f(LocalCopy::inspect(&board)?)
    })
}

pub fn read(last: Option<u64>) -> Option<(u64, String)> {
    with_local(|copy| {
        let revision = copy.change as u64;
        if last == Some(revision) {
            return None;
        }
        Some((revision, copy.read()?))
    })
}

pub fn write(text: &str, current: &dyn Fn() -> bool) -> Option<u64> {
    with_local(|copy| {
        if !current() {
            return None;
        }
        copy.write(text)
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

    fn read(&self) -> Option<String> {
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

    fn write(&self, text: &str) -> Option<u64> {
        let text = NSString::from_str(text);
        if self.board.changeCount() != self.change {
            return None;
        }
        // Peer text belongs on this Mac. Don't advertise it back to nearby Apple devices.
        let revision = self.board.prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
        self.board.setString_forType(&text, unsafe { NSPasteboardTypeString }).then_some(revision as u64)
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

    #[test]
    fn local_text_round_trips_and_a_new_copy_wins() {
        with_board(|board| {
            let version = LocalCopy::inspect(board).unwrap().write("Mac → PC ✨").unwrap();
            assert_eq!(version, board.changeCount() as u64);
            let old = LocalCopy::inspect(board).unwrap();
            assert_eq!(old.read().as_deref(), Some("Mac → PC ✨"));
            assert!(LocalCopy::inspect(board).unwrap().write("newer").is_some());
            assert!(old.read().is_none());
            assert!(old.write("late").is_none());
            assert_eq!(LocalCopy::inspect(board).unwrap().read().as_deref(), Some("newer"));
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
            assert!(old.write("from PC").is_none());

            // The remote marker must still take priority once the text is readable.
            assert!(board.setString_forType(ns_string!("phone"), unsafe { NSPasteboardTypeString }));
            assert!(board.setString_forType(ns_string!(""), ns_string!("com.apple.is-remote-clipboard")));
            let change = board.changeCount();
            assert!(LocalCopy::inspect(board).is_none());
            assert!(old.read().is_none());
            assert!(old.write("from PC").is_none());
            assert_eq!(board.changeCount(), change);
            board.clearContents();
            assert!(LocalCopy::inspect(board).unwrap().write("fresh PC copy").is_some());
        });
    }
}
