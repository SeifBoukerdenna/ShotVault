//! Where filed screenshots live, and the act of filing one.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Mutex,
};

use uuid::Uuid;

use crate::{
    index::IndexEntry,
    ocr::{self, error::OcrError, recognize_text},
    rules::{self, Rule},
    screenshot,
    source::Source,
};

/// The folder under Pictures that dated vault folders live in.
///
/// Named once here because `rebuild` has to find the same tree the watcher
/// writes into, and two spellings of "Screenshots" would silently rebuild an
/// empty index.
pub const VAULT_FOLDER_NAME: &str = "Screenshots";

/// The destination folder plus the bookkeeping shared by every worker thread.
///
/// Held behind a single `Arc`, so a worker clones one handle rather than one per
/// field. The `Mutex`es are on the fields that change, which is what lets a worker
/// mutate them through a shared `&Vault`.
pub struct Vault {
    /// Where screenshots are filed. Fixed for the life of the process.
    pub destination_directory: PathBuf,

    /// Paths a worker is currently handling, so duplicate events are ignored.
    /// Claimed by the event loop, released by the worker that finishes with it.
    pub paths_in_flight: Mutex<HashSet<PathBuf>>,

    /// Per-app rules applied to every screenshot as it is filed.
    ///
    /// Copied out of the config when the vault is built rather than re-read per
    /// screenshot: a worker is on its own thread and reading a file the user may
    /// be editing, mid-batch, would tag two screenshots from the same burst
    /// differently.
    pub rules: Vec<Rule>,

    /// Serialises "pick a free filename, then take it".
    ///
    /// Holds no data — it is purely a turnstile. Two workers finishing in the same
    /// second compute the same timestamp, and without this both can see a name as
    /// free before either renames onto it, destroying one of the screenshots.
    pub name_lock: Mutex<()>,
}

impl Vault {
    /// Builds the vault for the current month, creating the folder if it is missing.
    ///
    /// `rules` are the per-app rules to apply to each screenshot; pass an empty
    /// slice for none.
    pub fn new(picture_directory: PathBuf, rules: Vec<Rule>) -> std::io::Result<Self> {
        let destination_directory = picture_directory
            .join(VAULT_FOLDER_NAME)
            .join(chrono::Local::now().format("%Y-%m").to_string());

        std::fs::create_dir_all(destination_directory.as_path())?;

        Ok(Self {
            destination_directory,
            rules,
            name_lock: Mutex::new(()),
            paths_in_flight: Mutex::new(HashSet::new()),
        })
    }

    /// Files one screenshot, releasing the path's claim however that turns out.
    ///
    /// The release lives here, alone, rather than at each exit of the work itself.
    /// [`Self::move_and_describe`] has five ways out and will grow more; duplicating
    /// the release at each is a bug waiting for the next early return, and one that
    /// leaves the claim behind — locking that path out for the rest of the process.
    ///
    /// Blocks for as long as the file keeps growing, which is why callers run this
    /// on a worker thread.
    ///
    /// A panic inside the work would still skip the release. A guard type whose
    /// `Drop` did the removing would cover that too.
    pub fn file_screenshot(&self, screenshot_path: &Path, source: &Source) -> Option<IndexEntry> {
        let entry = self.move_and_describe(screenshot_path, source);

        // Runs no matter how the work above turned out.
        self.paths_in_flight.lock().unwrap().remove(screenshot_path);

        entry
    }

    /// Waits for the screenshot to finish being written, then files it.
    ///
    /// Returns the entry to index, or `None` if there is nothing to record. Callers
    /// go through [`Self::file_screenshot`], which owns the claim bookkeeping — this
    /// one is free to return early from anywhere.
    fn move_and_describe(&self, screenshot_path: &Path, source: &Source) -> Option<IndexEntry> {
        // The size is not needed, the waiting is: `None` means the file went
        // away while we waited, which a rename event can legitimately describe.
        screenshot::wait_for_settled_size(screenshot_path)?;

        let destination_path = self.move_into_vault(screenshot_path, source)?;

        // OCR the destination, not the source: the rename has already happened, so
        // the original path no longer exists.
        let text = recognised_text(&destination_path);

        let mut entry = describe(screenshot_path, destination_path, source, text);

        // After `describe`, not inside it: `describe` says what is true of the
        // screenshot itself, and a rule is the user's opinion about it. Keeping
        // them apart is what lets `rebuild` reconstruct the first half exactly
        // and be honest that it cannot reconstruct the second.
        rules::apply(&self.rules, source, &mut entry);

        Some(entry)
    }

