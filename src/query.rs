//! Reading the index back: which entries a command is asking for.
//!
//! Everything here is a plain function over [`Index`] contents — no printing, no
//! argument parsing. That keeps the matching rules testable without a terminal,
//! and lets [`crate::cli`] decide how a row should look.

use crate::fuzzy;
use crate::index::{Index, IndexEntry};

/// One row as the user sees it: an entry, and the number they can type at it.
///
/// The number is a recency rank over the *whole* index — 1 is always the most
/// recent screenshot — rather than a position within whatever was printed. That
/// is what makes `open 3` mean one thing whether the 3 was seen in `list`, in
/// `list 5`, or in `search chrome`.
pub type NumberedEntry = (usize, IndexEntry);

/// Narrowing applied before matching: which app, and how far back.
///
/// Kept apart from the fuzzy term because the two answer different questions.
/// "chrome" is a guess about content and should rank rather than exclude; "only
/// screenshots from Chrome, taken this week" is a statement about facts on the
/// entry, and an entry that fails it should not appear at any rank.
///
/// The default matches everything, so a command with no flags behaves exactly as
/// it did before filters existed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// Only entries whose app name or bundle id contains this, case-insensitively.
    ///
    /// A substring rather than an exact name: nobody types `Google Chrome` when
    /// `chrome` is unambiguous, and the bundle id is included here — unlike in
    /// the fuzzy search — because `--app` is a deliberate act, not a guess that
    /// could surprise someone with an invisible match.
    pub app: Option<String>,

    /// Only entries taken within this many days.
    ///
    /// Counted back from now rather than from midnight, so `--since 1` means the
    /// last 24 hours. Rounding to a calendar day would make the flag's meaning
    /// depend on what time it is asked, which is worse than either reading.
    pub within_days: Option<u64>,
}

impl Filter {
    /// Whether every condition in this filter holds for `entry`.
    ///
    /// `now` is a parameter rather than read here so the rule is testable without
    /// waiting for the clock.
    pub fn admits(&self, entry: &IndexEntry, now: chrono::DateTime<chrono::Utc>) -> bool {
        self.admits_app(entry) && self.admits_age(entry, now)
    }

    /// Whether nothing is being narrowed, so a caller can skip the work.
    pub fn is_empty(&self) -> bool {
        self.app.is_none() && self.within_days.is_none()
    }

    fn admits_app(&self, entry: &IndexEntry) -> bool {
        let Some(wanted) = &self.app else {
            return true;
        };

        let wanted = wanted.trim().to_lowercase();

        // An empty `--app` narrows nothing rather than excluding everything: the
        // user asked for no app in particular, which is what no filter means.
        if wanted.is_empty() {
            return true;
        }

        [entry.app_name.as_deref(), entry.bundle_id.as_deref()]
            .into_iter()
            .flatten()
            .any(|field| field.to_lowercase().contains(&wanted))
    }

    fn admits_age(&self, entry: &IndexEntry, now: chrono::DateTime<chrono::Utc>) -> bool {
        let Some(days) = self.within_days else {
            return true;
        };

        // `as i64` would wrap here: a `--since` above `i64::MAX` becomes a
        // *negative* number of days, and subtracting that puts the cutoff in the
        // future, hiding every screenshot the user has. `try_from` and
        // `try_days` both refuse instead, and an absurd `--since` then means what
        // it reads as — a window so wide everything is inside it.
        let Some(cutoff) = i64::try_from(days)
            .ok()
            .and_then(chrono::Duration::try_days)
            .and_then(|window| now.checked_sub_signed(window))
        else {
            return true;
        };

        entry.timestamp >= cutoff
    }
}

/// `rows` less anything the filter excludes, numbering untouched.
///
/// The numbers keep meaning recency over the whole index, so `open 7` is the same
/// screenshot whether or not the listing that showed it was filtered.
fn filtered(rows: Vec<NumberedEntry>, filter: &Filter) -> Vec<NumberedEntry> {
    if filter.is_empty() {
        return rows;
    }

    let now = chrono::Utc::now();
    rows.into_iter()
        .filter(|(_, entry)| filter.admits(entry, now))
        .collect()
}

/// Every entry, newest first, numbered.
fn numbered_by_recency(index: &Index) -> std::io::Result<Vec<NumberedEntry>> {
    let entries = index.entries()?;

    // Entries come back in file order, so the newest is at the tail: reverse
    // first and number second, so 1 lands on the most recent.
    Ok(entries
        .into_iter()
        .rev()
        .enumerate()
        .map(|(position, entry)| (position + 1, entry))
        .collect())
}

