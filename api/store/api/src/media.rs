//! Product media: the files a feeder uploads for its products' pictures and 3D models.

use serde::{Deserialize, Serialize};

/// Byte cap on one picture (PNG, JPEG, WebP), decoded.
pub const MAX_IMAGE_BYTES: usize = 2 << 20;
/// Byte cap on one 3D model (GLB), decoded.
pub const MAX_MODEL_BYTES: usize = 8 << 20;
/// Byte cap on the JSON chunk of a GLB.
pub const MAX_GLB_JSON_BYTES: usize = 1 << 20;
/// Byte cap on the base64 text of one upload: a model of `MAX_MODEL_BYTES`.
pub const MAX_MEDIA_BASE64_BYTES: usize = MAX_MODEL_BYTES.div_ceil(3) * 4;

/// What a media file is, as the store recognised it from the bytes. On the wire as its MIME type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaType {
    #[serde(rename = "image/png")]
    Png,
    #[serde(rename = "image/jpeg")]
    Jpeg,
    #[serde(rename = "image/webp")]
    Webp,
    #[serde(rename = "model/gltf-binary")]
    Glb,
}

impl MediaType {
    pub fn mime(self) -> &'static str {
        match self {
            MediaType::Png => "image/png",
            MediaType::Jpeg => "image/jpeg",
            MediaType::Webp => "image/webp",
            MediaType::Glb => "model/gltf-binary",
        }
    }

    /// The most bytes one file of this type may have.
    pub fn max_bytes(self) -> usize {
        match self {
            MediaType::Png | MediaType::Jpeg | MediaType::Webp => MAX_IMAGE_BYTES,
            MediaType::Glb => MAX_MODEL_BYTES,
        }
    }
}

/// A file the store holds. `sha256` is the lowercase hex digest the store computed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaFile {
    pub sha256: String,
    pub media_type: MediaType,
}
