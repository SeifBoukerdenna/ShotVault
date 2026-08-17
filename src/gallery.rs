//! The gallery: every screenshot in the vault, as pictures.
//!
//! The palette answers "find the one that said X". This answers "show me what I
//! have" — which is a different question, and the one you ask when you cannot
//! remember any of the words.
//!
//! Built from plain views inside an `NSScrollView` rather than an
//! `NSCollectionView`, which would need a data-source class declared in
//! Objective-C. Clicks, hovers and keys are hit-tested through one local event
//! monitor, converting window coordinates into the document view so scrolling is
//! accounted for.
//!
//! Nothing here uses a delegate or a target/action pair. Everything that would
//! normally arrive as a callback — the query changing, the zoom slider moving,
//! the window being resized — is instead read on the menu bar app's timer, in
//! [`Gallery::poll`]. One tick is short enough that it reads as immediate, and
//! it keeps the whole window free of declared Objective-C classes.

use std::cell::{Cell as StdCell, RefCell};
use std::path::Path;
use std::ptr::NonNull;
use std::rc::Rc;

use block2::StackBlock;
use chrono::Datelike;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSAutoresizingMaskOptions, NSBackingStoreType, NSBitmapImageFileType, NSBox,
    NSBoxType, NSColor, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSFont,
    NSFontWeightBold, NSFontWeightMedium, NSFontWeightSemibold, NSGraphicsContext, NSImage,
    NSImageScaling, NSImageView, NSLineBreakMode, NSRectFill, NSScrollView, NSSearchField,
    NSShadow, NSSlider, NSTextField, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView, NSWindow, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{NSDictionary, NSFileManager, NSPoint, NSRect, NSSize, NSString, NSURL};

use crate::config::Config;
use crate::index::{Index, IndexEntry};
use crate::{display, menubar, native, paths, query, reveal};

const WINDOW_WIDTH: f64 = 1040.0;
const WINDOW_HEIGHT: f64 = 720.0;
const MIN_WIDTH: f64 = 620.0;
const MIN_HEIGHT: f64 = 420.0;

/// The search bar across the top, in the space a toolbar would occupy.
const HEADER_HEIGHT: f64 = 56.0;
/// The key hints along the bottom, the same idea as the palette's.
const FOOTER_HEIGHT: f64 = 30.0;
/// Outer margin inside the scrolling area.
const MARGIN: f64 = 22.0;
const GAP: f64 = 16.0;
/// Room under each thumbnail for the app name and the detail line.
const CAPTION_HEIGHT: f64 = 42.0;
/// The `Today` / `Yesterday` / date heading above each group.
const HEADING_HEIGHT: f64 = 40.0;
/// How tall a thumbnail is as a fraction of the cell's width. Near enough to
/// the shape of a window that most screenshots fill the tile.
const THUMBNAIL_RATIO: f64 = 0.62;

/// The SF Symbol marking a pinned screenshot, and how big it is drawn.
const PIN_SYMBOL: &str = "pin.fill";
const PIN_BADGE: f64 = 15.0;

/// Widths the zoom slider steps through. The grid picks however many columns
/// fit the window at the chosen width, so the tiles stay square-ish at any size.
const ZOOM_STEPS: [f64; 4] = [148.0, 196.0, 264.0, 352.0];
const DEFAULT_ZOOM: isize = 1;

/// Key codes, as AppKit reports them.
const KEY_RETURN: u16 = 36;
const KEY_ENTER: u16 = 76;
const KEY_ESCAPE: u16 = 53;
const KEY_SPACE: u16 = 49;
const KEY_DELETE: u16 = 51;
const KEY_A: u16 = 0;
const KEY_S: u16 = 1;
const KEY_C: u16 = 8;
const KEY_R: u16 = 15;
const KEY_P: u16 = 35;
const KEY_LEFT: u16 = 123;
const KEY_RIGHT: u16 = 124;
const KEY_UP: u16 = 126;
const KEY_DOWN: u16 = 125;

const HINTS: &str = "↑↓←→ select   ⇧ extend   ⌘A all   ⏎ open   ␣ preview   ⌘C copy   ⌘⇧S share   ⌘R reveal   ⌘P pin   ⌘⌫ trash";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// An open gallery window, and everything that has to stay alive with it.
///
/// Deliberately **not** modal. A modal gallery blocks the status item that
/// opened it, cannot be left open while you work, and — the way this was first
/// written — wedged the whole app if you closed it with the red button instead
/// of pressing escape. A plain window behaves the way Photos does: leave it
/// open, switch away, come back.
///
/// The event monitor is owned here so it dies with the window rather than
/// hit-testing stale cells for the rest of the session.
pub struct Gallery {
    window: Retained<NSWindow>,
    search: Retained<NSSearchField>,
    zoom: Retained<NSSlider>,
    count: Retained<NSTextField>,
    empty: Retained<NSTextField>,
    scroll: Retained<NSScrollView>,
    overlay: Rc<Overlay>,
    /// Everything in the index, as of the last read.
    entries: RefCell<Vec<IndexEntry>>,
    /// What the current query matched, in the order it is laid out.
    showing: RefCell<Vec<IndexEntry>>,
    state: Rc<RefCell<State>>,
    /// Set by anything that changed the index behind the grid's back — a pin, a
    /// trashing — so the next tick re-reads and redraws.
    reload: Rc<StdCell<bool>>,
    /// What the search field said last time it was looked at.
    last_query: RefCell<String>,
    last_width: StdCell<f64>,
    last_zoom: StdCell<isize>,
    _monitor: Option<Retained<AnyObject>>,
    mtm: MainThreadMarker,
}

/// What the grid is showing, shared with the event monitor.
struct State {
    cells: Vec<Cell>,
    selection: Selection,
    /// The cell under the pointer, which is painted a shade lighter. Tracking
    /// this is most of what separates a grid you can play with from a wall of
    /// pictures.
    hovered: Option<usize>,
    columns: usize,
}

/// Which cells are picked, and where the keyboard moves from.
///
/// A set rather than one index, because every Mac grid — Finder, Photos, Mail —
/// lets you pick several and act on them at once, and an app where you can only
/// ever trash one screenshot at a time feels like a prototype.
///
/// The anchor is kept apart from the set because the two answer different
/// questions. The set is what an action applies to; the anchor is where an arrow
/// steps from and what a shift-click measures back to. Collapsing them would
/// make ⇧-click extend from whichever cell happened to sort lowest.
#[derive(Debug, Default)]
struct Selection {
    indices: std::collections::BTreeSet<usize>,
    anchor: Option<usize>,
}

impl Selection {
    fn contains(&self, index: usize) -> bool {
        self.indices.contains(&index)
    }

    fn len(&self) -> usize {
        self.indices.len()
    }

    /// The cell single-item actions act on, and the one the preview shows.
    ///
    /// The anchor when there is one, so previewing after a ⇧-click shows the cell
    /// you just reached rather than the far end of the range.
    fn primary(&self) -> Option<usize> {
        self.anchor.or_else(|| self.indices.first().copied())
    }

