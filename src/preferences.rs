//! The preferences panel: watch folder, destination, shortcut, retention.
//!
//! Hand-built rather than loaded from a nib, but laid out the way a system form
//! is: labels right-aligned against their controls, the destructive-adjacent
//! field paired with the button that changes it, a stepper where the value is a
//! number, and Save as the default button so Return commits.
//!
//! The shortcut is recorded rather than typed. Asking someone to write
//! `cmd+shift+KeyS` is the single most obviously non-native thing an app can do.

use std::cell::RefCell;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::rc::Rc;

use block2::StackBlock;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSBezelStyle, NSButton, NSColor, NSEvent, NSEventMask,
    NSEventModifierFlags, NSFont, NSPopUpButton, NSStepper, NSTextAlignment, NSTextField, NSView,
    NSWindow, NSWindowButton, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

use crate::config::{self, Config};
use crate::{bookmark, menubar, modal};

const WIDTH: f64 = 540.0;
const PADDING: f64 = 20.0;
/// Vertical distance between one row's baseline and the next.
const ROW: f64 = 34.0;
const FIELD_HEIGHT: f64 = 22.0;
const LABEL_WIDTH: f64 = 132.0;
/// Where every control starts, to the right of the labels.
const CONTROL_LEFT: f64 = PADDING + LABEL_WIDTH + 12.0;
const BUTTON_WIDTH: f64 = 88.0;
const BUTTON_HEIGHT: f64 = 28.0;

