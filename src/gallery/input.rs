//! The single event monitor, and everything the user can set off from it.
//!
//! Clicks, hovers, scrolls and keys all arrive here, are hit-tested into a cell
//! index, and turn into an action on the selection or on the vault.

use super::*;

use std::cell::{Cell as StdCell, RefCell};
use std::path::Path;
use std::ptr::NonNull;
use std::rc::Rc;

use block2::StackBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSColor, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSScrollView, NSWindow,
};
use objc2_foundation::{NSFileManager, NSPoint, NSRect, NSSize, NSString, NSURL};

use crate::index::{Index, IndexEntry};
use crate::{menubar, native, paths, reveal};

/// Key codes, as AppKit reports them.
pub(super) const KEY_RETURN: u16 = 36;

pub(super) const KEY_ENTER: u16 = 76;

pub(super) const KEY_ESCAPE: u16 = 53;

pub(super) const KEY_SPACE: u16 = 49;

pub(super) const KEY_DELETE: u16 = 51;

pub(super) const KEY_A: u16 = 0;

pub(super) const KEY_S: u16 = 1;

pub(super) const KEY_C: u16 = 8;

pub(super) const KEY_R: u16 = 15;

pub(super) const KEY_P: u16 = 35;

pub(super) const KEY_LEFT: u16 = 123;

pub(super) const KEY_RIGHT: u16 = 124;

pub(super) const KEY_UP: u16 = 126;

pub(super) const KEY_DOWN: u16 = 125;

pub(super) const HINTS: &str = "↑↓←→ select   ⇧ extend   ⌘A all   ⏎ open   ␣ preview   ⌘C copy   ⌘⇧S share   ⌘R reveal   ⌘P pin   ⌘⌫ trash";

