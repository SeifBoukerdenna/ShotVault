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
    retention,
    vault::Vault,
    watch,
};

/// Does whatever `command` asks for.
pub fn execute(command: Command) -> Result<()> {
    match command {
        Command::Watch => watch(),
        Command::List { count, filter } => list(count, &filter),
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
