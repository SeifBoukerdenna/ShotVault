//! The search palette: type a few characters, see the screenshots that match.
//!
//! Built from plain AppKit views rather than a table with a delegate, so no
//! Objective-C class has to be declared. Two details make it behave like a
//! system surface rather than a floating rectangle:
//!
//! - The panel is **titled** with a transparent, hidden titlebar, not borderless.
//!   A borderless window cannot become the key window without subclassing
//!   `NSWindow`, and a panel that never becomes key never receives a keystroke —
//!   including the escape that would dismiss it.
//! - The query is ours, not an `NSTextField`'s. Owning the string means the event
//!   monitor can swallow every key, so nothing leaks through to the app behind.
//!
//! Both were learned from ClipVault's palette, which solves the same problem.

use std::cell::RefCell;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::rc::Rc;

use block2::StackBlock;
use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::NSWindowDidResignKeyNotification;
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSBox, NSBoxType, NSColor, NSEvent, NSEventMask,
    NSEventModifierFlags, NSEventType, NSFloatingWindowLevel, NSFont, NSImage, NSImageScaling,
    NSImageView, NSLineBreakMode, NSPanel, NSTextField, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowButton,
    NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSPoint, NSRect, NSSize, NSString};

use crate::config::Config;
use crate::index::{Index, IndexEntry};
use crate::{display, paths, query};

/// Result rows visible at once. More matches than this are reachable by arrowing
/// past the bottom.
const ROWS: usize = 7;
const WIDTH: f64 = 680.0;
const ROW_HEIGHT: f64 = 48.0;
const SEARCH_HEIGHT: f64 = 56.0;
const FOOTER_HEIGHT: f64 = 34.0;
/// Outer padding. The query, the row thumbnails and the footer all start here,
/// so the palette reads as one column rather than three.
const PADDING: f64 = 16.0;
/// How far a row's highlight is inset from the panel edge.
const ROW_INSET: f64 = 8.0;
/// The magnifying glass, and the gap between it and the query text.
const GLYPH: f64 = 18.0;
const GLYPH_GAP: f64 = 12.0;
const THUMBNAIL_WIDTH: f64 = 56.0;
const THUMBNAIL_HEIGHT: f64 = 34.0;
const THUMBNAIL_GAP: f64 = 12.0;
const TEXT_LEFT: f64 = PADDING + THUMBNAIL_WIDTH + THUMBNAIL_GAP;
const PREVIEW_WIDTH: usize = 78;

/// Modal result codes. AppKit's own start at 1000, so these cannot collide.
const ACCEPT: isize = 1;
const CANCEL: isize = 0;

/// Key codes, as AppKit reports them.
const KEY_RETURN: u16 = 36;
const KEY_ENTER: u16 = 76;
const KEY_ESCAPE: u16 = 53;
const KEY_DELETE: u16 = 51;
const KEY_DOWN: u16 = 125;
const KEY_UP: u16 = 126;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// What the user asked for when they dismissed the palette.
pub enum Chosen {
    Nothing,
    Open(PathBuf),
    Reveal(PathBuf),
    Copy(PathBuf),
    /// Hand it to the system share sheet, once the palette has closed.
    Share(PathBuf),
}

/// One row's widgets, kept so their contents can be rewritten in place.
struct Row {
    highlight: Retained<NSBox>,
    thumbnail: Retained<NSImageView>,
    title: Retained<NSTextField>,
    subtitle: Retained<NSTextField>,
}

impl Row {
    fn hide(&self) {
        self.highlight.setHidden(true);
    }

    fn show(&self, entry: &IndexEntry, selected: bool) {
        self.highlight.setHidden(false);

        self.title
            .setStringValue(&NSString::from_str(&title_for(entry)));
        self.subtitle
            .setStringValue(&NSString::from_str(&subtitle_for(entry)));

        let image = entry.current_path.to_str().and_then(|path| {
            NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(path))
        });
        self.thumbnail.setImage(image.as_deref());

        if selected {
            self.highlight
                .setFillColor(&NSColor::selectedContentBackgroundColor());
            self.title
                .setTextColor(Some(&NSColor::alternateSelectedControlTextColor()));
            self.subtitle
                .setTextColor(Some(&NSColor::alternateSelectedControlTextColor()));
        } else {
            self.highlight.setFillColor(&NSColor::clearColor());
            self.title.setTextColor(Some(&NSColor::labelColor()));
            self.subtitle
                .setTextColor(Some(&NSColor::secondaryLabelColor()));
        }
    }
}

