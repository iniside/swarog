//! What a file is by its extension: the language label of a text file and the type of an asset, from one table; and
//! the headers a file's bytes are served with, raw, as a download or shown in a page.

use axum::http::{header, HeaderMap, HeaderValue};

use crate::media::Format;

/// Each extension (lowercase) and what a file of it is.
const TYPES: &[(&str, &str)] = &[
    ("bat", "Batch file"),
    ("blend", "Blender scene"),
    ("c", "C"),
    ("cc", "C++"),
    ("cfg", "Config"),
    ("cpp", "C++"),
    ("cs", "C#"),
    ("css", "CSS"),
    ("csv", "CSV"),
    ("cxx", "C++"),
    ("dll", "Windows library"),
    ("exe", "Windows program"),
    ("exr", "OpenEXR image"),
    ("fbx", "FBX model"),
    ("gif", "GIF image"),
    ("glb", "GLB 3D model"),
    ("glsl", "GLSL"),
    ("gltf", "glTF model"),
    ("go", "Go"),
    ("h", "C/C++ header"),
    ("hlsl", "HLSL"),
    ("hpp", "C++ header"),
    ("html", "HTML"),
    ("ini", "INI"),
    ("java", "Java"),
    ("jpeg", "JPEG image"),
    ("jpg", "JPEG image"),
    ("js", "JavaScript"),
    ("json", "JSON"),
    ("lua", "Lua"),
    ("md", "Markdown"),
    ("mp3", "MP3 audio"),
    ("mp4", "MP4 video"),
    ("obj", "OBJ model"),
    ("ogg", "Ogg audio"),
    ("pdf", "PDF document"),
    ("png", "PNG image"),
    ("ps1", "PowerShell"),
    ("psd", "Photoshop image"),
    ("py", "Python"),
    ("rs", "Rust"),
    ("sh", "Shell script"),
    ("tga", "TGA image"),
    ("toml", "TOML"),
    ("ts", "TypeScript"),
    ("txt", "Plain text"),
    ("uasset", "Unreal asset"),
    ("umap", "Unreal level"),
    ("uplugin", "Unreal plugin"),
    ("uproject", "Unreal project"),
    ("ush", "Unreal shader header"),
    ("usf", "Unreal shader"),
    ("wav", "WAV audio"),
    ("webm", "WebM video"),
    ("webp", "WebP image"),
    ("xml", "XML"),
    ("yaml", "YAML"),
    ("yml", "YAML"),
    ("zip", "ZIP archive"),
];

/// What the file `name` is by its extension, matched without case: "C++", "Unreal level"; none for an extension the
/// table does not hold, or no extension.
pub(crate) fn type_of(name: &str) -> Option<&'static str> {
    let extension = extension(name)?;
    TYPES
        .iter()
        .find(|(known, _)| *known == extension)
        .map(|(_, kind)| *kind)
}

/// The extension of the file `name`, in lower case; none without one, or for a name that is only one (`.gitignore`).
pub(crate) fn extension(name: &str) -> Option<String> {
    let (stem, extension) = name.rsplit_once('.')?;
    (!stem.is_empty()).then(|| extension.to_ascii_lowercase())
}

/// How a file's bytes are served.
#[derive(Clone, Copy)]
pub(crate) enum Serve {
    /// In the browser: text as `text/plain`, anything else as `application/octet-stream`.
    Raw,
    /// Saved under the file's name (`Content-Disposition: attachment`).
    Download,
    /// Shown in a page as the format its name and its first bytes say.
    Media(Format),
}

/// The headers of the file `name`'s bytes; `text` says they are text (UTF-8, no NUL). User content is never served as a
/// type a browser renders as a page or runs, and `nosniff` keeps it from guessing one.
pub(crate) fn headers(how: Serve, name: &str, text: bool) -> HeaderMap {
    let content_type = match how {
        Serve::Raw if text => "text/plain; charset=utf-8",
        Serve::Media(format) => format.content_type(),
        _ => "application/octet-stream",
    };
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    if let Serve::Download = how {
        // Only printable ASCII goes in, so the value always parses.
        let disposition = HeaderValue::from_str(&attachment(name)).expect("an ASCII disposition");
        headers.insert(header::CONTENT_DISPOSITION, disposition);
    }
    headers
}

/// The `Content-Disposition` of a download of the file `name`: an ASCII `filename` with every other character, a
/// quote and a backslash as `_`, and the exact name as RFC 5987 `filename*`.
pub(crate) fn attachment(name: &str) -> String {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || " ._-+()[]@~".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe = if safe.trim().is_empty() {
        "download".to_string()
    } else {
        safe
    };
    let mut exact = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte) {
            exact.push(byte as char);
        } else {
            exact.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("attachment; filename=\"{safe}\"; filename*=UTF-8''{exact}")
}

#[cfg(test)]
#[path = "file_types_tests.rs"]
mod tests;
