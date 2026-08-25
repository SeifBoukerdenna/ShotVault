//! Reports what macOS actually does with ShotVault's global shortcuts.
//!
//! Registers the same two shortcuts the menu bar app registers, from the same
//! config, then prints every event that arrives. If a press produces no line
//! here, the shortcut never reached the process and the problem is registration
//! or a conflict — not anything the app does with the event afterwards.
//!
//!   cargo run --example hotkeydiag

fn main() {
    #[cfg(target_os = "macos")]
    diagnose();

    #[cfg(not(target_os = "macos"))]
    eprintln!("macOS only");
}

#[cfg(target_os = "macos")]
fn diagnose() {
    use std::ptr::NonNull;

    use block2::StackBlock;
    use global_hotkey::hotkey::HotKey;
    use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    use objc2_foundation::{NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer};
    use shotvault::config;

    let mtm = MainThreadMarker::new().expect("main thread");
    let application = NSApplication::sharedApplication(mtm);
    application.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let settings = config::load();

    println!("config hotkey        = {:?}", settings.hotkey);
    println!("config gallery_hotkey= {:?}", settings.gallery_hotkey);
    println!("hotkey_opens         = {:?}", settings.hotkey_opens);
    println!();

    let manager = match GlobalHotKeyManager::new() {
        Ok(manager) => manager,
        Err(error) => {
            println!("FATAL: could not create the hotkey manager: {error}");
            return;
        }
    };

    let mut registered = Vec::new();

    for (label, spelling) in [
        ("search  ", settings.hotkey.as_str()),
        ("gallery ", settings.gallery_hotkey.as_str()),
    ] {
        match spelling.parse::<HotKey>() {
            Ok(hotkey) => match manager.register(hotkey) {
                Ok(()) => {
                    println!("{label} {spelling:<20} registered  id={}", hotkey.id());
                    registered.push((label, hotkey.id()));
                }
                Err(error) => println!("{label} {spelling:<20} REFUSED: {error}"),
            },
            Err(error) => println!("{label} {spelling:<20} UNPARSEABLE: {error}"),
        }
    }

    println!();
    println!("Now press each shortcut a few times. Every event will print below.");
    println!("Listening for 40 seconds, then exiting on its own.");
    println!();

    let started = std::time::Instant::now();
    let receiver = GlobalHotKeyEvent::receiver();

    let block = StackBlock::new(move |_: NonNull<NSTimer>| {
        while let Ok(event) = receiver.try_recv() {
            let which = registered
                .iter()
                .find(|(_, id)| *id == event.id)
                .map(|(label, _)| *label)
                .unwrap_or("UNKNOWN ");

            println!(
                "  [{:>5.1}s] event id={} state={:?}  -> {which}",
                started.elapsed().as_secs_f64(),
                event.id,
                event.state
            );

            if event.state == HotKeyState::Pressed {
                println!("           ^ this is the press the app would act on");
            }
        }

        if started.elapsed() > std::time::Duration::from_secs(40) {
            println!();
            println!("done listening");
            std::process::exit(0);
        }
    })
    .copy();

    // Common modes, matching the app.
    unsafe {
        let timer = NSTimer::timerWithTimeInterval_repeats_block(0.05, true, &block);
        NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
    }

    // Keeps the manager alive for the whole run; dropping it unregisters.
    let _manager = manager;
    let _ = NSString::from_str("keep AppKit linked");

    application.run();
}
