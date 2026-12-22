//! What an uploaded file is, read from its bytes: the signature, then every length and chunk
//! header up to the end. Pixels and geometry are not decoded.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use storeapi::{MediaType, MAX_GLB_JSON_BYTES};

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const GLB_HEADER_BYTES: usize = 12;
const CHUNK_HEADER_BYTES: usize = 8;

/// The type of `bytes`, or why the store does not take them.
pub(crate) fn recognise(bytes: &[u8]) -> Result<MediaType, &'static str> {
    let media_type = if bytes.starts_with(PNG_SIGNATURE) {
        MediaType::Png
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        MediaType::Jpeg
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        MediaType::Webp
    } else if bytes.starts_with(b"glTF") {
        MediaType::Glb
    } else {
        return Err("the file is not a PNG, JPEG, WebP or GLB");
    };
    if bytes.len() > media_type.max_bytes() {
        return Err("the file is over the size cap of its type");
    }
    match media_type {
        MediaType::Png => png(bytes).ok_or("the PNG is damaged")?,
        MediaType::Jpeg => jpeg(bytes).ok_or("the JPEG is damaged")?,
        MediaType::Webp => webp(bytes).ok_or("the WebP is damaged")?,
        MediaType::Glb => glb(bytes)?,
    }
    Ok(media_type)
}

fn u32_at(b: &[u8], at: usize, read: fn([u8; 4]) -> u32) -> Option<usize> {
    let raw = b.get(at..at.checked_add(4)?)?;
    usize::try_from(read(raw.try_into().ok()?)).ok()
}

fn u16_be(b: &[u8], at: usize) -> Option<usize> {
    let raw = b.get(at..at.checked_add(2)?)?;
    Some(usize::from(u16::from_be_bytes(raw.try_into().ok()?)))
}

/// The `len` bytes at `at`, when they are inside `b`.
fn slice(b: &[u8], at: usize, len: usize) -> Option<&[u8]> {
    b.get(at..at.checked_add(len)?)
}

fn png(b: &[u8]) -> Option<()> {
    let mut at = PNG_SIGNATURE.len();
    let (mut first, mut has_data) = (true, false);
    loop {
        let len = u32_at(b, at, u32::from_be_bytes)?;
        let kind = slice(b, at + 4, 4)?;
        let data = slice(b, at + CHUNK_HEADER_BYTES, len)?;
        let next = at + CHUNK_HEADER_BYTES + len + 4;
        if next > b.len() || !kind.iter().all(u8::is_ascii_alphabetic) || first != (kind == b"IHDR") {
            return None;
        }
        match kind {
            b"IHDR" if len != 13 || data[..4] == [0; 4] || data[4..8] == [0; 4] => return None,
            b"IDAT" => has_data = true,
            b"IEND" => return (len == 0 && has_data && next == b.len()).then_some(()),
            _ => {}
        }
        first = false;
        at = next;
    }
}

/// Bytes after the end marker are allowed: cameras append further pictures there.
fn jpeg(b: &[u8]) -> Option<()> {
    let mut at = 2;
    let (mut has_frame, mut has_scan) = (false, false);
    loop {
        if *b.get(at)? != 0xFF {
            return None;
        }
        while *b.get(at)? == 0xFF {
            at += 1;
        }
        let marker = b[at];
        at += 1;
        match marker {
            0xD9 => return has_scan.then_some(()),
            0x01 => continue,
            0x00 | 0xD0..=0xD8 => return None,
            _ => {}
        }
        let len = u16_be(b, at)?;
        let segment = slice(b, at + 2, len.checked_sub(2)?)?;
        at += len;
        match marker {
            0xC4 | 0xC8 | 0xCC => {}
            0xC0..=0xCF => {
                let components = usize::from(*segment.get(5)?);
                let sized = segment[1..3] != [0; 2] && segment[3..5] != [0; 2];
                if !sized || components == 0 || segment.len() != 6 + 3 * components {
                    return None;
                }
                has_frame = true;
            }
            0xDA => {
                if !has_frame {
                    return None;
                }
                has_scan = true;
                at = scan_end(b, at)?;
            }
            _ => {}
        }
    }
}

