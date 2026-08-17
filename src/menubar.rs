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

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use block2::StackBlock;
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use muda::accelerator::{Accelerator, Code, Modifiers};
use muda::{
    CheckMenuItem, ContextMenu, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu,
};
use objc2::ClassType;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{
    NSAlert, NSApplication, NSApplicationActivationPolicy, NSEventModifierFlags, NSImage, NSMenu,
    NSMenuItem, NSOpenPanel, NSPasteboard, NSPasteboardWriting, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{
    NSArray, NSRunLoop, NSRunLoopCommonModes, NSSize, NSString, NSTimer, NSURL,
};

use crate::config::Config;
use crate::index::{Index, IndexEntry};
use crate::{
    config, display, gallery, index, lock, login, native, palette, paths, preferences, query,
    retention, reveal, vault, watch,
};

/// How often the main thread checks for menu clicks and hotkey presses.
///
/// This is also the ceiling on how long either waits to be noticed, so it is set
/// to a display refresh rather than something power-thrifty: the work per tick is
/// two channel polls.
const TICK_SECONDS: f64 = 0.016;

/// The SF Symbol drawn in the menu bar, with a fallback for older macOS.
const ICON_SYMBOL: &str = "camera.viewfinder";

/// Shown for a moment each time a screenshot is filed.
///
/// The filled counterpart of the resting symbol, so the shape does not change —
/// only its weight. An icon that swapped to a different glyph would read as a
/// different app for a second, which is exactly the wrong signal.
const ICON_SYMBOL_FILED: &str = "camera.metering.matrix";

/// How long the filled icon stays up.
///
/// Long enough to be seen out of the corner of an eye, short enough that a burst
/// of screenshots does not leave the menu bar flickering.
const FLASH_SECONDS: f64 = 0.9;
const ICON_FALLBACK: &str = "📸";

/// Hover text on the menu bar icon.
const TOOLTIP: &str = "ShotVault";

/// Thumbnails are sized to the system's menu item metrics: tall enough to make
/// out the shape of a window, short enough not to stretch the row.
const THUMBNAIL_WIDTH: f64 = 44.0;
const THUMBNAIL_HEIGHT: f64 = 28.0;

/// Preview width inside the menu — narrower than the terminal's, since a menu
/// that stretches across the screen is unusable.
const MENU_PREVIEW_WIDTH: usize = 52;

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

/// Draws the menu bar glyph, falling back to an emoji where the symbol is absent.
fn set_icon(status_item: &NSStatusItem, mtm: MainThreadMarker) {
    draw_icon(status_item, mtm, ICON_SYMBOL);
}

/// Puts one SF Symbol on the status item's button.
fn draw_icon(status_item: &NSStatusItem, mtm: MainThreadMarker, name: &str) {
    let Some(button) = status_item.button(mtm) else {
        return;
    };

    button.setToolTip(Some(&NSString::from_str(TOOLTIP)));

    let symbol = {
        NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(name),
            Some(&NSString::from_str(TOOLTIP)),
        )
    };

    match symbol {
        Some(image) => {
            // Template images follow the menu bar's light/dark appearance.
            image.setTemplate(true);
            button.setImage(Some(&image));
        }
        None => button.setTitle(&NSString::from_str(ICON_FALLBACK)),
    }
}

/// Swaps the status item to the filled icon and notes when to swap back.
///
/// The revert is left to the tick rather than scheduled with its own timer: the
/// tick is already running, and a timer per screenshot would mean a burst of
/// captures racing each other to restore the icon.
fn flash_icon(app: &Rc<RefCell<App>>) {
    let app = app.borrow();
    draw_icon(&app.status_item, app.mtm, ICON_SYMBOL_FILED);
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

/// What a click or a keypress asked for.
///
/// Menu handling returns one of these rather than acting directly, so the
/// caller can drop its borrow of the app before anything opens a modal window.
/// The ⌘-digit key equivalent for a row, or `None` past the ninth.
fn digit_key_equivalent(number: usize) -> Option<&'static str> {
    match number {
        1 => Some("1"),
        2 => Some("2"),
        3 => Some("3"),
        4 => Some("4"),
        5 => Some("5"),
        6 => Some("6"),
        7 => Some("7"),
        8 => Some("8"),
        9 => Some("9"),
        _ => None,
    }
}

