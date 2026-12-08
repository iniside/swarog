//! A file's content read through loreserver's `StorageService.Get` (D7). `Get` is one bidi stream
//! per read whose answers arrive in any order, so each answer is matched to its request by address.
//! A fragmented blob is a list of 40-byte references (a 32-byte hash and the little-endian content
//! offset where that fragment starts, both absolute in the whole content) that may name further
//! lists; the walk follows them to the leaves, leaves a zero-hash reference (a hole) as zeros, and
//! decodes each leaf once, however many windows name it: stored as is, an LZ4 raw block or a Zstd
//! frame whose window is at most the leaf's content. Oodle, or any other codec, ends the walk as
//! "cannot preview". The root's size is checked against [`CONTENT_CAP`] before a single leaf is
//! asked for, and no walk reads more than the cap and [`REFERENCE_ALLOWANCE`].

use std::collections::HashMap;
use std::io::Read;
use std::ops::Range;

use lore_wire::lore::model::v1::{Address, Fragment};
use lore_wire::lore::storage::v1::storage_service_client::StorageServiceClient;
use lore_wire::lore::storage::v1::GetResponse;
use tokio::sync::mpsc::{self, UnboundedSender};
use tonic::codegen::tokio_stream::wrappers::UnboundedReceiverStream;
use tonic::codegen::Bytes;
use tonic::{Code, Status};

use super::{Lore, LoreError, RepositoryId};

/// The most content the portal reads of one file: D7's text limit, 1 MiB.
pub(crate) const CONTENT_CAP: u64 = 1 << 20;
/// The reference-list bytes one walk may read beside its content: 1638 references.
pub(crate) const REFERENCE_ALLOWANCE: u64 = 64 * 1024;
/// How deep lists may nest, Lore's own bound (`MAX_FRAGMENT_TREE_DEPTH`).
const MAX_DEPTH: usize = 8;
/// One reference: Lore's `#[repr(C)] FragmentReference { hash: [u8; 32], offset_content: u64 }`.
const REFERENCE_SIZE: usize = 40;
/// Room for an answer's address and fragment beside its payload.
const ANSWER_OVERHEAD: usize = 4096;

/// Fragment flags, Lore's `FragmentFlags` (`lore-base/src/types/fragment_flags.rs`).
const FRAGMENTED: u32 = 0b1;
const LZ4: u32 = 0b10;
const ZSTD: u32 = 0b1000;
/// Every codec bit; Oodle (0b100) and the unassigned ones are codecs the portal does not decode.
const COMPRESSED: u32 = 0b1111_1110;

/// A file's content as the portal can show it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Content {
    /// The whole content, at most [`CONTENT_CAP`] bytes.
    Bytes(Vec<u8>),
    /// Larger than the cap: nothing past the root was read.
    TooLarge { size: u64 },
    /// Stored with a codec the portal does not decode (Oodle): "cannot preview".
    CannotPreview { size: u64 },
}

/// Where one outstanding fragment's content goes: its absolute window and the list depth it sits at.
struct Wanted {
    window: Range<u64>,
    depth: usize,
}

/// One walk: the outstanding requests by address, the content assembled so far, and the bytes read.
struct Walk {
    send: UnboundedSender<Address>,
    context: Bytes,
    pending: HashMap<Bytes, Vec<Wanted>>,
    base: u64,
    content: Vec<u8>,
    read: u64,
}

