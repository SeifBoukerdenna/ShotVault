//! Ending a modal session when its window goes away.
//!
//! `runModalForWindow` runs until something calls `stopModal`. Closing the
//! window does **not** do that — the window disappears and the session carries
//! on, swallowing every click and keystroke in the app with nothing on screen to
//! aim at. The symptom is an app that works once and then appears to be dead.
//!
//! Every modal window here therefore gets one of these guards, which stops the
//! session on `NSWindowWillClose` and unhooks itself when dropped, so the
//! bookkeeping cannot be forgotten at one of the several ways out of a function.

use block2::StackBlock;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_app_kit::{NSApplication, NSWindow, NSWindowWillCloseNotification};
use objc2_foundation::{NSNotification, NSNotificationCenter};
use std::ptr::NonNull;

/// Stops the modal session while it lives. Unhooks on drop.
pub struct CloseGuard {
    observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

impl Drop for CloseGuard {
    fn drop(&mut self) {
        // SAFETY: the token the matching add call returned, removed exactly once
        // because this type owns it.
        unsafe { NSNotificationCenter::defaultCenter().removeObserver(self.observer.as_ref()) };
    }
}

/// Ends `application`'s modal session with `code` when `window` closes.
///
/// Drop the returned guard *before* hiding the window deliberately: `orderOut`
/// does not close a window, but an explicit `close` would fire this again on a
/// session that has already finished.
pub fn stop_modal_when_closed(
    application: Retained<NSApplication>,
    window: &NSWindow,
    code: isize,
) -> CloseGuard {
    let block = StackBlock::new(move |_: NonNull<NSNotification>| {
        application.stopModalWithCode(code);
    })
    .copy();

    // SAFETY: removed in `Drop`, and the notification is delivered on the main
    // thread, which is where windows close.
    let observer = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSWindowWillCloseNotification),
            Some(window),
            None,
            &block,
        )
    };

    CloseGuard { observer }
}