#[derive(PartialEq)]
enum Action {
    Nothing,
    /// Drop the status item's menu, the way clicking the icon does.
    Menu,
    Palette,
    Gallery,
    Preferences,
    Rebuild,
    ToggleLogin,
    Open(PathBuf),
    Reveal(PathBuf),
    Copy(PathBuf),
    /// Hand one screenshot to the system share sheet.
    Share(PathBuf),
    /// Set one entry's pin to a given state, named by id rather than by
    /// position: the menu is rebuilt after every change, so a row index would be
    /// stale by the time the action ran.
    Pin(uuid::Uuid, bool),
    /// Write the HTML report and open it.
    Stats,
    /// The standard About panel.
    About,
}

/// Carries out an action, re-borrowing the app only for the parts that need it.
fn perform(app: &Rc<RefCell<App>>, action: Action) -> Result<()> {
    match action {
        Action::Nothing => Ok(()),

        Action::Menu => {
            // Clicking the button is what makes a status item drop its menu;
            // there is no API to open one directly.
            //
            // The borrow is taken and released here, deliberately, because
            // `performClick` does not return until the menu closes — and for that
            // whole time the tick keeps firing and wants the app itself. Leaving
            // a `Ref` alive across it would turn opening the menu into an abort.
            let button = {
                let app = app.borrow();
                app.status_item.button(app.mtm)
            };

            if let Some(button) = button {
                // SAFETY: main thread, where AppKit requires all UI work.
                unsafe { button.performClick(None) };
            }
            Ok(())
        }

        Action::Open(path) => {
            open_path(&path, false);
            Ok(())
        }

        Action::Reveal(path) => {
            open_path(&path, true);
            Ok(())
        }

        Action::Copy(path) => {
            copy_image(&path);
            native::tap();
            Ok(())
        }

        Action::Share(path) => {
            let (mtm, button) = {
                let app = app.borrow();
                (app.mtm, app.status_item.button(app.mtm))
            };

            // Anchored on the status item's own button, so the sheet drops from
            // the menu bar icon the way a system share sheet does. Without a
            // button there is nothing on screen to hang it off, and showing it
            // somewhere arbitrary is worse than not showing it.
            let Some(button) = button else {
                return Ok(());
            };

            // Activated first: an accessory app is not frontmost while its menu
            // is closing, and a share sheet from a background app opens behind
            // whatever the user is looking at.
            NSApplication::sharedApplication(mtm).activate();
            native::share(&[&path], &button, button.bounds());

            Ok(())
        }

        Action::Pin(id, pinned) => {
            let index = Index::open(paths::shotvault_directory())?;
            index.update(id, move |entry| entry.pinned = pinned)?;

            native::tap();
            app.borrow_mut().rebuild_menu()
        }

        Action::Stats => {
            let index = Index::open(paths::shotvault_directory())?;
            let entries = index.entries()?;

            if entries.is_empty() {
                let mtm = app.borrow().mtm;
                alert(
                    mtm,
                    "Nothing to report yet",
                    "Take a screenshot and ShotVault will start keeping count.",
                );
                return Ok(());
            }

            // Beside the index rather than in a temp directory, so it is
            // somewhere findable and gets overwritten rather than accumulating.
            let path = paths::shotvault_directory().join("report.html");
            std::fs::write(&path, crate::stats::to_html(&entries))?;
            reveal::open(&path);

            Ok(())
        }

        Action::About => {
            let mtm = app.borrow().mtm;
            native::about(mtm);
            Ok(())
        }

        Action::Gallery => {
            // Already open: bring it forward rather than stacking a second copy.
            if let Some(gallery) = app.borrow().gallery.as_ref() {
                gallery.present();
                return Ok(());
            }

            let (mtm, settings) = {
                let app = app.borrow();
                (app.mtm, app.settings.clone())
            };

            let gallery = gallery::open(mtm, &settings)?;
            app.borrow_mut().gallery = Some(gallery);

            Ok(())
        }

        Action::Palette => {
            // Cloned out so no borrow is live while the palette is up.
            let (mtm, settings) = {
                let app = app.borrow();
                (app.mtm, app.settings.clone())
            };

            // The palette only decides; acting happens after the modal session
            // has ended, so the Finder comes forward over a palette that is
            // already gone.
            match palette::show(mtm, &settings)? {
                palette::Chosen::Nothing => {}
                palette::Chosen::Open(path) => open_path(&path, false),
                palette::Chosen::Reveal(path) => open_path(&path, true),
                palette::Chosen::Copy(path) => {
                    copy_image(&path);
                    native::tap();
                }
                // Routed back through `perform` rather than handled here, so the
                // share sheet is anchored on the status item exactly as it is
                // when the menu asks for it.
                palette::Chosen::Share(path) => return perform(app, Action::Share(path)),
            }

            Ok(())
        }

        Action::Preferences => {
            let (mtm, settings) = {
                let app = app.borrow();
                (app.mtm, app.settings.clone())
            };

            let Some(updated) = preferences::show(mtm, &settings)? else {
                return Ok(());
            };

            config::save(&updated)?;

            let mut app = app.borrow_mut();
            app.settings = updated;
            app.rebuild_menu()
        }

        Action::Rebuild => app.borrow_mut().rebuild_index(),

        Action::ToggleLogin => {
            let wanted = !login::enabled();

            if let Err(error) = login::set(wanted) {
                let mtm = app.borrow().mtm;
                alert(
                    mtm,
                    "Could not change the login item",
                    &format!(
                        "{error}\n\nThis usually means ShotVault is being run from a \
                         build directory. Move it to your Applications folder and try again."
                    ),
                );
            }

            // Rebuilt either way: the tick must show what macOS actually thinks,
            // not what we asked for.
            app.borrow_mut().rebuild_menu()
        }
    }
}

