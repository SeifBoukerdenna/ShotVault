//! Opens the gallery on its own, with no menu bar app around it.
//!
//! The gallery is the one window that cannot be reached from the CLI, which
//! makes looking at a layout change mean building, signing, installing and
//! pressing a shortcut. This shows it in a couple of seconds instead.
//!
//! Run with `cargo run --example gallery`, or
//! `cargo run --example gallery -- shot.png` to draw one frame to a file and
//! quit — which is how a layout change gets looked at without a screen
//! recording permission.

fn main() {
    #[cfg(target_os = "macos")]
    show();

    #[cfg(not(target_os = "macos"))]
    eprintln!("the gallery is macOS only");
}

#[cfg(target_os = "macos")]
fn show() {
    use std::rc::Rc;

    use block2::StackBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    use objc2_foundation::{NSRunLoop, NSRunLoopCommonModes, NSTimer};
    use shotvault::{config::Config, gallery};

    let mtm = MainThreadMarker::new().expect("examples run on the main thread");
    let application = NSApplication::sharedApplication(mtm);
    // Regular rather than accessory: run from a terminal there is no status item
    // to hang off, and an accessory app with no windows left would sit invisible.
    application.setActivationPolicy(NSApplicationActivationPolicy::Regular);

    let gallery = Rc::new(gallery::open(mtm, &Config::default()).expect("gallery opens"));

    // The window has no delegates; everything it reacts to is read on a tick,
    // exactly as the menu bar app does it.
    let tick = StackBlock::new({
        let gallery = Rc::clone(&gallery);
        move |_timer: std::ptr::NonNull<NSTimer>| {
            if !gallery.is_open() {
                NSApplication::sharedApplication(
                    MainThreadMarker::new().expect("timers fire on the main thread"),
                )
                .terminate(None);
            }
            gallery.poll();
        }
    })
    .copy();

    // Common modes, for the same reason `menubar.rs` uses them: a default-mode
    // timer stops dead while the window is being scrolled, dragged or resized,
    // and this tick is what reads the search field.
    unsafe {
        let timer = NSTimer::timerWithTimeInterval_repeats_block(0.1, true, &tick);
        NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
    }

    if let Some(destination) = std::env::args().nth(1) {
        // One pass of the run loop has to happen before the window has anything
        // in its backing store to copy.
        let shot = StackBlock::new({
            let gallery = Rc::clone(&gallery);
            move |_timer: std::ptr::NonNull<NSTimer>| {
                gallery.write_png(&destination);
                NSApplication::sharedApplication(
                    MainThreadMarker::new().expect("timers fire on the main thread"),
                )
                .terminate(None);
            }
        })
        .copy();

        unsafe {
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.5, false, &shot);
        }
    }

    application.run();
}
