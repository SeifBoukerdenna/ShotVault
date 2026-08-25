//! macOS menu bar app: a status item whose menu is your recent screenshots.
//!
//! Ownership is split the same way ClipVault splits it. `muda` builds and owns
//! the `NSMenu`, including the target/action wiring that turns a click into a
//! `MenuEvent` on a global channel — which saves defining an Objective-C
//! delegate class. We keep the `NSStatusItem`, because that is what the global
//! hotkey needs in order to pop the menu open, and we keep the `NSMenu` handle
//! so rows can carry thumbnails, which `muda::MenuItem` has no API for.
//!
//! Everything AppKit runs on the main thread, driven by a repeating `NSTimer`.
//! The file watcher runs on its own thread and shares nothing with AppKit but
//! the index on disk.
//!
//! This file is the app's spine: the status item, the run loop, and the timer
//! everything else hangs off. The menu's contents are in [`app`], what a menu
//! click does is in [`actions`], and the two presentation concerns — the status
//! icon and the text of a row — are in [`icons`] and [`rows`].

mod actions;
mod app;
mod icons;
mod rows;

use actions::*;
use app::*;
use icons::*;
use rows::*;

// The pieces other modules reach for: the gallery opens and copies files,
// preferences asks for a folder.
pub use actions::{choose_folder, copy_image, copy_images, open_path, prune};

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use block2::StackBlock;
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use muda::MenuEvent;
use muda::accelerator::Accelerator;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSAlert, NSApplication, NSApplicationActivationPolicy, NSStatusBar, NSVariableStatusItemLength,
};
use objc2_foundation::{NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer};

use crate::config::Config;
use crate::index::Index;
use crate::{config, gallery, lock, palette, paths, vault, watch};

/// How often the main thread checks for menu clicks and hotkey presses.
///
/// This is also the ceiling on how long either waits to be noticed, so it is set
/// to a display refresh rather than something power-thrifty: the work per tick is
/// two channel polls.
const TICK_SECONDS: f64 = 0.016;