/// One row of the menu, and the screenshot behind it.
struct Row {
    entry: IndexEntry,
    open: MenuId,
    reveal: MenuId,
    copy: MenuId,
    share: MenuId,
    pin: MenuId,
}

/// The live state of the menu bar app.
struct App {
    mtm: MainThreadMarker,
    settings: Config,
    status_item: Retained<NSStatusItem>,
    menu: Menu,
    ns_menu: Option<Retained<NSMenu>>,
    rows: Vec<Row>,
    /// The gallery, while it is open. Not modal, so the app owns its lifetime.
    gallery: Option<gallery::Gallery>,
    search_item: MenuId,
    gallery_item: MenuId,
    rebuild_item: MenuId,
    folder_item: MenuId,
    preferences_item: MenuId,
    login_item: MenuId,
    stats_item: MenuId,
    about_item: MenuId,
    /// Shortcuts macOS refused to register, spelled as the user wrote them.
    ///
    /// A global shortcut is first-come-first-served across the whole machine, so
    /// another app holding one is an ordinary thing that happens — and the only
    /// symptom is a key that does nothing. Carried here so the menu can say which
    /// one, rather than leaving the user to conclude the app is broken.
    unavailable_shortcuts: Vec<String>,
}

impl App {
    fn new(
        mtm: MainThreadMarker,
        settings: Config,
        status_item: Retained<NSStatusItem>,
    ) -> Result<Self> {
        Ok(Self {
            mtm,
            settings,
            status_item,
            menu: Menu::new(),
            ns_menu: None,
            rows: Vec::new(),
            gallery: None,
            search_item: MenuId::new("search"),
            gallery_item: MenuId::new("gallery"),
            rebuild_item: MenuId::new("rebuild"),
            folder_item: MenuId::new("folder"),
            preferences_item: MenuId::new("preferences"),
            login_item: MenuId::new("login"),
            stats_item: MenuId::new("stats"),
            about_item: MenuId::new("about"),
            unavailable_shortcuts: Vec::new(),
        })
    }