    /// Every picked cell, ascending — the order the grid lays them out in, so a
    /// bulk action processes them the way they are read.
    fn all(&self) -> impl Iterator<Item = usize> + '_ {
        self.indices.iter().copied()
    }

    /// Picks exactly `index`, dropping everything else. A plain click or arrow.
    fn replace(&mut self, index: usize) {
        self.indices.clear();
        self.indices.insert(index);
        self.anchor = Some(index);
    }

    /// Adds or removes `index`, leaving the rest alone. ⌘-click.
    fn toggle(&mut self, index: usize) {
        if !self.indices.remove(&index) {
            self.indices.insert(index);
        }

        // The anchor follows the last cell touched, so a ⇧-click after a ⌘-click
        // extends from where the pointer just was.
        self.anchor = Some(index);
    }

    /// Picks everything between the anchor and `index`. ⇧-click, and ⇧-arrow.
    ///
    /// Extends rather than replaces, so ⇧-clicking twice from one anchor grows
    /// and shrinks the same range instead of leaving the first one behind.
    fn extend_to(&mut self, index: usize) {
        let Some(anchor) = self.anchor else {
            self.replace(index);
            return;
        };

        let (low, high) = if anchor <= index {
            (anchor, index)
        } else {
            (index, anchor)
        };

        self.indices.clear();
        self.indices.extend(low..=high);
    }

    /// Picks every cell. ⌘A.
    fn select_all(&mut self, count: usize) {
        self.indices = (0..count).collect();

        // Falling back to cell 0 only when there is one. An empty grid must not
        // come out of this anchored on a cell that does not exist — the callers
        // happen to check first, but a type that is only correct because of what
        // its callers remember to do is a bug waiting for the next caller.
        self.anchor = self
            .anchor
            .filter(|index| *index < count)
            .or_else(|| (count > 0).then_some(0));
    }

    fn clear(&mut self) {
        self.indices.clear();
        self.anchor = None;
    }

    /// Drops anything past `count`, for when the grid has been rebuilt smaller.
    fn retain_below(&mut self, count: usize) {
        self.indices.retain(|index| *index < count);
        self.anchor = self.anchor.filter(|index| *index < count);
    }
}

impl Drop for Gallery {
    fn drop(&mut self) {
        if let Some(monitor) = self._monitor.take() {
            // SAFETY: the token the matching add call returned.
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
    }
}

impl Gallery {
    /// Brings an already-built gallery back to the front, focused and ready to
    /// type into.
    pub fn present(&self) {
        focus(self.mtm, &self.window, &self.search);
    }

    /// Whether the window is still on screen.
    ///
    /// The app drops the gallery once this goes false, which is what releases the
    /// window and unhooks the event monitor.
    pub fn is_open(&self) -> bool {
        self.window.isVisible()
    }

    /// Re-filters, re-zooms or re-flows if anything has changed since the last look.
    ///
    /// Polled from the menu bar app's timer rather than driven by delegates,
    /// which would mean declaring Objective-C classes for a handful of
    /// callbacks. At the tick rate the app already runs, all of it feels
    /// immediate.
    pub fn poll(&self) {
        // An edit to the index wins over everything else: the rows themselves
        // changed, so a re-flow of the old ones would only redraw stale text.
        if self.reload.replace(false) {
            if let Ok(entries) =
                Index::open(paths::shotvault_directory()).and_then(|index| index.entries())
            {
                *self.entries.borrow_mut() = entries;
            }
            let query = self.last_query.borrow().clone();
            self.apply(&query);
            return;
        }

        let query = self.search.stringValue().to_string();
        if query != *self.last_query.borrow() {
            *self.last_query.borrow_mut() = query.clone();
            self.apply(&query);
            return;
        }

        // Zoom and width both change the shape of the grid but not its contents,
        // so the selection survives them.
        let zoom = self.zoom.integerValue();
        let width = self.viewport_width();

        if zoom != self.last_zoom.get() || (width - self.last_width.get()).abs() >= 1.0 {
            self.last_zoom.set(zoom);
            self.last_width.set(width);
            self.relayout();
            return;
        }

        self.refresh_count();
    }

    /// Keeps the header's tally in step with what is picked.
    ///
    /// Read on the tick like everything else in this window, rather than pushed
    /// from each place the selection changes — there are six of those and they
    /// would each have to remember.
    fn refresh_count(&self) {
        let selected = self.state.borrow().selection.len();
        let total = self.showing.borrow().len();

        let text = selection_text(selected, total).unwrap_or_else(|| count_text(total));

        // Only when it actually differs: setting a text field's value re-lays it
        // out, and this runs on every tick.
        if self.count.stringValue().to_string() != text {
            self.count.setStringValue(&NSString::from_str(&text));
        }
    }

    /// Draws the window into a PNG, for looking at a layout without a screen
    /// recording permission.
    ///
    /// This asks the views to draw into a bitmap rather than reading the screen,
    /// so what comes out is the window's own content and nothing behind or in
    /// front of it. The blurred header and footer render as their fallback fill:
    /// a live blur belongs to the compositor, not to a view's `drawRect`.
    pub fn write_png(&self, destination: &str) {
        let Some(content) = self.window.contentView() else {
            return;
        };

        let bounds = content.bounds();
        let Some(bitmap) = content.bitmapImageRepForCachingDisplayInRect(bounds) else {
            return;
        };

        // The window's own background first. The scroll view deliberately draws
        // none — it lets the window's material show through, which is what makes
        // the grid sit on one continuous surface — but a window background is
        // drawn by the *window*, and this only asks the content view. Without
        // this the space behind the grid captures as bare white, which in dark
        // mode looks like a rendering fault and would ship as one in a store
        // screenshot.
        if let Some(context) = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap) {
            NSGraphicsContext::saveGraphicsState_class();
            NSGraphicsContext::setCurrentContext(Some(&context));

            self.window.backgroundColor().setFill();
            NSRectFill(bounds);

            NSGraphicsContext::restoreGraphicsState_class();
        }

        content.cacheDisplayInRect_toBitmapImageRep(bounds, &bitmap);

        let Some(data) = (unsafe {
            bitmap.representationUsingType_properties(
                NSBitmapImageFileType::PNG,
                &NSDictionary::new(),
            )
        }) else {
            return;
        };

        if !data.writeToFile_atomically(&NSString::from_str(destination), true) {
            eprintln!("shotvault: could not write {destination}");
        }
    }

    fn viewport_width(&self) -> f64 {
        self.scroll.contentView().bounds().size.width
    }

    fn zoom_width(&self) -> f64 {
        let step = self
            .zoom
            .integerValue()
            .clamp(0, ZOOM_STEPS.len() as isize - 1);
        ZOOM_STEPS[step as usize]
    }

    /// Re-filters for `query` and lays the results out from the top.
    fn apply(&self, query: &str) {
        let matching: Vec<IndexEntry> = if query.trim().is_empty() {
            self.entries.borrow().clone()
        } else {
            query::rank(&self.entries.borrow(), query)
        };

        self.count
            .setStringValue(&NSString::from_str(&count_text(matching.len())));

        self.empty.setHidden(!matching.is_empty());
        if matching.is_empty() {
            let message = if query.trim().is_empty() {
                String::from("No screenshots indexed yet")
            } else {
                format!("No screenshots match “{query}”")
            };
            self.empty.setStringValue(&NSString::from_str(&message));
        }

        // A preview left open across a new search would be showing a picture
        // that is no longer in the grid behind it.
        self.overlay.hide();

        *self.showing.borrow_mut() = matching;
        self.draw(Selection::default());

        // The newest is picked the moment the window opens, the way the palette
        // picks its first row: return does something immediately, and the window
        // shows what "selected" looks like without being poked first.
        if !self.state.borrow().cells.is_empty() {
            select(&self.state, &self.overlay, 0, Pick::Only);
        }

        let height = self
            .scroll
            .documentView()
            .map(|document| document.frame().size.height)
            .unwrap_or_default();
        scroll_to_top(&self.scroll, height);
    }

    /// Rebuilds the grid at the current width and zoom, keeping the selection.
    fn relayout(&self) {
        let keep = std::mem::take(&mut self.state.borrow_mut().selection);
        let anchor = keep.primary();

        self.draw(keep);

        // Scroll back to whatever the selection was anchored on: a zoom or a
        // resize changes every frame, so the cell the user was looking at would
        // otherwise end up somewhere off screen.
        if let Some(index) = anchor
            && let Some(cell) = self.state.borrow().cells.get(index)
        {
            let frame = cell.frame;
            reveal_frame(&self.scroll, frame);
        }
    }

