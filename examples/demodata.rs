//! Stages a vault of invented screenshots, for looking at the UI and for the
//! screenshots in the README.
//!
//! Two reasons this exists rather than pointing the gallery at a real vault:
//! those images get published, and nobody's actual screen belongs in
//! them; and a layout is far easier to judge against content you chose than
//! against whatever happened to be on the desktop that week.
//!
//! Writes into `$SHOTVAULT_HOME`, which every part of the app already honours:
//!
//! ```text
//! SHOTVAULT_HOME=/tmp/demo cargo run --example demodata
//! SHOTVAULT_HOME=/tmp/demo cargo run --example gallery -- shot.png
//! ```

fn main() {
    #[cfg(target_os = "macos")]
    stage();

    #[cfg(not(target_os = "macos"))]
    eprintln!("the demo images are drawn with AppKit, so this is macOS only");
}

/// One invented screenshot: what it looks like and what Vision would have read.
#[cfg(target_os = "macos")]
struct Demo {
    app: &'static str,
    bundle: &'static str,
    /// Drawn into the image, and recorded as the recognised text — so searching
    /// for a word in the picture really does match, exactly as it would for a
    /// screenshot that had been through OCR.
    lines: &'static [&'static str],
    tint: (f64, f64, f64),
    tags: &'static [&'static str],
    pinned: bool,
}

#[cfg(target_os = "macos")]
const DEMOS: &[Demo] = &[
    Demo {
        app: "Xcode",
        bundle: "com.apple.dt.Xcode",
        lines: &[
            "error: cannot borrow `vault` as mutable",
            "more than once at a time",
            "src/vault.rs:118:9",
        ],
        tint: (0.13, 0.16, 0.24),
        tags: &["bug"],
        pinned: true,
    },
    Demo {
        app: "Safari",
        bundle: "com.apple.Safari",
        lines: &[
            "Receipt — Order #4417-90",
            "Total  $128.40",
            "Paid 27 August 2026",
        ],
        tint: (0.97, 0.97, 0.98),
        tags: &["receipt"],
        pinned: false,
    },
    Demo {
        app: "Terminal",
        bundle: "com.apple.Terminal",
        lines: &[
            "$ cargo test",
            "test result: ok. 165 passed",
            "Finished in 0.01s",
        ],
        tint: (0.08, 0.09, 0.11),
        tags: &[],
        pinned: false,
    },
    Demo {
        app: "Figma",
        bundle: "com.figma.Desktop",
        lines: &["Onboarding — v3", "Empty state", "Hand-off notes"],
        tint: (0.20, 0.14, 0.28),
        tags: &["design"],
        pinned: false,
    },
    Demo {
        app: "Mail",
        bundle: "com.apple.mail",
        lines: &[
            "Re: contract renewal",
            "Signed and returned — attached",
            "Thanks!",
        ],
        tint: (0.95, 0.96, 0.99),
        tags: &["work"],
        pinned: false,
    },
    Demo {
        app: "Notes",
        bundle: "com.apple.Notes",
        lines: &["Wifi — Guest network", "join code: lighthouse-84213"],
        tint: (0.99, 0.97, 0.90),
        tags: &["wifi"],
        pinned: true,
    },
    Demo {
        app: "Slack",
        bundle: "com.tinyspeck.slackmacgap",
        lines: &["#incidents", "deploy rolled back at 14:02", "all clear"],
        tint: (0.30, 0.12, 0.26),
        tags: &[],
        pinned: false,
    },
    Demo {
        app: "Google Chrome",
        bundle: "com.google.Chrome",
        lines: &["Flight LH431 — confirmed", "Seat 14A", "Boarding 09:20"],
        tint: (0.96, 0.97, 0.97),
        tags: &["travel"],
        pinned: false,
    },
    Demo {
        app: "Preview",
        bundle: "com.apple.Preview",
        lines: &["Lease agreement", "page 4 of 12", "initial here"],
        tint: (0.93, 0.93, 0.94),
        tags: &[],
        pinned: false,
    },
    Demo {
        app: "Music",
        bundle: "com.apple.Music",
        lines: &["Now playing", "Kind of Blue — Miles Davis"],
        tint: (0.22, 0.10, 0.14),
        tags: &[],
        pinned: false,
    },
    Demo {
        app: "Calendar",
        bundle: "com.apple.iCal",
        lines: &["Design review", "Thursday 15:00", "Room 4"],
        tint: (0.97, 0.95, 0.95),
        tags: &["work"],
        pinned: false,
    },
    Demo {
        app: "Activity Monitor",
        bundle: "com.apple.ActivityMonitor",
        lines: &["shotvault-menubar", "Memory 24.1 MB", "CPU 0.0%"],
        tint: (0.94, 0.95, 0.96),
        tags: &[],
        pinned: false,
    },
];

