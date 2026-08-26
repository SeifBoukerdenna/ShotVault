//! Building the window and everything inside it.
//!
//! One-shot construction only: these hand back AppKit objects and never look at
//! them again. Anything that reacts to the user is in [`super::input`].

use super::*;

use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSAutoresizingMaskOptions, NSBackingStoreType, NSBox, NSBoxType, NSColor,
    NSFont, NSFontWeightBold, NSFontWeightMedium, NSFontWeightSemibold, NSImage, NSImageScaling,
    NSImageView, NSLineBreakMode, NSSearchField, NSShadow, NSTextField, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindow, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

use crate::index::IndexEntry;
use crate::native;

/// The SF Symbol marking a pinned screenshot, and how big it is drawn.
pub(super) const PIN_SYMBOL: &str = "pin.fill";

pub(super) const PIN_BADGE: f64 = 15.0;

/// Brings the window forward and puts the caret in the search field.
///
/// An accessory app is not active, and an inactive app's windows cannot take the
/// keyboard — so without the activation this opens a window you have to click
/// before it will listen. `activate` alone is not enough either: it is
/// cooperative and can be deferred a pass, which is exactly long enough for the
/// `makeFirstResponder` below to land on a window that is not key yet.
pub(super) fn focus(mtm: MainThreadMarker, window: &NSWindow, search: &NSSearchField) {
    let application = NSApplication::sharedApplication(mtm);

    // Deprecated in favour of the cooperative `activate`, which is not reliable
    // for an accessory app raising its own window. Still the supported way to
    // insist, and the reason this window arrives ready to type into.
    #[allow(deprecated)]
    application.activateIgnoringOtherApps(true);

    window.makeKeyAndOrderFront(None);
    window.orderFrontRegardless();
    window.makeFirstResponder(Some(search));
}

/// A hairline, the width of the window, at `y`.
pub(super) fn rule(mtm: MainThreadMarker, width: f64, y: f64) -> Retained<NSBox> {
    let rule = NSBox::initWithFrame(
        mtm.alloc::<NSBox>(),
        NSRect::new(NSPoint::new(0.0, y), NSSize::new(width, 1.0)),
    );
    rule.setBoxType(NSBoxType::Custom);
    rule.setBorderWidth(0.0);
    rule.setFillColor(&NSColor::separatorColor());
    rule.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    rule
}

pub(super) fn build_overlay(mtm: MainThreadMarker, content: &NSView) -> Overlay {
    let bounds = content.bounds();

    let view = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), bounds);
    view.setMaterial(NSVisualEffectMaterial::HUDWindow);
    view.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
    view.setState(NSVisualEffectState::Active);
    view.setHidden(true);
    view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );

    let image = NSImageView::initWithFrame(
        NSImageView::alloc(mtm),
        NSRect::new(
            NSPoint::new(MARGIN * 2.0, MARGIN * 2.0 + 52.0),
            NSSize::new(
                bounds.size.width - MARGIN * 4.0,
                bounds.size.height - MARGIN * 4.0 - 52.0,
            ),
        ),
    );
    image.setImageScaling(NSImageScaling::ScaleProportionallyDown);
    image.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    view.addSubview(&image);

    let title = NSTextField::labelWithString(&NSString::from_str(""), mtm);
    title.setFrame(NSRect::new(
        NSPoint::new(MARGIN * 2.0, MARGIN * 2.0 + 24.0),
        NSSize::new(bounds.size.width - MARGIN * 4.0, 22.0),
    ));
    title.setFont(Some(&NSFont::systemFontOfSize_weight(16.0, unsafe {
        NSFontWeightSemibold
    })));
    title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    title.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    view.addSubview(&title);

    let subtitle = NSTextField::labelWithString(&NSString::from_str(""), mtm);
    subtitle.setFrame(NSRect::new(
        NSPoint::new(MARGIN * 2.0, MARGIN * 2.0 + 4.0),
        NSSize::new(bounds.size.width - MARGIN * 4.0, 18.0),
    ));
    subtitle.setFont(Some(&NSFont::systemFontOfSize(12.0)));
    subtitle.setTextColor(Some(&NSColor::secondaryLabelColor()));
    subtitle.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    subtitle.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    view.addSubview(&subtitle);

    content.addSubview(&view);

    Overlay {
        view,
        image,
        title,
        subtitle,
    }
}

