//! What is selected, and what a click or an arrow key does to it.
//!
//! Plain indices with an anchor, so shift-extend can be reasoned about without
//! a window on screen. The views read it; nothing here reads the views.

use objc2_app_kit::{NSEvent, NSEventModifierFlags};

/// Which cells are picked, and where the keyboard moves from.
///
/// A set rather than one index, because every Mac grid — Finder, Photos, Mail —
/// lets you pick several and act on them at once, and an app where you can only
/// ever trash one screenshot at a time feels like a prototype.
///
/// The anchor is kept apart from the set because the two answer different
/// questions. The set is what an action applies to; the anchor is where an arrow
/// steps from and what a shift-click measures back to. Collapsing them would
/// make ⇧-click extend from whichever cell happened to sort lowest.
#[derive(Debug, Default)]
pub(super) struct Selection {
    pub(super) indices: std::collections::BTreeSet<usize>,
    pub(super) anchor: Option<usize>,
}

impl Selection {
    pub(super) fn contains(&self, index: usize) -> bool {
        self.indices.contains(&index)
    }

    pub(super) fn len(&self) -> usize {
        self.indices.len()
    }

    /// The cell single-item actions act on, and the one the preview shows.
    ///
    /// The anchor when there is one, so previewing after a ⇧-click shows the cell
    /// you just reached rather than the far end of the range.
    pub(super) fn primary(&self) -> Option<usize> {
        self.anchor.or_else(|| self.indices.first().copied())
    }

    /// Every picked cell, ascending — the order the grid lays them out in, so a
    /// bulk action processes them the way they are read.
    pub(super) fn all(&self) -> impl Iterator<Item = usize> + '_ {
        self.indices.iter().copied()
    }

    /// Picks exactly `index`, dropping everything else. A plain click or arrow.
    pub(super) fn replace(&mut self, index: usize) {
        self.indices.clear();
        self.indices.insert(index);
        self.anchor = Some(index);
    }

    /// Adds or removes `index`, leaving the rest alone. ⌘-click.
    pub(super) fn toggle(&mut self, index: usize) {
        if !self.indices.remove(&index) {
            self.indices.insert(index);
        }

        // The anchor follows the last cell touched, so a ⇧-click after a ⌘-click
        // extends from where the pointer just was.
        self.anchor = Some(index);
    }

    /// Picks everything between the anchor and `index`. ⇧-click, and ⇧-arrow.
    ///
    /// Extends rather than replaces, so ⇧-clicking twice from one anchor grows
    /// and shrinks the same range instead of leaving the first one behind.
    pub(super) fn extend_to(&mut self, index: usize) {
        let Some(anchor) = self.anchor else {
            self.replace(index);
            return;
        };

        let (low, high) = if anchor <= index {
            (anchor, index)
        } else {
            (index, anchor)
        };

        self.indices.clear();
        self.indices.extend(low..=high);
    }

    /// Picks every cell. ⌘A.
    pub(super) fn select_all(&mut self, count: usize) {
        self.indices = (0..count).collect();

        // Falling back to cell 0 only when there is one. An empty grid must not
        // come out of this anchored on a cell that does not exist — the callers
        // happen to check first, but a type that is only correct because of what
        // its callers remember to do is a bug waiting for the next caller.
        self.anchor = self
            .anchor
            .filter(|index| *index < count)
            .or_else(|| (count > 0).then_some(0));
    }

    pub(super) fn clear(&mut self) {
        self.indices.clear();
        self.anchor = None;
    }

    /// Drops anything past `count`, for when the grid has been rebuilt smaller.
    pub(super) fn retain_below(&mut self, count: usize) {
        self.indices.retain(|index| *index < count);
        self.anchor = self.anchor.filter(|index| *index < count);
    }
}

/// How a click or a keypress changes what is picked.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pick {
    /// Just this one. A plain click, or an arrow.
    Only,
    /// Add or remove this one. ⌘-click.
    Toggle,
    /// Everything from the anchor to here. ⇧-click, ⇧-arrow.
    Extend,
}

