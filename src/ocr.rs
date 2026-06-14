//! Reading the text out of a screenshot, via Vision.
//!
//! Vision is an Objective-C framework, so nothing here takes a Rust type directly —
//! the path has to cross into an `NSURL` first, which is what [`path_to_url`] is for.

use std::path::Path;

use objc2::{AnyThread, rc::Retained};
use objc2_foundation::{NSArray, NSDictionary, NSString, NSURL};
use objc2_vision::{
    VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel,
};

pub mod error;

use crate::ocr::error::OcrError;

/// A file URL for `path`, or `None` if it can't be used.
///
/// Two ways to get `None`, both of them ordinary rather than exceptional:
///
/// - The file is not there. Vision would otherwise report this as a zero-dimensioned
///   image, which sends you looking in the wrong direction. Note the check is
///   advisory — the file can still vanish before the image is read.
/// - The path is not valid UTF-8, so it cannot become an `NSString`.
pub fn path_to_url(path: &Path) -> Option<Retained<NSURL>> {
    if path.exists() {
        let nsurl = NSURL::fileURLWithPath(&NSString::from_str(path.to_str()?));
        Some(nsurl)
    } else {
        None
    }
}

/// Largest image ShotVault will hand to Vision.
///
/// `info.md` asks for the work per file to be capped. Vision's cost scales with
/// pixels, and a multi-monitor Retina capture or a stitched panorama can take
/// tens of seconds — long enough that a burst of them would back the queue up
/// behind one file. Skipping the text is a smaller loss than stalling the
/// watcher: the screenshot is still filed, still listed, still findable by app
/// and date.
pub const MAX_OCR_BYTES: u64 = 32 * 1024 * 1024;

/// Blocks Vision is less sure of than this are dropped.
///
/// Low-confidence blocks on a screenshot are usually icons, window chrome or
/// antialiasing read as letters. They cost search precision and clutter the
/// preview, and none of them is text anybody would search for.
const MIN_CONFIDENCE: f32 = 0.3;

/// Blocks shorter than this, once trimmed, are dropped.
///
/// A screenshot is full of one-character fragments — toolbar glyphs, window
/// buttons, the `x` of a close box. They match almost any query and mean nothing.
const MIN_CHARACTERS: usize = 2;

/// Whether the file at `path` is small enough to be worth reading.
pub fn is_within_ocr_budget(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.len() <= MAX_OCR_BYTES)
}

/// Every piece of text Vision can read in the image, **most prominent first**.
///
/// The ordering is the point. Vision returns blocks in no useful order, and a
/// full-screen macOS capture always begins with the menu bar — so stored in
/// arrival order, every screenshot's preview reads
/// `Code · File · Edit · Selection · View · Go …`, which is identical across the
/// whole vault and tells the user nothing. Sorting by how much of the image a
/// block occupies puts the heading, the error message, the thing actually being
/// looked at, first.
///
/// Search still sees every block, so nothing becomes unfindable — only the order
/// changes, and with it what a one-line preview shows.
///
/// An empty list is a normal result — plenty of screenshots contain no text at all.
/// The `Err` cases mean the recognition never ran, which is a different thing; see
/// [`OcrError`].
///
/// Blocks the calling thread for the duration, which is hundreds of milliseconds to
/// several seconds depending on image size. Callers run this on a worker thread.
pub fn recognize_text(url: &NSURL) -> Result<Vec<String>, OcrError> {
    let mut lines = Vec::new();

    // The handler holds the image; the request says what to look for. Vision keeps
    // them separate so one image can be put through several kinds of analysis at once.
    let options = NSDictionary::new();
    let handler = unsafe {
        VNImageRequestHandler::initWithURL_options(VNImageRequestHandler::alloc(), url, &options)
    };

    let request = unsafe { VNRecognizeTextRequest::init(VNRecognizeTextRequest::alloc()) };

    {
        request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);

        // Off, and measured rather than assumed: on a dense screenshot this took
        // the mean confidence from 0.942 to 1.000 and the run from 709ms to
        // 220ms. Language correction is tuned for prose; a screenshot is
        // filenames, identifiers, paths and UI labels, and "correcting" those
        // into dictionary words is exactly wrong.
        request.setUsesLanguageCorrection(false);
    }

    // Upcast to the base class: the handler takes a list of any requests, not
    // specifically text ones. Objective-C would allow this implicitly.
    let requests: Retained<NSArray<VNRequest>> =
        NSArray::from_slice(&[request.as_ref() as &VNRequest]);

    handler.performRequests_error(&requests)?;

    // Results land on the request, not on the handler and not as a return value.
    let observations = request.results().ok_or(OcrError::NoResults)?;

    // Area of the block in the image, as the sort key. Normalised coordinates, so
    // this is a fraction of the whole picture rather than pixels.
    let mut blocks: Vec<(f64, String)> = Vec::new();

    for observation in observations.iter() {
        // Each observation is one block of text, with several possible readings of it
        // ranked by confidence. One is all a search index needs.
        let candidates = observation.topCandidates(1);

        // Empty when Vision located something text-shaped it could not actually read.
        let Some(best) = candidates.iter().next() else {
            continue;
        };

        if best.confidence() < MIN_CONFIDENCE {
            continue;
        }

        let text = best.string().to_string();
        if text.trim().chars().count() < MIN_CHARACTERS {
            continue;
        }

        // SAFETY: the observation is alive for this iteration, and the box is a
        // plain value copied out immediately.
        let box_rect = unsafe { observation.boundingBox() };
        let area = box_rect.size.width * box_rect.size.height;

        blocks.push((area, text));
    }

    // Largest first. `total_cmp` rather than `partial_cmp`, so a NaN from a
    // degenerate bounding box cannot panic the sort.
    blocks.sort_by(|(left, _), (right, _)| right.total_cmp(left));

    lines.extend(blocks.into_iter().map(|(_, text)| text));

    Ok(lines)
}
