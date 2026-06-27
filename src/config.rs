//! User settings, stored at `<shotvault dir>/config.json`.
//!
//! Everything here was a hardcoded constant until preferences existed. The
//! defaults are what those constants were, so an absent or partial config file
//! behaves exactly like the build before it.
//!
//! Settings are never important enough to stop the app starting: a corrupt file
//! falls back to defaults rather than refusing to run.

use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::paths;
use crate::rules::Rule;

/// How many recent screenshots the menu bar lists.
const DEFAULT_MENU_ENTRIES: usize = 12;

/// Days a screenshot is kept before retention prunes it. 0 disables pruning.
const DEFAULT_RETENTION_DAYS: u64 = 0;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Folder to watch for new screenshots.
    ///
    /// `None` means "ask macOS", which is [`paths::default_watch_directory`].
    /// Set explicitly once the user has chosen a folder — which under the App
    /// Sandbox is the only way we are allowed to reach one at all.
    pub watch_directory: Option<PathBuf>,

    /// Folder the dated vault folders are created under.
    ///
    /// `None` means `~/Pictures`, which the sandbox grants outright.
    pub picture_directory: Option<PathBuf>,

    /// Global shortcut for the search palette, in the form `global-hotkey`
    /// parses, e.g. `cmd+shift+KeyF`.
    ///
    /// ⌘⇧F and ⌘⇧L rather than anything more inventive: F is what every app on
    /// the system uses for find and L for library, so the pair is guessable
    /// without being told. The shift is what keeps them from stealing ⌘F and ⌘L
    /// out of every other app — a *global* shortcut is global, and taking a key
    /// that common would be worse than having none.
    pub hotkey: String,

    /// Global shortcut for the gallery window.
    ///
    /// A second registration rather than a menu accelerator: a status-bar menu's
    /// key equivalents only fire while that menu is open, so one shown against a
    /// row reads as broken to anyone who tries it from anywhere else.
    pub gallery_hotkey: String,

    /// How many recent screenshots the menu lists.
    pub menu_entries: usize,

    /// Days to keep a screenshot before it is pruned. 0 keeps everything.
    ///
    /// Off by default on purpose: deleting someone's screenshots because a
    /// default said so is not a decision an app should make for them.
    pub retention_days: u64,

    /// Whether the first-run explanation has been shown.
    ///
    /// Sandboxed, the app cannot reach the screenshot folder until the user
    /// picks it, so a first launch that silently does nothing is the default
    /// experience unless something explains why.
    #[serde(default)]
    pub onboarded: bool,
    /// What the main shortcut opens: "menu" or "search".
    pub hotkey_opens: String,

    /// Per-app rules applied to a screenshot as it is filed.
    ///
    /// Empty by default, and additive when not — a rule can tag and pin, never
    /// untag or unpin, so a config file cannot silently undo something the user
    /// did by hand. See [`crate::rules`].
    #[serde(default)]
    pub rules: Vec<Rule>,

    /// Security-scoped bookmark for [`Self::watch_directory`], base64-encoded.
    ///
    /// Only meaningful in a sandboxed build, where a path alone grants nothing —
    /// the bookmark is the permission, and it has to be resolved on every launch.
    pub watch_bookmark: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            watch_directory: None,
            picture_directory: None,
            hotkey: String::from("cmd+shift+KeyF"),
            gallery_hotkey: String::from("cmd+shift+KeyL"),
            menu_entries: DEFAULT_MENU_ENTRIES,
            retention_days: DEFAULT_RETENTION_DAYS,
            onboarded: false,
            hotkey_opens: String::from(OPENS_SEARCH),
            rules: Vec::new(),
            watch_bookmark: None,
        }
    }
}

/// Values accepted by [`Config::hotkey_opens`].
pub const OPENS_MENU: &str = "menu";
pub const OPENS_SEARCH: &str = "search";

impl Config {
    /// Clamps values that would make the app unusable if hand-edited to something
    /// silly — no menu entries hides the history, an empty hotkey registers
    /// nothing.
    pub fn sanitized(mut self) -> Self {
        let defaults = Config::default();

        if self.hotkey.trim().is_empty() {
            self.hotkey = defaults.hotkey;
        }

        if self.gallery_hotkey.trim().is_empty() {
            self.gallery_hotkey = defaults.gallery_hotkey;
        }

        self.menu_entries = self.menu_entries.clamp(1, 50);

        // Anything unrecognised falls back to the menu rather than leaving the
        // shortcut doing nothing.
        let opens = self.hotkey_opens.trim().to_lowercase();
        self.hotkey_opens = if opens == OPENS_SEARCH {
            OPENS_SEARCH.to_string()
        } else {
            OPENS_MENU.to_string()
        };

        // A rule with a blank app matches nothing by design; dropping it here
        // means `doctor` and the config file agree about how many rules are live,
        // rather than one counting an entry that can never fire.
        self.rules.retain(|rule| !rule.app.trim().is_empty());

        // A one-day retention on a machine left running would delete this
        // morning's screenshots by evening. A week is the shortest that behaves
        // the way someone setting it would expect.
        if self.retention_days != 0 {
            self.retention_days = self.retention_days.max(7);
        }

        self
    }

