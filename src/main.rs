//! ShotVault's command line: read the arguments, run the command.
//!
//! Everything it does lives in the library so the menu bar app can do the same
//! things without going through a terminal.
//!

use notify::Result;
use std::env;

use shotvault::{cli::parse, commands};

fn main() -> Result<()> {
    restore_default_sigpipe();

    // The first element is the binary's own path, never a command.
    let args: Vec<String> = env::args().skip(1).collect();

    let command = match parse(&args) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("shotvault: {error}");
            eprintln!();
            eprintln!("{}", shotvault::cli::USAGE);
            std::process::exit(1);
        }
    };

    commands::execute(command)
}

/// Die quietly when a reader closes the pipe, the way every other Unix tool does.
///
/// Rust sets `SIGPIPE` to ignore before `main`, so writing to a closed pipe
/// returns `EPIPE` and `println!` panics on it. That turns `shotvault list |
/// head -1` into a Rust backtrace instead of simply stopping.
fn restore_default_sigpipe() {
    // SAFETY: setting a signal disposition to the default before any other
    // thread exists.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}
