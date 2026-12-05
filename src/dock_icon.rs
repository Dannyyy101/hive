//! The app icon in the Dock and the app switcher on macOS.
//!
//! A bundled `.app` would take it from its Info.plist, but `cargo run`
//! starts a bare executable, which macOS shows with a generic icon; so the
//! icon is set at startup instead. (On Windows, `build.rs` embeds it into
//! the executable.)

use objc2::{AllocAnyThread as _, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSImage};
use objc2_foundation::NSData;

/// Rendered from `hive.svg` by `assets/logo/generate.py`.
const ICON: &[u8] = include_bytes!("../assets/logo/hive.png");

/// Must run on the main thread once the app is running; does nothing
/// otherwise.
// TODO: once Hive ships as an `.app`, its bundle icon (an `.icns` with a
// 1024 px image) should take over and this call go, or it overrides the
// bundle's icon at every start.
pub fn set() {
    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    let data = NSData::with_bytes(ICON);
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) else {
        return;
    };
    let app = NSApplication::sharedApplication(main_thread);
    // SAFETY: objc2 marks the setter unsafe because AppKit might not
    // accept `None`; we pass an image, and no other invariant applies
    // (the main thread is already guaranteed by `MainThreadMarker`).
    unsafe { app.setApplicationIconImage(Some(&image)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appkit_reads_the_icon() {
        let data = NSData::with_bytes(ICON);
        assert!(NSImage::initWithData(NSImage::alloc(), &data).is_some());
    }
}
