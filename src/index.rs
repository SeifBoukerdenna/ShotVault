//! What gets remembered about a screenshot after it has been filed.
//!
//! One entry per screenshot, written as a line of JSON to `~/.shotvault/index.jsonl`.
//! The images themselves are the durable thing; this index is disposable and can be
//! rebuilt by re-scanning the vault.
use std::io::{BufRead, BufReader, Write};
use std::{
    fs::{File, OpenOptions},
    path::PathBuf,
    sync::Mutex,
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// One filed screenshot, as it appears in the index.
///
/// Serialises to a single line of JSON — the format is JSONL, so an entry must never
/// contain a raw newline and must be followed by exactly one.
///
/// Every field is recorded at filing time because most of them cannot be recovered
/// later: the frontmost app is gone the moment you switch windows, and the original
/// filename disappears with the rename.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct IndexEntry {
    /// Stable handle for this entry, used by `open` and `reveal` to refer to it.
    pub id: Uuid,

    /// When the screenshot was filed, in UTC.
    ///
    /// UTC rather than local time so entries stay orderable across timezone changes
    /// and daylight saving; rendering it back in local time is the reader's job.
    pub timestamp: chrono::DateTime<chrono::Utc>,

    /// The name macOS gave the file, e.g. `Screenshot 2026-08-21 at 8.57.58 PM.png`.
    ///
    /// Worth keeping even though it is redundant with `timestamp`: it is the only
    /// record of the capture time as local wall-clock, in the form the user saw.
    pub original_name: String,

    /// Where the image lives now, after being renamed and moved into the vault.
    pub current_path: PathBuf,

    /// Display name of the app that was frontmost, e.g. `Safari`. `None` when no app
    /// could be attributed.
    pub app_name: Option<String>,

    /// Bundle id of that app, e.g. `com.apple.Safari`. Stable across localisations,
    /// and what an icon lookup would key on.
    pub bundle_id: Option<String>,

    /// Kept regardless of the retention rule.
    ///
    /// Retention deletes files, so this is the one flag with teeth: a pinned
    /// screenshot survives a prune that would otherwise remove it. Absent from
    /// entries written by older builds, which `serde(default)` reads as unpinned.
    #[serde(default)]
    pub pinned: bool,

    /// Labels the user added, searched alongside the recognised text.
    ///
    /// The one piece of an entry that is not derived from the screenshot — which
    /// is why `rebuild` cannot restore them and says so.
    #[serde(default)]
    pub tags: Vec<String>,

    /// Text Vision read off the image, one string per recognised region.
    ///
    /// Empty is a normal, common result — a screenshot of a photo has no text, and a
    /// screenshot whose OCR failed is still indexed so it stays findable by app and
    /// date. Empty means "nothing to search", never "not processed".
    pub text: Vec<String>,
}

impl std::fmt::Display for IndexEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let app = self.app_name.as_deref().unwrap_or("Unknown App");
        let bundle_id = self.bundle_id.as_deref().unwrap_or("Unknown App Bundle");
        write!(
            f,
            "[{}] {} - {} - {}",
            self.timestamp.format("%Y-%m-%d %H:%M:%S"), // Format the UTC time
            app,
            self.original_name,
            bundle_id,
        )
    }
}

impl PartialEq for IndexEntry {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

pub struct Index {
    file: Mutex<File>,
    path: PathBuf,
}

impl Index {
    pub fn open(shotvault_directory: PathBuf) -> std::io::Result<Self> {
        std::fs::create_dir_all(&shotvault_directory)?;
        let index_path = shotvault_directory.join("index.jsonl");

        let opened_index = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&index_path)?;

        Ok(Self {
            file: Mutex::new(opened_index),
            path: index_path,
        })
    }

    pub fn entries(&self) -> std::io::Result<Vec<IndexEntry>> {
        let mut vec_lines = Vec::new();

        let opened_index = std::fs::File::open(&self.path)?;

        let iterator = BufReader::new(opened_index).lines();

        for line_result in iterator {
            let line = line_result?;

            match serde_json::from_str::<IndexEntry>(&line) {
                Ok(deserialized_line) => vec_lines.push(deserialized_line),
                Err(e) => {
                    eprintln!("Warning: skipping malformed index line: {}", e);
                    continue;
                }
            }
        }
        Ok(vec_lines)
    }