    /// The one place a grid of cells is built, so a search, a resize and a zoom
    /// all produce the same thing.
    fn draw(&self, keep: Selection) {
        let layout = layout_for(self.viewport_width(), self.zoom_width());
        let showing = self.showing.borrow();
        let (document, cells) = build_document(self.mtm, &showing, &layout);

        self.scroll.setDocumentView(Some(&document));

        let mut keep = keep;
        keep.retain_below(cells.len());

        let mut state = self.state.borrow_mut();
        state.cells = cells;
        state.selection = keep;
        state.hovered = None;
        state.columns = layout.columns;

        repaint(&mut state);
    }
}

/// The full-window preview that space opens over the grid.
///
/// A real Quick Look panel wants an `NSObject` conforming to
/// `QLPreviewPanelDataSource`, which means declaring a class. This shows the
/// same thing — the picture, big, over a blur — for none of that, and it can be
/// arrowed through while it is up, the way Quick Look can.
struct Overlay {
    view: Retained<NSVisualEffectView>,
    image: Retained<NSImageView>,
    title: Retained<NSTextField>,
    subtitle: Retained<NSTextField>,
}

impl Overlay {
    fn is_visible(&self) -> bool {
        !self.view.isHidden()
    }

    fn show(&self, entry: &IndexEntry) {
        let image = entry.current_path.to_str().and_then(|path| {
            NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(path))
        });
        self.image.setImage(image.as_deref());

        self.title
            .setStringValue(&NSString::from_str(&overlay_title(entry)));
        self.subtitle
            .setStringValue(&NSString::from_str(&overlay_subtitle(entry)));

        self.view.setHidden(false);
    }

    fn hide(&self) {
        self.view.setHidden(true);
        // The picture is the largest thing this window holds. Letting it go on
        // the way out keeps a session of previewing from growing without bound.
        self.image.setImage(None);
    }
}

fn overlay_title(entry: &IndexEntry) -> String {
    let app = entry.app_name.as_deref().unwrap_or("Unknown");
    if entry.pinned {
        // The preview has no picture corner to badge, so the pin is spelled out.
        // A word rather than an emoji, for the same reason the cell uses a
        // symbol: it takes the label colour and the panel's font.
        format!("{app} — Pinned")
    } else {
        app.to_string()
    }
}

fn overlay_subtitle(entry: &IndexEntry) -> String {
    let when = entry
        .timestamp
        .with_timezone(&chrono::Local)
        .format("%A %-d %B %Y at %H:%M")
        .to_string();

    let text = display::preview(&display::joined_text(entry), 90);
    if text.is_empty() {
        when
    } else {
        format!("{when}   ·   {text}")
    }
}

/// `12 screenshots`, or the singular where it matters.
fn count_text(count: usize) -> String {
    match count {
        0 => String::from("No screenshots"),
        1 => String::from("1 screenshot"),
        many => format!("{many} screenshots"),
    }
}

/// The count label while several cells are picked.
///
/// Reads as "3 of 214 selected", the way the Finder's status bar does. Shown
/// only past one, because "1 of 214 selected" is noise — a single selection is
/// already obvious from the highlight.
fn selection_text(selected: usize, total: usize) -> Option<String> {
    (selected > 1).then(|| format!("{selected} of {total} selected"))
}

/// Puts the newest row at the top, which is where anyone opening this looks.
fn scroll_to_top(scroll: &NSScrollView, document_height: f64) {
    let visible = scroll.contentView().bounds().size.height;
    scroll
        .contentView()
        .scrollToPoint(NSPoint::new(0.0, (document_height - visible).max(0.0)));
    scroll.reflectScrolledClipView(&scroll.contentView());
}

/// Scrolls `frame` into view with a little air around it.
fn reveal_frame(scroll: &NSScrollView, frame: NSRect) {
    scroll.contentView().scrollRectToVisible(NSRect::new(
        NSPoint::new(frame.origin.x, frame.origin.y - GAP),
        NSSize::new(frame.size.width, frame.size.height + GAP * 2.0),
    ));
    scroll.reflectScrolledClipView(&scroll.contentView());
}

/// A cell on screen, and the screenshot behind it.
struct Cell {
    frame: NSRect,
    entry: IndexEntry,
    border: Retained<NSBox>,
    caption: Retained<NSTextField>,
    subtitle: Retained<NSTextField>,
}

/// How many columns fit, and how big each one is.
struct Layout {
    columns: usize,
    cell_width: f64,
    thumbnail_height: f64,
    cell_height: f64,
    width: f64,
}

/// Fits as many columns of about `target` width as the window has room for.
///
/// The leftover is shared out rather than left as a ragged right margin, so the
/// grid always reaches both edges — which is what makes a resize feel like the
/// window is made of the pictures rather than containing them.
fn layout_for(viewport_width: f64, target: f64) -> Layout {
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

/// Builds the gallery window and shows it, without blocking.
///
/// The caller keeps the returned value for as long as the window should live —
/// dropping it removes the event monitor and releases the window.
pub fn open(mtm: MainThreadMarker, _settings: &Config) -> Result<Gallery> {
    let index = Index::open(paths::shotvault_directory())?;
    let entries = index.entries()?;

    let window = build_window(mtm);
    let content = window.contentView().ok_or("window has no content view")?;

    // A search bar where a toolbar would sit. `FullSizeContentView` with a
    // transparent titlebar lets it run right up under the window buttons, which
    // is how Finder, Mail and Notes lay out a window with no toolbar items.
    let header = NSVisualEffectView::initWithFrame(
        NSVisualEffectView::alloc(mtm),
        NSRect::new(
            NSPoint::new(0.0, WINDOW_HEIGHT - HEADER_HEIGHT),
            NSSize::new(WINDOW_WIDTH, HEADER_HEIGHT),
        ),
    );
    header.setMaterial(NSVisualEffectMaterial::HeaderView);
    header.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
    header.setState(NSVisualEffectState::FollowsWindowActiveState);
    header.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin,
    );
    content.addSubview(&header);

    let search = NSSearchField::initWithFrame(
        NSSearchField::alloc(mtm),
        NSRect::new(
            NSPoint::new(MARGIN + 62.0, (HEADER_HEIGHT - 26.0) / 2.0),
            NSSize::new(300.0, 26.0),
        ),
    );
    search.setPlaceholderString(Some(&NSString::from_str("Search your screenshots")));
    // Built in code, so nothing supplies a label the way a nib would. Without
    // these VoiceOver reads the window as a stack of unnamed groups.
    native::describe(&search, "Search screenshots by the text inside them");
    search.setFont(Some(&NSFont::systemFontOfSize(13.0)));
    header.addSubview(&search);

    // Photos puts its zoom at the trailing edge of the toolbar and so does this.
    // Stepped rather than continuous, so every window is one of four layouts
    // instead of an infinity of nearly-identical ones.
    let zoom = NSSlider::initWithFrame(
        NSSlider::alloc(mtm),
        NSRect::new(
            NSPoint::new(WINDOW_WIDTH - MARGIN - 108.0, (HEADER_HEIGHT - 20.0) / 2.0),
            NSSize::new(108.0, 20.0),
        ),
    );
    zoom.setMinValue(0.0);
    zoom.setMaxValue(ZOOM_STEPS.len() as f64 - 1.0);
    zoom.setNumberOfTickMarks(ZOOM_STEPS.len() as isize);
    zoom.setAllowsTickMarkValuesOnly(true);
    zoom.setDoubleValue(DEFAULT_ZOOM as f64);
    zoom.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
    native::describe(&zoom, "Thumbnail size");
    header.addSubview(&zoom);

    header.addSubview(&rule(mtm, WINDOW_WIDTH, 0.0));

    // The key hints, the same set the palette shows, for the same reason: a
    // surface that hides its own keys teaches nobody.
    let footer = NSVisualEffectView::initWithFrame(
        NSVisualEffectView::alloc(mtm),
        NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(WINDOW_WIDTH, FOOTER_HEIGHT),
        ),
    );
    footer.setMaterial(NSVisualEffectMaterial::HeaderView);
    footer.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
    footer.setState(NSVisualEffectState::FollowsWindowActiveState);
    footer.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    content.addSubview(&footer);

    footer.addSubview(&rule(mtm, WINDOW_WIDTH, FOOTER_HEIGHT - 1.0));

    let hints = NSTextField::labelWithString(&NSString::from_str(HINTS), mtm);
    hints.setFrame(NSRect::new(
        NSPoint::new(MARGIN, 7.0),
        NSSize::new(WINDOW_WIDTH * 0.72, 16.0),
    ));
    hints.setFont(Some(&NSFont::systemFontOfSize(11.0)));
    hints.setTextColor(Some(&NSColor::tertiaryLabelColor()));
    hints.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    footer.addSubview(&hints);

    let count = NSTextField::labelWithString(&NSString::from_str(""), mtm);
    count.setFrame(NSRect::new(
        NSPoint::new(WINDOW_WIDTH - MARGIN - 200.0, 7.0),
        NSSize::new(200.0, 16.0),
    ));
    count.setAlignment(objc2_app_kit::NSTextAlignment::Right);
    count.setFont(Some(&NSFont::systemFontOfSize(11.0)));
    count.setTextColor(Some(&NSColor::secondaryLabelColor()));
    count.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
    footer.addSubview(&count);

    let scroll = NSScrollView::initWithFrame(
        NSScrollView::alloc(mtm),
        NSRect::new(
            NSPoint::new(0.0, FOOTER_HEIGHT),
            NSSize::new(WINDOW_WIDTH, WINDOW_HEIGHT - HEADER_HEIGHT - FOOTER_HEIGHT),
        ),
    );
    scroll.setHasVerticalScroller(true);
    scroll.setDrawsBackground(false);
    scroll.setAutohidesScrollers(true);
    scroll.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    content.addSubview(&scroll);

    // Sits over the grid, shown only when a search matches nothing — a blank
    // window reads as a failure rather than as an answer.
    let empty = NSTextField::labelWithString(&NSString::from_str(""), mtm);
    empty.setFrame(NSRect::new(
        NSPoint::new(0.0, WINDOW_HEIGHT / 2.0 - 40.0),
        NSSize::new(WINDOW_WIDTH, 22.0),
    ));
    empty.setAlignment(objc2_app_kit::NSTextAlignment::Center);
    empty.setFont(Some(&NSFont::systemFontOfSize(15.0)));
    empty.setTextColor(Some(&NSColor::secondaryLabelColor()));
    empty.setHidden(true);
    empty.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    content.addSubview(&empty);

    let overlay = Rc::new(build_overlay(mtm, &content));

    let state = Rc::new(RefCell::new(State {
        cells: Vec::new(),
        selection: Selection::default(),
        hovered: None,
        columns: 1,
    }));
    let reload = Rc::new(StdCell::new(false));

    let monitor = install_monitor(
        window.clone(),
        scroll.clone(),
        Rc::clone(&state),
        Rc::clone(&overlay),
        Rc::clone(&reload),
    );

    let gallery = Gallery {
        window: window.clone(),
        search: search.clone(),
        zoom,
        count,
        empty,
        scroll,
        overlay,
        entries: RefCell::new(entries),
        showing: RefCell::new(Vec::new()),
        state,
        reload,
        last_query: RefCell::new(String::new()),
        last_width: StdCell::new(0.0),
        last_zoom: StdCell::new(DEFAULT_ZOOM),
        _monitor: monitor,
        mtm,
    };

    // Shown before the first layout: the scroll view has to be on screen for its
    // clip view to report the width the grid is fitted to.
    focus(mtm, &window, &search);

    gallery.last_width.set(gallery.viewport_width());

    // Lay the grid out through the same path a search takes, so there is one
    // description of what a screen of results looks like.
    gallery.apply("");

    Ok(gallery)
}

