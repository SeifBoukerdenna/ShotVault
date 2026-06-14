//! What can go wrong while reading text off a screenshot.

use objc2::rc::Retained;
use objc2_foundation::NSError;

/// A failure to OCR an image.
///
/// Neither variant means "this image has no text in it" — that is a successful run
/// returning an empty list, and it is the expected outcome for a screenshot of a
/// photo. These are the cases where the attempt itself did not complete.
#[derive(Debug)]
pub enum OcrError {
    /// Vision refused the request. The `NSError` carries the reason, and it is worth
    /// reading: a zero-byte or unreadable file reports as
    /// `CRImage Reader Detector was given zero-dimensioned image (0 x 0)` rather than
    /// anything about the file being missing or malformed.
    Vision(Retained<NSError>),

    /// The request completed but exposed no results object at all.
    ///
    /// Distinct from finding no text — an image with nothing in it still yields an
    /// empty results array, so reaching this means something stranger happened.
    NoResults,
}

/// Lets `?` convert Vision's `NSError` into an [`OcrError`] automatically.
///
/// This is what the `?` operator reaches for on the error path — without it, every
/// call would need its own `map_err`.
impl From<Retained<NSError>> for OcrError {
    fn from(error: Retained<NSError>) -> Self {
        OcrError::Vision(error)
    }
}