/// Every widget the palette rewrites as the query changes.
struct View {
    panel: Retained<NSPanel>,
    glyph: Retained<NSImageView>,
    query: Retained<NSTextField>,
    rule: Retained<NSBox>,
    rows: Vec<Row>,
    empty: Retained<NSTextField>,
    count: Retained<NSTextField>,
}

impl View {
    fn render(&self, state: &State) {
        // An empty query shows a prompt rather than a blank line, so the palette
        // never looks like it failed to open.
        if state.query.is_empty() {
            self.query
                .setStringValue(&NSString::from_str("Search your screenshots"));
            self.query
                .setTextColor(Some(&NSColor::tertiaryLabelColor()));
        } else {
            self.query.setStringValue(&NSString::from_str(&state.query));
            self.query.setTextColor(Some(&NSColor::labelColor()));
        }

        let visible = state.visible();

        for (slot, row) in self.rows.iter().enumerate() {
            match visible.get(slot) {
                Some(entry) => row.show(entry, state.offset + slot == state.selection),
                None => row.hide(),
            }
        }

        if state.matches.is_empty() {
            let message = if state.query.is_empty() {
                String::from("No screenshots indexed yet")
            } else {
                format!("No matches for “{}”", state.query)
            };
            self.empty.setStringValue(&NSString::from_str(&message));
            self.empty.setHidden(false);
        } else {
            self.empty.setHidden(true);
        }

        // Position within the results, so arrowing past the visible rows is
        // legible rather than silent.
        let count = match state.matches.len() {
            0 => String::from("no results"),
            1 => String::from("1 result"),
            total => format!("{} of {total} results", state.selection + 1),
        };
        self.count.setStringValue(&NSString::from_str(&count));

        self.resize_to_fit(visible.len());
    }

    /// Shrinks the panel to the number of rows actually in use.
    ///
    /// Keeping seven rows of empty space when one thing matched is what made the
    /// first version look unfinished. The top edge is pinned so the panel does
    /// not appear to jump around the screen as the query narrows.
    fn resize_to_fit(&self, rows_shown: usize) {
        // At least one row: the "no matches" line needs somewhere to sit.
        let rows = rows_shown.max(1) as f64;
        let height = SEARCH_HEIGHT + ROW_HEIGHT * rows + FOOTER_HEIGHT;

        let frame = self.panel.frame();
        if (frame.size.height - height).abs() < 0.5 {
            return;
        }

        let top = frame.origin.y + frame.size.height;
        self.panel.setFrame_display(
            NSRect::new(
                NSPoint::new(frame.origin.x, top - height),
                NSSize::new(frame.size.width, height),
            ),
            true,
        );

        // Rows and the footer are positioned from the top of the panel, so they
        // have to move with it.
        self.reposition(height);
    }

    /// Puts every row and the footer where the current panel height wants them.
    fn reposition(&self, height: f64) {
        for (slot, row) in self.rows.iter().enumerate() {
            let top = height - SEARCH_HEIGHT - ROW_HEIGHT * (slot as f64 + 1.0);
            let frame = row.highlight.frame();
            row.highlight
                .setFrameOrigin(NSPoint::new(frame.origin.x, top + 3.0));
        }

        let empty_frame = self.empty.frame();
        self.empty.setFrameOrigin(NSPoint::new(
            empty_frame.origin.x,
            height - SEARCH_HEIGHT - ROW_HEIGHT + 15.0,
        ));

        let query_frame = self.query.frame();
        self.query.setFrameOrigin(NSPoint::new(
            query_frame.origin.x,
            height - SEARCH_HEIGHT + 13.0,
        ));

        let glyph_frame = self.glyph.frame();
        self.glyph.setFrameOrigin(NSPoint::new(
            glyph_frame.origin.x,
            height - SEARCH_HEIGHT + 17.0,
        ));

        let rule_frame = self.rule.frame();
        self.rule
            .setFrameOrigin(NSPoint::new(rule_frame.origin.x, height - SEARCH_HEIGHT));
    }
}