/// Hover text on the menu bar icon.
const TOOLTIP: &str = "ShotVault";

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Runs the app until the user quits. Never returns in normal use.
pub fn run() -> Result<()> {
    // A way to ask what the app can reach from inside its own bundle, which is
    // the only place the sandbox container exists. Prints and exits.
    if std::env::var_os("SHOTVAULT_DOCTOR").is_some() {
        crate::doctor::report();
        return Ok(());
    }

    let mtm = MainThreadMarker::new().ok_or("the menu bar app must run on the main thread")?;

    // One watcher per machine. Without this, opening the app while `shotvault
    // watch` is running in a terminal means two workers racing for every
    // screenshot.
    let Some(_instance) = lock::acquire(&paths::shotvault_directory())? else {
        // Launched from the Finder there is no terminal to print to, so a bare
        // error here is a double-click that does nothing at all — no window, no
        // menu bar icon, no shortcut, and no explanation. Say it on screen.
        already_running(mtm);
        return Ok(());
    };

    let mut settings = config::load();
    onboard(mtm, &mut settings);

    let application = NSApplication::sharedApplication(mtm);
    // Accessory rather than Regular: no Dock icon, no app switcher entry. The
    // status item is the whole interface.
    application.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let status_bar = NSStatusBar::systemStatusBar();
    let status_item = status_bar.statusItemWithLength(NSVariableStatusItemLength);
    set_icon(&status_item, mtm);

    let app = Rc::new(RefCell::new(App::new(mtm, settings, status_item)?));
    app.borrow_mut().rebuild_menu()?;

    // The watcher runs off the main thread so AppKit stays responsive while a
    // screenshot is being OCR'd.
    // Bumped by the watcher on every filed screenshot; read on the tick below so
    // the menu bar icon can react the moment one lands.
    let filed = watch::FiledCount::default();
    spawn_watcher(&app.borrow().settings, Arc::clone(&filed))?;

    // Opens the palette as soon as the app is up, for screenshots and for
    // checking it dismisses without needing the shortcut to be pressed by hand.
    if std::env::var_os("SHOTVAULT_GALLERY").is_some() {
        let settings = app.borrow().settings.clone();
        // Held for the run loop's lifetime; the window is not modal, so the app
        // has to keep it alive itself.
        let gallery = gallery::open(mtm, &settings)?;
        app.borrow_mut().gallery = Some(gallery);
    }

    if std::env::var_os("SHOTVAULT_PALETTE").is_some() {
        let settings = app.borrow().settings.clone();
        match palette::show(mtm, &settings)? {
            palette::Chosen::Nothing => {}
            palette::Chosen::Open(path) => open_path(&path, false),
            palette::Chosen::Reveal(path) => open_path(&path, true),
            palette::Chosen::Copy(path) => copy_image(&path),
            // The screenshot-taking harness never picks this, and there is no
            // status item to anchor a sheet on before the app has finished
            // starting up.
            palette::Chosen::Share(_) => {}
        }
        return Ok(());
    }

    let hotkeys = GlobalHotKeyManager::new()?;

    let (palette_shortcut, gallery_shortcut) = {
        let settings = &app.borrow().settings;
        (
            register_hotkey(&hotkeys, &settings.hotkey, "search"),
            register_hotkey(&hotkeys, &settings.gallery_hotkey, "the gallery"),
        )
    };

    // Anything macOS refused goes in the menu, so a shortcut that does nothing
    // has a visible reason rather than looking like a bug in this app.
    {
        let mut app = app.borrow_mut();

        let refused: Vec<String> = [
            (palette_shortcut, app.settings.hotkey.clone()),
            (gallery_shortcut, app.settings.gallery_hotkey.clone()),
        ]
        .into_iter()
        .filter(|(registered, _)| registered.is_none())
        .map(|(_, spelling)| spelling)
        .collect();

        if !refused.is_empty() {
            app.unavailable_shortcuts = refused;
            app.rebuild_menu()?;
        }
    }

    let menu_events = MenuEvent::receiver();
    let hotkey_events = GlobalHotKeyEvent::receiver();

    // Read and written only on the main thread, inside the tick, so plain
    // `Cell`s are enough — no lock, and no atomics for state AppKit already
    // serialises for us.
    let last_filed = std::cell::Cell::new(0usize);
    let flashing_until = std::cell::Cell::new(None::<std::time::Instant>);

    // Set for as long as the tick is running, and checked on the way in.
    //
    // This is ClipVault's `if let Ok(mut state) = state.try_borrow_mut()` in a
    // different shape, and ShotVault had no equivalent at all. Anything that
    // pumps a nested run loop from inside the tick — a menu being tracked, a
    // modal panel, a window being dragged — makes the timer fire again *while
    // the tick is still on the stack*. The tick holds `RefCell` borrows of the
    // app across calls like `Gallery::poll`, so a re-entrant pass reaching
    // `borrow_mut` is not a glitch: it panics, and a panic unwinding into an
    // Objective-C callback aborts the process.
    //
    // That is the app vanishing from the menu bar mid-session, which is what
    // made the shortcuts look unreliable — they were fine, the app was gone.
    let ticking = Rc::new(std::cell::Cell::new(false));

    let tick = StackBlock::new({
        let app = Rc::clone(&app);
        let filed = Arc::clone(&filed);
        let ticking = Rc::clone(&ticking);
        move |_timer: std::ptr::NonNull<NSTimer>| {
            // Deciding and doing are deliberately separate. Opening the palette
            // or the preferences panel runs a modal session, which keeps pumping
            // the run loop — so this timer fires again while one is up. Holding a
            // `RefCell` borrow across that is an immediate panic, so every borrow
            // is dropped before anything modal starts.
            // Re-entered from a nested run loop while the outer tick is still
            // on the stack. Touch nothing it might be holding.
            //
            // The queues are still drained, so a key pressed while the palette
            // is up does not sit there and fire the moment it closes — a press
            // then is about the thing already open, not a request to stack
            // another one on top.
            if ticking.get() {
                while menu_events.try_recv().is_ok() {}
                while hotkey_events.try_recv().is_ok() {}
                return;
            }

            // Cleared however this tick ends, including by an early return or a
            // panic. Left set, it would freeze the app: every later tick would
            // mistake itself for a re-entrant one and do nothing.
            ticking.set(true);
            let _guard = TickGuard(&ticking);

            let mut planned = Vec::new();

            while let Ok(event) = menu_events.try_recv() {
                planned.push(app.borrow().plan(&event.id));
            }

            while let Ok(event) = hotkey_events.try_recv() {
                if event.state != HotKeyState::Pressed {
                    continue;
                }

                if Some(event.id) == gallery_shortcut {
                    planned.push(Action::Gallery);
                } else if Some(event.id) == palette_shortcut {
                    // Which surface the shortcut opens is the user's choice, the
                    // same way ClipVault's is: the menu is the quicker glance,
                    // search is the quicker find.
                    let opens_menu = app.borrow().settings.hotkey_opens == config::OPENS_MENU;
                    planned.push(if opens_menu {
                        Action::Menu
                    } else {
                        Action::Palette
                    });
                }
            }

            // Holding a shortcut down repeats it, and each repeat is a separate
            // event. Without collapsing them, letting go after half a second
            // opens the gallery once for every repeat that queued up. ClipVault
            // words this as "drain first, open once".
            //
            // Order is preserved and only exact repeats are dropped, so a menu
            // click and a shortcut asking for different things both still happen.
            planned.dedup();

            for action in planned {
                // A global shortcut fires while the status menu is open too, now
                // that the tick runs during menu tracking. Without this the menu
                // stays up and the window it just opened appears behind it —
                // which reads as the shortcut having done nothing.
                //
                // Not for `Menu` itself, whose whole job is to open that menu.
                if !matches!(action, Action::Menu) {
                    dismiss_menu(&app);
                }

                if let Err(error) = perform(&app, action) {
                    eprintln!("shotvault-menubar: {error}");
                }
            }

            // A screenshot landed while we were away. The count only ever grows,
            // so comparing against the last seen value catches a burst as one
            // flash rather than missing all but the last.
            let landed = filed.load(std::sync::atomic::Ordering::Acquire);
            if landed != last_filed.get() {
                last_filed.set(landed);
                flash_icon(&app);

                // Pushed forward on every capture, so a burst holds the filled
                // icon until the last one lands rather than reverting under the
                // next.
                flashing_until.set(Some(
                    std::time::Instant::now() + std::time::Duration::from_secs_f64(FLASH_SECONDS),
                ));
            }

            if let Some(until) = flashing_until.get()
                && std::time::Instant::now() >= until
            {
                flashing_until.set(None);
                let app = app.borrow();
                draw_icon(&app.status_item, app.mtm, ICON_SYMBOL);
            }

            // The gallery's search field has no delegate — declaring an
            // Objective-C class for one callback is not worth it — so it is read
            // here instead. At this tick rate typing feels immediate.
            let closed = {
                let app = app.borrow();
                match app.gallery.as_ref() {
                    Some(gallery) if gallery.is_open() => {
                        gallery.poll();
                        false
                    }
                    Some(_) => true,
                    None => false,
                }
            };

            // Dropping it releases the window and unhooks its event monitor,
            // which would otherwise keep hit-testing cells that are gone.
            if closed {
                app.borrow_mut().gallery = None;
            }
        }
    })
    .copy();

    // Added to the *common* modes rather than scheduled, and this is the whole
    // reason the shortcuts were unreliable.
    //
    // `scheduledTimerWithTimeInterval:` installs a timer in `NSDefaultRunLoopMode`
    // alone. The run loop leaves that mode for the entire time a menu is being
    // tracked, a modal panel is up, or a window is being scrolled, dragged or
    // resized — and a default-mode timer does not fire once during any of it.
    // Since this tick is the only thing that drains the global-hotkey queue and
    // acts on it, every shortcut pressed in those windows did nothing, then all
    // of them fired at once when the mode ended.
    //
    // `NSRunLoopCommonModes` is the union that includes tracking and modal, so
    // the tick keeps running throughout. Measured with `cargo run --example
    // tickmode`: 0 ticks against 31 over half a second in either mode.
    //
    // SAFETY: a repeating timer added to the main run loop, which owns it and
    // outlives this function.
    unsafe {
        let timer = NSTimer::timerWithTimeInterval_repeats_block(TICK_SECONDS, true, &tick);
        NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
    }

    application.run();
    Ok(())
}