/// Brings the window forward and puts the caret in the search field.
///
/// An accessory app is not active, and an inactive app's windows cannot take the
/// keyboard — so without the activation this opens a window you have to click
/// before it will listen. `activate` alone is not enough either: it is
/// cooperative and can be deferred a pass, which is exactly long enough for the
/// `makeFirstResponder` below to land on a window that is not key yet.
fn focus(mtm: MainThreadMarker, window: &NSWindow, search: &NSSearchField) {
    let application = NSApplication::sharedApplication(mtm);

    // Deprecated in favour of the cooperative `activate`, which is not reliable
    // for an accessory app raising its own window. Still the supported way to
    // insist, and the reason this window arrives ready to type into.
    #[allow(deprecated)]
    application.activateIgnoringOtherApps(true);

    window.makeKeyAndOrderFront(None);
    window.orderFrontRegardless();
    window.makeFirstResponder(Some(search));
}

/// A hairline, the width of the window, at `y`.
fn rule(mtm: MainThreadMarker, width: f64, y: f64) -> Retained<NSBox> {
    let rule = NSBox::initWithFrame(
        mtm.alloc::<NSBox>(),
        NSRect::new(NSPoint::new(0.0, y), NSSize::new(width, 1.0)),
    );
    rule.setBoxType(NSBoxType::Custom);
    rule.setBorderWidth(0.0);
    rule.setFillColor(&NSColor::separatorColor());
    rule.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    rule
}

fn build_overlay(mtm: MainThreadMarker, content: &NSView) -> Overlay {
    let bounds = content.bounds();

    let view = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), bounds);
    view.setMaterial(NSVisualEffectMaterial::HUDWindow);
    view.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
    view.setState(NSVisualEffectState::Active);
    view.setHidden(true);
    view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );

    let image = NSImageView::initWithFrame(
        NSImageView::alloc(mtm),
        NSRect::new(
            NSPoint::new(MARGIN * 2.0, MARGIN * 2.0 + 52.0),
            NSSize::new(
                bounds.size.width - MARGIN * 4.0,
                bounds.size.height - MARGIN * 4.0 - 52.0,
            ),
        ),
    );
    image.setImageScaling(NSImageScaling::ScaleProportionallyDown);
    image.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    view.addSubview(&image);

    let title = NSTextField::labelWithString(&NSString::from_str(""), mtm);
    title.setFrame(NSRect::new(
        NSPoint::new(MARGIN * 2.0, MARGIN * 2.0 + 24.0),
        NSSize::new(bounds.size.width - MARGIN * 4.0, 22.0),
    ));
    title.setFont(Some(&NSFont::systemFontOfSize_weight(16.0, unsafe {
        NSFontWeightSemibold
    })));
    title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    title.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    view.addSubview(&title);

    let subtitle = NSTextField::labelWithString(&NSString::from_str(""), mtm);
    subtitle.setFrame(NSRect::new(
        NSPoint::new(MARGIN * 2.0, MARGIN * 2.0 + 4.0),
        NSSize::new(bounds.size.width - MARGIN * 4.0, 18.0),
    ));
    subtitle.setFont(Some(&NSFont::systemFontOfSize(12.0)));
    subtitle.setTextColor(Some(&NSColor::secondaryLabelColor()));
    subtitle.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    subtitle.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    view.addSubview(&subtitle);

    content.addSubview(&view);

    Overlay {
        view,
        image,
        title,
        subtitle,
    }
}

