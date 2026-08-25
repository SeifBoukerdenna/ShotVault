//! The menu bar app's state, and how the menu is rebuilt from it.
//!
//! [`App`] owns every AppKit handle that has to outlive a tick, plus the rows
//! currently in the menu. Rebuilding is wholesale: the dynamic section is
//! dropped and reinserted, which is cheap at this size and removes any question
//! of the menu and the index disagreeing.

use super::*;

use muda::accelerator::{Accelerator, Code, Modifiers};
use muda::{CheckMenuItem, ContextMenu, Menu, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSEventModifierFlags, NSMenu, NSStatusItem};
use objc2_foundation::NSString;

use crate::config::Config;
use crate::index::{Index, IndexEntry};
use crate::{config, gallery, login, paths, query, vault};

/// One row of the menu, and the screenshot behind it.
pub(super) struct Row {
    pub(super) entry: IndexEntry,
    pub(super) open: MenuId,
    pub(super) reveal: MenuId,
    pub(super) copy: MenuId,
    pub(super) share: MenuId,
    pub(super) pin: MenuId,
}

/// The live state of the menu bar app.
pub(super) struct App {
    pub(super) mtm: MainThreadMarker,
    pub(super) settings: Config,
    pub(super) status_item: Retained<NSStatusItem>,
    pub(super) menu: Menu,
    pub(super) ns_menu: Option<Retained<NSMenu>>,
    pub(super) rows: Vec<Row>,
    /// The gallery, while it is open. Not modal, so the app owns its lifetime.
    pub(super) gallery: Option<gallery::Gallery>,
    pub(super) search_item: MenuId,
    pub(super) gallery_item: MenuId,
    pub(super) rebuild_item: MenuId,
    pub(super) folder_item: MenuId,
    pub(super) preferences_item: MenuId,
    pub(super) login_item: MenuId,
    pub(super) stats_item: MenuId,
    pub(super) about_item: MenuId,
    /// Shortcuts macOS refused to register, spelled as the user wrote them.
    ///
    /// A global shortcut is first-come-first-served across the whole machine, so
    /// another app holding one is an ordinary thing that happens — and the only
    /// symptom is a key that does nothing. Carried here so the menu can say which
    /// one, rather than leaving the user to conclude the app is broken.
    pub(super) unavailable_shortcuts: Vec<String>,
}

impl App {
    pub(super) fn new(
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
    pub(super) fn rebuild_menu(&mut self) -> Result<()> {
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
    pub(super) fn plan(&self, id: &MenuId) -> Action {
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
    pub(super) fn rebuild_index(&mut self) -> Result<()> {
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