/// A plain modal message.
fn alert(mtm: MainThreadMarker, title: &str, body: &str) {
    let application = NSApplication::sharedApplication(mtm);
    application.activate();

    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(body));
    alert.runModal();
}

/// Explains, once, why a fresh install may be watching nothing.
///
/// There is no way to reach the screenshot folder until the user picks it, so
/// without this the first launch is an app that appears to do nothing at all.
fn onboard(mtm: MainThreadMarker, settings: &mut Config) {
    if settings.onboarded {
        return;
    }

    let watching = settings.effective_watch_directory();
    let reachable = std::fs::read_dir(&watching).is_ok();

    let body = if reachable {
        format!(
            "ShotVault is watching {}.\n\nTake a screenshot and it will be renamed \
             after the app you took it from, filed under Pictures, and read for text \
             so you can search it. Press ⇧⌘S to search.",
            watching.display()
        )
    } else {
        format!(
            "ShotVault needs permission to watch {}.\n\nOpen Preferences and choose \
             that folder — macOS only grants access to a folder you pick yourself. \
             Until then nothing will be filed.",
            watching.display()
        )
    };

    alert(mtm, "Welcome to ShotVault", &body);

    settings.onboarded = true;
    if let Err(error) = config::save(settings) {
        eprintln!("shotvault-menubar: could not record first run: {error}");
    }
}