/// Modal codes. AppKit's own start at 1000, so these cannot collide.
const SAVE: isize = 1;
const CANCEL: isize = 0;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Shows the panel, returning the edited config if the user saved.
pub fn show(mtm: MainThreadMarker, settings: &Config) -> Result<Option<Config>> {
    // Height is derived from the rows rather than guessed, so the panel has no
    // dead space in the middle.
    let rows = 6.0;
    let height = PADDING + BUTTON_HEIGHT + 20.0 + ROW * rows + 8.0 + PADDING;

    let window = build_window(mtm, height);
    let content = window.contentView().ok_or("panel has no content view")?;

    let mut y = height - PADDING - FIELD_HEIGHT;

    // The watch folder and the button that changes it, on one line — a Choose…
    // stranded in the button row is a form asking you to guess what it applies to.
    let watch_field = field(mtm, y, WIDTH - CONTROL_LEFT - PADDING - BUTTON_WIDTH - 8.0);
    watch_field.setStringValue(&NSString::from_str(
        &settings.effective_watch_directory().display().to_string(),
    ));
    content.addSubview(&label(mtm, "Watch folder", y));
    content.addSubview(&watch_field);

    let choose = button(mtm, "Choose…", WIDTH - PADDING - BUTTON_WIDTH, y - 3.0);
    content.addSubview(&choose);
    y -= ROW;

    let picture_field = field(mtm, y, WIDTH - CONTROL_LEFT - PADDING);
    picture_field.setStringValue(&NSString::from_str(
        &settings.effective_picture_directory().display().to_string(),
    ));
    content.addSubview(&label(mtm, "Save into", y));
    content.addSubview(&picture_field);
    y -= ROW;

    // The shortcut recorder. A button, because you press it and then press the
    // keys — the same interaction every macOS app uses for this.
    let shortcut = button(
        mtm,
        &pretty_shortcut(&settings.hotkey),
        CONTROL_LEFT,
        y - 3.0,
    );
    shortcut.setFrame(NSRect::new(
        NSPoint::new(CONTROL_LEFT, y - 3.0),
        NSSize::new(170.0, BUTTON_HEIGHT),
    ));
    content.addSubview(&label(mtm, "Shortcut", y));
    content.addSubview(&shortcut);

    let shortcut_hint = note(mtm, CONTROL_LEFT + 180.0, y, "click, then press keys");
    content.addSubview(&shortcut_hint);
    y -= ROW;

    // What that shortcut opens. A popup rather than a typed word, so there is
    // nothing to spell wrong.
    let opens = NSPopUpButton::initWithFrame_pullsDown(
        NSPopUpButton::alloc(mtm),
        NSRect::new(
            NSPoint::new(CONTROL_LEFT, y - 4.0),
            NSSize::new(170.0, BUTTON_HEIGHT),
        ),
        false,
    );
    opens.addItemWithTitle(&NSString::from_str("Menu"));
    opens.addItemWithTitle(&NSString::from_str("Search"));
    opens.selectItemAtIndex(if settings.hotkey_opens == config::OPENS_SEARCH {
        1
    } else {
        0
    });
    content.addSubview(&label(mtm, "Shortcut opens", y));
    content.addSubview(&opens);
    y -= ROW;

    let (entries_field, entries_stepper) = number_row(
        mtm,
        &content,
        y,
        "Menu entries",
        settings.menu_entries as f64,
        1.0,
        50.0,
    );
    y -= ROW;

    let (retention_field, retention_stepper) = number_row(
        mtm,
        &content,
        y,
        "Keep for (days)",
        settings.retention_days as f64,
        0.0,
        3650.0,
    );
    y -= 26.0;

    content.addSubview(&note(
        mtm,
        CONTROL_LEFT,
        y,
        "0 keeps everything. Pinned screenshots are never deleted.",
    ));

    let cancel = button(
        mtm,
        "Cancel",
        WIDTH - PADDING - BUTTON_WIDTH * 2.0 - 12.0,
        PADDING - 4.0,
    );
    let save = button(mtm, "Save", WIDTH - PADDING - BUTTON_WIDTH, PADDING - 4.0);

    // Return commits, escape cancels — the two keys a macOS dialog answers to
    // without anyone having to reach for the mouse.
    save.setKeyEquivalent(&NSString::from_str("\r"));
    cancel.setKeyEquivalent(&NSString::from_str("\u{1b}"));

    content.addSubview(&cancel);
    content.addSubview(&save);

    choose.setTag(2);
    shortcut.setTag(3);
    cancel.setTag(CANCEL);
    save.setTag(SAVE);

    let recorded = Rc::new(RefCell::new(settings.hotkey.clone()));

    let application = NSApplication::sharedApplication(mtm);
    application.activate();

    // Closing the window is a cancel, and — more importantly — is what ends the
    // modal session. Without it the app wedges the moment this window is closed
    // with its red button rather than with a button in the form.
    let close_guard = modal::stop_modal_when_closed(application.clone(), &window, CANCEL);

    window.makeKeyAndOrderFront(None);

    loop {
        let response = application.runModalForWindow(&window);

        match response {
            // Choosing a folder is also how the sandbox grants access to it.
            2 => {
                let start = PathBuf::from(watch_field.stringValue().to_string());
                if let Some(chosen) =
                    menubar::choose_folder(mtm, "Choose your screenshot folder", &start)
                {
                    watch_field.setStringValue(&NSString::from_str(&chosen.display().to_string()));
                }
            }

            3 => {
                if let Some(captured) = record_shortcut(mtm, &shortcut) {
                    shortcut.setTitle(&NSString::from_str(&pretty_shortcut(&captured)));
                    *recorded.borrow_mut() = captured;
                }
            }

            SAVE => {
                drop(close_guard);
                window.orderOut(None);

                // Steppers and their fields are kept in step, but the field is
                // what the user may have typed into last.
                let _ = (&entries_stepper, &retention_stepper);

                return Ok(Some(collect(
                    settings,
                    &watch_field,
                    &picture_field,
                    &recorded.borrow(),
                    &opens,
                    &entries_field,
                    &retention_field,
                )));
            }

            _ => {
                drop(close_guard);
                window.orderOut(None);
                return Ok(None);
            }
        }
    }
}