/// What the palette is showing right now.
struct State {
    entries: Vec<IndexEntry>,
    matches: Vec<IndexEntry>,
    query: String,
    selection: usize,
    offset: usize,
}

impl State {
    fn refilter(&mut self) {
        self.matches = query::rank(&self.entries, &self.query);
        self.selection = 0;
        self.offset = 0;
    }

    /// The rows currently on screen.
    fn visible(&self) -> &[IndexEntry] {
        let end = (self.offset + ROWS).min(self.matches.len());
        &self.matches[self.offset.min(end)..end]
    }

    /// Moves the selection, scrolling the window of visible rows to follow it.
    fn move_selection(&mut self, delta: isize) {
        if self.matches.is_empty() {
            return;
        }

        let last = self.matches.len() - 1;
        let moved = self.selection as isize + delta;
        self.selection = moved.clamp(0, last as isize) as usize;

        if self.selection < self.offset {
            self.offset = self.selection;
        } else if self.selection >= self.offset + ROWS {
            self.offset = self.selection + 1 - ROWS;
        }
    }

    fn selected(&self) -> Option<&IndexEntry> {
        self.matches.get(self.selection)
    }
}

/// Opens the palette and blocks until the user picks something or dismisses it.
pub fn show(mtm: MainThreadMarker, _settings: &Config) -> Result<Chosen> {
    let index = Index::open(paths::shotvault_directory())?;
    let entries = index.entries()?;

    let (panel, view) = build(mtm);

    let mut initial = State {
        entries,
        matches: Vec::new(),
        query: String::new(),
        selection: 0,
        offset: 0,
    };
    initial.refilter();

    let state = Rc::new(RefCell::new(initial));
    let view = Rc::new(view);
    view.render(&state.borrow());

    position(&panel, mtm);

    let application = NSApplication::sharedApplication(mtm);
    // An accessory app is not active, and an inactive app's windows cannot take
    // the keyboard. Without this the palette opens and ignores everything typed
    // at it.
    //
    // The deprecated form rather than the cooperative `activate`, which macOS
    // may defer by a pass — long enough to open a palette you have to click
    // before it will listen.
    #[allow(deprecated)]
    application.activateIgnoringOtherApps(true);

    let outcome = Rc::new(RefCell::new(Chosen::Nothing));

    let monitor = install_monitor(
        application.clone(),
        Rc::clone(&state),
        Rc::clone(&view),
        Rc::clone(&outcome),
    );

    // Dismiss as soon as the palette stops being the key window — clicking
    // another app, or anything else taking focus. Without this the panel floats
    // above everything with no way to reach it, because the modal session
    // swallows the clicks aimed at it. This is the safety net that makes a stuck
    // palette impossible.
    let resign = {
        let application = application.clone();
        let block = StackBlock::new(move |_: NonNull<NSNotification>| {
            application.stopModalWithCode(CANCEL);
        })
        .copy();

        // SAFETY: removed before this function returns, and the notification is
        // delivered on the main thread, where key state changes.
        unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(NSWindowDidResignKeyNotification),
                Some(&panel),
                None,
                &block,
            )
        }
    };

    panel.makeKeyAndOrderFront(None);
    let response = application.runModalForWindow(&panel);

    // Detach before hiding the panel: `orderOut` makes it resign key, which would
    // otherwise fire the observer and call `stopModal` again on a session that
    // has already finished.
    // SAFETY: `resign` is the token the matching add call returned, removed once.
    unsafe { NSNotificationCenter::defaultCenter().removeObserver(resign.as_ref()) };
    panel.orderOut(None);

    if let Some(monitor) = monitor {
        // SAFETY: the token the matching add call returned.
        unsafe { NSEvent::removeMonitor(&monitor) };
    }

    if response != ACCEPT {
        return Ok(Chosen::Nothing);
    }

    Ok(std::mem::replace(
        &mut *outcome.borrow_mut(),
        Chosen::Nothing,
    ))
}

