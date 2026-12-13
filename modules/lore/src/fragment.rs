//! A stored blob's content from loreserver's `Fragment` and payload: plain, LZ4 raw block or Zstd frame.
//! Flags are Lore's `FragmentFlags` (`lore-base/src/types/fragment_flags.rs`).

use std::io::Read;

use lore_wire::lore::model::v1::Fragment;

/// The largest blob lore reads, Lore's `METADATA_MAX_SIZE` (1 MiB).
pub(crate) const MAX_BLOB_SIZE: u64 = 1 << 20;

const FRAGMENTED: u32 = 0b1;
const LZ4: u32 = 0b10;
const ZSTD: u32 = 0b1000;
/// Every codec bit, Oodle2 and the unassigned ones included.
const COMPRESSED: u32 = 0b1111_1110;
/// Obliterated or being obliterated.
const OBLITERATION: u32 = 0b11_0000_0000;

/// The blob's content, or `None` for a form lore does not read: a fragment list, an obliterated
/// payload, or a codec other than LZ4 and Zstd. A `size_content` over [`MAX_BLOB_SIZE`] is refused
/// before the payload is looked at; content of another size than `size_content` and bytes past a
/// Zstd frame are errors.
pub(crate) fn decode(fragment: &Fragment, payload: &[u8]) -> anyhow::Result<Option<Vec<u8>>> {
    let size = fragment.size_content;
    if size > MAX_BLOB_SIZE {
        anyhow::bail!("lore: a blob of {size} bytes is over the {MAX_BLOB_SIZE} byte limit");
    }
    if fragment.flags & (FRAGMENTED | OBLITERATION) != 0 {
        return Ok(None);
    }
    let content = match fragment.flags & COMPRESSED {
        0 => payload.to_vec(),
        LZ4 => {
            let mut content = vec![0; size as usize];
            let written = lz4_flex::block::decompress_into(payload, &mut content)
                .map_err(|e| anyhow::anyhow!("lore: an LZ4 blob does not decode: {e}"))?;
            content.truncate(written);
            content
        }
        ZSTD => {
            // Lore writes one-shot frames, whose window libzstd never makes larger than the content,
            // so a window over `size` is refused; with the read bounded too, a frame does at most
            // about twice the blob's size of work before the size check refuses it.
            let mut decoder = ruzstd::decoding::StreamingDecoder::new_with_max_window_size(payload, size)
                .map_err(|e| anyhow::anyhow!("lore: a Zstd blob does not decode: {e}"))?;
            let mut content = Vec::with_capacity(size as usize);
            (&mut decoder)
                .take(size + 1)
                .read_to_end(&mut content)
                .map_err(|e| anyhow::anyhow!("lore: a Zstd blob does not decode: {e}"))?;
            if !decoder.get_ref().is_empty() {
                anyhow::bail!("lore: a Zstd blob has bytes past its frame");
            }
            content
        }
        _ => return Ok(None),
    };
    if content.len() as u64 != size {
        anyhow::bail!("lore: a blob decodes to {} bytes, its fragment says {size}", content.len());
    }
    Ok(Some(content))
}
