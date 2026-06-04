//! The directories ShotVault works in, and how each one is decided.
//!
//! Three different mechanisms, because the three folders have different rules:
//! the screenshot folder is macOS's to name, the vault is ours to create, and the
//! data directory moves when the app is sandboxed.

use std::path::PathBuf;
use std::process::Command;

use dirs::data_dir;

/// The user's actual home directory.
///
/// **Not** `dirs::home_dir()`, and this is the single most important line in this
/// module. Inside the App Sandbox, `$HOME` and `NSHomeDirectory()` are redirected
/// to the app's container, so every `dirs::*` helper returns a path inside
/// `~/Library/Containers/…/Data`. Asking `dirs` for the Pictures folder there
/// gets a private one that nothing else on the Mac can see, and screenshots
/// filed into it would be invisible to Finder and Photos — which defeats the
/// point of filing them somewhere findable.
///
/// `getpwuid` reads the account record and is not redirected, so it gives the
/// real path either way.
pub fn real_home() -> PathBuf {
    // SAFETY: `getpwuid` returns a pointer into a static buffer owned by libc,
    // read immediately and copied out before anything else can call it.
    unsafe {
        let passwd = libc::getpwuid(libc::getuid());

        if !passwd.is_null() && !(*passwd).pw_dir.is_null() {
            use std::os::unix::ffi::OsStrExt;
            let bytes = std::ffi::CStr::from_ptr((*passwd).pw_dir).to_bytes();
            return PathBuf::from(std::ffi::OsStr::from_bytes(bytes));
        }
    }

    // Only reachable if the account has no home directory at all.
    PathBuf::from("/")
}

/// Where macOS is currently configured to write screenshots.
///
/// `defaults read com.apple.screencapture location` is the setting, and it is
/// frequently absent — an unset key means the built-in default of `~/Desktop`,
/// not an error. The value may be `~`-relative or have a trailing slash, both of
/// which come back verbatim from `defaults`.
///
/// Sandboxed, this is only ever a *suggestion*: the panel that asks the user for
/// the folder opens here, and the answer they give is what actually grants
/// access. Reading it is skipped there, because a sandboxed process cannot spawn
/// `defaults` in the first place.
pub fn default_watch_directory() -> PathBuf {
    if !is_sandboxed()
        && let Some(configured) = screencapture_location()
    {
        return configured;
    }

    real_home().join("Desktop")
}

/// The configured screenshot location, or `None` if the key is unset or unusable.
fn screencapture_location() -> Option<PathBuf> {
    let output = Command::new("defaults")
        .args(["read", "com.apple.screencapture", "location"])
        .output()
        .ok()?;

    if !output.status.success() {
        // The usual case on a machine that has never changed the setting: the
        // key does not exist and `defaults` exits non-zero.
        return None;
    }

    let raw = String::from_utf8(output.stdout).ok()?;
    let expanded = expand_tilde(raw.trim())?;

    // A path that no longer exists is worse than no answer: it would make the
    // watcher fail at startup rather than fall back to somewhere real.
    expanded.is_dir().then_some(expanded)
}

/// Expands a leading `~`, and rejects anything empty.
///
/// `defaults` stores whatever was written to it, and `~/Desktop/Shots` is a
/// perfectly ordinary thing to find in there.
fn expand_tilde(raw: &str) -> Option<PathBuf> {
    // Trim whitespace as well as the trailing slash: `defaults` returns the
    // stored string verbatim, and a hand-edited plist can carry either.
    let trimmed = raw.trim().trim_end_matches('/');

    if trimmed.is_empty() {
        return None;
    }

    let Some(rest) = trimmed.strip_prefix('~') else {
        return Some(PathBuf::from(trimmed));
    };

    Some(real_home().join(rest.trim_start_matches('/')))
}

/// The folder the dated vault folders are created under.
///
/// The real `~/Pictures`, which `com.apple.security.assets.pictures.read-write`
/// grants outright — so filed screenshots stay somewhere Finder and Photos can
/// see them instead of being buried in the container.
pub fn default_picture_directory() -> PathBuf {
    real_home().join("Pictures")
}