impl Pick {
    /// What the modifiers held during `event` mean.
    ///
    /// Command is checked first: ⌘⇧-click is a toggle in Finder, not an extend,
    /// and matching that is the difference between muscle memory working and
    /// almost working.
    pub(super) fn from(event: &NSEvent) -> Self {
        let flags = event.modifierFlags();

        if flags.contains(NSEventModifierFlags::Command) {
            Pick::Toggle
        } else if flags.contains(NSEventModifierFlags::Shift) {
            Pick::Extend
        } else {
            Pick::Only
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picked(selection: &Selection) -> Vec<usize> {
        selection.all().collect()
    }

    #[test]
    fn a_plain_pick_replaces_what_was_there() {
        let mut selection = Selection::default();
        selection.replace(3);
        selection.replace(7);

        assert_eq!(picked(&selection), [7]);
        assert_eq!(selection.primary(), Some(7));
    }

    #[test]
    fn toggling_adds_then_removes() {
        let mut selection = Selection::default();
        selection.replace(1);
        selection.toggle(4);

        assert_eq!(picked(&selection), [1, 4]);

        selection.toggle(4);
        assert_eq!(picked(&selection), [1]);
    }

    #[test]
    fn extending_covers_the_range_either_way() {
        let mut selection = Selection::default();
        selection.replace(5);
        selection.extend_to(2);

        assert_eq!(picked(&selection), [2, 3, 4, 5]);
    }

    /// ⇧-clicking twice from one anchor resizes the range rather than leaving
    /// the first one behind — the behaviour every Mac list has.
    #[test]
    fn extending_twice_resizes_from_the_same_anchor() {
        let mut selection = Selection::default();
        selection.replace(2);
        selection.extend_to(6);
        selection.extend_to(4);

        assert_eq!(picked(&selection), [2, 3, 4]);
    }

    #[test]
    fn extending_with_no_anchor_just_picks_one() {
        let mut selection = Selection::default();
        selection.extend_to(4);

        assert_eq!(picked(&selection), [4]);
    }

    #[test]
    fn select_all_takes_every_cell() {
        let mut selection = Selection::default();
        selection.select_all(4);

        assert_eq!(picked(&selection), [0, 1, 2, 3]);
    }

    #[test]
    fn select_all_over_nothing_picks_nothing() {
        let mut selection = Selection::default();
        selection.select_all(0);

        assert!(picked(&selection).is_empty());
        assert_eq!(selection.primary(), None);
    }

    /// The grid is rebuilt on every search, resize and zoom. A selection that
    /// outlived a shorter grid would index past the end of `cells`.
    #[test]
    fn rebuilding_smaller_drops_what_no_longer_exists() {
        let mut selection = Selection::default();
        selection.select_all(10);
        selection.replace(8);
        selection.extend_to(9);

        selection.retain_below(5);

        assert!(picked(&selection).is_empty());
        assert_eq!(selection.primary(), None, "the anchor went too");
    }

    #[test]
    fn rebuilding_smaller_keeps_what_still_fits() {
        let mut selection = Selection::default();
        selection.replace(1);
        selection.toggle(7);

        selection.retain_below(5);

        assert_eq!(picked(&selection), [1]);
    }

    #[test]
    fn the_anchor_follows_the_last_cell_touched() {
        let mut selection = Selection::default();
        selection.replace(1);
        selection.toggle(6);

        assert_eq!(
            selection.primary(),
            Some(6),
            "a shift-click extends from here"
        );
    }

    #[test]
    fn clearing_leaves_nothing_picked_and_no_anchor() {
        let mut selection = Selection::default();
        selection.select_all(5);
        selection.clear();

        assert!(picked(&selection).is_empty());
        assert_eq!(selection.primary(), None);
    }

    #[test]
    fn membership_is_what_the_repaint_reads() {
        let mut selection = Selection::default();
        selection.replace(2);
        selection.extend_to(4);

        assert!(selection.contains(3));
        assert!(!selection.contains(1));
        assert_eq!(selection.len(), 3);
    }
}