impl Lore {
    /// The content at `address` in `repository`: whole when it is at most [`CONTENT_CAP`] bytes and
    /// decodable, else what stopped the read. A malformed blob is `DATA_LOSS`; a fragment
    /// loreserver will not serve maps as its item status does (D6).
    pub(crate) async fn content(
        &self,
        repository: &RepositoryId,
        token: &str,
        address: Address,
    ) -> Result<Content, LoreError> {
        let (send, receive) = mpsc::unbounded_channel();
        let request = self.request(UnboundedReceiverStream::new(receive), Some(repository), token)?;
        let mut client = StorageServiceClient::new(self.channel.clone())
            .max_decoding_message_size(CONTENT_CAP as usize + ANSWER_OVERHEAD);
        self.bounded(async move {
            // The receiver lives in the request until the call ends, so this send cannot fail.
            let _ = send.send(address.clone());
            let mut answers = client.get(request).await?.into_inner();
            let answer = answers.message().await?.ok_or_else(|| corrupt("the stream ended before the root"))?;
            if answer.address.as_ref().map(|a| &a.hash) != Some(&address.hash) {
                return Err(corrupt("the first answer is not the root"));
            }
            let (fragment, payload) = item(answer)?;
            let size = fragment.size_content;
            if size > CONTENT_CAP {
                return Ok(Content::TooLarge { size });
            }
            if fragment.flags & FRAGMENTED == 0 {
                return Ok(match decode(&fragment, &payload)? {
                    Some(content) => Content::Bytes(content),
                    None => Content::CannotPreview { size },
                });
            }
            let references = references(&fragment, &payload)?;
            let base = references[0].1;
            let mut walk = Walk {
                send,
                context: address.context,
                pending: HashMap::new(),
                base,
                content: vec![0; size as usize],
                read: payload.len() as u64,
            };
            let end = base.checked_add(size).ok_or_else(|| corrupt("the content window overflows"))?;
            walk.list(&references, base..end, 1)?;
            while !walk.pending.is_empty() {
                let answer = answers.message().await?.ok_or_else(|| corrupt("the stream ended early"))?;
                let hash = answer.address.as_ref().map(|a| a.hash.clone()).unwrap_or_default();
                let context_matches = answer.address.as_ref().is_some_and(|a| a.context == walk.context);
                let wanted = match walk.pending.remove(&hash) {
                    Some(wanted) if context_matches => wanted,
                    _ => return Err(corrupt("an answer for an address not asked for")),
                };
                let (fragment, payload) = item(answer)?;
                walk.read += payload.len() as u64;
                if walk.read > CONTENT_CAP + REFERENCE_ALLOWANCE {
                    return Err(corrupt("the blob reads more than the cap"));
                }
                if !walk.take(&fragment, &payload, wanted)? {
                    return Ok(Content::CannotPreview { size });
                }
            }
            Ok(Content::Bytes(walk.content))
        })
        .await
    }
}

impl Walk {
    /// Asks for every fragment `references` names, a list at `depth` covering `window`. Each
    /// reference covers from its offset to the next one's, the last to the window's end; a hole
    /// stays zeros.
    fn list(&mut self, references: &[(Bytes, u64)], window: Range<u64>, depth: usize) -> Result<(), Status> {
        if depth > MAX_DEPTH {
            return Err(corrupt("the fragment lists nest deeper than Lore allows"));
        }
        if references[0].1 != window.start {
            return Err(corrupt("a fragment list does not start where its parent places it"));
        }
        for (i, (hash, start)) in references.iter().enumerate() {
            let end = references.get(i + 1).map_or(window.end, |next| next.1);
            // `end > window.end` is defence in depth: the order and first-offset checks imply it.
            if end <= *start || end > window.end {
                return Err(corrupt("fragment offsets are not strictly increasing inside their window"));
            }
            if hash.iter().all(|b| *b == 0) {
                continue;
            }
            let wanted = Wanted { window: *start..end, depth };
            match self.pending.get_mut(hash) {
                Some(waiting) => waiting.push(wanted),
                None => {
                    self.pending.insert(hash.clone(), vec![wanted]);
                    // A closed receiver ends the call, which the answer loop reports.
                    let _ = self.send.send(Address { hash: hash.clone(), context: self.context.clone() });
                }
            }
        }
        Ok(())
    }

