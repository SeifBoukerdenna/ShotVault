//! Everything a menu item, hotkey or key equivalent can set off.
//!
//! [`Action`] names the intent and [`perform`] carries it out, so the menu
//! wiring stays a table of items to actions rather than a pile of closures.

use super::*;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSImage, NSOpenPanel, NSPasteboard, NSPasteboardWriting};
use objc2_foundation::{NSArray, NSString, NSURL};

use crate::config::Config;
use crate::index::Index;
use crate::{
    config, gallery, index, login, native, palette, paths, preferences, retention, reveal,
};

#[derive(PartialEq)]
pub(super) enum Action {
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
pub(super) fn perform(app: &Rc<RefCell<App>>, action: Action) -> Result<()> {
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
