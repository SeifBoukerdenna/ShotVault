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
//!
//! The window itself lives here. What it is made of is next door: [`layout`]
//! for the grid arithmetic, [`views`] for the AppKit construction, [`input`]
//! for the one event monitor everything arrives through.

mod input;
mod layout;
mod selection;
mod text;
mod views;

use input::*;
use layout::*;
use selection::*;
use text::*;
use views::*;

use std::cell::{Cell as StdCell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBitmapImageFileType, NSColor, NSEvent, NSFont, NSGraphicsContext,
    NSImage, NSImageView, NSLineBreakMode, NSRectFill, NSScrollView, NSSearchField, NSSlider,
    NSTextField, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
    NSVisualEffectView, NSWindow,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};

use crate::config::Config;
use crate::index::{Index, IndexEntry};
use crate::{native, paths, query};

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