/// Installs the key handler. Every key the palette understands is swallowed, so
/// nothing leaks into whatever is behind it.
fn install_monitor(
    application: Retained<NSApplication>,
    state: Rc<RefCell<State>>,
    view: Rc<View>,
    outcome: Rc<RefCell<Chosen>>,
) -> Option<Retained<objc2::runtime::AnyObject>> {
    let block = StackBlock::new(move |event: NonNull<NSEvent>| {
        // SAFETY: AppKit hands us a live NSEvent for the handler's duration, and
        // monitors run on the main thread.
        let event = unsafe { event.as_ref() };
        let swallow = std::ptr::null_mut();

        if event.r#type() != NSEventType::KeyDown {
            return swallow;
        }

        let flags = event.modifierFlags();
        let command = flags.contains(NSEventModifierFlags::Command);
        let control = flags.contains(NSEventModifierFlags::Control);

        let mut state = state.borrow_mut();

        // ⌘⏎ copies, ⌘R reveals, plain ⏎ opens — the same three verbs the CLI has.
        let typed = event
            .charactersIgnoringModifiers()
            .map(|characters| characters.to_string())
            .unwrap_or_default();

        if command && typed == "r" {
            if let Some(entry) = state.selected() {
                *outcome.borrow_mut() = Chosen::Reveal(entry.current_path.clone());
            }
            application.stopModalWithCode(ACCEPT);
            return swallow;
        }

        if command && typed == "c" {
            if let Some(entry) = state.selected() {
                *outcome.borrow_mut() = Chosen::Copy(entry.current_path.clone());
            }
            application.stopModalWithCode(ACCEPT);
            return swallow;
        }

        // ⌘⇧S hands the picked screenshot to the system share sheet. Dismissing
        // the palette first, because it is modal: a share sheet raised while a
        // modal session is running is trapped behind it.
        if command && typed.eq_ignore_ascii_case("s") {
            if let Some(entry) = state.selected() {
                *outcome.borrow_mut() = Chosen::Share(entry.current_path.clone());
            }
            application.stopModalWithCode(ACCEPT);
            return swallow;
        }

        match event.keyCode() {
            KEY_RETURN | KEY_ENTER => {
                if let Some(entry) = state.selected() {
                    *outcome.borrow_mut() = if command {
                        Chosen::Copy(entry.current_path.clone())
                    } else {
                        Chosen::Open(entry.current_path.clone())
                    };
                }
                application.stopModalWithCode(ACCEPT);
                return swallow;
            }

            KEY_ESCAPE => {
                application.stopModalWithCode(CANCEL);
                return swallow;
            }

            KEY_UP => state.move_selection(-1),
            KEY_DOWN => state.move_selection(1),

            KEY_DELETE => {
                state.query.pop();
                state.refilter();
            }

            _ => {
                if control {
                    // ⌃N/⌃P are the same motion in fzf and vim.
                    match typed.as_str() {
                        "n" => state.move_selection(1),
                        "p" => state.move_selection(-1),
                        _ => {}
                    }
                } else if command {
                    // ⌘1–⌘9 lands straight on a visible row.
                    if let Some(digit) = typed.chars().next().and_then(|c| c.to_digit(10))
                        && (1..=9).contains(&digit)
                    {
                        let row = digit as usize - 1;
                        if state.offset + row < state.matches.len() {
                            state.selection = state.offset + row;
                            if let Some(entry) = state.selected() {
                                *outcome.borrow_mut() = Chosen::Open(entry.current_path.clone());
                            }
                            application.stopModalWithCode(ACCEPT);
                            return swallow;
                        }
                    }
                } else if let Some(text) = event.characters().map(|s| s.to_string()) {
                    let printable: String = text.chars().filter(|c| !c.is_control()).collect();
                    if !printable.is_empty() {
                        state.query.push_str(&printable);
                        state.refilter();
                    }
                }
            }
        }

        view.render(&state);
        swallow
    })
    .copy();

    // SAFETY: removed before `show` returns, so the block never outlives what it
    // borrows.
    unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block) }
}

fn title_for(entry: &IndexEntry) -> String {
    let text = display::preview(&display::joined_text(entry), PREVIEW_WIDTH);

    if text.is_empty() {
        entry.original_name.clone()
    } else {
        text
    }
}

fn subtitle_for(entry: &IndexEntry) -> String {
    let when = entry
        .timestamp
        .with_timezone(&chrono::Local)
        .format("%b %e, %Y at %-I:%M %p");

    let app = entry.app_name.as_deref().unwrap_or("Unknown app");
    format!("{app}  ·  {when}")
}