/// The `count` most recent entries the filter admits.
///
/// Filtered before truncating, so `list -n 5 --app Xcode` gives five Xcode
/// screenshots rather than however many of the last five happened to be from it.
pub fn list(count: usize, filter: &Filter, index: &Index) -> std::io::Result<Vec<NumberedEntry>> {
    let mut rows = filtered(numbered_by_recency(index)?, filter);

    // Asking for more than exist is not an error, just a shorter list.
    rows.truncate(count);

    Ok(rows)
}

/// Every entry matching `term`, best match first.
///
/// Ranked rather than filtered: fuzzy matching makes a short query match a great
/// many entries, so without an order the feature makes search worse rather than
/// better. Ties break towards the more recent screenshot, which is the one a
/// person is usually reaching for.
///
/// The numbers on the rows stay recency ranks, so `open 3` means the same entry
/// whichever command printed it.
pub fn search(term: &str, filter: &Filter, index: &Index) -> std::io::Result<Vec<NumberedEntry>> {
    let mut scored: Vec<(i32, NumberedEntry)> = filtered(numbered_by_recency(index)?, filter)
        .into_iter()
        .filter_map(|(number, entry)| score(&entry, term).map(|score| (score, (number, entry))))
        .collect();

    // Descending by score; the recency number ascending is the tiebreak, and 1 is
    // the newest.
    scored.sort_by(
        |(left_score, (left_rank, _)), (right_score, (right_rank, _))| {
            right_score.cmp(left_score).then(left_rank.cmp(right_rank))
        },
    );

    Ok(scored.into_iter().map(|(_, row)| row).collect())
}

/// `entries` that match `term`, best first.
///
/// The in-memory half of [`search`], for callers that already hold the entries —
/// the palette re-ranks on every keystroke and reading the index each time would
/// make typing feel heavy.
pub fn rank(entries: &[IndexEntry], term: &str) -> Vec<IndexEntry> {
    let mut scored: Vec<(i32, &IndexEntry)> = entries
        .iter()
        .filter_map(|entry| score(entry, term).map(|score| (score, entry)))
        .collect();

    // Score descending, then newest first so an empty query — which scores every
    // entry the same — still opens on the most recent screenshot.
    scored.sort_by(|(left_score, left), (right_score, right)| {
        right_score
            .cmp(left_score)
            .then(right.timestamp.cmp(&left.timestamp))
    });

    scored.into_iter().map(|(_, entry)| entry.clone()).collect()
}

/// The entry a listing number refers to, or `None` if nothing has that number.
///
/// `None` is the ordinary case of a user typing a number larger than the listing
/// — not an error, which is reserved for the index being unreadable.
pub fn entry_at(number: usize, index: &Index) -> std::io::Result<Option<IndexEntry>> {
    Ok(numbered_by_recency(index)?
        .into_iter()
        .find(|(listed_number, _)| *listed_number == number)
        .map(|(_, entry)| entry))
}

/// How many entries the index holds, for saying what a number should have been.
pub fn entry_count(index: &Index) -> std::io::Result<usize> {
    Ok(index.entries()?.len())
}

/// Everything about `entry` that a search query is allowed to match.
///
/// The `info.md` promises — the filename macOS gave it, the app it came from, and
/// the text Vision read off the image, one field per recognised region so a match
/// can never straddle two unrelated blocks — plus any tags the user added, which
/// exist precisely to be searched.
///
/// The bundle id is deliberately absent: `com.google.Chrome` would match every
/// Google app on a string the user cannot see in the listing.
fn searchable_fields(entry: &IndexEntry) -> impl Iterator<Item = &str> {
    std::iter::once(entry.original_name.as_str())
        .chain(entry.app_name.as_deref())
        .chain(entry.tags.iter().map(String::as_str))
        .chain(entry.text.iter().map(String::as_str))
}

/// How well `entry` matches `term`, or `None` if it does not.
fn score(entry: &IndexEntry, term: &str) -> Option<i32> {
    fuzzy::best_score(term, searchable_fields(entry))
}

