//! Subsequence scoring, so typing `crgo` finds `cargo test passes`.
//!
//! Deliberately a small greedy matcher rather than a full fzf port: the corpus is
//! one person's screenshots, and the scoring only has to put the obvious hit
//! first.
//!
//! Adapted from ClipVault's `fuzzy.rs`, with one difference that matters here —
//! a screenshot's searchable text is many separate regions Vision read off the
//! image, not one string, so [`best_score`] scores each field and keeps the
//! strongest.

/// Characters scanned per field before giving up.
///
/// A dense screenshot of a terminal can OCR into thousands of characters. Scoring
/// all of it on every keystroke is what would make a live palette feel slow, and a
/// match four thousand characters in isn't something you'd recognise in a one-line
/// preview anyway.
const SCAN_LIMIT: usize = 4096;

/// Every matched character is worth this much before bonuses.
const BASE: i32 = 1;
/// Adjacent to the previous match. Has to outweigh [`WORD_START`], or a query
/// spread across word boundaries outranks the contiguous run the user meant.
const CONSECUTIVE: i32 = 15;
/// First character after a separator.
const WORD_START: i32 = 10;
/// A lowercase-to-uppercase transition, for camelCase identifiers.
const CAMEL_HUMP: i32 = 6;
/// Matching the very first character of the field.
const LEADING: i32 = 12;
/// Charged per skipped character, so tight matches win.
const GAP_PENALTY: i32 = 1;
/// Ceiling on the gap penalty, so one huge gap can't dominate the score.
const MAX_GAP_PENALTY: i32 = 10;

/// Scores `text` against `query`, or `None` if the query isn't a subsequence.
///
/// Higher is better. An empty query matches everything at a flat score, which is
/// what a live palette wants as the box is cleared.
pub fn score(query: &str, text: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }

    let needle: Vec<char> = query.to_lowercase().chars().collect();
    let hay: Vec<char> = text.chars().take(SCAN_LIMIT).collect();

    let mut total = 0i32;
    let mut matched = 0usize;
    let mut previous: Option<usize> = None;

    for (index, raw) in hay.iter().enumerate() {
        if matched == needle.len() {
            break;
        }

        // `to_lowercase` yields an iterator because some characters lower into
        // several; comparing the iterator against one char handles that without
        // allocating per character.
        if !raw.to_lowercase().eq(std::iter::once(needle[matched])) {
            continue;
        }

        let mut bonus = BASE;
        if index == 0 {
            bonus += LEADING;
        } else {
            let before = hay[index - 1];
            if !before.is_alphanumeric() {
                // Start of a word — usually what someone is aiming at.
                bonus += WORD_START;
            } else if before.is_lowercase() && raw.is_uppercase() {
                bonus += CAMEL_HUMP;
            }
        }

        if let Some(previous) = previous {
            let gap = index - previous - 1;
            if gap == 0 {
                // Runs of adjacent characters are the strongest signal that this
                // is the match the user meant.
                bonus += CONSECUTIVE;
            }
            total -= (gap as i32 * GAP_PENALTY).min(MAX_GAP_PENALTY);
        }

        total += bonus;
        previous = Some(index);
        matched += 1;
    }

    (matched == needle.len()).then_some(total)
}

/// The best score `query` achieves against any of `fields`, or `None` if it
/// matches none of them.
///
/// A screenshot is searchable through several separate strings — its filename, the
/// app it came from, and one entry per block of text Vision found. Concatenating
/// them would let a query match by straddling two unrelated blocks, which reads as
/// a false positive; scoring each and taking the maximum keeps every match
/// something the user could point at on the image.
pub fn best_score<'a>(query: &str, fields: impl Iterator<Item = &'a str>) -> Option<i32> {
    fields.filter_map(|field| score(query, field)).max()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_a_plain_substring() {
        assert!(score("cargo", "cargo test passes").is_some());
    }

    #[test]
    fn matches_a_scattered_subsequence() {
        assert!(score("crgo", "cargo").is_some());
        assert!(score("idx", "index.jsonl").is_some());
    }

    #[test]
    fn rejects_characters_out_of_order() {
        assert!(score("ograc", "cargo").is_none());
        assert!(score("xyz", "cargo").is_none());
    }

    #[test]
    fn is_case_insensitive() {
        assert!(score("CARGO", "cargo").is_some());
        assert!(score("cargo", "CARGO").is_some());
    }

    #[test]
    fn an_empty_query_matches_anything() {
        assert_eq!(score("", "whatever"), Some(0));
    }

    #[test]
    fn a_contiguous_run_outscores_a_scattered_one() {
        let tight = score("cargo", "cargo test").unwrap();
        let loose = score("cargo", "c a r g o").unwrap();
        assert!(tight > loose, "tight {tight} should beat loose {loose}");
    }

    #[test]
    fn a_word_start_outscores_a_mid_word_hit() {
        let start = score("cat", "the cat sat").unwrap();
        let middle = score("cat", "concatenate").unwrap();
        assert!(start > middle, "start {start} should beat middle {middle}");
    }

    #[test]
    fn scoring_stops_at_the_scan_limit() {
        let late = format!("{}needle", "x".repeat(SCAN_LIMIT));
        assert!(score("needle", &late).is_none());

        let early = format!("needle{}", "x".repeat(SCAN_LIMIT));
        assert!(score("needle", &early).is_some());
    }

    #[test]
    fn multibyte_text_does_not_panic_or_mismatch() {
        assert!(score("caf", "café ☕ latte").is_some());
        assert!(score("☕", "café ☕ latte").is_some());
    }

    #[test]
    fn best_score_takes_the_strongest_field() {
        let fields = ["Safari", "cargo test passes", "index.jsonl"];
        let best = best_score("cargo", fields.into_iter()).unwrap();
        let direct = score("cargo", "cargo test passes").unwrap();
        assert_eq!(best, direct);
    }

    #[test]
    fn best_score_is_none_when_no_field_matches() {
        let fields = ["Safari", "cargo test passes"];
        assert!(best_score("zzzz", fields.into_iter()).is_none());
    }

    /// The reason fields are scored separately rather than joined: "fool" should
    /// not match by taking "foo" from one block and "l" from the next.
    #[test]
    fn a_match_cannot_straddle_two_fields() {
        let fields = ["foo", "later"];
        assert!(best_score("fool", fields.into_iter()).is_none());
    }
}