/// Waits for one key press and returns it in the form `global-hotkey` parses.
///
/// `None` if the user pressed escape, or something with no modifiers — a bare
/// letter as a global shortcut would swallow that key everywhere on the Mac.
fn record_shortcut(mtm: MainThreadMarker, button: &NSButton) -> Option<String> {
    let previous = button.title().to_string();
    button.setTitle(&NSString::from_str("Press keys…"));

    let captured: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let application = NSApplication::sharedApplication(mtm);

    let monitor = {
        let captured = Rc::clone(&captured);
        let application = application.clone();

        let block = StackBlock::new(move |event: NonNull<NSEvent>| {
            // SAFETY: AppKit hands us a live event for the handler's duration.
            let event = unsafe { event.as_ref() };

            // Escape abandons the recording rather than binding escape itself.
            if event.keyCode() == 53 {
                application.stopModalWithCode(CANCEL);
                return std::ptr::null_mut();
            }

            let flags = event.modifierFlags();
            let mut parts = Vec::new();

            if flags.contains(NSEventModifierFlags::Control) {
                parts.push("ctrl");
            }
            if flags.contains(NSEventModifierFlags::Option) {
                parts.push("alt");
            }
            if flags.contains(NSEventModifierFlags::Shift) {
                parts.push("shift");
            }
            if flags.contains(NSEventModifierFlags::Command) {
                parts.push("cmd");
            }

            // No modifier means the key would be captured system-wide, which is
            // never what someone means.
            if parts.is_empty() {
                return std::ptr::null_mut();
            }

            let Some(key) = event
                .charactersIgnoringModifiers()
                .map(|characters| characters.to_string())
                .and_then(|text| text.chars().next())
                .map(|character| character.to_ascii_uppercase())
                .filter(|character| character.is_ascii_alphanumeric())
            else {
                return std::ptr::null_mut();
            };

            let code = if key.is_ascii_digit() {
                format!("Digit{key}")
            } else {
                format!("Key{key}")
            };

            parts.push(&code);
            *captured.borrow_mut() = Some(parts.join("+"));

            application.stopModalWithCode(SAVE);
            std::ptr::null_mut()
        })
        .copy();

        // SAFETY: removed before this function returns.
        unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block)
        }
    };

    // A nested modal session with no window of its own: it exists only to keep
    // the run loop turning until a key arrives.
    application.runModalForWindow(&button.window().expect("the button is in a window"));

    if let Some(monitor) = monitor {
        // SAFETY: the token the matching add call returned.
        unsafe { NSEvent::removeMonitor(&monitor) };
    }

    let result = captured.borrow().clone();

    if result.is_none() {
        button.setTitle(&NSString::from_str(&previous));
    }

    result
}

/// `cmd+shift+KeyS` as `⇧⌘S` — modifiers in Apple's canonical order (⌃⌥⇧⌘),
/// which is what makes it read like a system shortcut.
pub fn pretty_shortcut(raw: &str) -> String {
    let mut out = String::new();
    let lower = raw.to_lowercase();

    for (needle, symbol) in [
        ("ctrl", "⌃"),
        ("control", "⌃"),
        ("alt", "⌥"),
        ("option", "⌥"),
        ("shift", "⇧"),
        ("cmd", "⌘"),
        ("command", "⌘"),
        ("super", "⌘"),
    ] {
        if lower.split('+').any(|part| part.trim() == needle) && !out.contains(symbol) {
            out.push_str(symbol);
        }
    }

    if let Some(last) = raw.split('+').next_back() {
        let key = last
            .trim()
            .trim_start_matches("Key")
            .trim_start_matches("Digit");
        out.push_str(&key.to_uppercase());
    }

    out
}

/// Reads the controls back into a config, keeping the old value for anything
/// typed into nonsense rather than snapping to a default nobody asked for.
#[allow(clippy::too_many_arguments)]
fn collect(
    settings: &Config,
    watch_field: &NSTextField,
    picture_field: &NSTextField,
    hotkey: &str,
    opens: &NSPopUpButton,
    entries_field: &NSTextField,
    retention_field: &NSTextField,
) -> Config {
    let watch_directory = PathBuf::from(watch_field.stringValue().to_string());
    let picture_directory = PathBuf::from(picture_field.stringValue().to_string());

    // Only rewrite the bookmark when the folder actually changed: creating one
    // needs live access to the URL, which we only have just after the panel.
    let watch_bookmark = if Some(&watch_directory) == settings.watch_directory.as_ref() {
        settings.watch_bookmark.clone()
    } else {
        bookmark::create(&watch_directory).or_else(|| settings.watch_bookmark.clone())
    };

    Config {
        watch_directory: Some(watch_directory),
        picture_directory: Some(picture_directory),
        hotkey: hotkey.to_string(),
        menu_entries: entries_field
            .stringValue()
            .to_string()
            .trim()
            .parse()
            .unwrap_or(settings.menu_entries),
        retention_days: retention_field
            .stringValue()
            .to_string()
            .trim()
            .parse()
            .unwrap_or(settings.retention_days),
        gallery_hotkey: settings.gallery_hotkey.clone(),
        // Rules have no field in this window: they are edited in `config.json`,
        // and carrying them through unchanged is what stops saving Preferences
        // from erasing them.
        rules: settings.rules.clone(),
        hotkey_opens: if opens.indexOfSelectedItem() == 1 {
            config::OPENS_SEARCH.to_string()
        } else {
            config::OPENS_MENU.to_string()
        },
        onboarded: settings.onboarded,
        watch_bookmark,
    }
    .sanitized()
}

