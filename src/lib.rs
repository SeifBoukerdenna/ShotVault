//! Shared core behind the `shotvault` CLI and the `shotvault-menubar` app.
//!
//! A screenshot taken anywhere is renamed after the app that was frontmost when
//! it was taken, moved into a dated folder under Pictures, read for text with
//! Vision, and recorded in an index you can search.
//!
//! The split mirrors ClipVault: everything here is usable from either front end,
//! and neither front end knows about the other.

pub mod bookmark;
pub mod cli;
pub mod commands;
pub mod config;
pub mod display;
pub mod doctor;
pub mod export;
pub mod fuzzy;
#[cfg(target_os = "macos")]
pub mod gallery;
pub mod index;
pub mod lock;
#[cfg(target_os = "macos")]
pub mod login;
/// The macOS menu bar app and the windows it opens.
#[cfg(target_os = "macos")]
pub mod menubar;
#[cfg(target_os = "macos")]
pub mod modal;
#[cfg(target_os = "macos")]
pub mod native;
pub mod ocr;
#[cfg(target_os = "macos")]
pub mod palette;
pub mod paths;
#[cfg(target_os = "macos")]
pub mod preferences;
pub mod query;
pub mod rebuild;
pub mod retention;
#[cfg(target_os = "macos")]
pub mod reveal;
pub mod rules;
pub mod screenshot;
pub mod source;
pub mod stats;
pub mod vault;
pub mod watch;
