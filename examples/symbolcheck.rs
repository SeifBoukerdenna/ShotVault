//! Checks that the SF Symbols the menu bar icon uses actually exist.
//!
//! A name macOS does not know comes back as `None`, and the status item silently
//! falls back to an emoji — which looks like a rendering bug rather than a typo.

fn main() {
    #[cfg(target_os = "macos")]
    check();

    #[cfg(not(target_os = "macos"))]
    eprintln!("SF Symbols are macOS only");
}

#[cfg(target_os = "macos")]
fn check() {
    use objc2_app_kit::NSImage;
    use objc2_foundation::NSString;

    let mut missing = 0;

    for name in [
        "camera.viewfinder",
        "camera.metering.matrix",
        "camera.metering.center.weighted",
        "photo.on.rectangle.angled",
        "sparkles",
        "checkmark.circle.fill",
    ] {
        let found = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(name),
            None,
        )
        .is_some();

        println!("{:<36} {}", name, if found { "ok" } else { "MISSING" });
        if !found {
            missing += 1;
        }
    }

    std::process::exit(if missing == 0 { 0 } else { 1 });
}