fn build_window(mtm: MainThreadMarker, height: f64) -> Retained<NSWindow> {
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, height)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };

    window.setTitle(&NSString::from_str("ShotVault Settings"));
    // AppKit releases a window when it closes unless told otherwise, and this
    // code holds its own `Retained` to it — so the default would release it
    // twice and segfault in `objc_release` the moment the red button is clicked.
    // Rust owns this window's lifetime; AppKit must not.
    // SAFETY: the opposite of the unsafe case — this hands the window's
    // lifetime to Rust, which already owns a `Retained` to it.
    unsafe { window.setReleasedWhenClosed(false) };
    window.center();

    // A fixed-size settings panel has nothing to minimise or zoom, and leaving
    // the buttons there greyed out is the sort of detail that reads as unfinished.
    for kind in [
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        if let Some(button) = window.standardWindowButton(kind) {
            button.setHidden(true);
        }
    }

    window
}

/// A right-aligned form label, the way system forms set them against controls.
fn label(mtm: MainThreadMarker, text: &str, y: f64) -> Retained<NSTextField> {
    let field = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    field.setFrame(NSRect::new(
        NSPoint::new(PADDING, y + 2.0),
        NSSize::new(LABEL_WIDTH, 18.0),
    ));
    field.setAlignment(NSTextAlignment::Right);
    field
}

fn note(mtm: MainThreadMarker, x: f64, y: f64, text: &str) -> Retained<NSTextField> {
    let field = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    field.setFrame(NSRect::new(
        NSPoint::new(x, y + 2.0),
        NSSize::new(WIDTH - x - PADDING, 16.0),
    ));
    field.setFont(Some(&NSFont::systemFontOfSize(11.0)));
    field.setTextColor(Some(&NSColor::secondaryLabelColor()));
    field
}

fn field(mtm: MainThreadMarker, y: f64, width: f64) -> Retained<NSTextField> {
    let field = NSTextField::initWithFrame(
        NSTextField::alloc(mtm),
        NSRect::new(
            NSPoint::new(CONTROL_LEFT, y),
            NSSize::new(width, FIELD_HEIGHT),
        ),
    );
    field.setFont(Some(&NSFont::systemFontOfSize(12.0)));
    field
}

fn button(mtm: MainThreadMarker, title: &str, x: f64, y: f64) -> Retained<NSButton> {
    let button = NSButton::initWithFrame(
        NSButton::alloc(mtm),
        NSRect::new(NSPoint::new(x, y), NSSize::new(BUTTON_WIDTH, BUTTON_HEIGHT)),
    );
    button.setTitle(&NSString::from_str(title));
    button.setBezelStyle(NSBezelStyle::Push);
    button
}

/// A number field with the stepper macOS puts beside one.
fn number_row(
    mtm: MainThreadMarker,
    content: &NSView,
    y: f64,
    text: &str,
    value: f64,
    minimum: f64,
    maximum: f64,
) -> (Retained<NSTextField>, Retained<NSStepper>) {
    content.addSubview(&label(mtm, text, y));

    let number = field(mtm, y, 68.0);
    number.setStringValue(&NSString::from_str(&format!("{value:.0}")));
    content.addSubview(&number);

    let stepper = NSStepper::initWithFrame(
        NSStepper::alloc(mtm),
        NSRect::new(
            NSPoint::new(CONTROL_LEFT + 72.0, y - 1.0),
            NSSize::new(17.0, 24.0),
        ),
    );
    stepper.setMinValue(minimum);
    stepper.setMaxValue(maximum);
    stepper.setIncrement(1.0);
    stepper.setDoubleValue(value);
    stepper.setValueWraps(false);

    // The stepper writes straight into the field: AppKit wires this for us, and
    // it saves a delegate class for two controls.
    unsafe {
        stepper.setTarget(Some(&number));
        stepper.setAction(Some(objc2::sel!(takeIntValueFrom:)));
    }

    content.addSubview(&stepper);

    (number, stepper)
}