/// Clicks select, double-clicks open, hovering lights a cell, keys do the rest.
fn install_monitor(
    window: Retained<NSWindow>,
    scroll: Retained<NSScrollView>,
    state: Rc<RefCell<State>>,
    overlay: Rc<Overlay>,
    reload: Rc<StdCell<bool>>,
) -> Option<Retained<AnyObject>> {
    let block = StackBlock::new(move |event: NonNull<NSEvent>| {
        // SAFETY: AppKit hands us a live event for the handler's duration.
        let event = unsafe { event.as_ref() };
        let passthrough = event as *const NSEvent as *mut NSEvent;
        let swallow = std::ptr::null_mut();

        // The monitor is app-wide, so events aimed at the palette or the
        // preferences panel must pass straight through untouched.
        if !window.isKeyWindow() {
            return passthrough;
        }

        match event.r#type() {
            NSEventType::KeyDown => {
                let command = event
                    .modifierFlags()
                    .contains(NSEventModifierFlags::Command);

                let extending = event.modifierFlags().contains(NSEventModifierFlags::Shift);

                // The one an item action applies to.
                let selected = || {
                    let state = state.borrow();
                    state
                        .selection
                        .primary()
                        .and_then(|index| state.cells.get(index))
                        .map(|cell| cell.entry.clone())
                };

                // Everything a bulk action applies to, in layout order.
                let picked = || {
                    let state = state.borrow();
                    state
                        .selection
                        .all()
                        .filter_map(|index| state.cells.get(index))
                        .map(|cell| cell.entry.clone())
                        .collect::<Vec<_>>()
                };

                match event.keyCode() {
                    // Escape backs out one level: the preview first, then the
                    // window — the way every stacked macOS surface does it.
                    // Escape backs out one level at a time: the preview, then a
                    // selection of several, then the window. Closing the window
                    // out from under someone who meant to drop a selection is
                    // the kind of thing that loses work.
                    KEY_ESCAPE => {
                        if overlay.is_visible() {
                            overlay.hide();
                        } else if state.borrow().selection.len() > 1 {
                            let mut borrowed = state.borrow_mut();
                            borrowed.selection.clear();
                            repaint(&mut borrowed);
                        } else {
                            window.performClose(None);
                        }
                        swallow
                    }

                    // Space is Quick Look's key, and this is Quick Look's job.
                    KEY_SPACE => {
                        if overlay.is_visible() {
                            overlay.hide();
                            return swallow;
                        }
                        match selected() {
                            Some(entry) => {
                                overlay.show(&entry);
                                swallow
                            }
                            // Nothing picked yet, so let the space reach the
                            // search field and be typed.
                            None => passthrough,
                        }
                    }

                    KEY_RETURN | KEY_ENTER => match selected() {
                        Some(entry) => {
                            menubar::open_path(&entry.current_path, command);
                            swallow
                        }
                        None => passthrough,
                    },

                    // ⌘A picks everything, the way it does in every list and
                    // grid on the system.
                    KEY_A if command => {
                        let mut borrowed = state.borrow_mut();
                        let count = borrowed.cells.len();

                        if count == 0 {
                            return passthrough;
                        }

                        borrowed.selection.select_all(count);
                        repaint(&mut borrowed);
                        drop(borrowed);

                        native::align();
                        swallow
                    }

                    // ⌘C copies the picked image. With several picked it copies
                    // them all, which is what the Finder puts on the pasteboard.
                    KEY_C if command => {
                        let entries = picked();
                        if entries.is_empty() {
                            return passthrough;
                        }

                        let paths: Vec<&Path> = entries
                            .iter()
                            .map(|entry| entry.current_path.as_path())
                            .collect();

                        menubar::copy_images(&paths);
                        native::tap();
                        swallow
                    }

                    // ⌘⇧S is the share sheet, anchored under the first picked
                    // cell so the popover points at what it is about to send.
                    KEY_S if command && extending => {
                        let entries = picked();
                        if entries.is_empty() {
                            return passthrough;
                        }

                        let paths: Vec<&Path> = entries
                            .iter()
                            .map(|entry| entry.current_path.as_path())
                            .collect();

                        share_from(&window, &scroll, &state, &paths);
                        swallow
                    }

                    KEY_R if command => match selected() {
                        Some(entry) => {
                            reveal::in_finder(&entry.current_path);
                            swallow
                        }
                        None => passthrough,
                    },

                    // ⌘P pins everything picked. The whole selection is driven
                    // to one state rather than each entry flipped individually:
                    // flipping a mixed selection leaves it just as mixed, which
                    // is not what anyone means by "pin these".
                    KEY_P if command => {
                        let entries = picked();
                        if entries.is_empty() {
                            return passthrough;
                        }

                        let pinning = entries.iter().any(|entry| !entry.pinned);
                        set_pinned(&entries, pinning, &reload);
                        native::tap();
                        swallow
                    }

                    // ⌘⌫ rather than plain delete, both because that is the
                    // Finder's key for it and because a bare backspace has to
                    // stay available for editing the query.
                    KEY_DELETE if command => {
                        let entries = picked();
                        if entries.is_empty() {
                            return passthrough;
                        }

                        discard_all(&entries, &reload);
                        overlay.hide();
                        swallow
                    }

                    // Arrows move by one cell, or by a row for up and down. They
                    // are swallowed so the search field's editor does not eat
                    // them as cursor movement while it holds focus.
                    KEY_LEFT => step(&state, &scroll, &overlay, -1, extending),
                    KEY_RIGHT => step(&state, &scroll, &overlay, 1, extending),
                    KEY_UP => {
                        let columns = state.borrow().columns as isize;
                        step(&state, &scroll, &overlay, -columns, extending)
                    }
                    KEY_DOWN => {
                        let columns = state.borrow().columns as isize;
                        step(&state, &scroll, &overlay, columns, extending)
                    }

                    _ => passthrough,
                }
            }

            // While the preview is up it owns the window; a stray click behind it
            // must not reach the grid.
            NSEventType::LeftMouseDown if overlay.is_visible() => {
                overlay.hide();
                swallow
            }

            NSEventType::LeftMouseDown => match hit_test(&scroll, &state, event) {
                Some(hit) => {
                    // A double-click opens; its first click has already selected.
                    if event.clickCount() >= 2 {
                        let path = state.borrow().cells[hit].entry.current_path.clone();
                        menubar::open_path(&path, false);
                        return swallow;
                    }
                    select(&state, &overlay, hit, Pick::from(event));
                    swallow
                }
                None => passthrough,
            },

            NSEventType::MouseMoved => {
                if !overlay.is_visible() {
                    let hit = hit_test(&scroll, &state, event);
                    hover(&state, hit);
                }
                // Never swallowed: cursor tracking, scroller fading and the
                // window's own hit testing all still want this event.
                passthrough
            }

            _ => passthrough,
        }
    })
    .copy();

    // SAFETY: removed when the owning `Gallery` is dropped.
    unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(
            NSEventMask::LeftMouseDown | NSEventMask::KeyDown | NSEventMask::MouseMoved,
            &block,
        )
    }
}

/// Which cell, if any, is under the pointer.
///
/// Window coordinates into the document view's own space, which is what makes
/// the hit test correct at any scroll position.
fn hit_test(scroll: &NSScrollView, state: &Rc<RefCell<State>>, event: &NSEvent) -> Option<usize> {
    let document = scroll.documentView()?;
    let point = document.convertPoint_fromView(event.locationInWindow(), None);

    // A pointer over the header or the footer is outside the grid even when the
    // arithmetic puts it inside a cell, because the clip view does not extend
    // there.
    let visible = scroll
        .contentView()
        .convertPoint_fromView(event.locationInWindow(), None);
    if !contains(scroll.contentView().bounds(), visible) {
        return None;
    }

    state
        .borrow()
        .cells
        .iter()
        .position(|cell| contains(cell.frame, point))
}

/// Colours one cell for whichever of the three states it is in.
///
/// Every cell is a card, not a bare picture on the window — which is what stops
/// a grid of screenshots of dark windows reading as one dark rectangle. The
/// three states then differ only in how lit the card is: resting, under the
/// pointer, picked.
fn paint(cell: &Cell, selected: bool, hovered: bool) {
    // Opaque fills throughout. A translucent state colour would composite
    // against the window rather than against the card underneath it, so a
    // hovered card came out darker than a resting one.
    if selected {
        cell.border
            .setFillColor(&NSColor::selectedContentBackgroundColor());
        cell.caption
            .setTextColor(Some(&NSColor::alternateSelectedControlTextColor()));
        cell.subtitle
            .setTextColor(Some(&NSColor::alternateSelectedControlTextColor()));
        return;
    }

    cell.caption.setTextColor(Some(&NSColor::labelColor()));
    cell.subtitle
        .setTextColor(Some(&NSColor::tertiaryLabelColor()));

    if hovered {
        cell.border
            .setFillColor(&NSColor::unemphasizedSelectedContentBackgroundColor());
    } else {
        cell.border.setFillColor(&NSColor::controlBackgroundColor());
    }
}