    /// Renames the screenshot into the vault, returning where it landed.
    ///
    /// `None` means it is still on the Desktop: either no free name could be
    /// found, or the rename itself failed. Both are reported before returning.
    fn move_into_vault(&self, screenshot_path: &Path, source: &Source) -> Option<PathBuf> {
        // Held across both the name search and the rename — see `name_lock`.
        let _naming_guard = self.name_lock.lock().unwrap();

        let stem = format!(
            "{}-{}",
            source.filename_stem(),
            chrono::Local::now().format("%Y-%m-%d-%H%M%S")
        );

        let destination_path =
            match screenshot::first_free_name(self.destination_directory.as_path(), &stem, "png") {
                Ok(path) => path,
                Err(error) => {
                    eprintln!(
                        "No free name for {} in {}. Error: {}",
                        stem,
                        self.destination_directory.display(),
                        error
                    );
                    return None;
                }
            };

        match std::fs::rename(screenshot_path, &destination_path) {
            Ok(()) => {
                // One line per screenshot, naming the file the user will look
                // for and where it came from.
                let name = destination_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                match source.name.as_deref() {
                    Some(app) => println!("  + {name}  ({app})"),
                    None => println!("  + {name}"),
                }
                Some(destination_path)
            }
            Err(error) => {
                eprintln!(
                    "Failed to move {} to {}. Error: {}",
                    screenshot_path.display(),
                    destination_path.display(),
                    error
                );
                None
            }
        }
    }
}

/// The text Vision reads off the image, empty if it reads none.
///
/// Every failure here is reported and then swallowed. A screenshot whose text
/// could not be read still gets indexed — dropping it would make it invisible to
/// every later search, which is worse than an entry with nothing to search.
fn recognised_text(image_path: &Path) -> Vec<String> {
    // Oversized images are filed without text rather than holding this worker for
    // tens of seconds while Vision grinds through them; see `ocr::MAX_OCR_BYTES`.
    if !ocr::is_within_ocr_budget(image_path) {
        eprintln!(
            "shotvault: {} is over {} MB; filing it without reading the text",
            image_path.display(),
            ocr::MAX_OCR_BYTES / (1024 * 1024)
        );
        return vec![];
    }

    let Some(image_url) = ocr::path_to_url(image_path) else {
        eprintln!("Could not build a URL for {}", image_path.display());
        return vec![];
    };

    match recognize_text(&image_url) {
        // A screenshot with no readable text is completely ordinary — a photo,
        // a diagram, a dark UI — so neither of these is worth a line of output.
        Ok(lines) => lines,

        Err(OcrError::NoResults) => vec![],

        Err(OcrError::Vision(vision_error)) => {
            eprintln!("Vision could not read the image: {vision_error:?}");
            vec![]
        }
    }
}