    /// Rebuilds the menu from the index.
    ///
    /// Cheaper than it looks and done on every open: the index is a few hundred
    /// lines of JSON, and rebuilding is what keeps the menu honest about
    /// screenshots filed since it was last shown.
    fn rebuild_menu(&mut self) -> Result<()> {
        let index = Index::open(paths::shotvault_directory())?;
        let recent = query::list(
            self.settings.menu_entries,
            &query::Filter::default(),
            &index,
        )?;

        let menu = Menu::new();
        self.rows.clear();

        // Where the screenshot rows begin, once any heading is in front of them.
        let mut first_row_index = 0usize;

        if recent.is_empty() {
            let empty = MenuItem::new("No screenshots yet", false, None);
            menu.append(&empty)?;
        } else {
            // A quiet header, disabled so it cannot be clicked, giving the list
            // a heading the way system menus do.
            let heading = MenuItem::new(
                format!("Recent — {} indexed", index.entries()?.len()),
                false,
                None,
            );
            menu.append(&heading)?;
            menu.append(&PredefinedMenuItem::separator())?;

            // The rows no longer start at index 0, and the thumbnails below are
            // set by position.
            first_row_index = 2;
        }

        let two_lines = supports_subtitles();

        for (number, entry) in recent {
            let submenu = Submenu::new(row_title(number, &entry, two_lines), true);

            // Accelerators on the submenu items rather than the row, so the
            // same three keys mean the same three things on whichever row is
            // highlighted — matching how the palette's footer reads.
            let open = MenuItem::new("Open", true, None);
            let reveal = MenuItem::new("Reveal in Finder", true, None);
            let copy = MenuItem::new("Copy Image", true, None);
            let share = MenuItem::new("Share…", true, None);
            // Reads as what the item will do, not as the state it is in — the
            // convention every system menu follows for a verb that toggles.
            let pin = MenuItem::new(if entry.pinned { "Unpin" } else { "Pin" }, true, None);

            submenu.append(&open)?;
            submenu.append(&reveal)?;
            submenu.append(&PredefinedMenuItem::separator())?;
            submenu.append(&copy)?;
            submenu.append(&share)?;
            submenu.append(&PredefinedMenuItem::separator())?;
            submenu.append(&pin)?;
            menu.append(&submenu)?;

            self.rows.push(Row {
                entry,
                open: open.id().clone(),
                reveal: reveal.id().clone(),
                copy: copy.id().clone(),
                share: share.id().clone(),
                pin: pin.id().clone(),
            });
        }

        menu.append(&PredefinedMenuItem::separator())?;

        // Deliberately NOT the globally registered shortcuts. A Carbon global
        // hotkey is handled before AppKit's menu tracking ever sees the key, so
        // an item whose accelerator is also global does nothing while the menu
        // is open — the press is swallowed and acts only after the menu closes.
        // Giving the items their own keys lets AppKit handle them natively:
        // the menu closes itself and the action runs immediately.
        // An item advertises the shortcut that actually opens it.
        //
        // These used to be ⌘F and ⌘L unconditionally, which is where most of the
        // "the shortcuts are unreliable" feeling came from: a *menu* accelerator
        // only fires while its menu is open, so a key learned from the menu did
        // nothing everywhere else — indistinguishable from a shortcut that works
        // only sometimes.
        //
        // The gallery has a real global shortcut, so the item shows that one and
        // it works from anywhere. The search item shows the global shortcut only
        // when the main one is set to open search; when it is set to open the
        // menu, search has no global key and ⌘F is the honest answer, since the
        // menu is necessarily open at the moment you can read it.
        let search = MenuItem::with_id(
            self.search_item.clone(),
            "Search…",
            true,
            if self.settings.hotkey_opens == config::OPENS_SEARCH {
                accelerator_for(&self.settings.hotkey)
            } else {
                None
            }
            .or_else(|| Some(Accelerator::new(Some(Modifiers::SUPER), Code::KeyF))),
        );
        let gallery = MenuItem::with_id(
            self.gallery_item.clone(),
            "All Screenshots…",
            true,
            accelerator_for(&self.settings.gallery_hotkey)
                .or_else(|| Some(Accelerator::new(Some(Modifiers::SUPER), Code::KeyL))),
        );
        let folder = MenuItem::with_id(self.folder_item.clone(), "Open Vault Folder", true, None);
        let rebuild = MenuItem::with_id(self.rebuild_item.clone(), "Rebuild Index", true, None);
        let preferences = MenuItem::with_id(
            self.preferences_item.clone(),
            "Preferences…",
            true,
            Some(Accelerator::new(Some(Modifiers::SUPER), Code::Comma)),
        );

        let stats = MenuItem::with_id(self.stats_item.clone(), "Statistics…", true, None);

        menu.append(&search)?;
        menu.append(&gallery)?;
        menu.append(&folder)?;
        menu.append(&stats)?;
        menu.append(&rebuild)?;
        menu.append(&preferences)?;

        // A checkbox rather than a preference, because it is a system setting
        // the user can also change in Settings › General › Login Items — and the
        // tick has to reflect whatever it says there, not what we last wrote.
        let start_at_login = CheckMenuItem::with_id(
            self.login_item.clone(),
            "Launch at Login",
            true,
            login::enabled(),
            None,
        );
        menu.append(&start_at_login)?;

        menu.append(&PredefinedMenuItem::separator())?;

        // Disabled, so it reads as a status line rather than something to click.
        for shortcut in &self.unavailable_shortcuts {
            let warning = MenuItem::new(
                format!("⚠︎ {shortcut} is in use by another app"),
                false,
                None,
            );
            menu.append(&warning)?;
        }

        let about = MenuItem::with_id(self.about_item.clone(), "About ShotVault", true, None);
        menu.append(&about)?;
        menu.append(&PredefinedMenuItem::quit(Some("Quit ShotVault")))?;

        // Hand the NSMenu to the status item, and keep it so thumbnails can be
        // set on the rows afterwards.
        let ns_menu = unsafe { Retained::from_raw(menu.ns_menu() as *mut NSMenu) }
            .ok_or("muda produced no NSMenu")?;

        self.status_item.setMenu(Some(&ns_menu));

        for (position, row) in self.rows.iter().enumerate() {
            let Some(item) = ns_menu.itemAtIndex((first_row_index + position) as isize) else {
                continue;
            };

            if let Some(thumbnail) = thumbnail(&row.entry.current_path) {
                item.setImage(Some(&thumbnail));
            }

            // ⌘1–⌘9 on the first nine rows, the same place Safari stops
            // numbering tabs. Set on the NSMenuItem because muda's Submenu
            // carries no accelerator of its own, and AppKit draws them
            // right-aligned — which is most of what makes a menu read as a
            // system menu rather than a list of strings.
            if let Some(digit) = digit_key_equivalent(position + 1) {
                item.setKeyEquivalent(&NSString::from_str(digit));
                item.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
            }

            if two_lines {
                // SAFETY: guarded by `supports_subtitles`, which asks the class
                // whether the selector exists before any of this runs.
                unsafe {
                    let subtitle = NSString::from_str(&row_subtitle(&row.entry));
                    let _: () = objc2::msg_send![&*item, setSubtitle: &*subtitle];
                }
            }
        }

        self.ns_menu = Some(ns_menu);
        self.menu = menu;

        Ok(())
    }

