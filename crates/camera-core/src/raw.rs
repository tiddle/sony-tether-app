//! Finding the picture inside a camera raw file.
//!
//! An `.ARW` is a TIFF, and cameras put a finished JPEG inside it for exactly this
//! purpose. We do not decode sensor data — no demosaicing, no colour matrix, no tone
//! curve. We find the JPEG the camera already made and show that.
//!
//! This is the honest middle ground recorded in `docs/adjustments.md`: the app can
//! show what the camera rendered, and the raw file goes to the photographer's editor
//! for real work.

use std::io::Read;
use std::path::Path;

use crate::error::Result;

/// How much of the file to read looking for a preview.
///
/// Sony puts previews near the start, and a 33 MP raw is tens of megabytes. Reading
/// all of it to find a JPEG in the first few hundred kilobytes would be wasteful.
const SEARCH_LIMIT: usize = 8 * 1024 * 1024;

/// The largest JPEG embedded in a TIFF-based raw file, if there is one.
///
/// `Ok(None)` means the file is a TIFF but carries no preview we can find, which is a
/// normal answer for a synthetic file and worth telling apart from a read failure.
pub fn embedded_jpeg(path: &Path) -> Result<Option<Vec<u8>>> {
    let mut file = std::fs::File::open(path)?;
    let mut head = vec![0u8; SEARCH_LIMIT];
    let mut filled = 0;

    // `read` is allowed to return less than asked for, and one call is not enough.
    while filled < head.len() {
        match file.read(&mut head[filled..])? {
            0 => break,
            read => filled += read,
        }
    }
    head.truncate(filled);

    Ok(find_embedded_jpeg(&head))
}