/// Lights the cell under the pointer and puts the last one back.
fn hover(state: &Rc<RefCell<State>>, index: Option<usize>) {
    let mut state = state.borrow_mut();

    if state.hovered == index {
        return;
    }

    if let Some(previous) = state.hovered.filter(|i| *i < state.cells.len()) {
        let selected = state.selection.contains(previous);
        paint(&state.cells[previous], selected, false);
    }

    if let Some(index) = index.filter(|i| *i < state.cells.len()) {
        let selected = state.selection.contains(index);
        paint(&state.cells[index], selected, true);
    }

    state.hovered = index;
}

/// How a click or a keypress changes what is picked.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pick {
    /// Just this one. A plain click, or an arrow.
    Only,
    /// Add or remove this one. ⌘-click.
    Toggle,
    /// Everything from the anchor to here. ⇧-click, ⇧-arrow.
    Extend,
}

impl Pick {
    /// What the modifiers held during `event` mean.
    ///
    /// Command is checked first: ⌘⇧-click is a toggle in Finder, not an extend,
    /// and matching that is the difference between muscle memory working and
    /// almost working.
    fn from(event: &NSEvent) -> Self {
        let flags = event.modifierFlags();

        if flags.contains(NSEventModifierFlags::Command) {
            Pick::Toggle
        } else if flags.contains(NSEventModifierFlags::Shift) {
            Pick::Extend
        } else {
            Pick::Only
        }
    }
}

/// Applies `pick` at `index`, repaints, and keeps an open preview in step.
fn select(state: &Rc<RefCell<State>>, overlay: &Overlay, index: usize, pick: Pick) {
    let showing = {
        let mut state = state.borrow_mut();

        if index >= state.cells.len() {
            return;
        }

        match pick {
            Pick::Only => state.selection.replace(index),
            Pick::Toggle => state.selection.toggle(index),
            Pick::Extend => {
                state.selection.extend_to(index);
                // The anchor stays where it was so the range can be resized from
                // the same end, which is what ⇧-click does everywhere else.
            }
        }

        repaint(&mut state);

        state
            .selection
            .primary()
            .and_then(|primary| state.cells.get(primary))
            .map(|cell| cell.entry.clone())
    };

    // Arrowing with the preview up flips through the pictures, the way Quick
    // Look does. Borrowing ended above, so showing cannot re-enter.
    if overlay.is_visible() {
        match showing {
            Some(entry) => overlay.show(&entry),
            None => overlay.hide(),
        }
    }
}

/// Repaints every cell to match the selection and the hover.
///
/// Whole-grid rather than just the two cells that changed: an extend can flip a
/// hundred at once, and a repaint that tried to be clever about which ones would
/// be the thing that leaves a stale highlight behind. The work is a fill and two
/// colour sets per cell, which at these counts is not worth outsmarting.
fn repaint(state: &mut State) {
    for index in 0..state.cells.len() {
        let selected = state.selection.contains(index);
        let hovered = state.hovered == Some(index);
        paint(&state.cells[index], selected, hovered);
    }
}

/// Moves the selection by `delta` and scrolls it into view.
fn step(
    state: &Rc<RefCell<State>>,
    scroll: &NSScrollView,
    overlay: &Overlay,
    delta: isize,
    extending: bool,
) -> *mut NSEvent {
    let (count, current) = {
        let state = state.borrow();
        (state.cells.len(), state.selection.primary())
    };

    if count == 0 {
        return std::ptr::null_mut();
    }

    let last = count as isize - 1;
    let next = match current {
        Some(current) => (current as isize + delta).clamp(0, last),
        // The first press lands on the newest, whichever key it was.
        None => 0,
    } as usize;

    // ⇧-arrow grows the range without moving the anchor, so the selection can be
    // walked back down again — the same behaviour as ⇧-arrow in a list.
    if extending {
        let mut borrowed = state.borrow_mut();
        borrowed.selection.extend_to(next);
        repaint(&mut borrowed);
        drop(borrowed);
    } else {
        select(state, overlay, next, Pick::Only);
    }

    let frame = state.borrow().cells[next].frame;
    reveal_frame(scroll, frame);

    std::ptr::null_mut()
}

/// Drives every entry to `pinned` and asks the next tick to redraw.
///
/// One index handle for the whole batch. `Index::update` rewrites the file each
/// time, so opening it per entry would rewrite it once per screenshot — fine for
/// one, visibly slow for a ⌘A over a full vault.
fn set_pinned(entries: &[IndexEntry], pinned: bool, reload: &Rc<StdCell<bool>>) {
    let Ok(index) = Index::open(paths::shotvault_directory()) else {
        return;
    };

    for entry in entries {
        if entry.pinned == pinned {
            continue;
        }

        if let Err(error) = index.update(entry.id, move |entry| entry.pinned = pinned) {
            eprintln!("shotvault-menubar: could not pin: {error}");
        }
    }

    reload.set(true);
}

/// Moves every picked screenshot to the Trash and forgets them.
///
/// The Trash rather than an unlink: this deletes something the user made, and
/// the one-keystroke version of that has to be undoable by the Finder.
fn discard_all(entries: &[IndexEntry], reload: &Rc<StdCell<bool>>) {
    let index = Index::open(paths::shotvault_directory()).ok();
    let mut trashed = 0;

    for entry in entries {
        if !trash(&entry.current_path) {
            eprintln!(
                "shotvault-menubar: could not trash {}",
                entry.current_path.display()
            );
            continue;
        }

        // Only after the file is actually gone. Dropping the entry first would
        // lose the record of a screenshot still sitting in the vault.
        if let Some(index) = &index {
            let _ = index.remove(entry.id);
        }

        trashed += 1;
    }

    if trashed > 0 {
        native::play(native::sounds::TRASH);
        reload.set(true);
    }
}

/// Opens the share sheet, anchored under the first picked cell.
///
/// Anchored on the cell rather than the window so the popover's arrow points at
/// what is about to be sent — which is the only way a share sheet over a grid
/// says *which* pictures it means. A selection scrolled out of view falls back
/// to the middle of the viewport, so the sheet is always somewhere visible.
fn share_from(
    window: &NSWindow,
    scroll: &NSScrollView,
    state: &Rc<RefCell<State>>,
    paths: &[&Path],
) {
    let Some(content) = window.contentView() else {
        return;
    };

    let anchor = {
        let state = state.borrow();
        state
            .selection
            .primary()
            .and_then(|index| state.cells.get(index))
            .map(|cell| cell.frame)
    };

    let visible = scroll.contentView().documentVisibleRect();

    let rect = match anchor.filter(|frame| contains_rect(visible, *frame)) {
        Some(frame) => {
            // Document coordinates into the content view's, so scroll position is
            // accounted for.
            let document_point = NSPoint {
                x: frame.origin.x,
                y: frame.origin.y,
            };

            let converted = scroll
                .documentView()
                .map(|document| content.convertPoint_fromView(document_point, Some(&document)))
                .unwrap_or(document_point);

            NSRect {
                origin: converted,
                size: frame.size,
            }
        }
        None => {
            let bounds = content.bounds();
            NSRect {
                origin: NSPoint {
                    x: bounds.size.width / 2.0,
                    y: bounds.size.height / 2.0,
                },
                size: NSSize {
                    width: 1.0,
                    height: 1.0,
                },
            }
        }
    };

    native::share(paths, &content, rect);
}

