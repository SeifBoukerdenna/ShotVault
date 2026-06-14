//! Per-app rules: what to do with a screenshot based on where it came from.
//!
//! The last of the stretch items in `info.md`. Screenshots from one app are
//! almost never the same kind of thing as screenshots from another — the ones
//! from a banking site are receipts worth keeping, the ones from a chat client
//! are noise — and the app is the only fact about a screenshot that is known
//! before anyone has looked at it.
//!
//! A rule turns that fact into the two things the rest of the app already acts
//! on: tags, which search matches, and the pin, which retention obeys. Nothing
//! here invents a new mechanism, which is deliberate — a rule that routed
//! screenshots to a different folder would fork the vault layout that `rebuild`
//! depends on, for a convenience `tags` already covers.
//!
//! Rules are config, not code: they live in `config.json` and are matched
//! case-insensitively against both the app's display name and its bundle id.

use serde::{Deserialize, Serialize};

use crate::index::IndexEntry;
use crate::source::Source;

/// One rule: which app it is about, and what should happen to its screenshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    /// Matched as a case-insensitive substring of the app name or bundle id.
    ///
    /// A substring so `chrome` covers `Google Chrome`, and the bundle id so
    /// `com.apple.` can name every Apple app at once — which an exact display
    /// name could not, and which is the main reason anyone writes a rule.
    pub app: String,

    /// Labels applied to matching screenshots as they are filed.
    ///
    /// The same field the user's own `tag` command writes, so a rule's labels are
    /// searchable, visible and removable exactly like hand-added ones.
    #[serde(default)]
    pub tags: Vec<String>,

    /// Whether matching screenshots are kept regardless of retention.
    ///
    /// The one setting with teeth: retention deletes files, and this is how "keep
    /// everything from my bank, prune everything else" is expressed.
    #[serde(default)]
    pub pin: bool,
}

impl Rule {
    /// Whether this rule is about the app a screenshot came from.
    ///
    /// A blank pattern matches nothing rather than everything. Read the other
    /// way, an empty string is a substring of every field, so a half-typed rule
    /// would silently tag and pin the entire vault.
    pub fn matches(&self, app_name: Option<&str>, bundle_id: Option<&str>) -> bool {
        let pattern = self.app.trim().to_lowercase();

        if pattern.is_empty() {
            return false;
        }

        [app_name, bundle_id]
            .into_iter()
            .flatten()
            .any(|field| field.to_lowercase().contains(&pattern))
    }
}

/// What every matching rule, taken together, says about one screenshot.
///
/// Rules accumulate rather than the first match winning: two rules that both
/// describe an app are two independent statements about it, and dropping one
/// because another was listed first would make the order of a config file carry
/// meaning nobody wrote down.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Verdict {
    /// Labels to add, lowercased and de-duplicated.
    pub tags: Vec<String>,

    /// Whether any matching rule asked for the screenshot to be pinned.
    pub pin: bool,
}

/// The combined verdict of `rules` on a screenshot from `app_name`/`bundle_id`.
pub fn verdict(rules: &[Rule], app_name: Option<&str>, bundle_id: Option<&str>) -> Verdict {
    let mut verdict = Verdict::default();

    for rule in rules
        .iter()
        .filter(|rule| rule.matches(app_name, bundle_id))
    {
        verdict.pin |= rule.pin;

        for tag in &rule.tags {
            // Lowercased to match what `tag` writes, so a rule and a hand-typed
            // label of the same word stay one tag rather than two that search
            // treats alike but the gallery shows twice.
            let label = tag.trim().to_lowercase();

            if !label.is_empty() && !verdict.tags.contains(&label) {
                verdict.tags.push(label);
            }
        }
    }

    verdict
}

