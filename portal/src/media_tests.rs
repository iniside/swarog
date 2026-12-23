//! What makes a file one of the formats shown: its extension, its first bytes, and an image's size.

use super::*;
use crate::file_types::type_of;

/// Each format's extensions and the start of a file of it.
pub(crate) const SAMPLES: &[(Format, &[&str], &[u8])] = &[
    (Format::Png, &["png"], b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"),
    (Format::Jpeg, &["jpg", "jpeg"], b"\xff\xd8\xff\xe0\0\x10JFIF\0"),
    (Format::Gif, &["gif"], b"GIF89a\x01\0\x01\0"),
    (Format::WebP, &["webp"], b"RIFF\x24\0\0\0WEBPVP8 "),
    (Format::Wav, &["wav"], b"RIFF\x24\0\0\0WAVEfmt "),
    (Format::Mp3, &["mp3"], b"ID3\x04\0\0\0\0\0\x23"),
    (Format::Ogg, &["ogg"], b"OggS\0\x02\0\0\0\0"),
    (Format::Mp4, &["mp4"], b"\0\0\0\x20ftypisom\0\0\x02\0"),
    (
        Format::WebM,
        &["webm"],
        b"\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01\x42\xf7\x81\x01\x42\x82\x84webm\x42\x87\x81\x04",
    ),
    (Format::Glb, &["glb"], b"glTF\x02\0\0\0\x0c\0\0\0"),
];

#[test]
fn a_file_is_shown_only_when_its_name_and_its_first_bytes_say_one_format() {
    for (named, extensions, _) in SAMPLES {
        for extension in *extensions {
            assert_eq!(Format::of_name(&format!("a.b.{extension}")), Some(*named));
            assert_eq!(
                Format::of_name(&format!("A.{}", extension.to_uppercase())),
                Some(*named)
            );
            assert!(type_of(&format!("a.{extension}")).is_some(), "{extension} has no type");
        }
        for (is, _, bytes) in SAMPLES {
            let shown = if named == is { Ok(()) } else { Err(Hidden::Mismatch) };
            assert_eq!(named.check(bytes, bytes.len() as u64), shown, "{is:?} named {named:?}");
        }
    }
    for name in [
        "a.gltf",
        "a.svg",
        "a.html",
        "a.pdf",
        "a.xml",
        "a.png.svg",
        "a.png ",
        "png",
        ".png",
        "a.",
        "",
    ] {
        assert_eq!(Format::of_name(name), None, "{name:?}");
    }
}

#[test]
fn a_start_that_is_cut_or_only_like_a_format_is_none() {
    for (format, _, bytes) in SAMPLES {
        for cut in 0..3 {
            assert_eq!(Format::of_bytes(&bytes[..cut]), None, "{format:?} cut to {cut}");
        }
    }
    let matroska = b"\x1a\x45\xdf\xa3\xa3\x42\x82\x88matroska";
    let cut_webm = b"\x1a\x45\xdf\xa3\x9f\x42\x82\x84web";
    let late = [&b"\x1a\x45\xdf\xa3"[..], &[0; 80], b"\x42\x82\x84webm"].concat();
    for other in [
        &matroska[..],
        cut_webm,
        &late,
        b"\x1a\x45\xdf\xa3\x42\x82",
        b"\x1a\x45\xdf\xa3\x42\x82\0webm",
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
        b"<!doctype html><script>alert(1)</script>",
        b" \x89PNG\r\n\x1a\n",
        b"%PDF-1.7",
        b"RIFF\x24\0\0\0AVI LIST",
        // UTF-16 text, an MPEG layer II frame, and layer III headers with a reserved version, bitrate and rate.
        b"\xff\xfe<\0s\0",
        b"\xff\xfd\x90\0",
        b"\xff\xeb\x90\0",
        b"\xff\xfb\xf0\0",
        b"\xff\xfb\x9c\0",
    ] {
        assert_eq!(Format::of_bytes(other), None, "{other:?}");
    }
    for frame in [b"\xff\xfb\x90\0", b"\xff\xf3\x40\0", b"\xff\xe2\x10\0"] {
        assert_eq!(Format::of_bytes(frame), Some(Format::Mp3), "{frame:?}");
    }
    // The size of the document type written in two bytes.
    let long = b"\x1a\x45\xdf\xa3\x9f\x42\x82\x40\x04webm";
    assert_eq!(Format::of_bytes(long), Some(Format::WebM));
}

#[test]
fn an_image_is_shown_up_to_32_mib_and_the_others_at_any_size() {
    for (format, _, bytes) in SAMPLES {
        assert_eq!(format.check(bytes, 32 << 20), Ok(()));
        let more = format.check(bytes, (32 << 20) + 1);
        match format.kind() {
            Kind::Image => assert_eq!(more, Err(Hidden::TooLarge), "{format:?}"),
            Kind::Audio | Kind::Video | Kind::Model => assert_eq!(more, Ok(()), "{format:?}"),
        }
    }
}