    /// Works out what a click on `id` is asking for, without doing it.
    ///
    /// Deciding and doing are separate so the caller can drop its borrow of the
    /// app before anything opens a modal window — see [`perform`].
    fn plan(&self, id: &MenuId) -> Action {
        if let Some(row) = self.rows.iter().find(|row| row.open == id) {
            return Action::Open(row.entry.current_path.clone());
        }

        if let Some(row) = self.rows.iter().find(|row| row.reveal == id) {
            return Action::Reveal(row.entry.current_path.clone());
        }

        if let Some(row) = self.rows.iter().find(|row| row.copy == id) {
            return Action::Copy(row.entry.current_path.clone());
        }

        if let Some(row) = self.rows.iter().find(|row| row.share == id) {
            return Action::Share(row.entry.current_path.clone());
        }

        if let Some(row) = self.rows.iter().find(|row| row.pin == id) {
            return Action::Pin(row.entry.id, !row.entry.pinned);
        }

        if id == &self.search_item {
            return Action::Palette;
        }

        if id == &self.gallery_item {
            return Action::Gallery;
        }

        if id == &self.folder_item {
            return Action::Open(
                self.settings
                    .effective_picture_directory()
                    .join(vault::VAULT_FOLDER_NAME),
            );
        }

        if id == &self.rebuild_item {
            return Action::Rebuild;
        }

        if id == &self.preferences_item {
            return Action::Preferences;
        }

        if id == &self.login_item {
            return Action::ToggleLogin;
        }

        if id == &self.stats_item {
            return Action::Stats;
        }

        if id == &self.about_item {
            return Action::About;
        }

        Action::Nothing
    }

