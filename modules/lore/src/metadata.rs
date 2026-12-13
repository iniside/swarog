//! The commit message of a revision's metadata blob, in Lore's v1 layout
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
/// `LoreMetadataType::String`: UTF-8, not terminated.
const STRING: u32 = 6;

/// Why a blob is not v1 metadata holding a readable `message`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Error {
    /// Shorter than the header, or another magic.
    Header,
    Version(u32),
    /// An entry's header or its key and value reach past the end of the blob.
    Truncated { offset: usize },
    /// `message` is stored under another type than a string.
    MessageType(u32),
    MessageUtf8,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Header => write!(f, "not a metadata blob: bad header"),
            Error::Version(version) => write!(f, "metadata of version {version}, lore reads version {VERSION}"),
            Error::Truncated { offset } => write!(f, "the metadata entry at byte {offset} reaches past the blob"),
            Error::MessageType(tag) => write!(f, "the message is stored under type {tag}, not a string"),
            Error::MessageUtf8 => write!(f, "the message is not UTF-8"),
        }
    }
}

impl std::error::Error for Error {}

/// The `message` of the metadata `blob`, `None` when it holds none. The first entry under the key
/// wins, as in Lore's lookup.
pub(crate) fn message(blob: &[u8]) -> Result<Option<String>, Error> {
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
    let mut found = None;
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
        if found.is_none() && &blob[key_at..value_at] == MESSAGE {
            found = Some((tag, &blob[value_at..value_at + value_len]));
        }
        offset = value_at + value_len;
    }
    let Some((tag, value)) = found else {
        return Ok(None);
    };
    if tag != STRING {
        return Err(Error::MessageType(tag));
    }
    let message = std::str::from_utf8(value).map_err(|_| Error::MessageUtf8)?;
    Ok(Some(message.to_owned()))
}

fn u32_at(blob: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([blob[at], blob[at + 1], blob[at + 2], blob[at + 3]])
}
