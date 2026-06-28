//! Deleting screenshots that have aged out.
//!
//! Off unless the user turns it on: deleting someone's screenshots because a
//! default said so is not a decision an app gets to make. When it is on, the
//! image is removed and its index entry with it, so `list` never shows a row
//! whose file has been deleted by the app itself.

use crate::config::Config;
use crate::index::{Index, IndexEntry};

/// What a prune did, so the caller can report it without recounting.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Pruned {
    /// Images deleted from the vault.
    pub images: usize,
    /// Entries dropped from the index.
    pub entries: usize,
}

impl Pruned {
    pub fn is_empty(&self) -> bool {
        self.images == 0 && self.entries == 0
    }
}

/// Entries old enough to delete, given a cutoff.
///
/// Split out from the deleting so the rule itself is testable without a vault
/// full of real screenshots to destroy.
pub fn expired(entries: &[IndexEntry], cutoff: chrono::DateTime<chrono::Utc>) -> Vec<&IndexEntry> {
    entries
        .iter()
        // A pin is the one thing that outranks the retention rule. Deleting a
        // screenshot someone deliberately kept would be the worst bug this
        // program could have.
        .filter(|entry| !entry.pinned && entry.timestamp < cutoff)
        .collect()
}

/// The moment before which a screenshot has aged out, or `None` if there is none.
///
/// `retention_days as i64` was the obvious spelling and the dangerous one: a
/// retention above `i64::MAX` wraps to a negative number of days, which moves the
/// cutoff into the *future* and marks the entire vault expired. This command
/// deletes files, so the conversion that cannot silently invert its own meaning
/// is the one worth having — `None` here keeps everything.
pub fn cutoff_for(
    retention_days: u64,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<chrono::DateTime<chrono::Utc>> {
    i64::try_from(retention_days)
        .ok()
        .and_then(chrono::Duration::try_days)
        .and_then(|window| now.checked_sub_signed(window))
}

/// Deletes everything older than the configured retention, if it is enabled.
pub fn prune(config: &Config, index: &Index) -> std::io::Result<Pruned> {
    if config.retention_days == 0 {
        return Ok(Pruned::default());
    }

    let Some(cutoff) = cutoff_for(config.retention_days, chrono::Utc::now()) else {
        // Only reachable with an absurd retention; keeping everything is the safe
        // reading of "I could not work out the cutoff".
        return Ok(Pruned::default());
    };

    let entries = index.entries()?;
    let doomed: Vec<&IndexEntry> = expired(&entries, cutoff);

    if doomed.is_empty() {
        return Ok(Pruned::default());
    }

    let mut pruned = Pruned {
        images: 0,
        entries: doomed.len(),
    };

    for entry in &doomed {
        match std::fs::remove_file(&entry.current_path) {
            Ok(()) => pruned.images += 1,
            // Already gone is the outcome we wanted; anything else is worth
            // saying out loud, but not worth abandoning the rest of the prune.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => eprintln!(
                "shotvault: could not delete {}: {error}",
                entry.current_path.display()
            ),
        }
    }

    let doomed_ids: std::collections::HashSet<uuid::Uuid> =
        doomed.iter().map(|entry| entry.id).collect();

    let kept: Vec<IndexEntry> = entries
        .into_iter()
        .filter(|entry| !doomed_ids.contains(&entry.id))
        .collect();

    index.replace_all(&kept)?;

    Ok(pruned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn entry_aged(days: i64) -> IndexEntry {
        IndexEntry {
            pinned: false,
            tags: Vec::new(),
            id: uuid::Uuid::new_v4(),
            timestamp: chrono::Utc::now() - chrono::Duration::days(days),
            original_name: String::from("Screenshot.png"),
            current_path: PathBuf::from("/nowhere/Screenshot.png"),
            app_name: None,
            bundle_id: None,
            text: Vec::new(),
        }
    }

    #[test]
    fn nothing_expires_when_everything_is_recent() {
        let entries = vec![entry_aged(1), entry_aged(2)];
        let cutoff = chrono::Utc::now() - chrono::Duration::days(30);
        assert!(expired(&entries, cutoff).is_empty());
    }

    #[test]
    fn only_entries_past_the_cutoff_expire() {
        let entries = vec![entry_aged(1), entry_aged(40), entry_aged(90)];
        let cutoff = chrono::Utc::now() - chrono::Duration::days(30);
        assert_eq!(expired(&entries, cutoff).len(), 2);
    }

    /// The boundary is the one people reason about: "keep 30 days" must not
    /// delete something taken 29 days ago.
    #[test]
    fn an_entry_just_inside_the_window_survives() {
        let entries = vec![entry_aged(29)];
        let cutoff = chrono::Utc::now() - chrono::Duration::days(30);
        assert!(expired(&entries, cutoff).is_empty());
    }

    /// The whole point of a pin.
    #[test]
    fn a_pinned_entry_never_expires() {
        let mut ancient = entry_aged(9_000);
        ancient.pinned = true;

        let entries = vec![ancient, entry_aged(9_000)];
        let cutoff = chrono::Utc::now() - chrono::Duration::days(30);

        assert_eq!(
            expired(&entries, cutoff).len(),
            1,
            "the pinned entry was marked for deletion"
        );
    }

    /// The bug this guards: `retention_days as i64` wraps to a negative number
    /// of days, putting the cutoff in the future and marking every screenshot in
    /// the vault expired. On a command that deletes files, that is total loss.
    #[test]
    fn an_absurd_retention_yields_no_cutoff_rather_than_a_future_one() {
        let now = chrono::Utc::now();

        assert_eq!(cutoff_for(u64::MAX, now), None);
        assert!(
            cutoff_for(i64::MAX as u64 + 1, now).is_none(),
            "one past i64::MAX is exactly where the cast used to flip sign"
        );
    }

    #[test]
    fn an_ordinary_retention_yields_a_cutoff_in_the_past() {
        let now = chrono::Utc::now();
        let cutoff = cutoff_for(30, now).expect("30 days is a real window");

        assert!(cutoff < now);
        assert_eq!((now - cutoff).num_days(), 30);
    }

    #[test]
    fn retention_disabled_prunes_nothing() {
        let config = Config {
            retention_days: 0,
            ..Config::default()
        };

        let directory =
            std::env::temp_dir().join(format!("shotvault-retention-{}", std::process::id()));

        // Cleared first: the directory is named by pid, and a previous run of the
        // suite in the same process would otherwise leave an entry behind and
        // make this fail intermittently.
        let _ = std::fs::remove_dir_all(&directory);

        let index = Index::open(directory.clone()).unwrap();
        index.append(&entry_aged(9_000)).unwrap();

        assert_eq!(prune(&config, &index).unwrap(), Pruned::default());
        assert_eq!(index.entries().unwrap().len(), 1, "entry was pruned anyway");

        let _ = std::fs::remove_dir_all(&directory);
    }
}