/// Where the index, config and lock live.
///
/// Sandboxed, `dirs::data_dir()` resolves inside the app container, so this
/// follows the app rather than pointing at a home directory it is not allowed to
/// read. Unsandboxed it stays `~/.shotvault`, which is where existing installs
/// already have their index.
pub fn shotvault_directory() -> PathBuf {
    // An explicit override wins over both. This is what makes it possible to run
    // against a staged vault — demo data for store screenshots, a scratch index
    // in a test — without pointing the tooling at the real one and risking a
    // `prune` or a `rebuild` on somebody's actual screenshots.
    //
    // Safe under the sandbox: the container is enforced by the kernel, so this
    // can only ever name a directory the process was already allowed to reach.
    if let Some(overridden) = overridden_directory(std::env::var_os(HOME_OVERRIDE)) {
        return overridden;
    }

    if is_sandboxed() {
        return data_dir().unwrap_or_else(real_home).join("ShotVault");
    }

    real_home().join(".shotvault")
}

/// Environment variable naming the data directory, overriding the default.
pub const HOME_OVERRIDE: &str = "SHOTVAULT_HOME";

/// The directory [`HOME_OVERRIDE`] names, or `None` if it names none.
///
/// Split out from reading the variable so the rule is testable without a test
/// that writes to the environment. `set_var` is process-wide and the test runner
/// is threaded, so such a test races every other test that reads the environment
/// — which is most of this module. Taking the value as an argument removes the
/// shared state instead of trying to synchronise around it.
fn overridden_directory(value: Option<std::ffi::OsString>) -> Option<PathBuf> {
    let value = value?;

    // An empty value is someone clearing the variable, not asking for the
    // filesystem root — which is what `PathBuf::from("")` would resolve to.
    if value.is_empty() {
        return None;
    }

    Some(PathBuf::from(value))
}

/// Whether this process is running inside the App Sandbox.
///
/// The container path is exported into the environment by the sandbox itself, so
/// this costs nothing to check and is accurate however the process was launched.
pub fn is_sandboxed() -> bool {
    std::env::var_os("APP_SANDBOX_CONTAINER_ID").is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_a_leading_tilde() {
        assert_eq!(expand_tilde("~/Desktop"), Some(real_home().join("Desktop")));
    }

    /// The sandbox redirects `$HOME`; the account record it reads is not
    /// redirected, so this must never point inside a container.
    /// The override exists so demo and test runs cannot touch a real vault.
    #[test]
    fn an_override_names_the_data_directory() {
        assert_eq!(
            overridden_directory(Some("/tmp/shotvault-demo".into())),
            Some(PathBuf::from("/tmp/shotvault-demo"))
        );
    }

    #[test]
    fn no_override_falls_through_to_the_default() {
        assert_eq!(overridden_directory(None), None);
    }

    /// Clearing the variable must not resolve to the filesystem root, which is
    /// where `PathBuf::from("")` would put the index.
    #[test]
    fn an_empty_override_is_not_an_override() {
        assert_eq!(overridden_directory(Some("".into())), None);
    }

    #[test]
    fn the_real_home_is_not_a_container() {
        let home = real_home();
        assert!(home.is_absolute());
        assert!(
            !home.to_string_lossy().contains("/Library/Containers/"),
            "real_home() returned a container path: {}",
            home.display()
        );
    }

    #[test]
    fn leaves_an_absolute_path_alone() {
        assert_eq!(
            expand_tilde("/Volumes/Big/Shots"),
            Some(PathBuf::from("/Volumes/Big/Shots"))
        );
    }

    /// `defaults` hands back exactly what was written, trailing slash included.
    #[test]
    fn drops_a_trailing_slash() {
        assert_eq!(
            expand_tilde("/Users/someone/Shots/"),
            Some(PathBuf::from("/Users/someone/Shots"))
        );
    }

    #[test]
    fn rejects_an_empty_setting() {
        assert_eq!(expand_tilde(""), None);
        assert_eq!(expand_tilde("   "), None);
        assert_eq!(expand_tilde("/"), None);
    }

    /// Whatever the machine says, the fallback has to be a real directory or the
    /// watcher fails at startup.
    #[test]
    fn the_default_watch_directory_exists() {
        assert!(default_watch_directory().is_dir());
    }
}
