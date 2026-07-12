//! Rebuilding the index from the images in the vault.
//!
//! `info.md` calls the index disposable and says it can be rebuilt by re-scanning.
//! This is what makes that true in practice: the JSONL can be deleted, corrupted,
//! or left behind by a move to a sandboxed container, and the screenshots
//! themselves still carry enough to reconstruct it.
//!
//! What survives in a filename — the app and the filing time — is recovered
//! exactly. What does not — the bundle id, and the name macOS originally gave the
//! file — is lost, and the entry says so rather than guessing.

use std::path::{Path, PathBuf};

use crate::index::IndexEntry;
use crate::ocr;

/// Every `.png` under `directory`, recursively, in a stable order.
///
/// Sorted so a rebuild is deterministic: the same vault produces the same index,
/// which is what lets you diff two rebuilds to see whether anything changed.
pub fn vault_images(directory: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut images = Vec::new();
    collect_images(directory, &mut images)?;
    images.sort();
    Ok(images)
}

fn collect_images(directory: &Path, images: &mut Vec<PathBuf>) -> std::io::Result<()> {
    // A vault that has never been written to is empty, not broken.
    if !directory.try_exists()? {
        return Ok(());
    }

    for entry in std::fs::read_dir(directory)? {
        let path = entry?.path();

        if path.is_dir() {
            collect_images(&path, images)?;
            continue;
        }

        let is_png = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("png"));

        let is_hidden = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with('.'));

        if is_png && !is_hidden {
            images.push(path);
        }
    }

    Ok(())
}

/// The app name and filing time encoded in a filed screenshot's name.
///
/// Filed names look like `Google-Chrome-2026-08-24-161925.png`, or with a `-2`
/// before the extension when two landed in the same second. The app name may
/// itself contain dashes, so the timestamp is found by scanning from the right
/// rather than by splitting from the left.
pub fn parse_filed_name(stem: &str) -> Option<(String, chrono::NaiveDateTime)> {
    let parts: Vec<&str> = stem.split('-').collect();

    // Try the longest candidate first so a trailing collision counter is not
    // mistaken for part of the timestamp.
    for end in (4..=parts.len()).rev() {
        let start = end - 4;
        let candidate = parts[start..end].join("-");

        let Ok(when) = chrono::NaiveDateTime::parse_from_str(&candidate, "%Y-%m-%d-%H%M%S") else {
            continue;
        };

        // Everything before the timestamp is the app name; nothing before it
        // means the file was not named by ShotVault.
        if start == 0 {
            return None;
        }

        return Some((parts[..start].join("-"), when));
    }

    None
}

/// An index entry reconstructed from one image on disk.
///
/// OCR is re-run, because the text is the one thing worth having and the image is
/// still there to read. Everything else comes from the filename, the filesystem,
/// or is honestly absent.
pub fn entry_for(path: &Path) -> IndexEntry {
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();

    let filed = parse_filed_name(stem);

    let app_name = filed.as_ref().map(|(app, _)| app.replace('-', " "));

    // Prefer the time in the name, which is when ShotVault filed it. Fall back to
    // the file's own modification time for anything it did not name.
    let timestamp = filed
        .as_ref()
        .map(|(_, when)| when.and_utc())
        .or_else(|| {
            std::fs::metadata(path)
                .and_then(|metadata| metadata.modified())
                .ok()
                .map(chrono::DateTime::<chrono::Utc>::from)
        })
        .unwrap_or_else(chrono::Utc::now);

    let text = ocr::path_to_url(path)
        .and_then(|url| ocr::recognize_text(&url).ok())
        .unwrap_or_default();

    IndexEntry {
        id: uuid::Uuid::new_v4(),
        timestamp,
        // The name macOS gave it is gone; the current name is the honest answer.
        original_name: path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        current_path: path.to_path_buf(),
        app_name,
        // Never recoverable from a filename, and guessing one would be worse than
        // admitting it is missing.
        bundle_id: None,
        // Neither survives in a filename, so a rebuild cannot restore them.
        // Losing a pin is the reason `rebuild` warns before it runs.
        pinned: false,
        tags: Vec::new(),
        text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_app_and_time_out_of_a_filed_name() {
        let (app, when) = parse_filed_name("Code-2026-08-24-161925").unwrap();
        assert_eq!(app, "Code");
        assert_eq!(
            when.format("%Y-%m-%d %H:%M:%S").to_string(),
            "2026-08-24 16:19:25"
        );
    }

    /// App names with dashes are why the timestamp is found from the right.
    #[test]
    fn handles_an_app_name_containing_dashes() {
        let (app, _) = parse_filed_name("Google-Chrome-2026-08-24-161925").unwrap();
        assert_eq!(app, "Google-Chrome");
    }

    /// The `-2` a same-second collision adds must not be read as the timestamp.
    #[test]
    fn ignores_a_collision_counter() {
        let (app, when) = parse_filed_name("Code-2026-08-24-161925-2").unwrap();
        assert_eq!(app, "Code");
        assert_eq!(when.format("%H%M%S").to_string(), "161925");
    }

    #[test]
    fn rejects_a_name_shotvault_did_not_write() {
        assert!(parse_filed_name("Screenshot 2026-08-24 at 4.06.29 PM").is_none());
        assert!(parse_filed_name("holiday-photo").is_none());
    }

    /// A bare timestamp with no app in front of it is not a filed name.
    #[test]
    fn rejects_a_timestamp_with_no_app_name() {
        assert!(parse_filed_name("2026-08-24-161925").is_none());
    }
}