/// Lays every entry out into a document view tall enough to hold them.
///
/// Grouped by day, newest first, because that is how anybody looking for "the
/// one from Tuesday" searches by eye.
pub(super) fn build_document(
    mtm: MainThreadMarker,
    entries: &[IndexEntry],
    layout: &Layout,
) -> (Retained<NSView>, Vec<Cell>) {
    // Newest first, then split into runs of the same local day.
    let mut ordered: Vec<&IndexEntry> = entries.iter().collect();
    ordered.sort_by_key(|entry| std::cmp::Reverse(entry.timestamp));

    let mut groups: Vec<(String, Vec<&IndexEntry>)> = Vec::new();
    for entry in ordered {
        let heading = heading_for(entry);

        match groups.last_mut() {
            Some((existing, group)) if *existing == heading => group.push(entry),
            _ => groups.push((heading, vec![entry])),
        }
    }

    // Height first, so the document can be built top-down in AppKit's
    // bottom-left origin without laying everything out twice.
    let mut height = MARGIN;
    for (_, group) in &groups {
        let rows = group.len().div_ceil(layout.columns) as f64;
        height += HEADING_HEIGHT + rows * (layout.cell_height + GAP);
    }
    height = height.max(MIN_HEIGHT);

    let document = NSView::initWithFrame(
        NSView::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(layout.width, height)),
    );

    let mut cells = Vec::new();
    let mut y = height - MARGIN;

    for (heading, group) in &groups {
        y -= HEADING_HEIGHT;

        let title = NSTextField::labelWithString(&NSString::from_str(heading), mtm);
        title.setFrame(NSRect::new(
            NSPoint::new(MARGIN, y + 10.0),
            NSSize::new(layout.width - MARGIN * 2.0, 22.0),
        ));
        title.setFont(Some(&NSFont::systemFontOfSize_weight(15.0, unsafe {
            NSFontWeightBold
        })));
        title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        document.addSubview(&title);
        title.sizeToFit();

        // The tally sits right after the heading, in the lighter weight a
        // subtitle gets, so a day reads as "Today — 4" at a glance.
        let tally =
            NSTextField::labelWithString(&NSString::from_str(&group.len().to_string()), mtm);
        tally.setFrame(NSRect::new(
            NSPoint::new(MARGIN + title.frame().size.width + 10.0, y + 11.0),
            NSSize::new(60.0, 20.0),
        ));
        tally.setFont(Some(&NSFont::systemFontOfSize_weight(13.0, unsafe {
            NSFontWeightMedium
        })));
        tally.setTextColor(Some(&NSColor::tertiaryLabelColor()));
        document.addSubview(&tally);

        for (position, entry) in group.iter().enumerate() {
            let column = position % layout.columns;

            if column == 0 {
                y -= layout.cell_height + GAP;
            }

            let x = MARGIN + column as f64 * (layout.cell_width + GAP);
            let frame = NSRect::new(
                NSPoint::new(x, y),
                NSSize::new(layout.cell_width, layout.cell_height),
            );

            cells.push(build_cell(mtm, &document, entry, frame, layout));
        }
    }

    (document, cells)
}

