//! Opens one surface on its own, so it can be photographed without driving the
//! whole app around it.
//!
//! ```text
//! cargo run --example surface -- palette "error"
//! cargo run --example surface -- preferences
//! cargo run --example surface -- gallery
//! ```
//!
//! The palette and the preferences panel are both modal, so each of these
//! blocks until the surface is dismissed. That is what makes them capturable:
//! the window sits still on screen while another process asks the window server
//! for it. See `scripts/shots.sh`, which is the thing that actually presses the
//! shutter.

fn main() {
    #[cfg(target_os = "macos")]
    show();

    #[cfg(not(target_os = "macos"))]
    eprintln!("these surfaces are macOS only");
}

#[cfg(target_os = "macos")]
fn show() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    use shotvault::{config::Config, gallery, palette, preferences};

    let mtm = MainThreadMarker::new().expect("examples run on the main thread");
    let application = NSApplication::sharedApplication(mtm);
    // Regular rather than accessory: run from a terminal there is no status item
    // to hang off, and an accessory app cannot bring its own window forward.
    application.setActivationPolicy(NSApplicationActivationPolicy::Regular);

    let what = std::env::args().nth(1).unwrap_or_default();
    let query = std::env::args().nth(2);

    // Neutral paths rather than this machine's. The preferences panel shows
    // both folders in full, and these images get published — a real home
    // directory in one of them puts the account name on the product page.
    // A window photographed while the app is in the background draws its
    // inactive appearance — grey traffic lights, a grey default button, dimmed
    // text. Re-asserting frontmost on a tick keeps every capture showing the
    // window the way someone using it would see it.
    keep_frontmost();

    let settings = Config {
        watch_directory: Some(std::path::PathBuf::from("/Users/alex/Desktop")),
        picture_directory: Some(std::path::PathBuf::from("/Users/alex/Pictures")),
        ..Config::default()
    };

    match what.as_str() {
        "palette" => {
            if let Some(query) = query {
                type_into_app(&query);
            }
            palette::show(mtm, &settings).expect("palette opens");
        }

        "preferences" => {
            // The panel opens with the first field focused and its whole value
            // selected, which photographs as though someone had pressed ⌘A.
            // One right arrow collapses the selection to a caret.
            collapse_selection();
            preferences::show(mtm, &settings).expect("preferences open");
        }

        "gallery" => {
            let gallery = gallery::open(mtm, &settings).expect("gallery opens");
            if let Some(query) = query {
                type_into_app(&query);
            }
            poll_until_closed(gallery);
        }

        _ => {
            eprintln!("usage: surface <palette|preferences|gallery> [query]");
            std::process::exit(2);
        }
    }
}

/// Keeps this app frontmost for as long as it runs.
#[cfg(target_os = "macos")]
fn keep_frontmost() {
    use std::ptr::NonNull;

    use block2::StackBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use objc2_foundation::{NSRunLoop, NSRunLoopCommonModes, NSTimer};

    let tick = StackBlock::new(move |_timer: NonNull<NSTimer>| {
        let mtm = MainThreadMarker::new().expect("timers fire on the main thread");
        // Deprecated in favour of the cooperative `activate`, which is exactly
        // what will not do here: this has to win against whatever is in front.
        #[allow(deprecated)]
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    })
    .copy();

    // SAFETY: a repeating timer added to the main run loop, which owns it.
    // Common modes because the modal surfaces have left the default mode.
    unsafe {
        let timer = NSTimer::timerWithTimeInterval_repeats_block(0.4, true, &tick);
        NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
    }
}

/// Presses the right arrow once, shortly after the surface has opened.
#[cfg(target_os = "macos")]
fn collapse_selection() {
    use std::ptr::NonNull;

    use block2::StackBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType};
    use objc2_foundation::{NSPoint, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer};

    const KEY_RIGHT: u16 = 124;

    let tick = StackBlock::new(move |_timer: NonNull<NSTimer>| {
        let mtm = MainThreadMarker::new().expect("timers fire on the main thread");
        let text = NSString::from_str("\u{f703}");

        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::new(0.0, 0.0),
            NSEventModifierFlags::NumericPad | NSEventModifierFlags::Function,
            0.0,
            0,
            None,
            &text,
            &text,
            false,
            KEY_RIGHT,
        );

        if let Some(event) = event {
            NSApplication::sharedApplication(mtm).postEvent_atStart(&event, false);
        }
    })
    .copy();

    // SAFETY: a one-shot timer added to the main run loop, which owns it. Common
    // modes because a modal panel has left the default mode by the time it fires.
    unsafe {
        let timer = NSTimer::timerWithTimeInterval_repeats_block(0.8, false, &tick);
        NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
    }
}

/// Types `text` into whatever is frontmost, one character at a time.
///
/// Synthesised `NSEvent`s handed to `postEvent:atStart:` rather than `CGEvent`s
/// posted to the session tap: the app is delivering these to itself, so no
/// Accessibility permission is involved and nothing outside this process ever
/// sees them.
///
/// The timer goes into the *common* run loop modes. A modal session leaves the
/// default mode, and a default-mode timer would not fire once while the palette
/// is up — which is the whole window in which there is anything to type into.
#[cfg(target_os = "macos")]
fn type_into_app(text: &str) {
    use std::cell::Cell;
    use std::ptr::NonNull;
    use std::rc::Rc;

    use block2::StackBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType};
    use objc2_foundation::{NSPoint, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer};

    let letters: Vec<String> = text.chars().map(|c| c.to_string()).collect();
    let next = Rc::new(Cell::new(0usize));

    let tick = StackBlock::new(move |timer: NonNull<NSTimer>| {
        let mtm = MainThreadMarker::new().expect("timers fire on the main thread");

        let Some(letter) = letters.get(next.get()) else {
            // SAFETY: AppKit hands us the live timer for the handler's duration.
            unsafe { timer.as_ref().invalidate() };
            return;
        };
        next.set(next.get() + 1);

        let text = NSString::from_str(letter);

        // A key-down with no window and no graphics context, which is what a
        // synthesised keystroke looks like.
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                NSEventType::KeyDown,
                NSPoint::new(0.0, 0.0),
                NSEventModifierFlags::empty(),
                0.0,
                0,
                None,
                &text,
                &text,
                false,
                0,
            );

        if let Some(event) = event {
            NSApplication::sharedApplication(mtm).postEvent_atStart(&event, false);
        }
    })
    .copy();

    // SAFETY: a repeating timer added to the main run loop, which owns it.
    unsafe {
        let timer = NSTimer::timerWithTimeInterval_repeats_block(0.06, true, &tick);
        NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
    }
}

/// Runs the app until the gallery is closed, polling it the way the menu bar
/// app's own tick does.
#[cfg(target_os = "macos")]
fn poll_until_closed(gallery: shotvault::gallery::Gallery) {
    use std::rc::Rc;

    use block2::StackBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use objc2_foundation::NSTimer;

    let gallery = Rc::new(gallery);

    let tick = StackBlock::new({
        let gallery = Rc::clone(&gallery);
        move |_timer: std::ptr::NonNull<NSTimer>| {
            let mtm = MainThreadMarker::new().expect("timers fire on the main thread");
            if !gallery.is_open() {
                NSApplication::sharedApplication(mtm).terminate(None);
            }
            gallery.poll();
        }
    })
    .copy();

    // SAFETY: a repeating timer added to the main run loop, which owns it.
    unsafe {
        NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.08, true, &tick);
    }

    let mtm = MainThreadMarker::new().expect("examples run on the main thread");
    NSApplication::sharedApplication(mtm).run();
}