    /// Places one answer in every window that waited for it: a list is walked one level down, a
    /// leaf decoded once and copied into each window. False when the leaf's codec is not one the
    /// portal decodes.
    fn take(&mut self, fragment: &Fragment, payload: &Bytes, wanted: Vec<Wanted>) -> Result<bool, Status> {
        if wanted.iter().any(|w| w.window.end - w.window.start != fragment.size_content) {
            return Err(corrupt("a fragment's size differs from the window its list gives it"));
        }
        if fragment.flags & FRAGMENTED != 0 {
            let references = references(fragment, payload)?;
            for Wanted { window, depth } in wanted {
                self.list(&references, window, depth + 1)?;
            }
            return Ok(true);
        }
        let Some(leaf) = decode(fragment, payload)? else { return Ok(false) };
        for Wanted { window, .. } in wanted {
            let start = (window.start - self.base) as usize;
            self.content[start..start + leaf.len()].copy_from_slice(&leaf);
        }
        Ok(true)
    }
}

/// An answer's fragment and payload, or the failure its item status names.
fn item(answer: GetResponse) -> Result<(Fragment, Bytes), Status> {
    if let Some(status) = answer.status.filter(|status| status.code != Code::Ok as u32) {
        return Err(Status::new(Code::from(status.code as i32), status.message));
    }
    let fragment = answer.fragment.ok_or_else(|| corrupt("an answer with no fragment"))?;
    // Lore decodes exactly `size_payload` bytes; a payload of any other length is not its blob.
    if answer.payload.len() as u64 != u64::from(fragment.size_payload) {
        return Err(corrupt("an answer's payload differs from its fragment's size_payload"));
    }
    Ok((fragment, answer.payload))
}

/// A fragment list's references as (hash, absolute offset); a list is never compressed.
fn references(fragment: &Fragment, payload: &[u8]) -> Result<Vec<(Bytes, u64)>, Status> {
    if fragment.flags & COMPRESSED != 0 {
        return Err(corrupt("a fragment list is also compressed"));
    }
    if payload.is_empty() || !payload.len().is_multiple_of(REFERENCE_SIZE) {
        return Err(corrupt("a fragment list is not a whole number of references"));
    }
    Ok(payload
        .as_chunks::<REFERENCE_SIZE>()
        .0
        .iter()
        .map(|reference| {
            let (hash, offset) = reference.split_at(32);
            let offset = u64::from_le_bytes(offset.try_into().expect("8 bytes of a 40-byte reference"));
            (Bytes::copy_from_slice(hash), offset)
        })
        .collect())
}

/// A leaf's `size_content` bytes of content, or `None` for a codec the portal does not decode.
/// Callers check `size_content` against the cap or a window first. A Zstd frame may declare a
/// window of at most that size: Lore writes one-shot frames, and libzstd never makes a one-shot
/// frame's window larger than its content. A block is never larger than the window, so a frame
/// does at most about twice the leaf's size of work before the size check refuses it.
fn decode(fragment: &Fragment, payload: &[u8]) -> Result<Option<Vec<u8>>, Status> {
    let size = fragment.size_content;
    let content = match fragment.flags & COMPRESSED {
        0 => payload.to_vec(),
        LZ4 => {
            let mut content = vec![0; size as usize];
            let written = lz4_flex::block::decompress_into(payload, &mut content)
                .map_err(|e| corrupt(&format!("an LZ4 leaf does not decode: {e}")))?;
            content.truncate(written);
            content
        }
        ZSTD => {
            let mut decoder = ruzstd::decoding::StreamingDecoder::new_with_max_window_size(payload, size)
                .map_err(|e| corrupt(&format!("a Zstd leaf does not decode: {e}")))?;
            let mut content = Vec::with_capacity(size as usize);
            (&mut decoder)
                .take(size + 1)
                .read_to_end(&mut content)
                .map_err(|e| corrupt(&format!("a Zstd leaf does not decode: {e}")))?;
            if !decoder.get_ref().is_empty() {
                return Err(corrupt("a Zstd leaf has bytes past its frame"));
            }
            content
        }
        _ => return Ok(None),
    };
    if content.len() as u64 != size {
        return Err(corrupt("a leaf decodes to a size other than its fragment's"));
    }
    Ok(Some(content))
}

fn corrupt(message: &str) -> Status {
    Status::data_loss(format!("loreserver content: {message}"))
}

#[cfg(test)]
#[path = "content_tests.rs"]
mod tests;