/// The interesting part, separated so it can be tested without a camera and without a
/// file on disk.
pub fn find_embedded_jpeg(data: &[u8]) -> Option<Vec<u8>> {
    let order = ByteOrder::of(data)?;
    let first_ifd = order.u32(data, 4)? as usize;

    let mut pending = vec![first_ifd];
    let mut visited = Vec::new();
    let mut best: Option<Vec<u8>> = None;

    while let Some(offset) = pending.pop() {
        if visited.contains(&offset) || visited.len() > 32 {
            continue;
        }
        visited.push(offset);

        let Some(entries) = order.u16(data, offset) else {
            continue;
        };

        let mut jpeg_at: Option<u32> = None;
        let mut jpeg_len: Option<u32> = None;

        for index in 0..entries as usize {
            let entry = offset + 2 + index * 12;
            let Some(tag) = order.u16(data, entry) else {
                break;
            };
            let Some(count) = order.u32(data, entry + 4) else {
                break;
            };
            let Some(value) = order.u32(data, entry + 8) else {
                break;
            };

            match tag {
                // JPEGInterchangeFormat and its length: a complete JPEG in the file.
                0x0201 => jpeg_at = Some(value),
                0x0202 => jpeg_len = Some(value),

                /*
                 * Pointers to further directories, where the bigger previews usually
                 * live. Both are fetched before the answer is used, so it does not
                 * matter which order they appear in.
                 */
                0x8769 | 0x014A => {
                    if count <= 1 {
                        pending.push(value as usize);
                    } else {
                        // An array of offsets, stored elsewhere in the file.
                        for i in 0..(count.min(8) as usize) {
                            if let Some(pointer) = order.u32(data, value as usize + i * 4) {
                                pending.push(pointer as usize);
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        // The chain of sibling directories, which is how TIFF holds more than one.
        if let Some(next) = order.u32(data, offset + 2 + entries as usize * 12) {
            if next != 0 {
                pending.push(next as usize);
            }
        }

        if let (Some(at), Some(len)) = (jpeg_at, jpeg_len) {
            let (at, len) = (at as usize, len as usize);
            let Some(candidate) = at.checked_add(len).and_then(|end| data.get(at..end)) else {
                continue;
            };

            // A preview is a real JPEG, and a bigger one beats a smaller one.
            let is_jpeg = candidate.starts_with(&[0xFF, 0xD8]);
            let is_bigger = best.as_ref().is_none_or(|b| candidate.len() > b.len());
            if is_jpeg && is_bigger {
                best = Some(candidate.to_vec());
            }
        }
    }

    best
}

#[derive(Clone, Copy)]
enum ByteOrder {
    Little,
    Big,
}

impl ByteOrder {
    fn of(data: &[u8]) -> Option<Self> {
        match data.get(0..2)? {
            b"II" => Some(Self::Little),
            b"MM" => Some(Self::Big),
            _ => None,
        }
    }

    fn u16(self, data: &[u8], at: usize) -> Option<u16> {
        let bytes: [u8; 2] = data.get(at..at + 2)?.try_into().ok()?;
        Some(match self {
            Self::Little => u16::from_le_bytes(bytes),
            Self::Big => u16::from_be_bytes(bytes),
        })
    }

    fn u32(self, data: &[u8], at: usize) -> Option<u32> {
        let bytes: [u8; 4] = data.get(at..at + 4)?.try_into().ok()?;
        Some(match self {
            Self::Little => u32::from_le_bytes(bytes),
            Self::Big => u32::from_be_bytes(bytes),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny TIFF with one IFD holding a JPEG, laid out the way a camera does.
    fn tiff_with_jpeg(jpeg: &[u8], extra_ifd: bool) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"II");
        out.extend_from_slice(&42u16.to_le_bytes());
        out.extend_from_slice(&8u32.to_le_bytes()); // IFD0 at 8

        let entries = if extra_ifd { 3 } else { 2 };
        out.extend_from_slice(&(entries as u16).to_le_bytes());

        let mut entry = |tag: u16, type_: u16, count: u32, value: u32| {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&type_.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
            out.extend_from_slice(&value.to_le_bytes());
        };

        // The JPEG sits after the IFD: 2 + entries*12 + 4 bytes of next-IFD pointer.
        let jpeg_at = 8 + 2 + entries * 12 + 4;
        let sub_ifd_at = jpeg_at + jpeg.len();

        entry(0x0201, 4, 1, jpeg_at as u32);
        entry(0x0202, 4, 1, jpeg.len() as u32);
        if extra_ifd {
            // A sub-IFD pointer, in the entry's value field.
            entry(0x014A, 4, 1, sub_ifd_at as u32);
        }
        out.extend_from_slice(&0u32.to_le_bytes()); // no next IFD

        out.extend_from_slice(jpeg);

        if extra_ifd {
            // A second directory with a smaller JPEG, to prove the larger one wins.
            out.extend_from_slice(&2u16.to_le_bytes());
            let small_at = sub_ifd_at + 2 + 2 * 12 + 4;
            let mut second = |tag: u16, value: u32| {
                out.extend_from_slice(&tag.to_le_bytes());
                out.extend_from_slice(&4u16.to_le_bytes());
                out.extend_from_slice(&1u32.to_le_bytes());
                out.extend_from_slice(&value.to_le_bytes());
            };
            second(0x0201, small_at as u32);
            second(0x0202, 4);
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xD9]);
        }

        out
    }

    fn jpeg_of(length: usize) -> Vec<u8> {
        let mut jpeg = vec![0u8; length];
        jpeg[0] = 0xFF;
        jpeg[1] = 0xD8;
        jpeg[length - 2] = 0xFF;
        jpeg[length - 1] = 0xD9;
        jpeg
    }

    #[test]
    fn finds_the_jpeg_a_camera_leaves_in_the_file() {
        let jpeg = jpeg_of(64);
        let tiff = tiff_with_jpeg(&jpeg, false);
        assert_eq!(find_embedded_jpeg(&tiff).as_deref(), Some(jpeg.as_slice()));
    }

    #[test]
    fn prefers_the_largest_preview() {
        let jpeg = jpeg_of(64);
        let tiff = tiff_with_jpeg(&jpeg, true);

        let found = find_embedded_jpeg(&tiff).expect("a preview");
        assert_eq!(found.len(), 64, "the bigger of the two should win");
    }

    #[test]
    fn a_tiff_without_a_preview_is_not_an_error() {
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II");
        tiff.extend_from_slice(&42u16.to_le_bytes());
        tiff.extend_from_slice(&8u32.to_le_bytes());
        tiff.extend_from_slice(&0u16.to_le_bytes()); // no entries
        tiff.extend_from_slice(&0u32.to_le_bytes());

        assert_eq!(find_embedded_jpeg(&tiff), None);
    }

    #[test]
    fn something_that_is_not_a_tiff_is_refused_quietly() {
        assert_eq!(find_embedded_jpeg(b"not a picture at all"), None);
        assert_eq!(find_embedded_jpeg(&[]), None);
    }

    #[test]
    fn a_preview_pointing_past_the_end_does_not_panic() {
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II");
        tiff.extend_from_slice(&42u16.to_le_bytes());
        tiff.extend_from_slice(&8u32.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        for tag in [0x0201u16, 0x0202] {
            tiff.extend_from_slice(&tag.to_le_bytes());
            tiff.extend_from_slice(&4u16.to_le_bytes());
            tiff.extend_from_slice(&1u32.to_le_bytes());
            tiff.extend_from_slice(&999_999u32.to_le_bytes());
        }
        tiff.extend_from_slice(&0u32.to_le_bytes());

        assert_eq!(find_embedded_jpeg(&tiff), None);
    }
}
