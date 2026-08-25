//! The status item's icon, and the thumbnails drawn beside menu rows.
//!
//! Both are the same shape of problem: ask macOS for an image that may not
//! exist on this version, and fall back quietly when it doesn't.

use super::*;

use std::cell::RefCell;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{NSImage, NSStatusItem};
use objc2_foundation::{NSSize, NSString};

/// The SF Symbol drawn in the menu bar, with a fallback for older macOS.
pub(super) const ICON_SYMBOL: &str = "camera.viewfinder";

/// Shown for a moment each time a screenshot is filed.
///
/// The filled counterpart of the resting symbol, so the shape does not change —
/// only its weight. An icon that swapped to a different glyph would read as a
/// different app for a second, which is exactly the wrong signal.
pub(super) const ICON_SYMBOL_FILED: &str = "camera.metering.matrix";

/// How long the filled icon stays up.
///
/// Long enough to be seen out of the corner of an eye, short enough that a burst
/// of screenshots does not leave the menu bar flickering.
pub(super) const FLASH_SECONDS: f64 = 0.9;

pub(super) const ICON_FALLBACK: &str = "📸";

/// Thumbnails are sized to the system's menu item metrics: tall enough to make
/// out the shape of a window, short enough not to stretch the row.
pub(super) const THUMBNAIL_WIDTH: f64 = 44.0;

pub(super) const THUMBNAIL_HEIGHT: f64 = 28.0;

/// Draws the menu bar glyph, falling back to an emoji where the symbol is absent.
pub(super) fn set_icon(status_item: &NSStatusItem, mtm: MainThreadMarker) {
    draw_icon(status_item, mtm, ICON_SYMBOL);
}

/// Puts one SF Symbol on the status item's button.
pub(super) fn draw_icon(status_item: &NSStatusItem, mtm: MainThreadMarker, name: &str) {
    let Some(button) = status_item.button(mtm) else {
        return;
    };

    button.setToolTip(Some(&NSString::from_str(TOOLTIP)));

    let symbol = {
        NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(name),
            Some(&NSString::from_str(TOOLTIP)),
        )
    };

    match symbol {
        Some(image) => {
            // Template images follow the menu bar's light/dark appearance.
            image.setTemplate(true);
            button.setImage(Some(&image));
        }
        None => button.setTitle(&NSString::from_str(ICON_FALLBACK)),
    }
}

/// Swaps the status item to the filled icon and notes when to swap back.
///
/// The revert is left to the tick rather than scheduled with its own timer: the
/// tick is already running, and a timer per screenshot would mean a burst of
/// captures racing each other to restore the icon.
pub(super) fn flash_icon(app: &Rc<RefCell<App>>) {
    let app = app.borrow();
    draw_icon(&app.status_item, app.mtm, ICON_SYMBOL_FILED);
}

/// A menu-sized thumbnail of the screenshot, or `None` if it can't be read.
///
/// A missing file is ordinary — the image may have been moved or deleted since
/// it was indexed — so the row simply appears without a picture.
pub(super) fn thumbnail(path: &std::path::Path) -> Option<Retained<NSImage>> {
    let path = NSString::from_str(path.to_str()?);
    let image = NSImage::initWithContentsOfFile(NSImage::alloc(), &path)?;

    // Setting the size scales for display without touching the file.
    image.setSize(NSSize::new(THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT));
    Some(image)
}