/// Applies `rules` to an entry that has just been filed.
///
/// Additive on both fields. A rule may pin an entry but never unpin one, and may
/// add tags but never remove them — so re-running rules over an entry the user
/// has since edited cannot undo what they did by hand.
pub fn apply(rules: &[Rule], source: &Source, entry: &mut IndexEntry) {
    let verdict = verdict(rules, source.name.as_deref(), source.bundle_id.as_deref());

    entry.pinned |= verdict.pin;

    for tag in verdict.tags {
        if !entry.tags.contains(&tag) {
            entry.tags.push(tag);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn rule(app: &str, tags: &[&str], pin: bool) -> Rule {
        Rule {
            app: String::from(app),
            tags: tags.iter().map(|tag| tag.to_string()).collect(),
            pin,
        }
    }

    fn source(name: &str, bundle_id: &str) -> Source {
        Source {
            name: Some(String::from(name)),
            bundle_id: Some(String::from(bundle_id)),
        }
    }

    fn entry() -> IndexEntry {
        IndexEntry {
            id: uuid::Uuid::new_v4(),
            timestamp: chrono::Utc::now(),
            original_name: String::from("Screenshot.png"),
            current_path: PathBuf::from("/Pictures/Screenshots/2026-08/Chrome.png"),
            app_name: Some(String::from("Google Chrome")),
            bundle_id: Some(String::from("com.google.Chrome")),
            pinned: false,
            tags: Vec::new(),
            text: Vec::new(),
        }
    }

    #[test]
    fn matches_a_substring_of_the_display_name() {
        assert!(rule("chrome", &[], false).matches(Some("Google Chrome"), None));
    }

    #[test]
    fn matches_a_substring_of_the_bundle_id() {
        // The reason bundle ids are matched at all: one rule for every Apple app.
        assert!(rule("com.apple.", &[], false).matches(Some("Safari"), Some("com.apple.Safari")));
    }

    #[test]
    fn ignores_case_on_both_sides() {
        assert!(rule("CHROME", &[], false).matches(Some("google chrome"), None));
    }

    /// A half-written rule must not claim the entire vault.
    #[test]
    fn a_blank_pattern_matches_nothing() {
        assert!(!rule("   ", &[], false).matches(Some("Google Chrome"), Some("com.google.Chrome")));
    }

    #[test]
    fn an_unattributed_screenshot_matches_nothing() {
        assert!(!rule("chrome", &[], false).matches(None, None));
    }

    #[test]
    fn every_matching_rule_contributes() {
        let rules = [
            rule("chrome", &["web"], false),
            rule("com.google", &["work"], true),
        ];

        let verdict = verdict(&rules, Some("Google Chrome"), Some("com.google.Chrome"));

        assert_eq!(verdict.tags, vec!["web", "work"]);
        assert!(verdict.pin, "a later rule's pin still counts");
    }

    #[test]
    fn non_matching_rules_contribute_nothing() {
        let rules = [rule("xcode", &["dev"], true)];
        assert_eq!(
            verdict(&rules, Some("Google Chrome"), Some("com.google.Chrome")),
            Verdict::default()
        );
    }

    #[test]
    fn tags_are_lowercased_and_deduplicated() {
        let rules = [rule("chrome", &["Receipt", "receipt", "  RECEIPT "], false)];
        assert_eq!(
            verdict(&rules, Some("Google Chrome"), None).tags,
            ["receipt"]
        );
    }

    #[test]
    fn blank_tags_are_dropped() {
        let rules = [rule("chrome", &["", "  ", "web"], false)];
        assert_eq!(verdict(&rules, Some("Google Chrome"), None).tags, ["web"]);
    }

    #[test]
    fn applying_adds_tags_and_the_pin() {
        let mut entry = entry();
        apply(
            &[rule("chrome", &["web"], true)],
            &source("Google Chrome", "com.google.Chrome"),
            &mut entry,
        );

        assert_eq!(entry.tags, ["web"]);
        assert!(entry.pinned);
    }

    /// Rules are additive: re-running them cannot undo a hand pin.
    #[test]
    fn applying_never_unpins() {
        let mut entry = entry();
        entry.pinned = true;

        apply(
            &[rule("chrome", &[], false)],
            &source("Google Chrome", "com.google.Chrome"),
            &mut entry,
        );

        assert!(entry.pinned);
    }

    #[test]
    fn applying_does_not_duplicate_a_tag_already_there() {
        let mut entry = entry();
        entry.tags = vec![String::from("web")];

        apply(
            &[rule("chrome", &["web"], false)],
            &source("Google Chrome", "com.google.Chrome"),
            &mut entry,
        );

        assert_eq!(entry.tags, ["web"]);
    }

    #[test]
    fn no_rules_change_nothing() {
        let mut entry = entry();
        apply(
            &[],
            &source("Google Chrome", "com.google.Chrome"),
            &mut entry,
        );

        assert!(entry.tags.is_empty());
        assert!(!entry.pinned);
    }

    /// Rules are stored in `config.json`, so an older file has no `rules` key and
    /// a hand-written rule may give only the app.
    #[test]
    fn a_rule_needs_only_an_app() {
        let parsed: Rule = serde_json::from_str(r#"{"app":"Xcode"}"#).unwrap();
        assert_eq!(parsed, rule("Xcode", &[], false));
    }
}
