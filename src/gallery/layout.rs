//! Where the cells go.
//!
//! Pure arithmetic over a viewport width and a thumbnail size — no AppKit
//! object is touched, which is what lets the grid be tested at all.

use objc2::rc::Retained;
use objc2_app_kit::{NSBox, NSScrollView, NSTextField};
use objc2_foundation::{NSPoint, NSRect, NSSize};

use crate::index::IndexEntry;

pub(super) const WINDOW_WIDTH: f64 = 1040.0;

pub(super) const WINDOW_HEIGHT: f64 = 720.0;

pub(super) const MIN_WIDTH: f64 = 620.0;

pub(super) const MIN_HEIGHT: f64 = 420.0;

/// The search bar across the top, in the space a toolbar would occupy.
pub(super) const HEADER_HEIGHT: f64 = 56.0;

/// The key hints along the bottom, the same idea as the palette's.
pub(super) const FOOTER_HEIGHT: f64 = 30.0;

/// Outer margin inside the scrolling area.
pub(super) const MARGIN: f64 = 22.0;

pub(super) const GAP: f64 = 16.0;

/// Room under each thumbnail for the app name and the detail line.
pub(super) const CAPTION_HEIGHT: f64 = 42.0;

/// The `Today` / `Yesterday` / date heading above each group.
pub(super) const HEADING_HEIGHT: f64 = 40.0;

/// How tall a thumbnail is as a fraction of the cell's width. Near enough to
/// the shape of a window that most screenshots fill the tile.
pub(super) const THUMBNAIL_RATIO: f64 = 0.62;

/// Widths the zoom slider steps through. The grid picks however many columns
/// fit the window at the chosen width, so the tiles stay square-ish at any size.
pub(super) const ZOOM_STEPS: [f64; 4] = [148.0, 196.0, 264.0, 352.0];

pub(super) const DEFAULT_ZOOM: isize = 1;

/// Puts the newest row at the top, which is where anyone opening this looks.
pub(super) fn scroll_to_top(scroll: &NSScrollView, document_height: f64) {
    let visible = scroll.contentView().bounds().size.height;
    scroll
        .contentView()
        .scrollToPoint(NSPoint::new(0.0, (document_height - visible).max(0.0)));
    scroll.reflectScrolledClipView(&scroll.contentView());
}

/// Scrolls `frame` into view with a little air around it.
pub(super) fn reveal_frame(scroll: &NSScrollView, frame: NSRect) {
    scroll.contentView().scrollRectToVisible(NSRect::new(
        NSPoint::new(frame.origin.x, frame.origin.y - GAP),
        NSSize::new(frame.size.width, frame.size.height + GAP * 2.0),
    ));
    scroll.reflectScrolledClipView(&scroll.contentView());
}

/// A cell on screen, and the screenshot behind it.
pub(super) struct Cell {
    pub(super) frame: NSRect,
    pub(super) entry: IndexEntry,
    pub(super) border: Retained<NSBox>,
    pub(super) caption: Retained<NSTextField>,
    pub(super) subtitle: Retained<NSTextField>,
}

/// How many columns fit, and how big each one is.
pub(super) struct Layout {
    pub(super) columns: usize,
    pub(super) cell_width: f64,
    pub(super) thumbnail_height: f64,
    pub(super) cell_height: f64,
    pub(super) width: f64,
}

/// Fits as many columns of about `target` width as the window has room for.
///
/// The leftover is shared out rather than left as a ragged right margin, so the
/// grid always reaches both edges — which is what makes a resize feel like the
/// window is made of the pictures rather than containing them.
pub(super) fn layout_for(viewport_width: f64, target: f64) -> Layout {
    let width = viewport_width.max(MIN_WIDTH);
    let usable = (width - MARGIN * 2.0).max(target);
    let columns = (((usable + GAP) / (target + GAP)).floor() as usize).max(1);
    let cell_width = (usable - GAP * (columns as f64 - 1.0)) / columns as f64;
    let thumbnail_height = (cell_width * THUMBNAIL_RATIO).round();

    Layout {
        columns,
        cell_width,
        thumbnail_height,
        cell_height: thumbnail_height + CAPTION_HEIGHT,
        width,
    }
}

/// Whether `frame` is at least partly inside `visible`.
pub(super) fn contains_rect(visible: NSRect, frame: NSRect) -> bool {
    let intersects = |origin: f64, size: f64, other_origin: f64, other_size: f64| {
        origin < other_origin + other_size && other_origin < origin + size
    };

    intersects(
        visible.origin.x,
        visible.size.width,
        frame.origin.x,
        frame.size.width,
    ) && intersects(
        visible.origin.y,
        visible.size.height,
        frame.origin.y,
        frame.size.height,
    )
}

pub(super) fn contains(frame: NSRect, point: NSPoint) -> bool {
    point.x >= frame.origin.x
        && point.x <= frame.origin.x + frame.size.width
        && point.y >= frame.origin.y
        && point.y <= frame.origin.y + frame.size.height
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wide window gets more columns than a narrow one, and every layout
    /// reaches both margins.
    #[test]
    fn columns_follow_the_window() {
        let narrow = layout_for(700.0, ZOOM_STEPS[1]);
        let wide = layout_for(1400.0, ZOOM_STEPS[1]);

        assert!(
            wide.columns > narrow.columns,
            "{} columns at 1400pt, {} at 700pt",
            wide.columns,
            narrow.columns
        );

        for layout in [&narrow, &wide] {
            let used =
                layout.cell_width * layout.columns as f64 + GAP * (layout.columns as f64 - 1.0);
            assert!(
                (used - (layout.width - MARGIN * 2.0)).abs() < 0.5,
                "grid does not fill the window"
            );
        }
    }

    /// Zooming in never leaves more columns than zooming out.
    #[test]
    fn bigger_thumbnails_mean_fewer_columns() {
        let mut previous = usize::MAX;
        for size in ZOOM_STEPS {
            let columns = layout_for(1200.0, size).columns;
            assert!(columns <= previous, "{columns} columns at {size}pt");
            previous = columns;
        }
    }

    /// Even a window narrower than one thumbnail has to lay out something.
    #[test]
    fn a_tiny_window_still_gets_one_column() {
        assert_eq!(layout_for(120.0, ZOOM_STEPS[3]).columns, 1);
    }
}
