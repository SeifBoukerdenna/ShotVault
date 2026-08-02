//! Small macOS affordances that separate an app that works from one that feels
//! native.
//!
//! Each is a few lines of AppKit, and each is something a Mac user notices only
//! by its absence: the share sheet every other app has, the trackpad click you
//! feel when something snaps, the Trash sound the Finder makes, a window that
//! reopens where you left it, and labels that let VoiceOver describe the screen.
//!
//! Everything here degrades to doing nothing rather than failing. A missing
//! system sound or an unavailable haptic engine is not a reason to interrupt
//! somebody's work, so no function returns an error.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{
    NSAccessibility, NSHapticFeedbackManager, NSHapticFeedbackPattern,
    NSHapticFeedbackPerformanceTime, NSHapticFeedbackPerformer, NSSharingServicePicker, NSSound,
    NSView, NSWindow,
};
use objc2_foundation::{NSArray, NSRect, NSRectEdge, NSString, NSURL};
use std::path::Path;

/// The system sounds used for feedback, by their name in `/System/Library/Sounds`.
///
/// Named constants rather than literals at the call sites so the palette of
/// sounds this app makes is visible in one place — which is what stops it
/// growing into a different noise per action.
pub mod sounds {
    /// For something going to the Trash.
    ///
    /// Not the Finder's own trash sound: that one is a private resource inside
    /// the Finder's bundle, not a named system sound, so asking `NSSound` for it
    /// yields silence. `Pop` is the closest of the fourteen that are actually
    /// installed, and the test below is what caught the difference.
    pub const TRASH: &str = "Pop";

    /// A soft confirmation, for an action that succeeded quietly.
    pub const CONFIRM: &str = "Tink";
}

/// Plays a named system sound, if it exists.
///
/// Fire-and-forget: `NSSound` retains itself for the length of the playback, so
/// dropping the handle here does not cut the sound off.
pub fn play(name: &str) {
    if let Some(sound) = NSSound::soundNamed(&NSString::from_str(name)) {
        sound.play();
    }
}

/// A single trackpad tap, for an action that landed.
///
/// Only Force Touch trackpads have the hardware; on anything else the performer
/// accepts the call and does nothing, which is why there is nothing to check.
pub fn tap() {
    NSHapticFeedbackManager::defaultPerformer().performFeedbackPattern_performanceTime(
        NSHapticFeedbackPattern::Generic,
        NSHapticFeedbackPerformanceTime::Now,
    );
}

/// The firmer double tap macOS uses when something snaps into place.
pub fn align() {
    NSHapticFeedbackManager::defaultPerformer().performFeedbackPattern_performanceTime(
        NSHapticFeedbackPattern::Alignment,
        NSHapticFeedbackPerformanceTime::Now,
    );
}

/// Opens the standard share sheet for `paths`, anchored under `rect` in `view`.
///
/// The same picker Finder, Preview and Safari put behind their share button, so
/// it inherits whatever the user has enabled — Messages, Mail, AirDrop, Notes,
/// Photos, and any share extension they have installed. Nothing is enumerated
/// here, which is the point: a hand-rolled menu of destinations would be a
/// worse, staler copy of a list macOS already maintains.
///
/// No delegate. One is only needed to observe which service was chosen, and
/// nothing here has any business knowing that.
pub fn share(paths: &[&Path], view: &NSView, rect: NSRect) {
    // As `AnyObject`, because the picker takes a heterogeneous array: it accepts
    // anything conforming to `NSPasteboardWriting`, so the binding is not generic
    // over one element type. File URLs are what we have, and what every share
    // service knows how to take.
    let urls: Vec<Retained<AnyObject>> = paths
        .iter()
        .filter_map(|path| path.to_str())
        .map(|path| unsafe {
            // SAFETY: every `NSURL` is an `AnyObject`; this widens the static
            // type without changing the pointer or its retain count.
            Retained::cast_unchecked::<AnyObject>(NSURL::fileURLWithPath(&NSString::from_str(path)))
        })
        .collect();

    if urls.is_empty() {
        return;
    }

    let items = NSArray::from_retained_slice(&urls);

    // SAFETY: the picker is shown from the main thread against a live view, and
    // AppKit owns it for as long as the sheet is up.
    unsafe {
        let picker = NSSharingServicePicker::initWithItems(NSSharingServicePicker::alloc(), &items);
        picker.showRelativeToRect_ofView_preferredEdge(rect, view, NSRectEdge::MinY);
    }
}

/// Makes a window remember its size and position between launches.
///
/// `setFrameAutosaveName` is the whole of it — AppKit writes the frame to user
/// defaults on every move and restores it on the next `makeKeyAndOrderFront`.
/// Doing it by hand in the config would mean the same behaviour, written worse,
/// and out of step with how every other Mac window behaves.
pub fn remember_frame(window: &NSWindow, name: &str) {
    window.setFrameAutosaveName(&NSString::from_str(name));
}

/// Describes a view to VoiceOver.
///
/// Views built in code inherit no label from a nib, so without this a screen
/// reader announces the gallery as a stack of unnamed groups. One line per
/// control is the difference between an app that is usable without sight and one
/// that is not.
pub fn describe(view: &NSView, label: &str) {
    view.setAccessibilityLabel(Some(&NSString::from_str(label)));
}

/// Shows the standard About panel.
///
/// The system one rather than a hand-built window: it already knows how to read
/// the name, version, copyright and icon out of `Info.plist`, and it looks like
/// every other About box on the machine because it is the same one.
pub fn about(mtm: MainThreadMarker) {
    let application = objc2_app_kit::NSApplication::sharedApplication(mtm);
    application.activate();
    application.orderFrontStandardAboutPanel(None);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sound names have to exist in `/System/Library/Sounds`, or the
    /// feedback is silently nothing. Checked as files rather than by asking
    /// `NSSound`, so the assertion holds without an AppKit main thread.
    #[test]
    fn the_named_system_sounds_exist() {
        for name in [sounds::TRASH, sounds::CONFIRM] {
            let path = format!("/System/Library/Sounds/{name}.aiff");
            assert!(
                Path::new(&path).exists(),
                "{path} is missing; the feedback would be silent"
            );
        }
    }
}
