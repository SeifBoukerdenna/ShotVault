//! ShotVault's command line.

use shotvault::paths;

fn main() {
    println!("watching    {}", paths::default_watch_directory().display());
    println!(
        "filing into {}",
        paths::default_picture_directory().display()
    );
    println!("index in    {}", paths::shotvault_directory().display());
}