/// Whether `entry` matches `term` at all.
#[cfg(test)]
fn matches(entry: &IndexEntry, term: &str) -> bool {
    score(entry, term).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn test_entry() -> IndexEntry {
        IndexEntry {
            pinned: false,
            tags: vec![String::from("receipt")],
            id: uuid::Uuid::new_v4(),
            timestamp: chrono::Utc::now(),
            original_name: String::from("Screenshot 2026-08-24 at 4.06.29 PM.png"),
            current_path: PathBuf::from("/Pictures/Screenshots/2026-08/Chrome.png"),
            app_name: Some(String::from("Google Chrome")),
            bundle_id: Some(String::from("com.google.Chrome")),
            text: vec![String::from("ShotVault OCR probe")],
        }
    }

    #[test]
    fn matches_the_app_name() {
        assert!(matches(&test_entry(), "chrome"));
    }

    #[test]
    fn matches_the_original_filename() {
        assert!(matches(&test_entry(), "2026-08-24"));
    }

    #[test]
    fn matches_the_recognised_text() {
        assert!(matches(&test_entry(), "OCR probe"));
    }

    #[test]
    fn ignores_case_on_both_sides() {
        assert!(matches(&test_entry(), "GOOGLE"));
        assert!(matches(&test_entry(), "shotvault"));
    }

    #[test]
    fn does_not_match_the_bundle_id() {
        // `com.google.Chrome` is not searched: it would match every Google app on
        // a term the user cannot see in the listing.
        assert!(!matches(&test_entry(), "com.google"));
    }

    #[test]
    fn matches_a_tag_the_user_added() {
        assert!(matches(&test_entry(), "receipt"));
    }

    /// `--app` matches the bundle id too, unlike the fuzzy term.
    #[test]
    fn the_app_filter_matches_the_bundle_id() {
        let filter = Filter {
            app: Some(String::from("com.google")),
            ..Filter::default()
        };
        assert!(filter.admits(&test_entry(), chrono::Utc::now()));
    }

    #[test]
    fn the_app_filter_is_a_case_insensitive_substring() {
        let filter = Filter {
            app: Some(String::from("CHROME")),
            ..Filter::default()
        };
        assert!(filter.admits(&test_entry(), chrono::Utc::now()));
    }

    #[test]
    fn the_app_filter_excludes_other_apps() {
        let filter = Filter {
            app: Some(String::from("xcode")),
            ..Filter::default()
        };
        assert!(!filter.admits(&test_entry(), chrono::Utc::now()));
    }

    /// A flag the user typed but left blank must not silently hide everything.
    #[test]
    fn a_blank_app_filter_narrows_nothing() {
        let filter = Filter {
            app: Some(String::from("   ")),
            ..Filter::default()
        };
        assert!(filter.admits(&test_entry(), chrono::Utc::now()));
    }

    #[test]
    fn the_age_filter_keeps_recent_entries() {
        let filter = Filter {
            within_days: Some(7),
            ..Filter::default()
        };

        let mut entry = test_entry();
        entry.timestamp = chrono::Utc::now() - chrono::Duration::days(2);

        assert!(filter.admits(&entry, chrono::Utc::now()));
    }

    #[test]
    fn the_age_filter_drops_older_entries() {
        let filter = Filter {
            within_days: Some(7),
            ..Filter::default()
        };

        let mut entry = test_entry();
        entry.timestamp = chrono::Utc::now() - chrono::Duration::days(30);

        assert!(!filter.admits(&entry, chrono::Utc::now()));
    }

    /// Both conditions have to hold, not either.
    #[test]
    fn the_conditions_are_combined_with_and() {
        let filter = Filter {
            app: Some(String::from("chrome")),
            within_days: Some(7),
        };

        let mut old_chrome = test_entry();
        old_chrome.timestamp = chrono::Utc::now() - chrono::Duration::days(30);

        assert!(!filter.admits(&old_chrome, chrono::Utc::now()));
    }

    #[test]
    fn the_default_filter_admits_everything() {
        let filter = Filter::default();
        assert!(filter.is_empty());
        assert!(filter.admits(&test_entry(), chrono::Utc::now()));
    }

    /// An absurd `--since` must not panic or silently exclude everything.
    #[test]
    fn an_overflowing_age_filter_admits_everything() {
        let filter = Filter {
            within_days: Some(u64::MAX),
            ..Filter::default()
        };
        assert!(filter.admits(&test_entry(), chrono::Utc::now()));
    }

    #[test]
    fn reports_no_match() {
        assert!(!matches(&test_entry(), "zzzzz"));
    }
}