/// Builds the panel and every widget in it.
fn build(mtm: MainThreadMarker) -> (Retained<NSPanel>, View) {
    let height = SEARCH_HEIGHT + ROW_HEIGHT * ROWS as f64 + FOOTER_HEIGHT;
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, height));

    // Titled + FullSizeContentView with a hidden, transparent titlebar: it looks
    // borderless but can still become the key window, which a truly borderless
    // window cannot without subclassing NSWindow.
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        frame,
        NSWindowStyleMask::Titled | NSWindowStyleMask::FullSizeContentView,
        NSBackingStoreType::Buffered,
        false,
    );

    // The palette is dismissed with `orderOut` rather than closed, so this is
    // not strictly load-bearing today — but a ⌘W would close it, and the crash
    // that follows an over-release is nowhere near the line that caused it.
    // SAFETY: the opposite of the unsafe case — this hands the window's
    // lifetime to Rust, which already owns a `Retained` to it.
    unsafe { panel.setReleasedWhenClosed(false) };

    panel.setTitlebarAppearsTransparent(true);
    panel.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    panel.setMovableByWindowBackground(true);
    panel.setLevel(NSFloatingWindowLevel);
    panel.setHidesOnDeactivate(false);

    // A titled window is opaque by default, which leaves the vibrancy view
    // sampling a solid window background instead of the desktop — the blur then
    // renders as flat grey and the whole panel reads as a plain rectangle.
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));

    for button in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        if let Some(button) = panel.standardWindowButton(button) {
            button.setHidden(true);
        }
    }

    // The blurred backdrop *is* the content view rather than a subview of it.
    // As a subview it renders as flat grey, because the vibrancy has an opaque
    // window background behind it instead of the desktop.
    let backdrop = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), frame);
    backdrop.setMaterial(NSVisualEffectMaterial::Menu);
    backdrop.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    backdrop.setState(NSVisualEffectState::Active);
    panel.setContentView(Some(&backdrop));

    let content = backdrop;

    // The magnifying glass. Spotlight and every palette modelled on it lead with
    // one, and its absence is most of why a bare text line reads as unfinished.
    let glyph = NSImageView::initWithFrame(
        NSImageView::alloc(mtm),
        NSRect::new(
            NSPoint::new(PADDING, height - SEARCH_HEIGHT + 17.0),
            NSSize::new(GLYPH, GLYPH),
        ),
    );
    if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str("magnifyingglass"),
        Some(&NSString::from_str("Search")),
    ) {
        image.setTemplate(true);
        glyph.setImage(Some(&image));
        glyph.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
    }
    content.addSubview(&glyph);

    // The query line. A label, not a text field: the monitor owns every keystroke
    // so that escape and the arrow keys can never be eaten by a field's editor.
    let query = label(mtm, 20.0, false);
    query.setFrame(NSRect::new(
        NSPoint::new(PADDING + GLYPH + GLYPH_GAP, height - SEARCH_HEIGHT + 13.0),
        NSSize::new(WIDTH - PADDING * 2.0 - GLYPH - GLYPH_GAP, 26.0),
    ));
    content.addSubview(&query);

    let rule = NSBox::initWithFrame(
        NSBox::alloc(mtm),
        NSRect::new(
            NSPoint::new(0.0, height - SEARCH_HEIGHT),
            NSSize::new(WIDTH, 1.0),
        ),
    );
    rule.setBoxType(NSBoxType::Custom);
    rule.setBorderWidth(0.0);
    // `separatorColor` is tuned for opaque backgrounds; over vibrancy it reads as
    // a hard black line. A low-alpha white is what the system's own vibrant
    // separators use.
    rule.setFillColor(&NSColor::colorWithWhite_alpha(1.0, 0.12));
    content.addSubview(&rule);

    let mut rows = Vec::with_capacity(ROWS);
    for slot in 0..ROWS {
        let row = build_row(mtm, height, slot);
        content.addSubview(&row.highlight);
        rows.push(row);
    }

    // Sits where the first row would be, so an empty result reads as an answer
    // rather than as a blank panel.
    let empty = label(mtm, 13.0, true);
    empty.setFrame(NSRect::new(
        NSPoint::new(TEXT_LEFT, height - SEARCH_HEIGHT - ROW_HEIGHT + 15.0),
        NSSize::new(WIDTH - TEXT_LEFT - PADDING, 20.0),
    ));
    empty.setHidden(true);
    content.addSubview(&empty);

    let hints = label(mtm, 11.0, true);
    hints.setFrame(NSRect::new(
        NSPoint::new(PADDING, 10.0),
        NSSize::new(WIDTH * 0.6, 16.0),
    ));
    hints.setStringValue(&NSString::from_str(
        "↑↓ select   ⏎ open   ⌘⏎ copy   ⌘R reveal   ⌘S share   esc close",
    ));
    content.addSubview(&hints);

    let count = label(mtm, 11.0, true);
    count.setFrame(NSRect::new(
        NSPoint::new(WIDTH * 0.6, 10.0),
        NSSize::new(WIDTH * 0.4 - PADDING, 16.0),
    ));
    count.setAlignment(objc2_app_kit::NSTextAlignment::Right);
    content.addSubview(&count);

    let view = View {
        panel: panel.clone(),
        glyph,
        query,
        rule,
        rows,
        empty,
        count,
    };

    (panel, view)
}

