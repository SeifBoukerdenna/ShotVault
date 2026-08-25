//! Demonstrates why the menu bar app's shortcuts are spotty.
//!
//! Two identical repeating timers, one scheduled the way `menubar.rs` does it and
//! one added to `NSRunLoopCommonModes`, counted while the run loop is driven in a
//! mode other than the default — which is what happens the whole time a menu is
//! being tracked, a modal panel is up, or a window is being scrolled or dragged.
//!
//! Run with `cargo run --example tickmode`.

fn main() {
    #[cfg(target_os = "macos")]
    compare();

    #[cfg(not(target_os = "macos"))]
    eprintln!("macOS only");
}

#[cfg(target_os = "macos")]
fn compare() {
    use std::cell::Cell;
    use std::rc::Rc;

    use block2::StackBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    use objc2_foundation::{NSDate, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer};

    let mtm = MainThreadMarker::new().expect("main thread");
    let application = NSApplication::sharedApplication(mtm);
    application.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let default_mode_ticks = Rc::new(Cell::new(0u32));
    let common_mode_ticks = Rc::new(Cell::new(0u32));

    // Exactly what `menubar.rs` does today.
    let scheduled = StackBlock::new({
        let count = Rc::clone(&default_mode_ticks);
        move |_t: std::ptr::NonNull<NSTimer>| count.set(count.get() + 1)
    })
    .copy();

    unsafe {
        NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.016, true, &scheduled);
    }

    // The same timer, added to the common modes.
    let common = StackBlock::new({
        let count = Rc::clone(&common_mode_ticks);
        move |_t: std::ptr::NonNull<NSTimer>| count.set(count.get() + 1)
    })
    .copy();

    unsafe {
        let timer = NSTimer::timerWithTimeInterval_repeats_block(0.016, true, &common);
        NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
    }

    // `NSModalPanelRunLoopMode` is the mode a modal session runs in, and
    // `NSEventTrackingRunLoopMode` is the one a menu is tracked in. Driving the
    // loop in either is what the app is doing whenever a menu is open or the
    // palette is up.
    let modal_mode = NSString::from_str("NSModalPanelRunLoopMode");
    let tracking_mode = NSString::from_str("NSEventTrackingRunLoopMode");

    for (name, mode) in [
        ("modal panel", &modal_mode),
        ("event tracking", &tracking_mode),
    ] {
        default_mode_ticks.set(0);
        common_mode_ticks.set(0);

        let run_loop = NSRunLoop::currentRunLoop();
        let started = std::time::Instant::now();

        while started.elapsed() < std::time::Duration::from_millis(500) {
            let slice = NSDate::dateWithTimeIntervalSinceNow(0.02);
            run_loop.runMode_beforeDate(mode, &slice);
        }

        println!(
            "{name:<16} default-mode timer fired {:>3}   common-modes timer fired {:>3}",
            default_mode_ticks.get(),
            common_mode_ticks.get()
        );
    }

    println!();
    println!("A '0' on the left is the bug: the tick that drains the hotkey queue");
    println!("does not run at all while a menu is open or a modal panel is up.");
    println!();

    drain_test(mtm);
}

/// The end-to-end shape the app actually uses: shortcuts arrive on a channel from
/// another thread, and a timer on the main thread drains it and acts.
///
/// This is the part that matters. A timer that does not fire is only a bug
/// because it is the thing draining that queue — so the check is whether a
/// "shortcut" pressed while a menu is open is acted on *then*, or sits in the
/// channel until the menu closes.
#[cfg(target_os = "macos")]
fn drain_test(_mtm: objc2::MainThreadMarker) {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::mpsc;

    use block2::StackBlock;
    use objc2_foundation::{NSDate, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer};

    for (label, common_modes) in [
        ("scheduled (the old way)", false),
        ("common modes (fixed)", true),
    ] {
        let (tx, rx) = mpsc::channel::<u32>();
        let handled = Rc::new(Cell::new(0u32));
        // `StackBlock` wants a cloneable closure, and a `Receiver` is not; an
        // `Rc` of one is. Single-threaded, so there is nothing to synchronise.
        let rx = Rc::new(rx);

        let block = StackBlock::new({
            let handled = Rc::clone(&handled);
            let rx = Rc::clone(&rx);
            move |_t: std::ptr::NonNull<NSTimer>| {
                while rx.try_recv().is_ok() {
                    handled.set(handled.get() + 1);
                }
            }
        })
        .copy();

        unsafe {
            if common_modes {
                let timer = NSTimer::timerWithTimeInterval_repeats_block(0.016, true, &block);
                NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
            } else {
                NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.016, true, &block);
            }
        }

        // Three shortcut presses while a menu is being tracked.
        std::thread::spawn(move || {
            for press in 0..3 {
                std::thread::sleep(std::time::Duration::from_millis(60));
                let _ = tx.send(press);
            }
        });

        let tracking = NSString::from_str("NSEventTrackingRunLoopMode");
        let run_loop = NSRunLoop::currentRunLoop();
        let started = std::time::Instant::now();

        while started.elapsed() < std::time::Duration::from_millis(400) {
            let slice = NSDate::dateWithTimeIntervalSinceNow(0.02);
            run_loop.runMode_beforeDate(&tracking, &slice);
        }

        println!(
            "{label:<26} shortcuts acted on while the menu was open: {} of 3",
            handled.get()
        );
    }
}
