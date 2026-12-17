//! Lore's fragment flags (`FragmentFlags`, `lore-base/src/types/fragment_flags.rs`) and the decoding
//! of one leaf: a fragment whose payload is its content, stored as is, as an LZ4 raw block or as a
//! Zstd frame. A fragment list, an obliterated payload and any other codec are not decoded here;
//! each caller maps that answer and every [`Error`] to its own failure.

use std::fmt;
use std::io::Read;

/// The payload is a list of 40-byte fragment references, not content.
pub const FRAGMENTED: u32 = 0b1;
pub const LZ4: u32 = 0b10;
pub const OODLE2: u32 = 0b100;
pub const ZSTD: u32 = 0b1000;
/// Every codec bit, Oodle2 and the unassigned ones included.
pub const COMPRESSED: u32 = 0b1111_1110;
/// Obliterated or being obliterated.
pub const OBLITERATION: u32 = 0b11_0000_0000;

/// Why a leaf's payload is not its content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// `size_content` is over the caller's `max`; the payload was not looked at.
    TooLarge {
        size: u64,
        max: u64,
    },
    Lz4(String),
    Zstd(String),
    /// Bytes follow the Zstd frame.
    PastFrame,
    /// The payload decodes to another size than `size_content`.
    Size {
        decoded: u64,
        size: u64,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::TooLarge { size, max } => write!(f, "a leaf of {size} bytes is over the {max} byte limit"),
            Error::Lz4(e) => write!(f, "an LZ4 leaf does not decode: {e}"),
            Error::Zstd(e) => write!(f, "a Zstd leaf does not decode: {e}"),
            Error::PastFrame => write!(f, "a Zstd leaf has bytes past its frame"),
            Error::Size { decoded, size } => write!(f, "a leaf decodes to {decoded} bytes, its fragment says {size}"),
        }
    }
}

impl std::error::Error for Error {}

/// The `size_content` bytes of content of a fragment with `flags` and `payload`, or `None` for a
/// form not decoded here: a fragment list, an obliterated payload, Oodle2 or another codec. A
/// `size_content` over `max` is refused before the flags or the payload are looked at.
pub fn decode(flags: u32, size_content: u64, payload: &[u8], max: u64) -> Result<Option<Vec<u8>>, Error> {
    let size = size_content;
    if size > max {
        return Err(Error::TooLarge { size, max });
    }
    if flags & (FRAGMENTED | OBLITERATION) != 0 {
        return Ok(None);
    }
    let content = match flags & COMPRESSED {
        0 => payload.to_vec(),
        LZ4 => {
            let mut content = vec![0; size as usize];
            let written =
                lz4_flex::block::decompress_into(payload, &mut content).map_err(|e| Error::Lz4(e.to_string()))?;
            content.truncate(written);
            content
        }
        ZSTD => {
            // Lore writes one-shot frames, whose window libzstd never makes larger than the content,
            // so a window over `size` is refused; with the read bounded too, a frame does at most
            // about twice the leaf's size of work before the size check refuses it.
            let mut decoder = ruzstd::decoding::StreamingDecoder::new_with_max_window_size(payload, size)
                .map_err(|e| Error::Zstd(e.to_string()))?;
            let mut content = Vec::with_capacity(size as usize);
            (&mut decoder)
                .take(size + 1)
                .read_to_end(&mut content)
                .map_err(|e| Error::Zstd(e.to_string()))?;
            if !decoder.get_ref().is_empty() {
                return Err(Error::PastFrame);
            }
            content
        }
        _ => return Ok(None),
    };
    if content.len() as u64 != size {
        return Err(Error::Size {
            decoded: content.len() as u64,
            size,
        });
    }
    Ok(Some(content))
}

#[cfg(test)]
mod tests;
