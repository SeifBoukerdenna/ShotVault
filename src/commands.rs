//! Running a [`Command`] — one small function per thing the user can ask for.
//!
//! This is where a parsed command meets the index and the filesystem. Each
//! function reports its own failures in the user's terms; [`crate::query`] stays
//! free of printing, and [`crate::cli`] stays free of I/O.

use std::sync::{Arc, mpsc};

use notify::{Event, RecursiveMode, Result, Watcher};

use crate::{
    cli::{self, Command},
    config,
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
        Command::Version => {
            println!("shotvault {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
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
