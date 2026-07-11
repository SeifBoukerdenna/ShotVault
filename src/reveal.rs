//! Opening a screenshot, and showing it in the Finder.
//!
//! Through `NSWorkspace` rather than by running `/usr/bin/open`, because a
//! sandboxed process cannot spawn arbitrary executables — `open` fails there
//! with nothing useful to say. `NSWorkspace` is the sanctioned route and works
//! identically in both build flavours.

use std::path::Path;

use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSArray, NSString, NSURL};

/// Opens the file with whatever app the Finder would use.
pub fn open(path: &Path) -> bool {
    let Some(url) = file_url(path) else {
        return false;
    };

    NSWorkspace::sharedWorkspace().openURL(&url)
}

/// Shows the file in the Finder, selected in the folder that holds it.
pub fn in_finder(path: &Path) -> bool {
    let Some(url) = file_url(path) else {
        return false;
    };

    let urls = NSArray::from_retained_slice(&[url]);

    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&urls);

    true
}

fn file_url(path: &Path) -> Option<objc2::rc::Retained<NSURL>> {
    let path = path.to_str()?;
    Some(NSURL::fileURLWithPath(&NSString::from_str(path)))
}