/// Clicks select, double-clicks open, hovering lights a cell, keys do the rest.
pub(super) fn install_monitor(
    window: Retained<NSWindow>,
    scroll: Retained<NSScrollView>,
    state: Rc<RefCell<State>>,
    overlay: Rc<Overlay>,
    reload: Rc<StdCell<bool>>,
) -> Option<Retained<AnyObject>> {
    let block = StackBlock::new(move |event: NonNull<NSEvent>| {
        // SAFETY: AppKit hands us a live event for the handler's duration.
        let event = unsafe { event.as_ref() };
        let passthrough = event as *const NSEvent as *mut NSEvent;
        let swallow = std::ptr::null_mut();

        // The monitor is app-wide, so events aimed at the palette or the
        // preferences panel must pass straight through untouched.
        if !window.isKeyWindow() {
            return passthrough;
        }

        match event.r#type() {
            NSEventType::KeyDown => {
                let command = event
                    .modifierFlags()
                    .contains(NSEventModifierFlags::Command);

                let extending = event.modifierFlags().contains(NSEventModifierFlags::Shift);

                // The one an item action applies to.
                let selected = || {
                    let state = state.borrow();
                    state
                        .selection
                        .primary()
                        .and_then(|index| state.cells.get(index))
                        .map(|cell| cell.entry.clone())
                };

                // Everything a bulk action applies to, in layout order.
                let picked = || {
                    let state = state.borrow();
                    state
                        .selection
                        .all()
                        .filter_map(|index| state.cells.get(index))
                        .map(|cell| cell.entry.clone())
                        .collect::<Vec<_>>()
                };

                match event.keyCode() {
                    // Escape backs out one level: the preview first, then the
                    // window — the way every stacked macOS surface does it.
                    // Escape backs out one level at a time: the preview, then a
                    // selection of several, then the window. Closing the window
                    // out from under someone who meant to drop a selection is
                    // the kind of thing that loses work.
                    KEY_ESCAPE => {
                        if overlay.is_visible() {
                            overlay.hide();
                        } else if state.borrow().selection.len() > 1 {
                            let mut borrowed = state.borrow_mut();
                            borrowed.selection.clear();
                            repaint(&mut borrowed);
                        } else {
                            window.performClose(None);
                        }
                        swallow
                    }

                    // Space is Quick Look's key, and this is Quick Look's job.
                    KEY_SPACE => {
                        if overlay.is_visible() {
                            overlay.hide();
                            return swallow;
                        }
                        match selected() {
                            Some(entry) => {
                                overlay.show(&entry);
                                swallow
                            }
                            // Nothing picked yet, so let the space reach the
                            // search field and be typed.
                            None => passthrough,
                        }
                    }

                    KEY_RETURN | KEY_ENTER => match selected() {
                        Some(entry) => {
                            menubar::open_path(&entry.current_path, command);
                            swallow
                        }
                        None => passthrough,
                    },

                    // ⌘A picks everything, the way it does in every list and
                    // grid on the system.
                    KEY_A if command => {
                        let mut borrowed = state.borrow_mut();
                        let count = borrowed.cells.len();

                        if count == 0 {
                            return passthrough;
                        }

                        borrowed.selection.select_all(count);
                        repaint(&mut borrowed);
                        drop(borrowed);

                        native::align();
                        swallow
                    }

                    // ⌘C copies the picked image. With several picked it copies
                    // them all, which is what the Finder puts on the pasteboard.
                    KEY_C if command => {
                        let entries = picked();
                        if entries.is_empty() {
                            return passthrough;
                        }

                        let paths: Vec<&Path> = entries
                            .iter()
                            .map(|entry| entry.current_path.as_path())
                            .collect();

                        menubar::copy_images(&paths);
                        native::tap();
                        swallow
                    }

                    // ⌘⇧S is the share sheet, anchored under the first picked
                    // cell so the popover points at what it is about to send.
                    KEY_S if command && extending => {
                        let entries = picked();
                        if entries.is_empty() {
                            return passthrough;
                        }

                        let paths: Vec<&Path> = entries
                            .iter()
                            .map(|entry| entry.current_path.as_path())
                            .collect();

                        share_from(&window, &scroll, &state, &paths);
                        swallow
                    }

                    KEY_R if command => match selected() {
                        Some(entry) => {
                            reveal::in_finder(&entry.current_path);
                            swallow
                        }
                        None => passthrough,
                    },

                    // ⌘P pins everything picked. The whole selection is driven
                    // to one state rather than each entry flipped individually:
                    // flipping a mixed selection leaves it just as mixed, which
                    // is not what anyone means by "pin these".
                    KEY_P if command => {
                        let entries = picked();
                        if entries.is_empty() {
                            return passthrough;
                        }

                        let pinning = entries.iter().any(|entry| !entry.pinned);
                        set_pinned(&entries, pinning, &reload);
                        native::tap();
                        swallow
                    }

                    // ⌘⌫ rather than plain delete, both because that is the
                    // Finder's key for it and because a bare backspace has to
                    // stay available for editing the query.
                    KEY_DELETE if command => {
                        let entries = picked();
                        if entries.is_empty() {
                            return passthrough;
                        }

                        discard_all(&entries, &reload);
                        overlay.hide();
                        swallow
                    }

                    // Arrows move by one cell, or by a row for up and down. They
                    // are swallowed so the search field's editor does not eat
                    // them as cursor movement while it holds focus.
                    KEY_LEFT => step(&state, &scroll, &overlay, -1, extending),
                    KEY_RIGHT => step(&state, &scroll, &overlay, 1, extending),
                    KEY_UP => {
                        let columns = state.borrow().columns as isize;
                        step(&state, &scroll, &overlay, -columns, extending)
                    }
                    KEY_DOWN => {
                        let columns = state.borrow().columns as isize;
                        step(&state, &scroll, &overlay, columns, extending)
                    }

                    _ => passthrough,
                }
            }

            // While the preview is up it owns the window; a stray click behind it
            // must not reach the grid.
            NSEventType::LeftMouseDown if overlay.is_visible() => {
                overlay.hide();
                swallow
            }

            NSEventType::LeftMouseDown => match hit_test(&scroll, &state, event) {
                Some(hit) => {
                    // A double-click opens; its first click has already selected.
                    if event.clickCount() >= 2 {
                        let path = state.borrow().cells[hit].entry.current_path.clone();
                        menubar::open_path(&path, false);
                        return swallow;
                    }
                    select(&state, &overlay, hit, Pick::from(event));
                    swallow
                }
                None => passthrough,
            },

            NSEventType::MouseMoved => {
                if !overlay.is_visible() {
                    let hit = hit_test(&scroll, &state, event);
                    hover(&state, hit);
                }
                // Never swallowed: cursor tracking, scroller fading and the
                // window's own hit testing all still want this event.
                passthrough
            }

            _ => passthrough,
        }
    })
    .copy();

    // SAFETY: removed when the owning `Gallery` is dropped.
    unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(
            NSEventMask::LeftMouseDown | NSEventMask::KeyDown | NSEventMask::MouseMoved,
            &block,
        )
    }
}

