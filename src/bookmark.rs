//! Security-scoped bookmarks: keeping access to a folder the user chose.
//!
//! Under the App Sandbox a path grants nothing. Picking a folder in an
//! `NSOpenPanel` grants access to it, but only for as long as the process lives —
//! the next launch is back to nothing. A *security-scoped bookmark* is the
//! durable form of that grant: created from the URL while access is held, stored
//! in the config, and resolved on each launch to get the access back.
//!
//! Outside the sandbox none of this is needed, and every function here degrades
//! to something harmless rather than being compiled away, so the two build
//! flavours run the same code path.

use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2_foundation::{
    NSData, NSString, NSURL, NSURLBookmarkCreationOptions, NSURLBookmarkResolutionOptions,
};

/// Holds access to a bookmarked folder. Access stops when this is dropped.
///
/// The sandbox counts starts and stops, and leaking one keeps a kernel resource
/// alive for the life of the process — so this is a guard rather than a pair of
/// free functions someone has to remember to match up.
pub struct ScopedAccess {
    url: Retained<NSURL>,
    started: bool,
}

impl Drop for ScopedAccess {
    fn drop(&mut self) {
        if self.started {
            unsafe { self.url.stopAccessingSecurityScopedResource() };
        }
    }
}

/// Encodes a folder the user just chose into a bookmark that survives relaunch.
///
/// Returns `None` when macOS refuses — which happens outside the sandbox for
/// app-scoped bookmarks, and is not an error there: the path alone is enough.
pub fn create(path: &Path) -> Option<String> {
    let path_string = path.to_str()?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(path_string));

    let data: Retained<NSData> = {
        url.bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
            NSURLBookmarkCreationOptions::WithSecurityScope,
            None,
            None,
        )
    }
    .ok()?;

    Some(encode_base64(unsafe { data.as_bytes_unchecked() }))
}

/// Resolves a stored bookmark and starts access to the folder it names.
///
/// The returned guard must be kept alive for as long as the folder is being
/// watched. `None` means the bookmark could not be resolved — the folder was
/// deleted, renamed beyond tracking, or the bookmark was written by a build
/// signed differently — and the caller should ask for the folder again.
pub fn resolve(encoded: &str) -> Option<(PathBuf, ScopedAccess)> {
    let bytes = decode_base64(encoded)?;
    let data = NSData::with_bytes(&bytes);

    let mut stale = Bool::NO;
    let url = unsafe {
        NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
            &data,
            NSURLBookmarkResolutionOptions::WithSecurityScope,
            None,
            &mut stale,
        )
    }
    .ok()?;

    // A stale bookmark still resolves; macOS is telling us it should be rewritten
    // at the next opportunity, not that it is unusable.
    if stale.as_bool() {
        eprintln!("shotvault: the saved folder bookmark is stale and should be re-chosen");
    }

    let started = unsafe { url.startAccessingSecurityScopedResource() };
    let path = url.path()?;

    Some((
        PathBuf::from(path.to_string()),
        ScopedAccess { url, started },
    ))
}

/// Standard base64, so a bookmark can live in JSON.
///
/// Hand-rolled rather than pulling in a crate for forty lines: this is the only
/// binary blob ShotVault stores.
fn encode_base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);

    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(ALPHABET[(triple >> 18) as usize & 63] as char);
        out.push(ALPHABET[(triple >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(triple >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[triple as usize & 63] as char
        } else {
            '='
        });
    }

    out
}

/// The inverse of [`encode_base64`], rejecting anything that is not valid.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    fn value(byte: u8) -> Option<u32> {
        match byte {
            b'A'..=b'Z' => Some((byte - b'A') as u32),
            b'a'..=b'z' => Some((byte - b'a') as u32 + 26),
            b'0'..=b'9' => Some((byte - b'0') as u32 + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }

    let cleaned: Vec<u8> = text
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();

    if !cleaned.len().is_multiple_of(4) || cleaned.is_empty() {
        return None;
    }

    let mut out = Vec::with_capacity(cleaned.len() / 4 * 3);

    for chunk in cleaned.chunks(4) {
        let padding = chunk.iter().filter(|byte| **byte == b'=').count();

        // Padding is only ever the last one or two characters.
        if padding > 2 || chunk[..4 - padding].contains(&b'=') {
            return None;
        }

        let mut triple = 0u32;
        for byte in &chunk[..4 - padding] {
            triple = (triple << 6) | value(*byte)?;
        }
        triple <<= 6 * padding;

        out.push((triple >> 16) as u8);
        if padding < 2 {
            out.push((triple >> 8) as u8);
        }
        if padding < 1 {
            out.push(triple as u8);
        }
    }

    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips() {
        for original in [
            b"".to_vec(),
            b"f".to_vec(),
            b"fo".to_vec(),
            b"foo".to_vec(),
            b"foob".to_vec(),
            b"fooba".to_vec(),
            b"foobar".to_vec(),
            (0u8..=255).collect::<Vec<u8>>(),
        ] {
            let encoded = encode_base64(&original);

            if original.is_empty() {
                assert_eq!(encoded, "");
                continue;
            }

            assert_eq!(decode_base64(&encoded), Some(original));
        }
    }

    /// The known vectors from RFC 4648, so the padding is right rather than
    /// merely self-consistent.
    #[test]
    fn matches_the_rfc_vectors() {
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foob"), "Zm9vYg==");
        assert_eq!(encode_base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn rejects_malformed_input() {
        assert_eq!(decode_base64("Zg="), None, "wrong length");
        assert_eq!(decode_base64("Z==="), None, "too much padding");
        assert_eq!(decode_base64("Zg=="), Some(b"f".to_vec()));
        assert_eq!(decode_base64("!!!!"), None, "not base64 at all");
    }
}
