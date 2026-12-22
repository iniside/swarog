//! Product media: the files a feeder uploads for its products' pictures and 3D models.

use serde::{Deserialize, Serialize};

use crate::LocalText;

/// Byte cap on one picture (PNG, JPEG, WebP), decoded.
pub const MAX_IMAGE_BYTES: usize = 2 << 20;
/// Byte cap on one 3D model (GLB), decoded.
pub const MAX_MODEL_BYTES: usize = 8 << 20;
/// Byte cap on the JSON chunk of a GLB.
pub const MAX_GLB_JSON_BYTES: usize = 1 << 20;
/// Byte cap on the base64 text of one upload: a model of `MAX_MODEL_BYTES`.
pub const MAX_MEDIA_BASE64_BYTES: usize = MAX_MODEL_BYTES.div_ceil(3) * 4;
/// Most pictures one product has.
pub const MAX_PRODUCT_IMAGES: usize = 8;
/// Most 3D models one product has.
pub const MAX_PRODUCT_MODELS: usize = 1;
/// Length of a file's SHA-256 in lowercase hex.
pub const MEDIA_SHA256_BYTES: usize = 64;
/// Byte cap on the alt text of a product's file, per language.
pub const MAX_MEDIA_ALT_BYTES: usize = 200;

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

/// One entry of a product's media list as a feeder sends it: a stored file by its hash, and what
/// it shows, for a reader who cannot see it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaDecl {
    pub sha256: String,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub alt: LocalText,
}

/// What became of a media list.
#[must_use]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaListOutcome {
    /// The product has exactly the list sent.
    Replaced,
    /// Nothing changed: the store has no file under these hashes, in the order of the list.
    Missing(Vec<String>),
}

/// How a page shows a file. The store derives it from the bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Image,
    Model,
}

/// One entry of a product's media list. `path` is where the file is served, absolute on the
/// origin this answer came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductMedia {
    pub path: String,
    pub kind: MediaKind,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub alt: LocalText,
}

/// The picture of a family in a listing; `path` as in `ProductMedia`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardImage {
    pub path: String,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub alt: LocalText,
}