/// Which cell, if any, is under the pointer.
///
/// Window coordinates into the document view's own space, which is what makes
/// the hit test correct at any scroll position.
pub(super) fn hit_test(
    scroll: &NSScrollView,
    state: &Rc<RefCell<State>>,
    event: &NSEvent,
) -> Option<usize> {
    let document = scroll.documentView()?;
    let point = document.convertPoint_fromView(event.locationInWindow(), None);

    // A pointer over the header or the footer is outside the grid even when the
    // arithmetic puts it inside a cell, because the clip view does not extend
    // there.
    let visible = scroll
        .contentView()
        .convertPoint_fromView(event.locationInWindow(), None);
    if !contains(scroll.contentView().bounds(), visible) {
        return None;
    }

    state
        .borrow()
        .cells
        .iter()
        .position(|cell| contains(cell.frame, point))
}

/// Colours one cell for whichever of the three states it is in.
///
/// Every cell is a card, not a bare picture on the window — which is what stops
/// a grid of screenshots of dark windows reading as one dark rectangle. The
/// three states then differ only in how lit the card is: resting, under the
/// pointer, picked.
pub(super) fn paint(cell: &Cell, selected: bool, hovered: bool) {
    // Opaque fills throughout. A translucent state colour would composite
    // against the window rather than against the card underneath it, so a
    // hovered card came out darker than a resting one.
    if selected {
        cell.border
            .setFillColor(&NSColor::selectedContentBackgroundColor());
        cell.caption
            .setTextColor(Some(&NSColor::alternateSelectedControlTextColor()));
        cell.subtitle
            .setTextColor(Some(&NSColor::alternateSelectedControlTextColor()));
        return;
    }

    cell.caption.setTextColor(Some(&NSColor::labelColor()));
    cell.subtitle
        .setTextColor(Some(&NSColor::tertiaryLabelColor()));

    if hovered {
        cell.border
            .setFillColor(&NSColor::unemphasizedSelectedContentBackgroundColor());
    } else {
        cell.border.setFillColor(&NSColor::controlBackgroundColor());
    }
}

/// Lights the cell under the pointer and puts the last one back.
pub(super) fn hover(state: &Rc<RefCell<State>>, index: Option<usize>) {
    let mut state = state.borrow_mut();

    if state.hovered == index {
        return;
    }

    if let Some(previous) = state.hovered.filter(|i| *i < state.cells.len()) {
        let selected = state.selection.contains(previous);
        paint(&state.cells[previous], selected, false);
    }

    if let Some(index) = index.filter(|i| *i < state.cells.len()) {
        let selected = state.selection.contains(index);
        paint(&state.cells[index], selected, true);
    }

    state.hovered = index;
}

/// Applies `pick` at `index`, repaints, and keeps an open preview in step.
pub(super) fn select(state: &Rc<RefCell<State>>, overlay: &Overlay, index: usize, pick: Pick) {
    let showing = {
        let mut state = state.borrow_mut();

        if index >= state.cells.len() {
            return;
        }

        match pick {
            Pick::Only => state.selection.replace(index),
            Pick::Toggle => state.selection.toggle(index),
            Pick::Extend => {
                state.selection.extend_to(index);
                // The anchor stays where it was so the range can be resized from
                // the same end, which is what ⇧-click does everywhere else.
            }
        }

        repaint(&mut state);

        state
            .selection
            .primary()
            .and_then(|primary| state.cells.get(primary))
            .map(|cell| cell.entry.clone())
    };

    // Arrowing with the preview up flips through the pictures, the way Quick
    // Look does. Borrowing ended above, so showing cannot re-enter.
    if overlay.is_visible() {
        match showing {
            Some(entry) => overlay.show(&entry),
            None => overlay.hide(),
        }
    }
}

/// Repaints every cell to match the selection and the hover.
///
/// Whole-grid rather than just the two cells that changed: an extend can flip a
/// hundred at once, and a repaint that tried to be clever about which ones would
/// be the thing that leaves a stale highlight behind. The work is a fill and two
/// colour sets per cell, which at these counts is not worth outsmarting.
pub(super) fn repaint(state: &mut State) {
    for index in 0..state.cells.len() {
        let selected = state.selection.contains(index);
        let hovered = state.hovered == Some(index);
        paint(&state.cells[index], selected, hovered);
    }
}

