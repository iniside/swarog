//! The images, audio, video and 3D models the portal shows in its pages: the formats, what a file must be to be shown
//! as one, and the policy its bytes are served under. The media route and the file page both decide by
//! [`Format::of_name`] and [`Format::check`].

use axum::http::{header, HeaderMap, HeaderName, HeaderValue};
use serde::Serialize;

use crate::file_types::extension;

/// The largest image shown, 32 MiB.
pub(crate) const MAX_IMAGE: u64 = 32 << 20;

/// The policy of a file served inline: it loads nothing and runs nothing, and opened on its own it has an origin of
/// its own.
const POLICY: &str = "default-src 'none'; sandbox";

/// A format the portal shows. SVG, HTML and PDF are none: they hold script or draw as a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    Png,
    Jpeg,
    Gif,
    WebP,
    Wav,
    Mp3,
    Ogg,
    Mp4,
    WebM,
    Glb,
}

/// The element that shows a format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Image,
    Audio,
    Video,
    /// Drawn by the viewer script ([`crate::assets::viewer_path`]).
    Model,
}

/// Why a file whose name says a [`Format`] is not shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hidden {
    Mismatch,
    TooLarge,
}

impl Hidden {
    /// The reason on the file page, after the file's type.
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Hidden::Mismatch => "the content is not what the name says, so it is not shown",
            Hidden::TooLarge => "larger than 32 MiB, not shown",
        }
    }
}

impl Format {
    /// The format the extension of the file `name` says, matched without case.
    pub(crate) fn of_name(name: &str) -> Option<Format> {
        Some(match extension(name)?.as_str() {
            "png" => Format::Png,
            "jpg" | "jpeg" => Format::Jpeg,
            "gif" => Format::Gif,
            "webp" => Format::WebP,
            "wav" => Format::Wav,
            "mp3" => Format::Mp3,
            "ogg" => Format::Ogg,
            "mp4" => Format::Mp4,
            "webm" => Format::WebM,
            "glb" => Format::Glb,
            _ => return None,
        })
    }

    /// The format a file that starts with `first` is.
    fn of_bytes(first: &[u8]) -> Option<Format> {
        Some(match first {
            [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Format::Png,
            [0xff, 0xd8, 0xff, ..] => Format::Jpeg,
            [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Format::Gif,
            [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Format::WebP,
            [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'A', b'V', b'E', ..] => Format::Wav,
            [b'I', b'D', b'3', ..] => Format::Mp3,
            [0xff, second, third, ..] if is_layer_3(*second, *third) => Format::Mp3,
            [b'O', b'g', b'g', b'S', 0, ..] => Format::Ogg,
            [_, _, _, _, b'f', b't', b'y', b'p', ..] => Format::Mp4,
            [0x1a, 0x45, 0xdf, 0xa3, header @ ..] if is_webm(header) => Format::WebM,
            [b'g', b'l', b'T', b'F', ..] => Format::Glb,
            _ => return None,
        })
    }

    pub(crate) fn kind(self) -> Kind {
        match self {
            Format::Png | Format::Jpeg | Format::Gif | Format::WebP => Kind::Image,
            Format::Wav | Format::Mp3 | Format::Ogg => Kind::Audio,
            Format::Mp4 | Format::WebM => Kind::Video,
            Format::Glb => Kind::Model,
        }
    }

    pub(crate) fn content_type(self) -> &'static str {
        match self {
            Format::Png => "image/png",
            Format::Jpeg => "image/jpeg",
            Format::Gif => "image/gif",
            Format::WebP => "image/webp",
            Format::Wav => "audio/wav",
            Format::Mp3 => "audio/mpeg",
            Format::Ogg => "audio/ogg",
            Format::Mp4 => "video/mp4",
            Format::WebM => "video/webm",
            Format::Glb => "model/gltf-binary",
        }
    }

    /// Whether a file of `size` bytes is past what is shown: only images have a limit.
    pub(crate) fn too_large(self, size: u64) -> bool {
        self.kind() == Kind::Image && size > MAX_IMAGE
    }

    /// Whether a file named as this format, which starts with `first` and has `size` bytes, is shown.
    pub(crate) fn check(self, first: &[u8], size: u64) -> Result<(), Hidden> {
        if Format::of_bytes(first) != Some(self) {
            return Err(Hidden::Mismatch);
        }
        if self.too_large(size) {
            return Err(Hidden::TooLarge);
        }
        Ok(())
    }
}

/// Whether `second` and `third`, after 0xff, make the header of an MPEG layer III frame: none of its fields holds a
/// reserved value.
fn is_layer_3(second: u8, third: u8) -> bool {
    let (sync, version, layer) = (second >> 5, second >> 3 & 3, second >> 1 & 3);
    let (bitrate, rate) = (third >> 4, third >> 2 & 3);
    sync == 7 && version != 1 && layer == 1 && bitrate != 0 && bitrate != 15 && rate != 3
}

/// Whether the EBML header that goes on with `header` has the document type "webm"; Matroska has another.
fn is_webm(header: &[u8]) -> bool {
    const DOC_TYPE: [u8; 2] = [0x42, 0x82];
    let header = &header[..header.len().min(64)];
    let Some(at) = header.windows(2).position(|id| id == DOC_TYPE) else {
        return false;
    };
    let value = &header[at + 2..];
    // The element's size takes as many bytes as its first one has leading zeros, and one.
    let size = value.first().map_or(0, |first| first.leading_zeros() as usize + 1);
    value.get(size..).is_some_and(|value| value.starts_with(b"webm"))
}

/// The headers of every answer that is a file served inline, a 304 too: a browser puts a 304's headers over those it
/// stored.
pub(crate) fn policy() -> HeaderMap {
    const RESOURCE_POLICY: HeaderName = HeaderName::from_static("cross-origin-resource-policy");
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(POLICY));
    headers.insert(RESOURCE_POLICY, HeaderValue::from_static("same-origin"));
    headers
}

#[cfg(test)]
#[path = "media_tests.rs"]
pub(crate) mod tests;
