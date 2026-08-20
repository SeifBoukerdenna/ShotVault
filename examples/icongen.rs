//! Draws the ShotVault app icon and writes it as a 1024×1024 PNG.
//!
//! Kept as source rather than a checked-in binary blob so the icon can be
//! adjusted and regenerated. `scripts/make-icon.sh` turns the output into the
//! .icns the bundle actually ships.
//!
//! Run with: cargo run --example icongen -- <output.png>

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("icongen draws with AppKit and is macOS-only");
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
fn main() {
    use objc2::AllocAnyThread;
    use objc2_app_kit::{
        NSBezierPath, NSBitmapImageFileType, NSBitmapImageRep, NSColor, NSDeviceRGBColorSpace,
        NSGradient, NSGraphicsContext,
    };
    use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize};

    let out = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "icon.png".to_string());

    let pixels = 1024;
    let size = pixels as f64;

    // Drawing into an explicit bitmap rather than NSImage::lockFocus: the latter
    // is deprecated, and on a Retina display it silently renders at 2×, so the
    // output size would depend on which machine built the icon.
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            pixels,
            pixels,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            0,
        )
    }
    .expect("could not allocate the bitmap");

    let context =
        NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep).expect("no drawing context");
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&context));

    // macOS icons sit on a rounded square inset from the canvas edge, so the
    // shape reads correctly once the system adds its own shadow.
    let inset = size * 0.055;
    let side = size - inset * 2.0;
    // Big Sur's continuous-corner radius is close to 22.4% of the side.
    let radius = side * 0.224;

    let plate = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
        NSRect::new(NSPoint::new(inset, inset), NSSize::new(side, side)),
        radius,
        radius,
    );

    // The same deep ink as ClipVault, so the two read as a family.
    let top = NSColor::colorWithSRGBRed_green_blue_alpha(0.16, 0.18, 0.28, 1.0);
    let bottom = NSColor::colorWithSRGBRed_green_blue_alpha(0.07, 0.08, 0.13, 1.0);
    let gradient =
        NSGradient::initWithStartingColor_endingColor(NSGradient::alloc(), &bottom, &top)
            .expect("could not build the gradient");
    gradient.drawInBezierPath_angle(&plate, 90.0);

    // A capture frame — four corner brackets around an empty middle. It is the
    // universal mark for "select this region", which is exactly the gesture that
    // produces the screenshots this app files.
    let frame_side = side * 0.52;
    let frame_x = inset + (side - frame_side) / 2.0;
    let frame_y = inset + (side - frame_side) / 2.0 + side * 0.035;
    let arm = frame_side * 0.30;
    let thickness = side * 0.038;

    NSColor::colorWithSRGBRed_green_blue_alpha(0.62, 0.66, 0.78, 1.0).setFill();

    // Each corner is two rounded bars meeting at a right angle. Drawn as eight
    // rects rather than a stroked path so the caps stay round at every size.
    for (corner_x, corner_y, dx, dy) in [
        (frame_x, frame_y + frame_side, 1.0, -1.0),
        (frame_x + frame_side, frame_y + frame_side, -1.0, -1.0),
        (frame_x, frame_y, 1.0, 1.0),
        (frame_x + frame_side, frame_y, -1.0, 1.0),
    ] {
        // Horizontal arm.
        let hx = if dx > 0.0 { corner_x } else { corner_x - arm };
        let hy = if dy > 0.0 {
            corner_y
        } else {
            corner_y - thickness
        };
        let horizontal = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
            NSRect::new(NSPoint::new(hx, hy), NSSize::new(arm, thickness)),
            thickness / 2.0,
            thickness / 2.0,
        );
        horizontal.fill();

        // Vertical arm.
        let vx = if dx > 0.0 {
            corner_x
        } else {
            corner_x - thickness
        };
        let vy = if dy > 0.0 { corner_y } else { corner_y - arm };
        let vertical = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
            NSRect::new(NSPoint::new(vx, vy), NSSize::new(thickness, arm)),
            thickness / 2.0,
            thickness / 2.0,
        );
        vertical.fill();
    }

    // A single accent bar inside the frame stands for the text ShotVault reads
    // off the image — the one thing that makes it more than a folder.
    let bar_width = frame_side * 0.46;
    let bar_height = thickness * 0.95;
    let bar = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
        NSRect::new(
            NSPoint::new(
                frame_x + (frame_side - bar_width) / 2.0,
                frame_y + frame_side * 0.52,
            ),
            NSSize::new(bar_width, bar_height),
        ),
        bar_height / 2.0,
        bar_height / 2.0,
    );
    NSColor::colorWithSRGBRed_green_blue_alpha(0.98, 0.62, 0.20, 1.0).setFill();
    bar.fill();

    let short_width = bar_width * 0.62;
    let short = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
        NSRect::new(
            NSPoint::new(
                frame_x + (frame_side - bar_width) / 2.0,
                frame_y + frame_side * 0.52 - bar_height * 2.4,
            ),
            NSSize::new(short_width, bar_height),
        ),
        bar_height / 2.0,
        bar_height / 2.0,
    );
    NSColor::colorWithSRGBRed_green_blue_alpha(0.62, 0.66, 0.78, 1.0).setFill();
    short.fill();

    NSGraphicsContext::restoreGraphicsState_class();

    let png = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }
    .expect("PNG encoding failed");

    std::fs::write(&out, png.to_vec()).expect("could not write the PNG");
    println!("wrote {out}");
}
