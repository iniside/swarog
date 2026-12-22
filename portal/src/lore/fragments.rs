//! What the portal's two readers of a file's content share ([`content`] whole and small, [`transfer`]
//! as a stream): the answer to one `Get`, and a fragment list checked against the window its parent
//! gives it. A list is 40-byte references, a 32-byte hash and the little-endian content offset where
//! that fragment starts, absolute in the whole content; a reference covers up to the next one's offset,
//! the last up to the window's end.
//!
//! [`content`]: super::content
//! [`transfer`]: super::transfer

use std::ops::Range;

use lore_wire::lore::model::v1::Fragment;
use lore_wire::lore::storage::v1::GetResponse;
use lorefragment::COMPRESSED;
use tonic::codegen::Bytes;
use tonic::{Code, Status};

/// How deep lists may nest, Lore's own bound (`MAX_FRAGMENT_TREE_DEPTH`).
pub(super) const MAX_DEPTH: usize = 8;
/// One reference: Lore's `#[repr(C)] FragmentReference { hash: [u8; 32], offset_content: u64 }`.
const REFERENCE_SIZE: usize = 40;
/// Room for an answer's address and fragment beside its payload.
pub(super) const ANSWER_OVERHEAD: usize = 4096;

/// A fragment's hash; all zeros names a hole.
pub(super) type Hash = [u8; 32];

pub(super) const HOLE: Hash = [0; 32];

/// A fragment list whose references are strictly increasing and fill its window.
#[derive(Clone)]
pub(super) struct List {
    payload: Bytes,
    window: Range<u64>,
    depth: usize,
}

impl List {
    /// The list at a content's root. Its window starts at its first offset.
    pub(super) fn root(fragment: &Fragment, payload: Bytes) -> Result<List, Status> {
        let base = references(fragment, &payload)?[0].1;
        let end = base
            .checked_add(fragment.size_content)
            .ok_or_else(|| corrupt("the content window overflows"))?;
        List::new(fragment, payload, base..end, 1)
    }

    /// The list `depth` levels down (the root is 1) that covers `window`.
    pub(super) fn new(fragment: &Fragment, payload: Bytes, window: Range<u64>, depth: usize) -> Result<List, Status> {
        if depth > MAX_DEPTH {
            return Err(corrupt("the fragment lists nest deeper than Lore allows"));
        }
        let references = references(fragment, &payload)?;
        if references[0].1 != window.start {
            return Err(corrupt("a fragment list does not start where its parent places it"));
        }
        let ends = references.iter().skip(1).map(|next| next.1).chain([window.end]);
        // `end > window.end` is defence in depth: the order and first-offset checks imply it.
        if references
            .iter()
            .zip(ends)
            .any(|((_, start), end)| end <= *start || end > window.end)
        {
            return Err(corrupt(
                "fragment offsets are not strictly increasing inside their window",
            ));
        }
        Ok(List { payload, window, depth })
    }

    pub(super) fn window(&self) -> &Range<u64> {
        &self.window
    }

    pub(super) fn depth(&self) -> usize {
        self.depth
    }

    /// The bytes the list itself takes.
    pub(super) fn size(&self) -> u64 {
        self.payload.len() as u64
    }

    /// The `at`th reference: its hash and the window it covers.
    pub(super) fn get(&self, at: usize) -> Option<(Hash, Range<u64>)> {
        let all = self.payload.as_chunks::<REFERENCE_SIZE>().0;
        let (hash, start) = reference(all.get(at)?);
        let end = all.get(at + 1).map_or(self.window.end, |next| reference(next).1);
        Some((hash, start..end))
    }
}

/// A list's references as (hash, absolute offset), at least one; a list is never compressed.
fn references(fragment: &Fragment, payload: &[u8]) -> Result<Vec<(Hash, u64)>, Status> {
    if fragment.flags & COMPRESSED != 0 {
        return Err(corrupt("a fragment list is also compressed"));
    }
    if payload.is_empty() || !payload.len().is_multiple_of(REFERENCE_SIZE) {
        return Err(corrupt("a fragment list is not a whole number of references"));
    }
    Ok(payload.as_chunks().0.iter().map(reference).collect())
}

fn reference(bytes: &[u8; REFERENCE_SIZE]) -> (Hash, u64) {
    let (hash, offset) = bytes.split_at(32);
    (
        hash.try_into().expect("32 bytes of a 40-byte reference"),
        u64::from_le_bytes(offset.try_into().expect("8 bytes of a 40-byte reference")),
    )
}

/// An answer's fragment and payload, or the failure its item status names.
pub(super) fn item(answer: GetResponse) -> Result<(Fragment, Bytes), Status> {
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

pub(super) fn corrupt(message: &str) -> Status {
    Status::data_loss(format!("loreserver content: {message}"))
}
