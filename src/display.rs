//! Turning an entry into one readable line of terminal output.
//!
//! Kept apart from [`crate::query`] so the matching rules stay free of formatting,
//! and from [`crate::commands`] so the menu bar can render rows the same way.

use crate::index::IndexEntry;

/// Characters of recognised text shown against a row.
pub const PREVIEW_WIDTH: usize = 60;

/// Characters of the app name shown against a row, so the previews line up.
pub const APP_WIDTH: usize = 14;

/// A single-line, length-capped rendering of `content`.
///
/// Vision returns text with the image's line breaks in it, and a raw newline in a
/// listing wrecks the column alignment of every row after it. Runs of whitespace
/// collapse to one space, and an ellipsis marks anything cut.
///
/// Adapted from ClipVault's `display::preview`.
pub fn preview(content: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut out = String::new();
    let mut len = 0; // characters pushed so far
    let mut pending_space = false;
    let mut truncated = false;

    for c in content.chars() {
        if c.is_whitespace() || c.is_control() {
            // Note the gap, but only emit it once real text follows — that drops
            // leading and trailing padding for free.
            pending_space = len > 0;
            continue;
        }

        if len + usize::from(pending_space) + 1 > max_chars {
            truncated = true;
            break;
        }

        if pending_space {
            out.push(' ');
            len += 1;
            pending_space = false;
        }
        out.push(c);
        len += 1;
    }

    if truncated {
        while len >= max_chars {
            out.pop();
            len -= 1;
        }
        out.push('…');
    }

    out
}

/// The recognised text as one string, blocks joined by a separator.
///
/// Vision hands back one string per region it found, in no particular reading
/// order. Joining with a middle dot keeps the blocks visibly distinct rather than
/// running two unrelated fragments into one misleading sentence.
pub fn joined_text(entry: &IndexEntry) -> String {
    entry.text.join(" · ")
}

/// One row of `list` or `search` output, without its number.
///
/// Local time rather than the stored UTC: the index is written in UTC so entries
/// stay orderable across timezones, and rendering is where it becomes something a
/// person recognises.
pub fn row(entry: &IndexEntry) -> String {
    let when = entry
        .timestamp
        .with_timezone(&chrono::Local)
        .format("%Y-%m-%d %H:%M");

    let app = preview(entry.app_name.as_deref().unwrap_or("—"), APP_WIDTH);

    let text = preview(&joined_text(entry), PREVIEW_WIDTH);
    let text = if text.is_empty() {
        // Distinguishable from a screenshot whose text simply hasn't been read:
        // an empty result is normal and the row should say so rather than trail
        // off into blank space.
        String::from("(no text)")
    } else {
        text
    };

    format!("{when}  {app:<APP_WIDTH$}  {text}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_collapses_newlines_and_runs_of_space() {
        assert_eq!(preview("a\n\n  b\tc", 40), "a b c");
    }

    #[test]
    fn preview_trims_the_ends() {
        assert_eq!(preview("  padded  ", 40), "padded");
    }

    #[test]
    fn preview_marks_what_it_cut() {
        assert_eq!(preview("abcdefghij", 5), "abcd…");
    }

    #[test]
    fn preview_leaves_short_content_alone() {
        assert_eq!(preview("short", 40), "short");
    }

    #[test]
    fn preview_of_nothing_is_nothing() {
        assert_eq!(preview("", 40), "");
        assert_eq!(preview("anything", 0), "");
    }

    /// The cap counts characters, not bytes: cutting mid-codepoint would panic.
    #[test]
    fn preview_counts_characters_not_bytes() {
        assert_eq!(preview("ééééé", 3), "éé…");
    }
}