fn build_row(mtm: MainThreadMarker, height: f64, slot: usize) -> Row {
    let top = height - SEARCH_HEIGHT - ROW_HEIGHT * (slot as f64 + 1.0);
    let box_width = WIDTH - ROW_INSET * 2.0;

    let highlight = NSBox::initWithFrame(
        NSBox::alloc(mtm),
        NSRect::new(
            NSPoint::new(ROW_INSET, top + 3.0),
            NSSize::new(box_width, ROW_HEIGHT - 6.0),
        ),
    );
    highlight.setBoxType(NSBoxType::Custom);
    highlight.setBorderWidth(0.0);
    highlight.setCornerRadius(10.0);
    highlight.setFillColor(&NSColor::clearColor());
    highlight.setTitlePosition(objc2_app_kit::NSTitlePosition::NoTitle);
    highlight.setContentViewMargins(NSSize::new(0.0, 0.0));

    let inner_height = ROW_HEIGHT - 6.0;
    let content = NSView::initWithFrame(
        NSView::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(box_width, inner_height)),
    );

    // Positions are relative to the highlight box, so both shift left by the
    // inset to stay in the same screen column as the query above.
    let thumbnail = NSImageView::initWithFrame(
        NSImageView::alloc(mtm),
        NSRect::new(
            NSPoint::new(PADDING - ROW_INSET, (inner_height - THUMBNAIL_HEIGHT) / 2.0),
            NSSize::new(THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT),
        ),
    );
    thumbnail.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    content.addSubview(&thumbnail);

    let left = TEXT_LEFT - ROW_INSET;
    let width = WIDTH - TEXT_LEFT - PADDING;

    let title = label(mtm, 13.0, false);
    title.setFrame(NSRect::new(
        NSPoint::new(left, inner_height / 2.0),
        NSSize::new(width, 19.0),
    ));
    content.addSubview(&title);

    let subtitle = label(mtm, 11.0, true);
    subtitle.setFrame(NSRect::new(
        NSPoint::new(left, inner_height / 2.0 - 19.0),
        NSSize::new(width, 17.0),
    ));
    content.addSubview(&subtitle);

    highlight.setContentView(Some(&content));

    Row {
        highlight,
        thumbnail,
        title,
        subtitle,
    }
}

/// A non-editable, non-drawing text field — AppKit's label.
fn label(mtm: MainThreadMarker, size: f64, dim: bool) -> Retained<NSTextField> {
    let field = NSTextField::labelWithString(&NSString::from_str(""), mtm);

    field.setFont(Some(&NSFont::systemFontOfSize(size)));
    field.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);

    if dim {
        field.setTextColor(Some(&NSColor::secondaryLabelColor()));
    }

    field
}

/// Centres the panel horizontally, high on the active screen — where Spotlight
/// puts itself, because that is where people look for this kind of window.
fn position(panel: &NSPanel, mtm: MainThreadMarker) {
    let Some(screen) = objc2_app_kit::NSScreen::mainScreen(mtm) else {
        return;
    };

    let visible = screen.visibleFrame();
    let frame = panel.frame();

    let x = visible.origin.x + (visible.size.width - frame.size.width) / 2.0;
    let y = visible.origin.y + visible.size.height * 0.62;

    panel.setFrameOrigin(NSPoint::new(x, y));
}