/// Where the marker after the scan data at `at` starts: past stuffed bytes and restart markers.
fn scan_end(b: &[u8], mut at: usize) -> Option<usize> {
    loop {
        at += b.get(at..)?.iter().position(|c| *c == 0xFF)?;
        match b.get(at + 1)? {
            0x00 | 0xD0..=0xD7 => at += 2,
            0xFF => at += 1,
            _ => return Some(at),
        }
    }
}

fn webp(b: &[u8]) -> Option<()> {
    if u32_at(b, 4, u32::from_le_bytes)?.checked_add(8)? != b.len() {
        return None;
    }
    let mut at = 12;
    let mut has_picture = false;
    while at < b.len() {
        let kind = slice(b, at, 4)?;
        let len = u32_at(b, at + 4, u32::from_le_bytes)?;
        let data = slice(b, at + CHUNK_HEADER_BYTES, len)?;
        let first = at == 12;
        match kind {
            b"VP8 " if data.len() >= 10 && data[3..6] == [0x9D, 0x01, 0x2A] => has_picture = true,
            b"VP8L" if data.len() >= 5 && data[0] == 0x2F => has_picture = true,
            b"ANMF" if data.len() >= 16 + CHUNK_HEADER_BYTES => has_picture = true,
            b"VP8X" if first && data.len() == 10 => {}
            b"VP8 " | b"VP8L" | b"ANMF" | b"VP8X" => return None,
            _ if first => return None,
            _ => {}
        }
        at += CHUNK_HEADER_BYTES + len + len % 2;
    }
    (has_picture && at == b.len()).then_some(())
}

fn glb(b: &[u8]) -> Result<(), &'static str> {
    const DAMAGED: &str = "the GLB is damaged";
    let json = glb_json(b).ok_or(DAMAGED)?;
    if json.len() > MAX_GLB_JSON_BYTES {
        return Err("the GLB's JSON is over its size cap");
    }
    let root: serde_json::Value = serde_json::from_slice(json).map_err(|_| DAMAGED)?;
    let version = root.pointer("/asset/version").and_then(serde_json::Value::as_str);
    if !version.is_some_and(|v| v.starts_with("2.")) {
        return Err(DAMAGED);
    }
    if !self_contained(&root) {
        return Err("the GLB points at an address outside the file");
    }
    Ok(())
}

/// The JSON chunk, once every chunk of the file is inside it.
fn glb_json(b: &[u8]) -> Option<&[u8]> {
    if u32_at(b, 4, u32::from_le_bytes)? != 2 || u32_at(b, 8, u32::from_le_bytes)? != b.len() {
        return None;
    }
    let mut at = GLB_HEADER_BYTES;
    let mut json = None;
    while at < b.len() {
        let len = u32_at(b, at, u32::from_le_bytes)?;
        let kind = slice(b, at + 4, 4)?;
        let data = slice(b, at + CHUNK_HEADER_BYTES, len)?;
        if len % 4 != 0 || json.is_some() == (kind == b"JSON") {
            return None;
        }
        json = json.or(Some(data));
        at += CHUNK_HEADER_BYTES + len;
    }
    json
}

/// Whether every field naming a uri, at any depth and in any extension (`uri`, `schemaUri`), holds
/// its data itself. The depth is bounded by the parser's.
fn self_contained(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Array(items) => items.iter().all(self_contained),
        serde_json::Value::Object(fields) => fields.iter().all(|(name, v)| {
            if name.to_ascii_lowercase().ends_with("uri") {
                v.as_str().is_some_and(is_data_uri)
            } else {
                self_contained(v)
            }
        }),
        _ => true,
    }
}

/// Whether `uri` is exactly `data:<type>/<subtype>;base64,<base64>`. A glTF loader resolves any
/// other form, a `data:` without a comma included, against the model's own address.
fn is_data_uri(uri: &str) -> bool {
    let Some((mime, data)) = uri.strip_prefix("data:").and_then(|rest| rest.split_once(";base64,")) else {
        return false;
    };
    let token = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"+-._".contains(&c));
    let typed = mime
        .split_once('/')
        .is_some_and(|(kind, sub)| token(kind) && token(sub));
    typed && STANDARD.decode(data).is_ok()
}

#[cfg(test)]
#[path = "media_types_tests.rs"]
pub(crate) mod tests;
