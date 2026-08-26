//! The strings the gallery shows: captions, day headings, and the counts in
//! the footer.
//!
//! Separate from the views because none of it needs a window to be right, and
//! wording is the part that changes most often.

use chrono::Datelike;

use crate::display;
use crate::index::IndexEntry;

pub(super) fn overlay_title(entry: &IndexEntry) -> String {
    let app = entry.app_name.as_deref().unwrap_or("Unknown");
    if entry.pinned {
        // The preview has no picture corner to badge, so the pin is spelled out.
        // A word rather than an emoji, for the same reason the cell uses a
        // symbol: it takes the label colour and the panel's font.
        format!("{app} — Pinned")
    } else {
        app.to_string()
    }
}

pub(super) fn overlay_subtitle(entry: &IndexEntry) -> String {
    let when = entry
        .timestamp
        .with_timezone(&chrono::Local)
        .format("%A %-d %B %Y at %H:%M")
        .to_string();

    let text = display::preview(&display::joined_text(entry), 90);
    if text.is_empty() {
        when
    } else {
        format!("{when}   ·   {text}")
    }
}

/// `12 screenshots`, or the singular where it matters.
pub(super) fn count_text(count: usize) -> String {
    match count {
        0 => String::from("No screenshots"),
        1 => String::from("1 screenshot"),
        many => format!("{many} screenshots"),
    }
}

/// The count label while several cells are picked.
///
/// Reads as "3 of 214 selected", the way the Finder's status bar does. Shown
/// only past one, because "1 of 214 selected" is noise — a single selection is
/// already obvious from the highlight.
pub(super) fn selection_text(selected: usize, total: usize) -> Option<String> {
    (selected > 1).then(|| format!("{selected} of {total} selected"))
}

/// The time, and whatever text was read off the picture.
pub(super) fn detail_for(entry: &IndexEntry) -> String {
    let when = entry
        .timestamp
        .with_timezone(&chrono::Local)
        .format("%H:%M")
        .to_string();

    let text = display::preview(&display::joined_text(entry), 40);
    if text.is_empty() {
        when
    } else {
        format!("{when}   {text}")
    }
}

/// `Today`, `Yesterday`, or the date — the words people actually use.
pub(super) fn heading_for(entry: &IndexEntry) -> String {
    let when = entry.timestamp.with_timezone(&chrono::Local).date_naive();
    let today = chrono::Local::now().date_naive();

    match (today - when).num_days() {
        0 => String::from("Today"),
        1 => String::from("Yesterday"),
        2..=6 => when.format("%A").to_string(),
        _ if when.year() == today.year() => when.format("%A %-d %B").to_string(),
        _ => when.format("%-d %B %Y").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn entry_at(days_ago: i64) -> IndexEntry {
        IndexEntry {
            id: uuid::Uuid::new_v4(),
            timestamp: chrono::Utc::now() - chrono::Duration::days(days_ago),
            original_name: String::from("Screenshot.png"),
            current_path: PathBuf::from("/nowhere.png"),
            app_name: None,
            bundle_id: None,
            pinned: false,
            tags: Vec::new(),
            text: Vec::new(),
        }
    }

    #[test]
    fn the_nearest_days_get_words_not_dates() {
        assert_eq!(heading_for(&entry_at(0)), "Today");
        assert_eq!(heading_for(&entry_at(1)), "Yesterday");
    }

    /// Within the week a weekday name is more useful than a date.
    #[test]
    fn this_week_is_a_weekday_name() {
        let heading = heading_for(&entry_at(3));
        assert!(
            !heading.contains(char::is_numeric),
            "expected a weekday, got {heading}"
        );
    }

    #[test]
    fn older_entries_get_a_date() {
        assert!(heading_for(&entry_at(40)).contains(char::is_numeric));
    }
}