    /// Rebuilds the index from the vault, then refreshes the menu.
    fn rebuild_index(&mut self) -> Result<()> {
        let index = Index::open(paths::shotvault_directory())?;
        let vault_directory = self
            .settings
            .effective_picture_directory()
            .join(vault::VAULT_FOLDER_NAME);

        let images = crate::rebuild::vault_images(&vault_directory)?;
        let mut entries: Vec<IndexEntry> = images
            .iter()
            .map(|path| crate::rebuild::entry_for(path))
            .collect();
        entries.sort_by_key(|entry| entry.timestamp);

        index.replace_all(&entries)?;
        self.rebuild_menu()
    }
}

/// Whether this macOS draws menu item subtitles (14.4+).
///
/// Checked against the class once rather than per item, and with a fallback,
/// because a build that runs on 11.0 still has to produce a readable row.
fn supports_subtitles() -> bool {
    NSMenuItem::class()
        .instance_method(objc2::sel!(setSubtitle:))
        .is_some()
}

/// The label on a screenshot's row: when it was taken, and which app.
///
/// The recognised text goes on a second line where the system supports one — a
/// menu row carrying app, time and a sentence of OCR on one line is a paragraph,
/// and nothing on macOS looks like that.
fn row_title(number: usize, entry: &IndexEntry, two_lines: bool) -> String {
    let when = entry
        .timestamp
        .with_timezone(&chrono::Local)
        .format("%b %-d, %H:%M");

    let app = entry.app_name.as_deref().unwrap_or("Unknown");

    if two_lines {
        return format!("{number}.  {app}  ·  {when}");
    }

    let text = display::preview(&display::joined_text(entry), MENU_PREVIEW_WIDTH);

    if text.is_empty() {
        format!("{number}.  {when}  ·  {app}")
    } else {
        format!("{number}.  {when}  ·  {app}  ·  {text}")
    }
}

/// The second line of a row, where the system draws one.
fn row_subtitle(entry: &IndexEntry) -> String {
    let text = display::preview(&display::joined_text(entry), MENU_PREVIEW_WIDTH);

    if text.is_empty() {
        String::from("no text found")
    } else {
        text
    }
}

