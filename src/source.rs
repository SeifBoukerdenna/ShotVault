//! Which app a screenshot was taken from, and how that becomes a filename.

/// The app that was frontmost when a screenshot was taken.
///
/// Both fields are independent: an app can report a name without a bundle id, or
/// the reverse, so neither is allowed to stand in for the other.
#[derive(Debug, Clone)]
pub struct Source {
    /// Display name, e.g. "Safari". Localised — what the user sees in the menu bar.
    pub name: Option<String>,

    /// Bundle id, e.g. "com.apple.Safari". Stable and machine-readable.
    pub bundle_id: Option<String>,
}

impl Source {
    /// The app frontmost right now.
    ///
    /// Best-effort attribution: this is read when the filesystem event arrives,
    /// which is a beat after the shutter, so switching apps fast enough can credit
    /// the wrong one. Being occasionally wrong beats being absent.
    ///
    /// Every field comes back empty when nothing is frontmost at all.
    pub fn frontmost() -> Self {
        let frontmost_app = objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication();

        // Read both fields off one app object. Querying twice would let the user
        // switch apps in between and produce a name and a bundle id from different
        // applications.
        if let Some(app) = frontmost_app {
            Self {
                name: app.localizedName().map(|name| name.to_string()),
                bundle_id: app
                    .bundleIdentifier()
                    .map(|bundle_id| bundle_id.to_string()),
            }
        } else {
            Self {
                name: None,
                bundle_id: None,
            }
        }
    }

    /// The leading part of a filed screenshot's name, e.g. `Google-Chrome`.
    ///
    /// Named `filename_stem` rather than `file_stem` to avoid being read as
    /// [`std::path::Path::file_stem`], which means something else entirely — the
    /// name of an existing file minus its extension.
    pub fn filename_stem(&self) -> String {
        sanitize_for_filename(self.name.as_deref().unwrap_or(UNNAMED))
    }
}

/// What the name becomes when there is nothing left of it after cleaning.
const UNNAMED: &str = "Unknown";

/// A filename component maxes out at 255 bytes. This leaves room for the
/// `-YYYY-MM-DD-HHMMSS.png` the stem is dressed up with, and for the `-N` that
/// `first_free_name` appends on a collision.
const MAX_NAME_BYTES: usize = 200;

/// Turns an app's localised name into something safe to use as a filename stem.
///
/// App names are display strings — nothing stops `localizedName` handing back
/// `Foo/Bar: Baz`. Four things get fixed, in descending order of how much damage
/// they do:
///
/// - **`/`** is the path separator. `A/B` doesn't make an odd filename, it makes
///   a *path*, so the rename lands somewhere unintended or fails outright.
/// - **A leading `.`** hides the file, and `as_screenshot_event` rejects hidden
///   files — a screenshot filed that way would be invisible to any later rescan
///   of the vault.
/// - **`:`** is legal on APFS, but Finder still swaps `:` and `/` when it draws a
///   name, a holdover from HFS. Such names simply look wrong in the UI.
/// - **Length**, capped above.
///
/// Whitespace becomes `-` as well. For a plain space that is a choice, not a fix:
/// `Google Chrome` is a perfectly legal filename and Finder renders it fine, but
/// the stem is already glued to its timestamp with `-`, so
/// `Google-Chrome-2026-08-21-180540.png` reads as one token everywhere — including
/// on a command line, where the quoting a space demands is a small permanent tax.
/// Tabs, newlines and other control characters go the same way with less debate:
/// they are legal in a filename and unreadable in every tool that shows one.
///
/// Runs of `-` collapse, so `Foo/Bar: Baz` gives `Foo-Bar-Baz` rather than
/// `Foo-Bar--Baz`, and a name that cleans away to nothing (`///`) comes back as
/// [`UNNAMED`] instead of an empty stem.
pub fn sanitize_for_filename(name: &str) -> String {
    let mut sanitized = String::with_capacity(name.len());

    for character in name.chars() {
        let character = match character {
            '/' | ':' => '-',
            other if other.is_whitespace() || other.is_control() => '-',
            other => other,
        };

        // Collapse runs of separators, and never open with one.
        if character == '-' && (sanitized.is_empty() || sanitized.ends_with('-')) {
            continue;
        }

        // A leading dot only hides the file; anywhere else it is just a dot.
        if character == '.' && sanitized.is_empty() {
            continue;
        }

        sanitized.push(character);
    }

    // Trailing separators are only ever noise in a name.
    while sanitized.ends_with('-') {
        sanitized.pop();
    }

    if sanitized.len() > MAX_NAME_BYTES {
        // `truncate` panics mid-codepoint, so walk back to the nearest boundary.
        let boundary = (0..=MAX_NAME_BYTES)
            .rev()
            .find(|&index| sanitized.is_char_boundary(index))
            .unwrap_or(0);
        sanitized.truncate(boundary);

        while sanitized.ends_with('-') {
            sanitized.pop();
        }
    }

    if sanitized.is_empty() {
        return String::from(UNNAMED);
    }

    sanitized
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_path_separators() {
        assert_eq!(sanitize_for_filename("A/B"), "A-B");
    }

    #[test]
    fn replaces_colons() {
        assert_eq!(sanitize_for_filename("Foo: Bar"), "Foo-Bar");
    }

    #[test]
    fn replaces_spaces() {
        assert_eq!(sanitize_for_filename("Google Chrome"), "Google-Chrome");
    }

    #[test]
    fn replaces_tabs() {
        assert_eq!(sanitize_for_filename("Google\tChrome"), "Google-Chrome");
    }

    #[test]
    fn collapses_runs_of_separators() {
        assert_eq!(sanitize_for_filename("Foo/Bar: Baz"), "Foo-Bar-Baz");
    }

    #[test]
    fn strips_leading_dot() {
        assert_eq!(sanitize_for_filename(".Terminal"), "Terminal");
    }

    #[test]
    fn keeps_dots_that_are_not_leading() {
        assert_eq!(
            sanitize_for_filename("Google Chrome.app"),
            "Google-Chrome.app"
        );
    }

    #[test]
    fn falls_back_when_nothing_survives() {
        assert_eq!(sanitize_for_filename("///"), UNNAMED);
    }

    #[test]
    fn leaves_ordinary_names_alone() {
        assert_eq!(sanitize_for_filename("Xcode"), "Xcode");
    }

    #[test]
    fn truncates_long_names() {
        assert_eq!(
            sanitize_for_filename(&"A".repeat(300)).len(),
            MAX_NAME_BYTES
        );
    }

    #[test]
    fn truncates_on_a_character_boundary() {
        // '€' is three bytes and 200 is not a multiple of three, so the cap lands
        // mid-character and truncation has to back off to 198 rather than panic.
        let truncated = sanitize_for_filename(&"€".repeat(300));
        assert_eq!(truncated.len(), 198);
        assert_eq!(truncated.chars().count(), 66);
    }

    #[test]
    fn never_ends_on_a_separator_after_truncating() {
        let name = format!("{} {}", "A".repeat(MAX_NAME_BYTES), "B");
        assert_eq!(sanitize_for_filename(&name), "A".repeat(MAX_NAME_BYTES));
    }
}