pub(super) fn build_cell(
    mtm: MainThreadMarker,
    document: &NSView,
    entry: &IndexEntry,
    frame: NSRect,
    layout: &Layout,
) -> Cell {
    // The selection background sits behind everything, so a selected cell reads
    // as one object rather than as a highlighted label.
    let border = NSBox::initWithFrame(mtm.alloc::<NSBox>(), frame);
    border.setBoxType(NSBoxType::Custom);
    // Never a border, at any width: an `NSBox` insets its content view by the
    // border, so a ring drawn only on the selected cell would nudge that cell's
    // picture and caption a couple of points every time the selection moved.
    // The fill alone carries the state, which is what the Finder does too.
    border.setBorderWidth(0.0);
    border.setCornerRadius(12.0);
    border.setFillColor(&NSColor::controlBackgroundColor());
    border.setTitlePosition(objc2_app_kit::NSTitlePosition::NoTitle);
    border.setContentViewMargins(NSSize::new(0.0, 0.0));

    // A card with no shadow is a rectangle of a slightly different grey. This is
    // most of the difference between a grid that looks printed on the window and
    // one that looks like it is sitting on it.
    let shadow = NSShadow::new();
    shadow.setShadowOffset(NSSize::new(0.0, -1.0));
    shadow.setShadowBlurRadius(5.0);
    shadow.setShadowColor(Some(&NSColor::colorWithWhite_alpha(0.0, 0.30)));
    border.setShadow(Some(&shadow));

    let inner = NSView::initWithFrame(
        NSView::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, 0.0), frame.size),
    );

    // A plate behind every thumbnail. Screenshots come in every aspect ratio, so
    // without one the grid reads as a scatter of differently-sized pictures
    // rather than a set of tiles — which is most of the difference between this
    // and the way Photos or the Finder show a folder of images.
    let plate = NSBox::initWithFrame(
        mtm.alloc::<NSBox>(),
        NSRect::new(
            NSPoint::new(6.0, CAPTION_HEIGHT - 2.0),
            NSSize::new(frame.size.width - 12.0, layout.thumbnail_height - 4.0),
        ),
    );
    plate.setBoxType(NSBoxType::Custom);
    plate.setBorderWidth(0.0);
    plate.setCornerRadius(8.0);
    // A well rather than a plate: screenshots come in every aspect ratio, and a
    // recess makes the letterboxing beside a tall one read as deliberate.
    plate.setFillColor(&NSColor::colorWithWhite_alpha(0.0, 0.22));
    plate.setTitlePosition(objc2_app_kit::NSTitlePosition::NoTitle);
    plate.setContentViewMargins(NSSize::new(0.0, 0.0));
    inner.addSubview(&plate);

    let thumbnail = NSImageView::initWithFrame(
        NSImageView::alloc(mtm),
        NSRect::new(
            NSPoint::new(9.0, CAPTION_HEIGHT + 1.0),
            NSSize::new(frame.size.width - 18.0, layout.thumbnail_height - 10.0),
        ),
    );
    thumbnail.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    // Rounded through a layer rather than by drawing: an `NSImageView` has no
    // corner radius of its own, and this is one property against a custom
    // drawing class.
    thumbnail.setWantsLayer(true);
    if let Some(layer) = thumbnail.layer() {
        layer.setCornerRadius(5.0);
        layer.setMasksToBounds(true);
    }

    if let Some(path) = entry.current_path.to_str()
        && let Some(image) =
            NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(path))
    {
        thumbnail.setImage(Some(&image));
    }

    inner.addSubview(&thumbnail);

    // A pin is worth seeing at a glance, since it is what retention spares — but
    // as a badge on the picture, the way Photos marks a favourite, rather than an
    // emoji in the caption. An emoji is drawn by the emoji font at whatever
    // colour and weight that font decides, so it ignores the accent colour, the
    // appearance and the caption's own weight. An SF Symbol is a template image:
    // it tints, it aligns to the text, and it is the same glyph the rest of the
    // system uses for "pinned".
    if entry.pinned {
        let badge = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            NSRect::new(
                NSPoint::new(
                    frame.size.width - PIN_BADGE - 14.0,
                    frame.size.height - PIN_BADGE - 14.0,
                ),
                NSSize::new(PIN_BADGE, PIN_BADGE),
            ),
        );

        if let Some(symbol) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(PIN_SYMBOL),
            Some(&NSString::from_str("Pinned")),
        ) {
            symbol.setTemplate(true);
            badge.setImage(Some(&symbol));
            badge.setContentTintColor(Some(&NSColor::controlAccentColor()));
            badge.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            inner.addSubview(&badge);
        }
    }

    let name = entry.app_name.as_deref().unwrap_or("Unknown").to_string();

    let caption = NSTextField::labelWithString(&NSString::from_str(&name), mtm);
    caption.setFrame(NSRect::new(
        NSPoint::new(9.0, 20.0),
        NSSize::new(frame.size.width - 18.0, 17.0),
    ));
    caption.setFont(Some(&NSFont::systemFontOfSize_weight(12.0, unsafe {
        NSFontWeightMedium
    })));
    caption.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    inner.addSubview(&caption);

    let subtitle = NSTextField::labelWithString(&NSString::from_str(&detail_for(entry)), mtm);
    subtitle.setFrame(NSRect::new(
        NSPoint::new(9.0, 4.0),
        NSSize::new(frame.size.width - 18.0, 15.0),
    ));
    subtitle.setFont(Some(&NSFont::systemFontOfSize(10.5)));
    subtitle.setTextColor(Some(&NSColor::tertiaryLabelColor()));
    subtitle.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    inner.addSubview(&subtitle);

    border.setContentView(Some(&inner));
    document.addSubview(&border);

    Cell {
        frame,
        entry: entry.clone(),
        border,
        caption,
        subtitle,
    }
}

pub(super) fn build_window(mtm: MainThreadMarker) -> Retained<NSWindow> {
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(WINDOW_WIDTH, WINDOW_HEIGHT),
            ),
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable
                | NSWindowStyleMask::Resizable
                | NSWindowStyleMask::FullSizeContentView,
            NSBackingStoreType::Buffered,
            false,
        )
    };

    window.setTitle(&NSString::from_str("ShotVault"));
    // AppKit releases a window when it closes unless told otherwise, and this
    // code holds its own `Retained` to it — so the default would release it
    // twice and segfault in `objc_release` the moment the red button is clicked.
    // Rust owns this window's lifetime; AppKit must not.
    // SAFETY: the opposite of the unsafe case — this hands the window's
    // lifetime to Rust, which already owns a `Retained` to it.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitlebarAppearsTransparent(true);
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setMinSize(NSSize::new(MIN_WIDTH, MIN_HEIGHT));
    // Without this AppKit delivers no `mouseMoved` at all, and the hover
    // highlight never lights.
    window.setAcceptsMouseMovedEvents(true);

    // Centred only the first time. `setFrameAutosaveName` restores whatever
    // frame the window was last left at, and centring after it would undo that
    // on every launch — so the centre is the fallback for when there is nothing
    // saved yet, which is what `setFrameUsingName` reports.
    window.center();
    native::remember_frame(&window, GALLERY_FRAME_NAME);

    window
}

/// The key AppKit stores the gallery's frame under in user defaults.
pub(super) const GALLERY_FRAME_NAME: &str = "ShotVaultGallery";
