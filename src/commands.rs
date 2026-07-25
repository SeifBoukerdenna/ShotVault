//! Running a [`Command`] — one small function per thing the user can ask for.
//!
//! This is where a parsed command meets the index and the filesystem. Each
//! function reports its own failures in the user's terms; [`crate::query`] stays
//! free of printing, and [`crate::cli`] stays free of I/O.

use std::sync::{Arc, mpsc};

use notify::{Event, RecursiveMode, Result, Watcher};

use crate::{
    cli::{self, Command},
    config, doctor, export,
    index::Index,
    lock, paths,
    query::{self, Filter},
    rebuild, retention, reveal,
    vault::{self, Vault},
    watch,
};

/// Does whatever `command` asks for.
pub fn execute(command: Command) -> Result<()> {
    match command {
        Command::Watch => watch(),
        Command::List { count, filter } => list(count, &filter),
        Command::Search { term, filter } => search(&term, &filter),
        Command::Open { entry } => show(entry, Show::Image),
        Command::Reveal { entry } => show(entry, Show::InFinder),
        Command::Rebuild => rebuild(),
        Command::Doctor => {
            doctor::report();
            Ok(())
        }
        Command::Stats { as_page } => stats(as_page),
        Command::Export { format, path } => write_export(format, path.as_deref()),
        Command::Prune { dry_run } => prune(dry_run),
        Command::Version => {
            println!("shotvault {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Command::Pin { entry, pinned } => pin(entry, pinned),
        Command::Tag { entry, tag, adding } => tag_entry(entry, &tag, adding),
        Command::Delete { entry } => delete(entry),
        Command::Help => {
            println!("{}", cli::USAGE);
            Ok(())
        }
    }
}

/// Reconstructs the index from the images in the vault.
///
/// Every screenshot is read again with Vision, so this is slow in proportion to
/// the vault — progress is printed as it goes rather than leaving the terminal
/// silent for a minute.
fn rebuild() -> Result<()> {
    let settings = config::load();
    let index = Index::open(paths::shotvault_directory())?;
    let vault_directory = settings
        .effective_picture_directory()
        .join(vault::VAULT_FOLDER_NAME);

    let images = rebuild::vault_images(&vault_directory)?;

    if images.is_empty() {
        println!("no screenshots found under {}", vault_directory.display());
        return Ok(());
    }

    println!("rebuilding from {} screenshots…", images.len());

    let mut entries = Vec::with_capacity(images.len());
    for (position, image) in images.iter().enumerate() {
        println!(
            "  [{}/{}] {}",
            position + 1,
            images.len(),
            image.file_name().unwrap_or_default().to_string_lossy()
        );
        entries.push(rebuild::entry_for(image));
    }

    // Oldest first, so the file keeps the append-only ordering the reader assumes.
    entries.sort_by_key(|entry| entry.timestamp);

    index.replace_all(&entries)?;
    println!("wrote {} entries", entries.len());

    Ok(())
}

/// Keeps a screenshot regardless of the retention rule, or stops keeping it.
fn pin(number: usize, pinned: bool) -> Result<()> {
    let index = Index::open(paths::shotvault_directory())?;
    let Some(entry) = resolve(number, &index)? else {
        return Ok(());
    };

    index.update(entry.id, |entry| entry.pinned = pinned)?;

    println!(
        "{} {}",
        if pinned { "pinned" } else { "unpinned" },
        entry
            .current_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
    );

    Ok(())
}

/// Adds or removes a label that search will match.
fn tag_entry(number: usize, tag: &str, adding: bool) -> Result<()> {
    let index = Index::open(paths::shotvault_directory())?;
    let Some(entry) = resolve(number, &index)? else {
        return Ok(());
    };

    let label = tag.trim().to_lowercase();
    if label.is_empty() {
        eprintln!("a label cannot be blank");
        std::process::exit(1);
    }

    index.update(entry.id, |entry| {
        if adding {
            // Lowercased and de-duplicated, so "Receipt" and "receipt" are one
            // label rather than two that search treats alike but the UI shows
            // twice.
            if !entry.tags.contains(&label) {
                entry.tags.push(label.clone());
            }
        } else {
            entry.tags.retain(|existing| existing != &label);
        }
    })?;

    println!("{} {label}", if adding { "tagged" } else { "untagged" });
    Ok(())
}

/// Deletes the screenshot and its entry.
fn delete(number: usize) -> Result<()> {
    let index = Index::open(paths::shotvault_directory())?;
    let Some(entry) = resolve(number, &index)? else {
        return Ok(());
    };

    // The file first: an entry pointing at a deleted image is a stale record the
    // user can clear, while an image with no entry is invisible and effectively
    // lost.
    match std::fs::remove_file(&entry.current_path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            eprintln!("could not delete {}: {error}", entry.current_path.display());
            std::process::exit(1);
        }
    }

    index.remove(entry.id)?;
    println!("deleted {}", entry.current_path.display());

    Ok(())
}

/// Writes the whole index out in `format`, to `path` or to stdout.
fn write_export(format: export::Format, path: Option<&std::path::Path>) -> Result<()> {
    let index = Index::open(paths::shotvault_directory())?;
    let entries = index.entries()?;
    let rendered = export::render(&entries, format);

    let Some(path) = path else {
        // No `-o` means stdout, so the output can be piped. Nothing else is
        // printed in that case: a "wrote N entries" line on stdout would end up
        // inside whatever the export was piped into.
        print!("{rendered}");
        return Ok(());
    };

    std::fs::write(path, rendered)?;

    println!(
        "wrote {} screenshot{} to {}",
        entries.len(),
        if entries.len() == 1 { "" } else { "s" },
        path.display()
    );

    Ok(())
}

/// Deletes everything past the retention age, or says what that would be.
///
/// The dry run goes through the same [`retention::expired`] the real prune uses,
/// rather than a second rule written to describe the first — which is how a
/// preview ends up disagreeing with what happens.
fn prune(dry_run: bool) -> Result<()> {
    let settings = config::load();
    let index = Index::open(paths::shotvault_directory())?;

    if settings.retention_days == 0 {
        println!("retention is off; nothing is pruned");
        println!("set `retention_days` in config.json, or use Preferences in the menu bar app");
        return Ok(());
    }

    if !dry_run {
        let pruned = retention::prune(&settings, &index)?;

        if pruned.is_empty() {
            println!("nothing is past {} days", settings.retention_days);
        } else {
            println!(
                "deleted {} screenshot{} and {} index entr{}",
                pruned.images,
                if pruned.images == 1 { "" } else { "s" },
                pruned.entries,
                if pruned.entries == 1 { "y" } else { "ies" }
            );
        }

        return Ok(());
    }

    let entries = index.entries()?;
    let Some(cutoff) = retention::cutoff_for(settings.retention_days, chrono::Utc::now()) else {
        println!("nothing is past {} days", settings.retention_days);
        return Ok(());
    };

    let doomed = retention::expired(&entries, cutoff);

    if doomed.is_empty() {
        println!("nothing is past {} days", settings.retention_days);
        return Ok(());
    }

    println!(
        "{} screenshot{} past {} days would be deleted:",
        doomed.len(),
        if doomed.len() == 1 { "" } else { "s" },
        settings.retention_days
    );

    for entry in doomed {
        println!("  {}", crate::display::row(entry));
    }

    println!("\nrun `shotvault prune` without --dry-run to delete them");

    Ok(())
}

/// Counts by app and by day, and where the space is going.
fn stats(as_page: bool) -> Result<()> {
    let index = Index::open(paths::shotvault_directory())?;
    let entries = index.entries()?;

    if entries.is_empty() {
        println!("no screenshots indexed yet");
        return Ok(());
    }

    if !as_page {
        print!("{}", crate::stats::summarise(&entries));
        return Ok(());
    }

    // Written beside the index rather than into a temp directory, so it is
    // somewhere findable and gets overwritten rather than accumulating.
    let path = paths::shotvault_directory().join("report.html");
    std::fs::write(&path, crate::stats::to_html(&entries))?;

    println!("wrote {}", path.display());
    reveal::open(&path);

    Ok(())
}

/// The entry a listing number names, reporting the failure the way `show` does.
fn resolve(number: usize, index: &Index) -> Result<Option<crate::index::IndexEntry>> {
    let Some(entry) = query::entry_at(number, index)? else {
        let total = query::entry_count(index)?;
        eprintln!("no entry {number}; you have {total}");
        std::process::exit(1);
    };

    Ok(Some(entry))
}

/// The daemon: file screenshots as they land, until interrupted.
///
/// Everything the loop needs is built here and nowhere else, which is what keeps
/// `shotvault list` from creating a Screenshots folder as a side effect.
fn watch() -> Result<()> {
    let settings = config::load();

    // One watcher per machine: two of these on the same folder means two workers
    // racing to move the same screenshot, and whichever loses reports a failure
    // for a file that was filed perfectly well by the other.
    let Some(_lock) = lock::acquire(&paths::shotvault_directory())? else {
        eprintln!("shotvault: another instance is already watching");
        std::process::exit(1);
    };

    let watch_directory = settings.effective_watch_directory();

    if !watch_directory.is_dir() {
        eprintln!(
            "shotvault: {} is not a folder — set one with `watch_directory` in config.json",
            watch_directory.display()
        );
        std::process::exit(1);
    }

    // FSEvents delivers on its own thread; the channel carries events over to ours.
    let (event_tx, event_rx) = mpsc::channel::<Result<Event>>();

    let mut watcher = notify::recommended_watcher(event_tx)?;

    let vault = Arc::new(Vault::new(
        settings.effective_picture_directory(),
        settings.rules.clone(),
    )?);
    let index = Arc::new(Index::open(paths::shotvault_directory())?);

    // Anything already past its retention age goes before the loop starts, so a
    // long-stopped watcher catches up rather than waiting for the next capture.
    retention::prune(&settings, &index)?;

    println!("watching {}", watch_directory.display());

    watcher.watch(&watch_directory, RecursiveMode::NonRecursive)?;

    // `watcher` has to outlive this call — dropping it stops the watch dead.
    // The CLI prints each capture as it lands, so it has nothing to do with the
    // count the menu bar app watches. It still owns one; the watcher writes to it
    // and nobody reads it.
    watch::run(vault, index, event_rx, watch::FiledCount::default());

    Ok(())
}

/// The `count` most recent screenshots.
fn list(count: usize, filter: &Filter) -> Result<()> {
    let index = Index::open(paths::shotvault_directory())?;
    let rows = query::list(count, filter, &index)?;

    // An empty index and a broken command look identical if this prints nothing,
    // so say which one it was. A filter that matched nothing is a third case
    // again, and telling someone their vault is empty when it is not would send
    // them looking for the wrong problem.
    if rows.is_empty() {
        if filter.is_empty() {
            println!("no screenshots indexed yet");
        } else {
            println!("no screenshots match that filter");
        }
    } else {
        cli::print_entries(&rows);
    }

    Ok(())
}

/// Screenshots whose text, app, or filename contains `term`.
fn search(term: &str, filter: &Filter) -> Result<()> {
    let index = Index::open(paths::shotvault_directory())?;
    let rows = query::search(term, filter, &index)?;

    if rows.is_empty() {
        println!("no matches for {term:?}");
    } else {
        cli::print_entries(&rows);
    }

    Ok(())
}

/// What to do with a filed screenshot once it has been found.
enum Show {
    /// Open the image itself — Preview, or whatever the default for a PNG is.
    Image,

    /// Reveal it in the Finder, selected in the folder that holds it.
    InFinder,
}

/// Hands the screenshot at listing position `number` to the Finder.
///
/// Both ways of failing get their own message, because they mean different things
/// to the user: a number with no entry behind it, and an entry whose image has
/// since been moved or deleted.
fn show(number: usize, show: Show) -> Result<()> {
    let index = Index::open(paths::shotvault_directory())?;

    // Out of range is something a user types, not a failure: say what the number
    // should have been rather than printing an empty line.
    let Some(entry) = query::entry_at(number, &index)? else {
        let total = query::entry_count(&index)?;
        eprintln!("no entry {number}; you have {total}");
        std::process::exit(1);
    };

    // Checked here so the message names the missing path. Left to `open`, the
    // failure is vaguer and does not say whether the entry or the file was the
    // problem.
    if !entry.current_path.try_exists()? {
        eprintln!(
            "entry {number} points at {}, which is gone",
            entry.current_path.display()
        );
        std::process::exit(1);
    }

    // Through NSWorkspace rather than by spawning `/usr/bin/open`: a sandboxed
    // process cannot exec another binary, and this works in both flavours.
    let handed_over = match show {
        Show::Image => reveal::open(&entry.current_path),
        Show::InFinder => reveal::in_finder(&entry.current_path),
    };

    if !handed_over {
        eprintln!("could not open {}", entry.current_path.display());
        std::process::exit(1);
    }

    Ok(())
}