    /// Replaces the whole index with `entries`.
    ///
    /// Writes a sibling temp file and renames it over the real one, so a crash
    /// halfway through leaves the previous index intact rather than a truncated
    /// one. `rename` on the same filesystem is atomic; the temp file is created
    /// beside the index precisely so it is.
    pub fn replace_all(&self, entries: &[IndexEntry]) -> std::io::Result<()> {
        let temporary_path = self.path.with_extension("jsonl.rebuilding");

        {
            let mut temporary = File::create(&temporary_path)?;
            for entry in entries {
                let line = serde_json::to_string(entry).map_err(std::io::Error::other)?;
                temporary.write_all(format!("{line}\n").as_bytes())?;
            }
            temporary.sync_all()?;
        }

        // Held across the rename so no worker appends to the handle we are about
        // to replace underneath it.
        let mut file = self.file.lock().unwrap();
        std::fs::rename(&temporary_path, &self.path)?;

        // The old handle still points at the unlinked inode; reopen so later
        // appends land in the file that now exists.
        *file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;

        Ok(())
    }

    /// Rewrites one entry in place, found by id.
    ///
    /// Returns whether an entry with that id was there to change. The whole file
    /// is rewritten, which is affordable because the index is small and the
    /// alternative — an edit log replayed on read — buys nothing at this size.
    pub fn update<F>(&self, id: uuid::Uuid, change: F) -> std::io::Result<bool>
    where
        F: FnOnce(&mut IndexEntry),
    {
        let mut entries = self.entries()?;

        let Some(entry) = entries.iter_mut().find(|entry| entry.id == id) else {
            return Ok(false);
        };

        change(entry);
        self.replace_all(&entries)?;

        Ok(true)
    }

    /// Removes one entry, found by id, leaving the image alone.
    ///
    /// Deleting the file is the caller's decision: `delete` wants both gone,
    /// while an entry pointing at a file the user moved out from under us wants
    /// only the record cleared.
    pub fn remove(&self, id: uuid::Uuid) -> std::io::Result<bool> {
        let entries = self.entries()?;
        let before = entries.len();

        let kept: Vec<IndexEntry> = entries.into_iter().filter(|entry| entry.id != id).collect();

        if kept.len() == before {
            return Ok(false);
        }

        self.replace_all(&kept)?;
        Ok(true)
    }

    /// Appends one entry as a line of JSON.
    ///
    /// The line and its newline are built into one buffer and handed over in a
    /// single `write_all`, rather than left to `writeln!` — which goes through
    /// `write_fmt` and may issue the JSON and the `\n` as separate syscalls. The
    /// `File` is unbuffered, so those reach the OS as separate writes.
    ///
    /// Two things make that matter, and they cover different scopes:
    ///
    /// - The `Mutex` serialises appends between *threads* in this process, so no
    ///   two workers finishing at once can interleave.
    /// - `O_APPEND` (from `.append(true)`) makes each individual write atomically
    ///   seek to the end, so concurrent writers cannot overwrite each other's
    ///   bytes — but it will not fuse two writes into one indivisible unit.
    ///
    /// One write per line is therefore what makes a *second process* watching the
    /// same folder safe. No lock in here can reach across processes; the syscall
    /// boundary can.
    pub fn append(&self, entry: &IndexEntry) -> std::io::Result<()> {
        let entry_line = serde_json::to_string(entry).map_err(std::io::Error::other)?;

        // Newline included: one buffer, one call, one indivisible line.
        let line_with_newline = format!("{entry_line}\n");

        let mut file = self.file.lock().unwrap();
        file.write_all(line_with_newline.as_bytes())?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A vault directory of its own per test, so the tests can run in parallel
    /// and none of them can see a real index.
    fn scratch() -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "shotvault-index-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn entry(name: &str) -> IndexEntry {
        IndexEntry {
            id: Uuid::new_v4(),
            timestamp: chrono::Utc::now(),
            original_name: String::from(name),
            current_path: PathBuf::from("/nowhere").join(name),
            app_name: Some(String::from("Safari")),
            bundle_id: Some(String::from("com.apple.Safari")),
            pinned: false,
            tags: Vec::new(),
            text: vec![String::from("connection refused")],
        }
    }