/// A menu-sized thumbnail of the screenshot, or `None` if it can't be read.
///
/// A missing file is ordinary — the image may have been moved or deleted since
/// it was indexed — so the row simply appears without a picture.
fn thumbnail(path: &std::path::Path) -> Option<Retained<NSImage>> {
    let path = NSString::from_str(path.to_str()?);
    let image = NSImage::initWithContentsOfFile(NSImage::alloc(), &path)?;

    // Setting the size scales for display without touching the file.
    image.setSize(NSSize::new(THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT));
    Some(image)
}

/// Hands a path to the Finder, revealing it rather than opening it if asked.
pub fn open_path(path: &Path, reveal_it: bool) {
    let handed_over = if reveal_it {
        reveal::in_finder(path)
    } else {
        reveal::open(path)
    };

    if !handed_over {
        eprintln!("shotvault-menubar: could not open {}", path.display());
    }
}

/// Puts the image itself on the pasteboard, so it can be pasted into anything.
///
/// The file URL goes on too: pasting into a text field then yields the path
/// rather than nothing, and dragging into the Finder copies the file.
pub fn copy_image(path: &std::path::Path) {
    copy_images(&[path]);
}

/// The same, for several screenshots at once.
///
/// One `clearContents` for the whole batch, because it is what defines the start
/// of a pasteboard write — calling it per image would leave only the last one on
/// the board, which is the bug this signature exists to make impossible.
///
/// An image that cannot be read is skipped rather than abandoning the copy: one
/// unreadable file out of twenty should cost you that one, not the other
/// nineteen.
pub fn copy_images(paths: &[&std::path::Path]) {
    let mut objects = Vec::new();

    for path in paths {
        let Some(path_string) = path.to_str() else {
            continue;
        };

        let ns_path = NSString::from_str(path_string);

        let Some(image) = NSImage::initWithContentsOfFile(NSImage::alloc(), &ns_path) else {
            eprintln!("shotvault-menubar: could not read {}", path.display());
            continue;
        };

        // The pasteboard takes anything that can write itself; both the image and
        // the URL can, so a paste lands as a picture and a drag lands as the file.
        objects.push(ProtocolObject::<dyn NSPasteboardWriting>::from_retained(
            image,
        ));
        objects.push(ProtocolObject::<dyn NSPasteboardWriting>::from_retained(
            NSURL::fileURLWithPath(&ns_path),
        ));
    }

    if objects.is_empty() {
        return;
    }

    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    pasteboard.writeObjects(&NSArray::from_retained_slice(&objects));
}

/// Prompts for a folder, returning the chosen one.
///
/// Under the App Sandbox this is not a convenience but the mechanism: choosing a
/// folder in this panel is what grants access to it, and [`crate::bookmark`]
/// turns that grant into something that survives a relaunch.
pub fn choose_folder(mtm: MainThreadMarker, prompt: &str, start_at: &Path) -> Option<PathBuf> {
    let panel = NSOpenPanel::openPanel(mtm);

    {
        panel.setCanChooseFiles(false);
        panel.setCanChooseDirectories(true);
        panel.setAllowsMultipleSelection(false);
        panel.setMessage(Some(&NSString::from_str(prompt)));
        panel.setPrompt(Some(&NSString::from_str("Choose")));

        if let Some(start) = start_at.to_str() {
            let url = NSURL::fileURLWithPath(&NSString::from_str(start));
            panel.setDirectoryURL(Some(&url));
        }
    }

    // 1 is NSModalResponseOK; the panel blocks until dismissed.
    if panel.runModal() != 1 {
        return None;
    }

    let url = panel.URL()?;
    let path = url.path()?;

    Some(PathBuf::from(path.to_string()))
}

/// Prunes anything past its retention, if retention is on.
///
/// Called from the menu rather than on a timer: pruning rewrites the index, and
/// doing that behind the user's back while they are reading it is worse than
/// doing it when they ask.
pub fn prune(settings: &Config) -> Result<retention::Pruned> {
    let index = index::Index::open(paths::shotvault_directory())?;
    Ok(retention::prune(settings, &index)?)
}
