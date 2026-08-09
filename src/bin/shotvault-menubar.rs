//! Entry point for the ShotVault menu bar app.

use std::process::ExitCode;

#[cfg(target_os = "macos")]
fn main() -> ExitCode {
    match shotvault::menubar::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("shotvault-menubar: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn main() -> ExitCode {
    eprintln!("shotvault-menubar: the menu bar app is macOS-only — use `shotvault watch` here");
    ExitCode::FAILURE
}
