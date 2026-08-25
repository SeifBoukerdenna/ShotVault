//! The text of a menu row.
//!
//! Kept apart from the menu building because it is pure string work over an
//! index entry — no AppKit, and the part most likely to be reworded.

use objc2::ClassType;
use objc2_app_kit::NSMenuItem;

use crate::display;
use crate::index::IndexEntry;

/// Preview width inside the menu — narrower than the terminal's, since a menu
/// that stretches across the screen is unusable.
pub(super) const MENU_PREVIEW_WIDTH: usize = 52;

/// What a click or a keypress asked for.
///
/// Menu handling returns one of these rather than acting directly, so the
/// caller can drop its borrow of the app before anything opens a modal window.
/// The ⌘-digit key equivalent for a row, or `None` past the ninth.
pub(super) fn digit_key_equivalent(number: usize) -> Option<&'static str> {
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

/// Whether this macOS draws menu item subtitles (14.4+).
///
/// Checked against the class once rather than per item, and with a fallback,
/// because a build that runs on 11.0 still has to produce a readable row.
pub(super) fn supports_subtitles() -> bool {
    NSMenuItem::class()
        .instance_method(objc2::sel!(setSubtitle:))
        .is_some()
}

/// The label on a screenshot's row: when it was taken, and which app.
///
/// The recognised text goes on a second line where the system supports one — a
/// menu row carrying app, time and a sentence of OCR on one line is a paragraph,
/// and nothing on macOS looks like that.
pub(super) fn row_title(number: usize, entry: &IndexEntry, two_lines: bool) -> String {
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
pub(super) fn row_subtitle(entry: &IndexEntry) -> String {
    let text = display::preview(&display::joined_text(entry), MENU_PREVIEW_WIDTH);

    if text.is_empty() {
        String::from("no text found")
    } else {
        text
    }
}