/// Whether `frame` is at least partly inside `visible`.
fn contains_rect(visible: NSRect, frame: NSRect) -> bool {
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

fn trash(path: &Path) -> bool {
    let Some(text) = path.to_str() else {
        return false;
    };

    let url = NSURL::fileURLWithPath(&NSString::from_str(text));

    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .is_ok()
}

fn contains(frame: NSRect, point: NSPoint) -> bool {
    point.x >= frame.origin.x
        && point.x <= frame.origin.x + frame.size.width
        && point.y >= frame.origin.y
        && point.y <= frame.origin.y + frame.size.height
}

/// Lays every entry out into a document view tall enough to hold them.
///
/// Grouped by day, newest first, because that is how anybody looking for "the
/// one from Tuesday" searches by eye.
fn build_document(
    mtm: MainThreadMarker,
    entries: &[IndexEntry],
    layout: &Layout,
) -> (Retained<NSView>, Vec<Cell>) {
    // Newest first, then split into runs of the same local day.
    let mut ordered: Vec<&IndexEntry> = entries.iter().collect();
    ordered.sort_by_key(|entry| std::cmp::Reverse(entry.timestamp));

    let mut groups: Vec<(String, Vec<&IndexEntry>)> = Vec::new();
    for entry in ordered {
        let heading = heading_for(entry);

        match groups.last_mut() {
            Some((existing, group)) if *existing == heading => group.push(entry),
            _ => groups.push((heading, vec![entry])),
        }
    }

    // Height first, so the document can be built top-down in AppKit's
    // bottom-left origin without laying everything out twice.
    let mut height = MARGIN;
    for (_, group) in &groups {
        let rows = group.len().div_ceil(layout.columns) as f64;
        height += HEADING_HEIGHT + rows * (layout.cell_height + GAP);
    }
    height = height.max(MIN_HEIGHT);

    let document = NSView::initWithFrame(
        NSView::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(layout.width, height)),
    );

    let mut cells = Vec::new();
    let mut y = height - MARGIN;

    for (heading, group) in &groups {
        y -= HEADING_HEIGHT;

        let title = NSTextField::labelWithString(&NSString::from_str(heading), mtm);
        title.setFrame(NSRect::new(
            NSPoint::new(MARGIN, y + 10.0),
            NSSize::new(layout.width - MARGIN * 2.0, 22.0),
        ));
        title.setFont(Some(&NSFont::systemFontOfSize_weight(15.0, unsafe {
            NSFontWeightBold
        })));
        title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        document.addSubview(&title);
        title.sizeToFit();

        // The tally sits right after the heading, in the lighter weight a
        // subtitle gets, so a day reads as "Today — 4" at a glance.
        let tally =
            NSTextField::labelWithString(&NSString::from_str(&group.len().to_string()), mtm);
        tally.setFrame(NSRect::new(
            NSPoint::new(MARGIN + title.frame().size.width + 10.0, y + 11.0),
            NSSize::new(60.0, 20.0),
        ));
        tally.setFont(Some(&NSFont::systemFontOfSize_weight(13.0, unsafe {
            NSFontWeightMedium
        })));
        tally.setTextColor(Some(&NSColor::tertiaryLabelColor()));
        document.addSubview(&tally);

        for (position, entry) in group.iter().enumerate() {
            let column = position % layout.columns;

            if column == 0 {
                y -= layout.cell_height + GAP;
            }

            let x = MARGIN + column as f64 * (layout.cell_width + GAP);
            let frame = NSRect::new(
                NSPoint::new(x, y),
                NSSize::new(layout.cell_width, layout.cell_height),
            );

            cells.push(build_cell(mtm, &document, entry, frame, layout));
        }
    }

    (document, cells)
}

fn build_cell(
    mtm: MainThreadMarker,
    document: &NSView,
    entry: &IndexEntry,
    frame: NSRect,
    layout: &Layout,
) -> Cell {
    // The selection background sits behind everything, so a selected cell reads
    // as one object rather than as a highlighted label.
    let border = NSBox::initWithFrame(mtm.alloc::<NSBox>(), frame);
    border.setBoxType(NSBoxType::Custom);
    // Never a border, at any width: an `NSBox` insets its content view by the
    // border, so a ring drawn only on the selected cell would nudge that cell's
    // picture and caption a couple of points every time the selection moved.
    // The fill alone carries the state, which is what the Finder does too.
    border.setBorderWidth(0.0);
    border.setCornerRadius(12.0);
    border.setFillColor(&NSColor::controlBackgroundColor());
    border.setTitlePosition(objc2_app_kit::NSTitlePosition::NoTitle);
    border.setContentViewMargins(NSSize::new(0.0, 0.0));

    // A card with no shadow is a rectangle of a slightly different grey. This is
    // most of the difference between a grid that looks printed on the window and
    // one that looks like it is sitting on it.
    let shadow = NSShadow::new();
    shadow.setShadowOffset(NSSize::new(0.0, -1.0));
    shadow.setShadowBlurRadius(5.0);
    shadow.setShadowColor(Some(&NSColor::colorWithWhite_alpha(0.0, 0.30)));
    border.setShadow(Some(&shadow));

    let inner = NSView::initWithFrame(
        NSView::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, 0.0), frame.size),
    );

    // A plate behind every thumbnail. Screenshots come in every aspect ratio, so
    // without one the grid reads as a scatter of differently-sized pictures
    // rather than a set of tiles — which is most of the difference between this
    // and the way Photos or the Finder show a folder of images.
    let plate = NSBox::initWithFrame(
        mtm.alloc::<NSBox>(),
        NSRect::new(
            NSPoint::new(6.0, CAPTION_HEIGHT - 2.0),
            NSSize::new(frame.size.width - 12.0, layout.thumbnail_height - 4.0),
        ),
    );
    plate.setBoxType(NSBoxType::Custom);
    plate.setBorderWidth(0.0);
    plate.setCornerRadius(8.0);
    // A well rather than a plate: screenshots come in every aspect ratio, and a
    // recess makes the letterboxing beside a tall one read as deliberate.
    plate.setFillColor(&NSColor::colorWithWhite_alpha(0.0, 0.22));
    plate.setTitlePosition(objc2_app_kit::NSTitlePosition::NoTitle);
    plate.setContentViewMargins(NSSize::new(0.0, 0.0));
    inner.addSubview(&plate);

    let thumbnail = NSImageView::initWithFrame(
        NSImageView::alloc(mtm),
        NSRect::new(
            NSPoint::new(9.0, CAPTION_HEIGHT + 1.0),
            NSSize::new(frame.size.width - 18.0, layout.thumbnail_height - 10.0),
        ),
    );
    thumbnail.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    // Rounded through a layer rather than by drawing: an `NSImageView` has no
    // corner radius of its own, and this is one property against a custom
    // drawing class.
    thumbnail.setWantsLayer(true);
    if let Some(layer) = thumbnail.layer() {
        layer.setCornerRadius(5.0);
        layer.setMasksToBounds(true);
    }

    if let Some(path) = entry.current_path.to_str()
        && let Some(image) =
            NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(path))
    {
        thumbnail.setImage(Some(&image));
    }

    inner.addSubview(&thumbnail);

    // A pin is worth seeing at a glance, since it is what retention spares — but
    // as a badge on the picture, the way Photos marks a favourite, rather than an
    // emoji in the caption. An emoji is drawn by the emoji font at whatever
    // colour and weight that font decides, so it ignores the accent colour, the
    // appearance and the caption's own weight. An SF Symbol is a template image:
    // it tints, it aligns to the text, and it is the same glyph the rest of the
    // system uses for "pinned".
    if entry.pinned {
        let badge = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            NSRect::new(
                NSPoint::new(
                    frame.size.width - PIN_BADGE - 14.0,
                    frame.size.height - PIN_BADGE - 14.0,
                ),
                NSSize::new(PIN_BADGE, PIN_BADGE),
            ),
        );

        if let Some(symbol) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(PIN_SYMBOL),
            Some(&NSString::from_str("Pinned")),
        ) {
            symbol.setTemplate(true);
            badge.setImage(Some(&symbol));
            badge.setContentTintColor(Some(&NSColor::controlAccentColor()));
            badge.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            inner.addSubview(&badge);
        }
    }

    let name = entry.app_name.as_deref().unwrap_or("Unknown").to_string();

    let caption = NSTextField::labelWithString(&NSString::from_str(&name), mtm);
    caption.setFrame(NSRect::new(
        NSPoint::new(9.0, 20.0),
        NSSize::new(frame.size.width - 18.0, 17.0),
    ));
    caption.setFont(Some(&NSFont::systemFontOfSize_weight(12.0, unsafe {
        NSFontWeightMedium
    })));
    caption.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    inner.addSubview(&caption);

    let subtitle = NSTextField::labelWithString(&NSString::from_str(&detail_for(entry)), mtm);
    subtitle.setFrame(NSRect::new(
        NSPoint::new(9.0, 4.0),
        NSSize::new(frame.size.width - 18.0, 15.0),
    ));
    subtitle.setFont(Some(&NSFont::systemFontOfSize(10.5)));
    subtitle.setTextColor(Some(&NSColor::tertiaryLabelColor()));
    subtitle.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    inner.addSubview(&subtitle);

    border.setContentView(Some(&inner));
    document.addSubview(&border);

    Cell {
        frame,
        entry: entry.clone(),
        border,
        caption,
        subtitle,
    }
}