/// Tells the user why a second launch did nothing.
fn already_running(mtm: MainThreadMarker) {
    let application = NSApplication::sharedApplication(mtm);
    application.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    application.activate();

    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str("ShotVault is already running"));
    alert.setInformativeText(&NSString::from_str(
        "Look for the camera icon in the menu bar. Only one copy can watch the \
         screenshot folder at a time — two would race for every capture.",
    ));
    alert.runModal();
}

/// Starts the file watcher on its own thread.
///
/// Failures here are reported rather than fatal: a menu that lists what is
/// already indexed is still useful, and telling the user why nothing new is
/// arriving beats refusing to launch.
fn spawn_watcher(settings: &Config, filed: watch::FiledCount) -> Result<()> {
    let watch_directory = settings.effective_watch_directory();
    let picture_directory = settings.effective_picture_directory();
    let rules = settings.rules.clone();

    if !watch_directory.is_dir() {
        eprintln!(
            "shotvault-menubar: {} is not a folder; nothing will be filed until one is chosen",
            watch_directory.display()
        );
        return Ok(());
    }

    std::thread::spawn(move || {
        if let Err(error) = watch_forever(&watch_directory, &picture_directory, rules, filed) {
            eprintln!("shotvault-menubar: the watcher stopped: {error}");
        }
    });

    Ok(())
}

fn watch_forever(
    watch_directory: &std::path::Path,
    picture_directory: &std::path::Path,
    rules: Vec<crate::rules::Rule>,
    filed: watch::FiledCount,
) -> Result<()> {
    use notify::{RecursiveMode, Watcher};

    let (event_tx, event_rx) = std::sync::mpsc::channel();
    let mut watcher = notify::recommended_watcher(event_tx)?;

    let vault = Arc::new(vault::Vault::new(picture_directory.to_path_buf(), rules)?);
    let index = Arc::new(Index::open(paths::shotvault_directory())?);

    watcher.watch(watch_directory, RecursiveMode::NonRecursive)?;

    // Blocks until the channel closes, which only happens if the watcher is
    // dropped — so it is kept alive by staying in scope here.
    watch::run(vault, index, event_rx, filed);
    Ok(())
}

/// Clears the re-entrancy flag however the tick ends.
///
/// A bare `set(false)` at the bottom is wrong on two counts: an early return
/// skips it, and so does a panic. Either leaves the flag stuck on, and from then
/// on every tick mistakes itself for a re-entrant one and returns immediately —
/// a menu bar app that is running, visible, and completely inert.
struct TickGuard<'a>(&'a std::cell::Cell<bool>);

impl Drop for TickGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// Closes the status item's menu if it is open.
///
/// The borrow is scoped tightly: `cancelTracking` ends a tracking session that
/// this tick is running inside, and the tick must not be holding the app when
/// control returns to it.
fn dismiss_menu(app: &Rc<RefCell<App>>) {
    let menu = {
        let app = app.borrow();
        app.status_item.menu(app.mtm)
    };

    if let Some(menu) = menu {
        menu.cancelTracking();
    }
}

/// The menu accelerator for a shortcut spelled the way the config spells it.
///
/// `muda` and `global-hotkey` accept the same spelling, so one string in the
/// config can drive both the key macOS listens for globally and the key drawn
/// against the menu item — which is what keeps the two from drifting apart and
/// advertising a shortcut that does not exist.
///
/// `None` for anything unparseable, so a hand-edited config costs the label and
/// not the item.
fn accelerator_for(spelling: &str) -> Option<Accelerator> {
    spelling.parse::<Accelerator>().ok()
}

/// Registers one shortcut, reporting rather than failing if it is unparseable or
/// already taken by another app.
///
/// Returns the id the manager will report when it fires, so the caller can tell
/// which shortcut was pressed.
fn register_hotkey(manager: &GlobalHotKeyManager, spelling: &str, what: &str) -> Option<u32> {
    let hotkey = match spelling.parse::<HotKey>() {
        Ok(hotkey) => hotkey,
        Err(error) => {
            eprintln!("shotvault-menubar: {spelling} is not a shortcut I understand: {error}");
            return None;
        }
    };

    match manager.register(hotkey) {
        Ok(()) => Some(hotkey.id()),
        Err(error) => {
            eprintln!("shotvault-menubar: could not register {spelling} for {what}: {error}");
            None
        }
    }
}