/// Moves the selection by `delta` and scrolls it into view.
pub(super) fn step(
    state: &Rc<RefCell<State>>,
    scroll: &NSScrollView,
    overlay: &Overlay,
    delta: isize,
    extending: bool,
) -> *mut NSEvent {
    let (count, current) = {
        let state = state.borrow();
        (state.cells.len(), state.selection.primary())
    };

    if count == 0 {
        return std::ptr::null_mut();
    }

    let last = count as isize - 1;
    let next = match current {
        Some(current) => (current as isize + delta).clamp(0, last),
        // The first press lands on the newest, whichever key it was.
        None => 0,
    } as usize;

    // ⇧-arrow grows the range without moving the anchor, so the selection can be
    // walked back down again — the same behaviour as ⇧-arrow in a list.
    if extending {
        let mut borrowed = state.borrow_mut();
        borrowed.selection.extend_to(next);
        repaint(&mut borrowed);
        drop(borrowed);
    } else {
        select(state, overlay, next, Pick::Only);
    }

    let frame = state.borrow().cells[next].frame;
    reveal_frame(scroll, frame);

    std::ptr::null_mut()
}

/// Drives every entry to `pinned` and asks the next tick to redraw.
///
/// One index handle for the whole batch. `Index::update` rewrites the file each
/// time, so opening it per entry would rewrite it once per screenshot — fine for
/// one, visibly slow for a ⌘A over a full vault.
pub(super) fn set_pinned(entries: &[IndexEntry], pinned: bool, reload: &Rc<StdCell<bool>>) {
    let Ok(index) = Index::open(paths::shotvault_directory()) else {
        return;
    };

    for entry in entries {
        if entry.pinned == pinned {
            continue;
        }

        if let Err(error) = index.update(entry.id, move |entry| entry.pinned = pinned) {
            eprintln!("shotvault-menubar: could not pin: {error}");
        }
    }

    reload.set(true);
}

/// Moves every picked screenshot to the Trash and forgets them.
///
/// The Trash rather than an unlink: this deletes something the user made, and
/// the one-keystroke version of that has to be undoable by the Finder.
pub(super) fn discard_all(entries: &[IndexEntry], reload: &Rc<StdCell<bool>>) {
    let index = Index::open(paths::shotvault_directory()).ok();
    let mut trashed = 0;

    for entry in entries {
        if !trash(&entry.current_path) {
            eprintln!(
                "shotvault-menubar: could not trash {}",
                entry.current_path.display()
            );
            continue;
        }

        // Only after the file is actually gone. Dropping the entry first would
        // lose the record of a screenshot still sitting in the vault.
        if let Some(index) = &index {
            let _ = index.remove(entry.id);
        }

        trashed += 1;
    }

    if trashed > 0 {
        native::play(native::sounds::TRASH);
        reload.set(true);
    }
}

/// Opens the share sheet, anchored under the first picked cell.
///
/// Anchored on the cell rather than the window so the popover's arrow points at
/// what is about to be sent — which is the only way a share sheet over a grid
/// says *which* pictures it means. A selection scrolled out of view falls back
/// to the middle of the viewport, so the sheet is always somewhere visible.
pub(super) fn share_from(
    window: &NSWindow,
    scroll: &NSScrollView,
    state: &Rc<RefCell<State>>,
    paths: &[&Path],
) {
    let Some(content) = window.contentView() else {
        return;
    };

    let anchor = {
        let state = state.borrow();
        state
            .selection
            .primary()
            .and_then(|index| state.cells.get(index))
            .map(|cell| cell.frame)
    };

    let visible = scroll.contentView().documentVisibleRect();

    let rect = match anchor.filter(|frame| contains_rect(visible, *frame)) {
        Some(frame) => {
            // Document coordinates into the content view's, so scroll position is
            // accounted for.
            let document_point = NSPoint {
                x: frame.origin.x,
                y: frame.origin.y,
            };

            let converted = scroll
                .documentView()
                .map(|document| content.convertPoint_fromView(document_point, Some(&document)))
                .unwrap_or(document_point);

            NSRect {
                origin: converted,
                size: frame.size,
            }
        }
        None => {
            let bounds = content.bounds();
            NSRect {
                origin: NSPoint {
                    x: bounds.size.width / 2.0,
                    y: bounds.size.height / 2.0,
                },
                size: NSSize {
                    width: 1.0,
                    height: 1.0,
                },
            }
        }
    };

    native::share(paths, &content, rect);
}

pub(super) fn trash(path: &Path) -> bool {
    let Some(text) = path.to_str() else {
        return false;
    };

    let url = NSURL::fileURLWithPath(&NSString::from_str(text));

    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .is_ok()
}