/// Everything remembered about a screenshot that has just been filed.
fn describe(
    original_path: &Path,
    current_path: PathBuf,
    source: &Source,
    text: Vec<String>,
) -> IndexEntry {
    IndexEntry {
        id: Uuid::new_v4(),
        timestamp: chrono::Utc::now(),

        // The name macOS gave it, before the rename.
        original_name: original_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),

        current_path,
        app_name: source.name.clone(),
        bundle_id: source.bundle_id.clone(),
        // A newly filed screenshot is neither pinned nor tagged; both are the
        // user's to set later.
        pinned: false,
        tags: Vec::new(),
        text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::{AtomicUsize, Ordering};

    fn scratch() -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "shotvault-vault-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn safari() -> Source {
        Source {
            name: Some(String::from("Safari")),
            bundle_id: Some(String::from("com.apple.Safari")),
        }
    }

    #[test]
    fn describe_keeps_the_name_macos_gave_the_file() {
        let entry = describe(
            Path::new("/Users/someone/Desktop/Screenshot 2026-08-21 at 8.57.58 PM.png"),
            PathBuf::from("/vault/Safari-2026-08-21-205758.png"),
            &safari(),
            vec![],
        );

        assert_eq!(
            entry.original_name,
            "Screenshot 2026-08-21 at 8.57.58 PM.png"
        );
        assert_eq!(
            entry.current_path,
            PathBuf::from("/vault/Safari-2026-08-21-205758.png")
        );
    }

    #[test]
    fn describe_carries_the_source_app_through() {
        let entry = describe(
            Path::new("/desktop/shot.png"),
            PathBuf::from("/vault/shot.png"),
            &safari(),
            vec![String::from("connection refused")],
        );

        assert_eq!(entry.app_name.as_deref(), Some("Safari"));
        assert_eq!(entry.bundle_id.as_deref(), Some("com.apple.Safari"));
        assert_eq!(entry.text, vec![String::from("connection refused")]);
    }

    /// Attribution is best-effort, so an unattributed screenshot is ordinary and
    /// still has to produce a usable entry.
    #[test]
    fn describe_tolerates_a_source_it_could_not_identify() {
        let entry = describe(
            Path::new("/desktop/shot.png"),
            PathBuf::from("/vault/shot.png"),
            &Source {
                name: None,
                bundle_id: None,
            },
            vec![],
        );

        assert!(entry.app_name.is_none());
        assert!(entry.bundle_id.is_none());
    }

    /// Pins and tags are the user's to set; nothing arrives with them.
    #[test]
    fn a_freshly_filed_screenshot_is_neither_pinned_nor_tagged() {
        let entry = describe(
            Path::new("/desktop/shot.png"),
            PathBuf::from("/vault/shot.png"),
            &safari(),
            vec![],
        );

        assert!(!entry.pinned);
        assert!(entry.tags.is_empty());
    }

    /// Empty means "nothing to search", never "not processed" — the entry is
    /// still recorded so it stays findable by app and date.
    #[test]
    fn a_screenshot_with_no_readable_text_is_still_described() {
        let entry = describe(
            Path::new("/desktop/shot.png"),
            PathBuf::from("/vault/shot.png"),
            &safari(),
            vec![],
        );
        assert!(entry.text.is_empty());
    }

    #[test]
    fn a_new_vault_creates_a_dated_folder_under_pictures() {
        let pictures = scratch();
        let vault = Vault::new(pictures.clone(), Vec::new()).unwrap();

        assert!(vault.destination_directory.is_dir());
        assert!(
            vault
                .destination_directory
                .starts_with(pictures.join(VAULT_FOLDER_NAME)),
            "filed screenshots must land under {VAULT_FOLDER_NAME}"
        );

        let month = chrono::Local::now().format("%Y-%m").to_string();
        assert_eq!(
            vault.destination_directory.file_name().unwrap(),
            month.as_str()
        );

        std::fs::remove_dir_all(&pictures).unwrap();
    }

    /// The claim is what stops duplicate events being worked twice. Releasing it
    /// on every path out is the whole reason `file_screenshot` wraps the work —
    /// a claim left behind locks that path out for the life of the process.
    #[test]
    fn a_claim_is_released_even_when_there_is_nothing_to_file() {
        let pictures = scratch();
        let vault = Vault::new(pictures.clone(), Vec::new()).unwrap();

        // A path that does not exist: a rename event can legitimately name one.
        let gone = pictures.join("never-existed.png");
        vault.paths_in_flight.lock().unwrap().insert(gone.clone());

        assert!(vault.file_screenshot(&gone, &safari()).is_none());
        assert!(
            !vault.paths_in_flight.lock().unwrap().contains(&gone),
            "the claim should not outlive the attempt"
        );

        std::fs::remove_dir_all(&pictures).unwrap();
    }
}