/// The time, and whatever text was read off the picture.
fn detail_for(entry: &IndexEntry) -> String {
    let when = entry
        .timestamp
        .with_timezone(&chrono::Local)
        .format("%H:%M")
        .to_string();

    let text = display::preview(&display::joined_text(entry), 40);
    if text.is_empty() {
        when
    } else {
        format!("{when}   {text}")
    }
}

/// `Today`, `Yesterday`, or the date — the words people actually use.
fn heading_for(entry: &IndexEntry) -> String {
    let when = entry.timestamp.with_timezone(&chrono::Local).date_naive();
    let today = chrono::Local::now().date_naive();

    match (today - when).num_days() {
        0 => String::from("Today"),
        1 => String::from("Yesterday"),
        2..=6 => when.format("%A").to_string(),
        _ if when.year() == today.year() => when.format("%A %-d %B").to_string(),
        _ => when.format("%-d %B %Y").to_string(),
    }
}

fn build_window(mtm: MainThreadMarker) -> Retained<NSWindow> {
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(WINDOW_WIDTH, WINDOW_HEIGHT),
            ),
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable
                | NSWindowStyleMask::Resizable
                | NSWindowStyleMask::FullSizeContentView,
            NSBackingStoreType::Buffered,
            false,
        )
    };

    window.setTitle(&NSString::from_str("ShotVault"));
    // AppKit releases a window when it closes unless told otherwise, and this
    // code holds its own `Retained` to it — so the default would release it
    // twice and segfault in `objc_release` the moment the red button is clicked.
    // Rust owns this window's lifetime; AppKit must not.
    // SAFETY: the opposite of the unsafe case — this hands the window's
    // lifetime to Rust, which already owns a `Retained` to it.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitlebarAppearsTransparent(true);
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setMinSize(NSSize::new(MIN_WIDTH, MIN_HEIGHT));
    // Without this AppKit delivers no `mouseMoved` at all, and the hover
    // highlight never lights.
    window.setAcceptsMouseMovedEvents(true);

    // Centred only the first time. `setFrameAutosaveName` restores whatever
    // frame the window was last left at, and centring after it would undo that
    // on every launch — so the centre is the fallback for when there is nothing
    // saved yet, which is what `setFrameUsingName` reports.
    window.center();
    native::remember_frame(&window, GALLERY_FRAME_NAME);

    window
}

/// The key AppKit stores the gallery's frame under in user defaults.
const GALLERY_FRAME_NAME: &str = "ShotVaultGallery";

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn entry_at(days_ago: i64) -> IndexEntry {
        IndexEntry {
            id: uuid::Uuid::new_v4(),
            timestamp: chrono::Utc::now() - chrono::Duration::days(days_ago),
            original_name: String::from("Screenshot.png"),
            current_path: PathBuf::from("/nowhere.png"),
            app_name: None,
            bundle_id: None,
            pinned: false,
            tags: Vec::new(),
            text: Vec::new(),
        }
    }

    #[test]
    fn the_nearest_days_get_words_not_dates() {
        assert_eq!(heading_for(&entry_at(0)), "Today");
        assert_eq!(heading_for(&entry_at(1)), "Yesterday");
    }

    /// Within the week a weekday name is more useful than a date.
    #[test]
    fn this_week_is_a_weekday_name() {
        let heading = heading_for(&entry_at(3));
        assert!(
            !heading.contains(char::is_numeric),
            "expected a weekday, got {heading}"
        );
    }

    #[test]
    fn older_entries_get_a_date() {
        assert!(heading_for(&entry_at(40)).contains(char::is_numeric));
    }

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

    fn picked(selection: &Selection) -> Vec<usize> {
        selection.all().collect()
    }

    #[test]
    fn a_plain_pick_replaces_what_was_there() {
        let mut selection = Selection::default();
        selection.replace(3);
        selection.replace(7);

        assert_eq!(picked(&selection), [7]);
        assert_eq!(selection.primary(), Some(7));
    }

    #[test]
    fn toggling_adds_then_removes() {
        let mut selection = Selection::default();
        selection.replace(1);
        selection.toggle(4);

        assert_eq!(picked(&selection), [1, 4]);

        selection.toggle(4);
        assert_eq!(picked(&selection), [1]);
    }

    #[test]
    fn extending_covers_the_range_either_way() {
        let mut selection = Selection::default();
        selection.replace(5);
        selection.extend_to(2);

        assert_eq!(picked(&selection), [2, 3, 4, 5]);
    }

    /// ⇧-clicking twice from one anchor resizes the range rather than leaving
    /// the first one behind — the behaviour every Mac list has.
    #[test]
    fn extending_twice_resizes_from_the_same_anchor() {
        let mut selection = Selection::default();
        selection.replace(2);
        selection.extend_to(6);
        selection.extend_to(4);

        assert_eq!(picked(&selection), [2, 3, 4]);
    }

    #[test]
    fn extending_with_no_anchor_just_picks_one() {
        let mut selection = Selection::default();
        selection.extend_to(4);

        assert_eq!(picked(&selection), [4]);
    }

    #[test]
    fn select_all_takes_every_cell() {
        let mut selection = Selection::default();
        selection.select_all(4);

        assert_eq!(picked(&selection), [0, 1, 2, 3]);
    }

    #[test]
    fn select_all_over_nothing_picks_nothing() {
        let mut selection = Selection::default();
        selection.select_all(0);

        assert!(picked(&selection).is_empty());
        assert_eq!(selection.primary(), None);
    }

    /// The grid is rebuilt on every search, resize and zoom. A selection that
    /// outlived a shorter grid would index past the end of `cells`.
    #[test]
    fn rebuilding_smaller_drops_what_no_longer_exists() {
        let mut selection = Selection::default();
        selection.select_all(10);
        selection.replace(8);
        selection.extend_to(9);

        selection.retain_below(5);

        assert!(picked(&selection).is_empty());
        assert_eq!(selection.primary(), None, "the anchor went too");
    }

    #[test]
    fn rebuilding_smaller_keeps_what_still_fits() {
        let mut selection = Selection::default();
        selection.replace(1);
        selection.toggle(7);

        selection.retain_below(5);

        assert_eq!(picked(&selection), [1]);
    }

    #[test]
    fn the_anchor_follows_the_last_cell_touched() {
        let mut selection = Selection::default();
        selection.replace(1);
        selection.toggle(6);

        assert_eq!(
            selection.primary(),
            Some(6),
            "a shift-click extends from here"
        );
    }

    #[test]
    fn clearing_leaves_nothing_picked_and_no_anchor() {
        let mut selection = Selection::default();
        selection.select_all(5);
        selection.clear();

        assert!(picked(&selection).is_empty());
        assert_eq!(selection.primary(), None);
    }

    #[test]
    fn membership_is_what_the_repaint_reads() {
        let mut selection = Selection::default();
        selection.replace(2);
        selection.extend_to(4);

        assert!(selection.contains(3));
        assert!(!selection.contains(1));
        assert_eq!(selection.len(), 3);
    }
}