    /// The folder to watch, falling back to whatever macOS is configured to use.
    pub fn effective_watch_directory(&self) -> PathBuf {
        self.watch_directory
            .clone()
            .unwrap_or_else(paths::default_watch_directory)
    }

    /// The folder to file into, falling back to `~/Pictures`.
    pub fn effective_picture_directory(&self) -> PathBuf {
        self.picture_directory
            .clone()
            .unwrap_or_else(paths::default_picture_directory)
    }
}

fn config_path() -> PathBuf {
    paths::shotvault_directory().join("config.json")
}

/// Loads the config, falling back to defaults for anything missing or corrupt.
pub fn load() -> Config {
    match fs::read_to_string(config_path()) {
        Ok(raw) => serde_json::from_str::<Config>(&raw)
            .unwrap_or_default()
            .sanitized(),
        Err(_) => Config::default(),
    }
}

/// Writes the config, creating the directory if this is the first save.
pub fn save(config: &Config) -> std::io::Result<()> {
    let path = config_path();

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let json = serde_json::to_string_pretty(config).map_err(std::io::Error::other)?;
    fs::write(&path, json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_target_falls_back_to_the_menu_when_unrecognised() {
        let wild = Config {
            hotkey_opens: "banana".into(),
            ..Config::default()
        }
        .sanitized();
        assert_eq!(wild.hotkey_opens, OPENS_MENU);
    }

    #[test]
    fn hotkey_target_accepts_search_in_any_casing() {
        let config = Config {
            hotkey_opens: "  SEARCH ".into(),
            ..Config::default()
        }
        .sanitized();
        assert_eq!(config.hotkey_opens, OPENS_SEARCH);
    }

    /// The shortcut opens a window you can type in, not the status menu.
    ///
    /// ClipVault defaults to the menu, and ShotVault followed it — but the two
    /// are not the same app. A clipboard history is a list you glance at and
    /// pick from; a screenshot vault is something you search, and the menu makes
    /// that a shortcut followed by a second keystroke before you can type.
    #[test]
    fn the_shortcut_opens_search_by_default() {
        assert_eq!(Config::default().hotkey_opens, OPENS_SEARCH);
    }

    /// Both defaults have to be shortcuts macOS will actually take, and both
    /// have to carry a modifier beyond ⌘ — a global ⌘F would swallow Find in
    /// every app on the machine.
    #[test]
    fn the_default_shortcuts_are_parseable_and_modified() {
        let config = Config::default();

        for spelling in [&config.hotkey, &config.gallery_hotkey] {
            assert!(
                spelling.contains("shift") || spelling.contains("alt") || spelling.contains("ctrl"),
                "{spelling} would take a bare ⌘ key away from every other app"
            );
        }
    }

    /// A config written by an older build won't have every key.
    #[test]
    fn absent_fields_fall_back_to_defaults() {
        let partial: Config = serde_json::from_str(r#"{"menu_entries": 5}"#).unwrap();
        assert_eq!(partial.menu_entries, 5);
        assert_eq!(partial.hotkey, Config::default().hotkey);
        assert_eq!(partial.retention_days, Config::default().retention_days);
    }

    #[test]
    fn hand_edited_nonsense_is_clamped() {
        let wild = Config {
            hotkey: String::from("   "),
            menu_entries: 0,
            retention_days: 1,
            ..Config::default()
        }
        .sanitized();

        assert_eq!(wild.hotkey, Config::default().hotkey);
        assert_eq!(wild.menu_entries, 1);
        assert_eq!(wild.retention_days, 7, "a 1-day retention is a footgun");
    }

    /// Zero means "keep everything" and must survive sanitising untouched.
    #[test]
    fn retention_off_stays_off() {
        let config = Config {
            retention_days: 0,
            ..Config::default()
        }
        .sanitized();

        assert_eq!(config.retention_days, 0);
    }

    #[test]
    fn a_rule_that_could_never_match_is_dropped() {
        let config = Config {
            rules: vec![
                Rule {
                    app: String::from("  "),
                    tags: vec![String::from("everything")],
                    pin: true,
                },
                Rule {
                    app: String::from("Xcode"),
                    tags: vec![String::from("dev")],
                    pin: false,
                },
            ],
            ..Config::default()
        }
        .sanitized();

        assert_eq!(config.rules.len(), 1);
        assert_eq!(config.rules[0].app, "Xcode");
    }

    #[test]
    fn there_are_no_rules_by_default() {
        assert!(Config::default().rules.is_empty());
    }

    /// A config written before rules existed has no `rules` key at all.
    #[test]
    fn a_config_without_rules_still_loads() {
        let older: Config = serde_json::from_str(r#"{"menu_entries": 5}"#).unwrap();
        assert!(older.rules.is_empty());
    }

    #[test]
    fn round_trips_through_json() {
        let config = Config {
            watch_directory: Some(PathBuf::from("/tmp/shots")),
            retention_days: 30,
            rules: vec![Rule {
                app: String::from("Xcode"),
                tags: vec![String::from("dev")],
                pin: true,
            }],
            ..Config::default()
        };

        let json = serde_json::to_string(&config).unwrap();
        assert_eq!(serde_json::from_str::<Config>(&json).unwrap(), config);
    }
}