    #[test]
    fn an_appended_entry_reads_back() {
        let dir = scratch();
        let index = Index::open(dir.clone()).unwrap();

        let written = entry("one.png");
        index.append(&written).unwrap();

        let read = index.entries().unwrap();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].id, written.id);
        assert_eq!(read[0].original_name, "one.png");
        assert_eq!(read[0].text, vec![String::from("connection refused")]);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn entries_come_back_in_the_order_they_were_appended() {
        let dir = scratch();
        let index = Index::open(dir.clone()).unwrap();

        for name in ["one.png", "two.png", "three.png"] {
            index.append(&entry(name)).unwrap();
        }

        let names: Vec<String> = index
            .entries()
            .unwrap()
            .into_iter()
            .map(|e| e.original_name)
            .collect();
        assert_eq!(names, ["one.png", "two.png", "three.png"]);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The format is JSONL, and every reader downstream splits on newlines.
    /// An entry that wrote two lines, or none, would corrupt its neighbours.
    #[test]
    fn each_append_writes_exactly_one_line() {
        let dir = scratch();
        let index = Index::open(dir.clone()).unwrap();

        for name in ["one.png", "two.png"] {
            index.append(&entry(name)).unwrap();
        }

        let raw = std::fs::read_to_string(dir.join("index.jsonl")).unwrap();
        assert_eq!(raw.lines().count(), 2);
        assert!(raw.ends_with('\n'), "the last line needs its newline too");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A half-written line from a kill, or a hand-edit, must cost that one entry
    /// and not the rest of the index.
    #[test]
    fn a_malformed_line_is_skipped_and_the_rest_survive() {
        let dir = scratch();
        let index = Index::open(dir.clone()).unwrap();
        index.append(&entry("good.png")).unwrap();

        let mut file = OpenOptions::new()
            .append(true)
            .open(dir.join("index.jsonl"))
            .unwrap();
        file.write_all(b"{\"id\":\"not-a-uuid\",\"trunc\n").unwrap();
        drop(file);

        index.append(&entry("also-good.png")).unwrap();

        let names: Vec<String> = index
            .entries()
            .unwrap()
            .into_iter()
            .map(|e| e.original_name)
            .collect();
        assert_eq!(names, ["good.png", "also-good.png"]);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_fresh_index_is_empty_rather_than_missing() {
        let dir = scratch();
        let index = Index::open(dir.clone()).unwrap();
        assert!(index.entries().unwrap().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn update_changes_the_entry_with_that_id() {
        let dir = scratch();
        let index = Index::open(dir.clone()).unwrap();

        let first = entry("one.png");
        let second = entry("two.png");
        index.append(&first).unwrap();
        index.append(&second).unwrap();

        assert!(index.update(second.id, |e| e.pinned = true).unwrap());

        let read = index.entries().unwrap();
        assert!(!read[0].pinned, "the other entry should be untouched");
        assert!(read[1].pinned);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn update_reports_an_id_it_could_not_find() {
        let dir = scratch();
        let index = Index::open(dir.clone()).unwrap();
        index.append(&entry("one.png")).unwrap();

        assert!(!index.update(Uuid::new_v4(), |e| e.pinned = true).unwrap());
        assert!(!index.entries().unwrap()[0].pinned);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn remove_drops_only_the_entry_with_that_id() {
        let dir = scratch();
        let index = Index::open(dir.clone()).unwrap();

        let first = entry("one.png");
        let second = entry("two.png");
        index.append(&first).unwrap();
        index.append(&second).unwrap();

        assert!(index.remove(first.id).unwrap());

        let read = index.entries().unwrap();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].id, second.id);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn remove_reports_an_id_that_was_not_there() {
        let dir = scratch();
        let index = Index::open(dir.clone()).unwrap();
        index.append(&entry("one.png")).unwrap();

        assert!(!index.remove(Uuid::new_v4()).unwrap());
        assert_eq!(index.entries().unwrap().len(), 1);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `replace_all` renames a temp file over the index, which unlinks the inode
    /// the append handle points at. Without reopening it, every later append
    /// would land in a file nothing can read.
    #[test]
    fn appending_still_works_after_the_index_is_replaced() {
        let dir = scratch();
        let index = Index::open(dir.clone()).unwrap();
        index.append(&entry("one.png")).unwrap();

        index.replace_all(&[entry("kept.png")]).unwrap();
        index.append(&entry("after.png")).unwrap();

        let names: Vec<String> = index
            .entries()
            .unwrap()
            .into_iter()
            .map(|e| e.original_name)
            .collect();
        assert_eq!(names, ["kept.png", "after.png"]);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn replace_all_with_nothing_empties_the_index() {
        let dir = scratch();
        let index = Index::open(dir.clone()).unwrap();
        index.append(&entry("one.png")).unwrap();

        index.replace_all(&[]).unwrap();

        assert!(index.entries().unwrap().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Entries written before pinning and tags existed have neither field.
    #[test]
    fn an_entry_from_an_older_build_still_deserialises() {
        let old = r#"{"id":"9f1d0b1e-0000-4000-8000-000000000000",
            "timestamp":"2026-08-21T20:57:58Z","original_name":"Screenshot.png",
            "current_path":"/nowhere.png","app_name":null,"bundle_id":null,
            "text":[]}"#
            .replace('\n', "")
            .replace("            ", "");

        let entry: IndexEntry = serde_json::from_str(&old).unwrap();
        assert!(!entry.pinned);
        assert!(entry.tags.is_empty());
    }

    /// Two entries are the same entry when they carry the same id — the rest of
    /// the record is derived and can legitimately differ after a rebuild.
    #[test]
    fn entries_compare_by_id() {
        let mut same = entry("one.png");
        let original = same.clone();
        same.original_name = String::from("renamed.png");
        assert_eq!(same, original);

        assert_ne!(entry("one.png"), entry("one.png"));
    }
}