#[cfg(target_os = "macos")]
fn stage() {
    use shotvault::index::{Index, IndexEntry};
    use shotvault::paths;

    let home = paths::shotvault_directory();

    // Refusing rather than merging: this writes a whole vault, and doing that on
    // top of somebody's real one is exactly the accident `SHOTVAULT_HOME` exists
    // to prevent.
    if std::env::var_os(paths::HOME_OVERRIDE).is_none() {
        eprintln!(
            "refusing to write to {}: set {} to a scratch directory first",
            home.display(),
            paths::HOME_OVERRIDE
        );
        std::process::exit(1);
    }

    let images = home.join("images");
    std::fs::create_dir_all(&images).expect("could not create the demo vault");

    // A fresh index each run, so re-running does not stack twelve more entries
    // on top of the twelve already there.
    let _ = std::fs::remove_file(home.join("index.jsonl"));

    let index = Index::open(home.clone()).expect("could not open the demo index");
    let now = chrono::Utc::now();

    for (position, demo) in DEMOS.iter().enumerate() {
        let path = images.join(format!(
            "{}-demo-{position}.png",
            demo.app.replace(' ', "-")
        ));
        draw(demo, &path);

        // Spread back over a few days so the gallery's date headings — Today,
        // Yesterday, then dates — all appear.
        let timestamp = now - chrono::Duration::hours(position as i64 * 7);

        let entry = IndexEntry {
            id: uuid::Uuid::new_v4(),
            timestamp,
            original_name: format!(
                "Screenshot {} at {}.png",
                timestamp.format("%Y-%m-%d"),
                timestamp.format("%H.%M.%S")
            ),
            current_path: path,
            app_name: Some(demo.app.to_string()),
            bundle_id: Some(demo.bundle.to_string()),
            pinned: demo.pinned,
            tags: demo.tags.iter().map(|tag| tag.to_string()).collect(),
            text: demo.lines.iter().map(|line| line.to_string()).collect(),
        };

        index
            .append(&entry)
            .expect("could not write the demo index");
    }

    println!(
        "staged {} demo screenshots in {}",
        DEMOS.len(),
        home.display()
    );
}

/// Draws one invented screenshot: a window shape, a title bar, and its text.
#[cfg(target_os = "macos")]
fn draw(demo: &Demo, path: &std::path::Path) {
    use objc2::AnyThread;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{
        NSBitmapImageFileType, NSBitmapImageRep, NSColor, NSDeviceRGBColorSpace, NSFont,
        NSGraphicsContext, NSStringDrawing,
    };
    use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};

    const WIDTH: isize = 1440;
    const HEIGHT: isize = 900;

    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            WIDTH,
            HEIGHT,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            0,
        )
    }
    .expect("could not make a bitmap");

    let context =
        NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep).expect("no drawing context");
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&context));

    let (red, green, blue) = demo.tint;
    let background = NSColor::colorWithSRGBRed_green_blue_alpha(red, green, blue, 1.0);
    background.setFill();
    objc2_app_kit::NSRectFill(NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(WIDTH as f64, HEIGHT as f64),
    ));

    // A title bar, so the tile reads as a window rather than a colour swatch.
    let bar = NSColor::colorWithSRGBRed_green_blue_alpha(red, green, blue, 1.0)
        .blendedColorWithFraction_ofColor(0.35, &NSColor::grayColor())
        .unwrap_or(background.clone());
    bar.setFill();
    objc2_app_kit::NSRectFill(NSRect::new(
        NSPoint::new(0.0, HEIGHT as f64 - 72.0),
        NSSize::new(WIDTH as f64, 72.0),
    ));

    // Light text on a dark window, dark on a light one.
    let luminance = 0.299 * red + 0.587 * green + 0.114 * blue;
    let ink = if luminance > 0.5 {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.10, 0.11, 0.13, 1.0)
    } else {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.94, 0.95, 0.97, 1.0)
    };

    // The values are a font and a colour, so the dictionary has to be built over
    // `AnyObject` rather than one concrete type.
    let attributes = |size: f64, bold: bool| {
        let font = if bold {
            NSFont::boldSystemFontOfSize(size)
        } else {
            NSFont::systemFontOfSize(size)
        };

        // SAFETY: widening two Objective-C objects to `AnyObject`; the pointers
        // and their retain counts are unchanged.
        // SAFETY: widening two live Objective-C objects to `AnyObject`. Both
        // pointers come from `Retained` values that outlive this borrow, and
        // neither the address nor the retain count changes.
        let (font, colour): (&AnyObject, &AnyObject) = unsafe {
            (
                &*(&*font as *const NSFont as *const AnyObject),
                &*(&*ink as *const NSColor as *const AnyObject),
            )
        };

        NSDictionary::from_slices(
            &[unsafe { objc2_app_kit::NSFontAttributeName }, unsafe {
                objc2_app_kit::NSForegroundColorAttributeName
            }],
            &[font, colour],
        )
    };

    let title_attributes = attributes(30.0, true);
    let body_attributes = attributes(44.0, false);

    unsafe {
        NSString::from_str(demo.app).drawAtPoint_withAttributes(
            NSPoint::new(44.0, HEIGHT as f64 - 56.0),
            Some(&title_attributes),
        );
    }

    let mut y = HEIGHT as f64 - 220.0;
    for line in demo.lines {
        unsafe {
            NSString::from_str(line)
                .drawAtPoint_withAttributes(NSPoint::new(64.0, y), Some(&body_attributes));
        }
        y -= 78.0;
    }

    NSGraphicsContext::restoreGraphicsState_class();

    let png = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }
    .expect("could not encode the PNG");

    std::fs::write(path, png.to_vec()).expect("could not write the demo screenshot");
}
