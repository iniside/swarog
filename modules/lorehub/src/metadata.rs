//! The commit metadata of a revision's metadata blob, in Lore's v1 layout
//! (`lore-revision/src/metadata.rs`): the header magic `0x6D657461` and version 1, then entries of
//! `{key_len, value_len, type}` (u32 little-endian each) followed by the key and the value bytes. As
//! Lore reads a stored blob, the whole entry chain is checked before any value is read, and an
//! empty blob is metadata with no keys.

use std::fmt;

const MAGIC: u32 = 0x6D65_7461;
const VERSION: u32 = 1;
const HEADER_SIZE: usize = 8;
const ITEM_SIZE: usize = 12;
/// The key of the commit message, a string value.
const MESSAGE: &[u8] = b"message";
/// The key of the commit time, a numeric value: milliseconds since the epoch as a u64
/// (`lore-revision/src/util/time.rs`).
const TIMESTAMP: &[u8] = b"timestamp";
/// The key of the origin of the work, a string the caller may set (a commit fills it only when unset).
const CREATED_BY: &[u8] = b"created-by";
/// The key of who put the revision into the chain, a string the committing client stamps.
const COMMITTED_BY: &[u8] = b"committed-by";
/// `LoreMetadataType::Numeric`: a u64, little-endian.
const NUMERIC: u32 = 5;
/// `LoreMetadataType::String`: UTF-8, not terminated.
const STRING: u32 = 6;

/// What lorehub reads of a revision's metadata; a key the blob lacks, or holds under a type lorehub does
/// not read for it, is `None`. `created_by` and `committed_by` are as the Lore client wrote
/// them: declared, never verified.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Meta {
    pub(crate) message: Option<String>,
    /// Milliseconds since the epoch, as stored.
    pub(crate) timestamp: Option<u64>,
    pub(crate) created_by: Option<String>,
    pub(crate) committed_by: Option<String>,
}

/// Why a blob is not v1 metadata holding a readable `message`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Error {
    /// Shorter than the header, or another magic.
    Header,
    Version(u32),
    /// An entry's header or its key and value reach past the end of the blob.
    Truncated {
        offset: usize,
    },
    /// `message` is stored under another type than a string.
    MessageType(u32),
    MessageUtf8,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Header => write!(f, "not a metadata blob: bad header"),
            Error::Version(version) => write!(f, "metadata of version {version}, lorehub reads version {VERSION}"),
            Error::Truncated { offset } => write!(f, "the metadata entry at byte {offset} reaches past the blob"),
            Error::MessageType(tag) => write!(f, "the message is stored under type {tag}, not a string"),
            Error::MessageUtf8 => write!(f, "the message is not UTF-8"),
        }
    }
}

impl std::error::Error for Error {}

/// The metadata of `blob`, `None` for a blob with no entries. The first entry under a key wins,
/// as in Lore's lookup. Only a bad header, a broken entry chain or an unreadable `message` fail;
/// a `timestamp`, `created-by` or `committed-by` of another type (or a string that is not
/// UTF-8) leaves that field `None`, logged.
pub(crate) fn decode(blob: &[u8]) -> Result<Option<Meta>, Error> {
    if blob.is_empty() {
        return Ok(None);
    }
    if blob.len() < HEADER_SIZE || u32_at(blob, 0) != MAGIC {
        return Err(Error::Header);
    }
    let version = u32_at(blob, 4);
    if version != VERSION {
        return Err(Error::Version(version));
    }
    let mut found: [Option<(u32, &[u8])>; 4] = [None; 4];
    let keys = [MESSAGE, TIMESTAMP, CREATED_BY, COMMITTED_BY];
    let mut entries = 0usize;
    let mut offset = HEADER_SIZE;
    while offset < blob.len() {
        if ITEM_SIZE > blob.len() - offset {
            return Err(Error::Truncated { offset });
        }
        let key_len = u32_at(blob, offset) as usize;
        let value_len = u32_at(blob, offset + 4) as usize;
        let tag = u32_at(blob, offset + 8);
        let key_at = offset + ITEM_SIZE;
        if key_len.saturating_add(value_len) > blob.len() - key_at {
            return Err(Error::Truncated { offset });
        }
        let value_at = key_at + key_len;
        let key = &blob[key_at..value_at];
        if let Some(slot) = keys.iter().position(|k| *k == key) {
            if found[slot].is_none() {
                found[slot] = Some((tag, &blob[value_at..value_at + value_len]));
            }
        }
        entries += 1;
        offset = value_at + value_len;
    }
    if entries == 0 {
        return Ok(None);
    }
    let [message, timestamp, created_by, committed_by] = found;
    let message = match message {
        None => None,
        Some((STRING, value)) => Some(std::str::from_utf8(value).map_err(|_| Error::MessageUtf8)?.to_owned()),
        Some((tag, _)) => return Err(Error::MessageType(tag)),
    };
    let timestamp = timestamp.and_then(|(tag, value)| match (tag, <[u8; 8]>::try_from(value)) {
        (NUMERIC, Ok(bytes)) => Some(u64::from_le_bytes(bytes)),
        _ => {
            tracing::warn!(
                tag,
                len = value.len(),
                "lorehub: revision metadata timestamp is not a u64; left out"
            );
            None
        }
    });
    Ok(Some(Meta {
        message,
        timestamp,
        created_by: string("created-by", created_by),
        committed_by: string("committed-by", committed_by),
    }))
}

/// A string entry's value; another type, or bytes that are not UTF-8, is `None`, logged.
fn string(key: &str, entry: Option<(u32, &[u8])>) -> Option<String> {
    let (tag, value) = entry?;
    match (tag, std::str::from_utf8(value)) {
        (STRING, Ok(value)) => Some(value.to_owned()),
        _ => {
            tracing::warn!(
                key,
                tag,
                "lorehub: revision metadata {key} is not a UTF-8 string; left out"
            );
            None
        }
    }
}

fn u32_at(blob: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([blob[at], blob[at + 1], blob[at + 2], blob[at + 3]])
}
