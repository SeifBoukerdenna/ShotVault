//! A self-check: what ShotVault can actually see from where it is running.
//!
//! Exists because the answer changes with how the app was built. Sandboxed, the
//! data directory moves into the container and the screenshot folder is
//! unreachable until the user grants it; unsandboxed, everything is simply
//! there. Guessing which situation you are in from a symptom is miserable, so
//! this asks the filesystem directly.

use std::path::Path;

use crate::config::Config;
use crate::index::Index;
use crate::{config, paths, vault};

/// Writes the report to stdout.
pub fn report() {
    let settings = config::load();

    println!("ShotVault {}", env!("CARGO_PKG_VERSION"));
    println!(
        "  sandboxed:        {}",
        if paths::is_sandboxed() { "yes" } else { "no" }
    );
    println!(
        "  data directory:   {}",
        paths::shotvault_directory().display()
    );

    let watch_directory = settings.effective_watch_directory();
    println!(
        "  watch folder:     {}  [{}]",
        watch_directory.display(),
        readable(&watch_directory)
    );

    let vault_directory = settings
        .effective_picture_directory()
        .join(vault::VAULT_FOLDER_NAME);
    println!(
        "  vault:            {}  [{}]",
        vault_directory.display(),
        writable(&vault_directory)
    );

    println!("  folder bookmark:  {}", bookmark_state(&settings));
    println!("  retention:        {}", retention_state(&settings));
    println!("  per-app rules:    {}", rules_state(&settings));

    match Index::open(paths::shotvault_directory()).and_then(|index| index.entries()) {
        Ok(entries) => println!("  indexed:          {} screenshots", entries.len()),
        Err(error) => println!("  indexed:          unreadable ({error})"),
    }
}

/// Whether the directory can actually be listed, not merely whether it exists.
///
/// macOS gates the Desktop behind a consent prompt, so a path can exist and
/// still be unreadable. That is the distinction worth reporting: "not found"
/// sends you looking for the folder, "denied" sends you to the permission.
fn readable(directory: &Path) -> String {
    match std::fs::read_dir(directory) {
        Ok(_) => String::from("readable"),
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            String::from("DENIED — choose it in Preferences")
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::from("missing"),
        Err(error) => format!("unreadable ({error})"),
    }
}

/// Whether a file can be created in the directory, creating it if absent.
fn writable(directory: &Path) -> String {
    if let Err(error) = std::fs::create_dir_all(directory) {
        return match error.kind() {
            std::io::ErrorKind::PermissionDenied => String::from("DENIED"),
            _ => format!("uncreatable ({error})"),
        };
    }

    let probe = directory.join(".shotvault-write-probe");

    match std::fs::write(&probe, b"") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            String::from("writable")
        }
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            String::from("DENIED")
        }
        Err(error) => format!("unwritable ({error})"),
    }
}

fn bookmark_state(settings: &Config) -> String {
    let Some(encoded) = settings.watch_bookmark.as_deref() else {
        return String::from("none saved");
    };

    match crate::bookmark::resolve(encoded) {
        Some((path, _access)) => format!("resolves to {}", path.display()),
        None => String::from("saved but will not resolve — re-choose the folder"),
    }
}

/// How retention is set, in the terms the user set it in.
///
/// Spelled out rather than printed as a number because this is the one setting
/// that deletes files, and "0" reading as "delete immediately" is exactly the
/// misunderstanding worth spending a line to prevent.
fn retention_state(settings: &Config) -> String {
    match settings.retention_days {
        0 => String::from("off — nothing is deleted"),
        days => format!("{days} days"),
    }
}

/// How many rules are live, and what they are about.
fn rules_state(settings: &Config) -> String {
    if settings.rules.is_empty() {
        return String::from("none");
    }

    let apps: Vec<&str> = settings
        .rules
        .iter()
        .map(|rule| rule.app.as_str())
        .collect();

    format!("{} ({})", settings.rules.len(), apps.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::rules::Rule;

    #[test]
    fn a_listable_directory_reads_as_readable() {
        assert_eq!(readable(&std::env::temp_dir()), "readable");
    }

    /// "missing" sends you looking for the folder; "DENIED" sends you to the
    /// permission. Collapsing the two is what makes a report useless.
    #[test]
    fn a_directory_that_is_not_there_reads_as_missing() {
        assert_eq!(
            readable(Path::new("/nonexistent/shotvault/desktop")),
            "missing"
        );
    }

    #[test]
    fn a_writable_directory_reports_writable_and_leaves_no_probe_behind() {
        let dir = std::env::temp_dir().join(format!("shotvault-doctor-{}", std::process::id()));
        assert_eq!(writable(&dir), "writable");
        assert!(dir.is_dir(), "the directory should have been created");
        assert!(
            !dir.join(".shotvault-write-probe").exists(),
            "the probe file must be cleaned up"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Retention is the one setting that deletes files, and "0" reading as
    /// "delete immediately" is the misunderstanding worth spelling out.
    #[test]
    fn zero_retention_is_spelled_out_as_off() {
        let settings = Config {
            retention_days: 0,
            ..Config::default()
        };
        assert_eq!(retention_state(&settings), "off — nothing is deleted");
    }

    #[test]
    fn a_retention_window_is_reported_in_days() {
        let settings = Config {
            retention_days: 30,
            ..Config::default()
        };
        assert_eq!(retention_state(&settings), "30 days");
    }

    #[test]
    fn no_rules_reads_as_none() {
        assert_eq!(rules_state(&Config::default()), "none");
    }

    #[test]
    fn rules_are_reported_with_the_apps_they_are_about() {
        let settings = Config {
            rules: vec![
                Rule {
                    app: String::from("chrome"),
                    tags: vec![String::from("web")],
                    pin: false,
                },
                Rule {
                    app: String::from("com.apple."),
                    tags: Vec::new(),
                    pin: true,
                },
            ],
            ..Config::default()
        };
        assert_eq!(rules_state(&settings), "2 (chrome, com.apple.)");
    }

    #[test]
    fn no_saved_bookmark_reads_as_none_saved() {
        assert_eq!(bookmark_state(&Config::default()), "none saved");
    }

    /// A bookmark that will not resolve is the actionable case: the folder moved
    /// or the grant lapsed, and the fix is to choose it again.
    #[test]
    fn a_bookmark_that_cannot_be_resolved_says_so() {
        let settings = Config {
            watch_bookmark: Some(String::from("not-base64-at-all")),
            ..Config::default()
        };
        assert_eq!(
            bookmark_state(&settings),
            "saved but will not resolve — re-choose the folder"
        );
    }
}
