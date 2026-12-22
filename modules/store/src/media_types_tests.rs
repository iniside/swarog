use super::*;
use crate::conformance::glb_of;
use storeapi::{MAX_IMAGE_BYTES, MAX_MODEL_BYTES};

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut c = (data.len() as u32).to_be_bytes().to_vec();
    c.extend(kind);
    c.extend(data);
    c.extend([0; 4]);
    c
}

fn ihdr() -> Vec<u8> {
    png_chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0])
}

fn png_of(chunks: &[Vec<u8>]) -> Vec<u8> {
    [PNG_SIGNATURE.to_vec(), chunks.concat()].concat()
}

/// A PNG whose picture data is `data`.
pub(crate) fn png_with(data: &[u8]) -> Vec<u8> {
    png_of(&[ihdr(), png_chunk(b"IDAT", data), png_chunk(b"IEND", b"")])
}

fn segment(marker: u8, data: &[u8]) -> Vec<u8> {
    let mut s = vec![0xFF, marker];
    s.extend((data.len() as u16 + 2).to_be_bytes());
    s.extend(data);
    s
}

fn sof() -> Vec<u8> {
    segment(0xC0, &[8, 0, 1, 0, 1, 1, 1, 0x11, 0])
}

fn jpeg_of(parts: &[&[u8]]) -> Vec<u8> {
    [&[0xFF, 0xD8], parts.concat().as_slice()].concat()
}

fn sos(scan: &[u8]) -> Vec<u8> {
    [segment(0xDA, &[1, 1, 0, 0, 63, 0]), scan.to_vec()].concat()
}

pub(crate) fn jpeg_file() -> Vec<u8> {
    let scan = sos(&[1, 0xFF, 0, 2, 0xFF, 0xD0, 3]);
    jpeg_of(&[&segment(0xE0, b"JFIF."), &sof(), &scan, &[0xFF, 0xD9]])
}

fn riff_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut c = kind.to_vec();
    c.extend((data.len() as u32).to_le_bytes());
    c.extend(data);
    c.resize(c.len().next_multiple_of(2), 0);
    c
}

fn webp_of(chunks: &[Vec<u8>]) -> Vec<u8> {
    let body = [b"WEBP".to_vec(), chunks.concat()].concat();
    [b"RIFF".to_vec(), (body.len() as u32).to_le_bytes().to_vec(), body].concat()
}

const VP8: [u8; 10] = [0, 0, 0, 0x9D, 0x01, 0x2A, 1, 0, 1, 0];
const VP8L: [u8; 5] = [0x2F, 0, 0, 0, 0];

pub(crate) fn webp_file() -> Vec<u8> {
    webp_of(&[riff_chunk(b"VP8L", &VP8L)])
}

fn glb_chunks(version: u32, chunks: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut body = Vec::new();
    for (kind, data) in chunks {
        body.extend((data.len() as u32).to_le_bytes());
        body.extend(*kind);
        body.extend(data);
    }
    let mut glb = b"glTF".to_vec();
    glb.extend(version.to_le_bytes());
    glb.extend((12 + body.len() as u32).to_le_bytes());
    glb.extend(body);
    glb
}

fn padded(json: &str) -> Vec<u8> {
    let mut data = json.as_bytes().to_vec();
    data.resize(data.len().next_multiple_of(4), b' ');
    data
}

pub(crate) fn glb_with(json: &str) -> Vec<u8> {
    glb_chunks(2, &[(b"JSON", padded(json))])
}

fn glb_naming(uri: &str) -> Vec<u8> {
    glb_with(&format!(
        r#"{{"asset":{{"version":"2.0"}},"images":[{{"uri":"{uri}"}}]}}"#
    ))
}

#[test]
fn each_type_is_recognised_from_its_bytes() {
    let extended = [
        riff_chunk(b"VP8X", &[0; 10]),
        riff_chunk(b"ICCP", b"x"),
        riff_chunk(b"VP8L", &VP8L),
    ];
    let animated = [riff_chunk(b"VP8X", &[0; 10]), riff_chunk(b"ANMF", &[0; 24])];
    let cases = [
        ("png", png_with(b"abc"), MediaType::Png),
        ("jpeg", jpeg_file(), MediaType::Jpeg),
        (
            "jpeg with bytes after its end",
            [jpeg_file(), jpeg_file()].concat(),
            MediaType::Jpeg,
        ),
        ("lossless webp", webp_file(), MediaType::Webp),
        ("lossy webp", webp_of(&[riff_chunk(b"VP8 ", &VP8)]), MediaType::Webp),
        ("extended webp", webp_of(&extended), MediaType::Webp),
        ("animated webp", webp_of(&animated), MediaType::Webp),
        ("glb", glb_of(1024), MediaType::Glb),
        (
            "glb with a data uri",
            glb_naming("data:image/png;base64,AAAA"),
            MediaType::Glb,
        ),
    ];
    for (name, bytes, media_type) in cases {
        assert_eq!(recognise(&bytes), Ok(media_type), "{name}");
    }
}

#[test]
fn other_files_are_refused() {
    let svg = b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>";
    for bytes in [
        &b""[..],
        svg,
        b"<?xml version='1.0'?><svg/>",
        b"GIF89a",
        b"<html>",
        b"%PDF-1.7",
        b"{}",
    ] {
        assert_eq!(recognise(bytes), Err("the file is not a PNG, JPEG, WebP or GLB"));
    }
}

#[test]
fn no_cut_file_is_recognised() {
    for whole in [png_with(b"abc"), jpeg_file(), webp_file(), glb_of(64)] {
        for len in 0..whole.len() {
            assert!(recognise(&whole[..len]).is_err(), "{len} of {} bytes", whole.len());
        }
    }
}

#[test]
fn damaged_pictures_are_refused() {
    let idat = || png_chunk(b"IDAT", b"abc");
    let iend = || png_chunk(b"IEND", b"");
    let eoi = [0xFF, 0xD9];
    let no_width = png_chunk(b"IHDR", &[0, 0, 0, 0, 0, 0, 0, 1, 8, 2, 0, 0, 0]);
    let no_height = segment(0xC0, &[8, 0, 0, 0, 1, 1, 1, 0x11, 0]);
    let mut overlong = png_with(b"abc");
    overlong[33..37].copy_from_slice(&u32::MAX.to_be_bytes());
    let mut riff_size = webp_file();
    riff_size[4] += 2;
    let cases = [
        ("png without a header", png_of(&[idat(), iend()])),
        ("png with two headers", png_of(&[ihdr(), ihdr(), idat(), iend()])),
        ("png of no width", png_of(&[no_width, idat(), iend()])),
        ("png without data", png_of(&[ihdr(), iend()])),
        (
            "png with bytes after its end",
            [png_with(b"abc"), b"<svg>".to_vec()].concat(),
        ),
        ("png chunk past the end", overlong),
        (
            "png chunk name",
            png_of(&[ihdr(), png_chunk(b"a.bc", b""), idat(), iend()]),
        ),
        ("jpeg without a frame", jpeg_of(&[&sos(&[1]), &eoi])),
        ("jpeg without a scan", jpeg_of(&[&sof(), &eoi])),
        (
            "jpeg segment of length 1",
            jpeg_of(&[&[0xFF, 0xE0, 0, 1], &sof(), &sos(&[1]), &eoi]),
        ),
        ("jpeg frame of no height", jpeg_of(&[&no_height, &sos(&[1]), &eoi])),
        ("webp of another size", riff_size),
        ("webp without a picture", webp_of(&[riff_chunk(b"VP8X", &[0; 10])])),
        (
            "webp starting with metadata",
            webp_of(&[riff_chunk(b"EXIF", b"ab"), riff_chunk(b"VP8L", &VP8L)]),
        ),
        ("webp with a bad frame", webp_of(&[riff_chunk(b"VP8 ", &[0; 10])])),
    ];
    for (name, bytes) in cases {
        assert!(recognise(&bytes).is_err(), "{name}");
    }
}

#[test]
fn damaged_models_are_refused() {
    let json = || padded(r#"{"asset":{"version":"2.0"}}"#);
    let cases = [
        ("version 1", glb_chunks(1, &[(b"JSON", json())])),
        ("no chunk", glb_chunks(2, &[])),
        (
            "binary first",
            glb_chunks(2, &[(b"BIN\0", vec![0; 4]), (b"JSON", json())]),
        ),
        (
            "two JSON chunks",
            glb_chunks(2, &[(b"JSON", json()), (b"JSON", json())]),
        ),
        (
            "unaligned chunk",
            glb_chunks(2, &[(b"JSON", json()), (b"BIN\0", vec![0; 3])]),
        ),
        ("not JSON", glb_with("nope")),
        ("no asset", glb_with("{}")),
        ("glTF 1", glb_with(r#"{"asset":{"version":"1.0"}}"#)),
        ("JSON nested past the parser's depth", glb_with(&"[".repeat(100_000))),
    ];
    for (name, bytes) in cases {
        assert_eq!(recognise(&bytes), Err("the GLB is damaged"), "{name}");
    }
}

#[test]
fn a_model_that_points_outside_the_file_is_refused() {
    let outside = Err("the GLB points at an address outside the file");
    for uri in [
        "https://evil.test/a.png",
        "//evil.test/a.png",
        "a.png",
        "../a.bin",
        "/admin",
        "blob:x",
        "",
        "dat",
        "data:",
        "data:,",
        "data:/../../../admin/x",
        "data:,\\n/../../../admin/x",
        "data:image/png;base64,AAAA\\n/../../../admin/x",
        "data:image/png;base64,AA AA",
        "data:image/png;base64,AAA",
        "data:image/png,AAAA",
        "data:;base64,AAAA",
        "data:/../../admin/x;base64,AAAA",
        "DATA:image/png;base64,AAAA",
        " data:image/png;base64,AAAA",
        "\x5cu0068ttp://evil.test",
    ] {
        assert_eq!(recognise(&glb_naming(uri)), outside, "{uri:?}");
    }
    let asset = r#""asset":{"version":"2.0"}"#;
    for rest in [
        r#""buffers":[{"byteLength":4,"uri":"a.bin"}]"#,
        r#""extensions":{"X":{"deep":[{"uri":"a.png"}]}}"#,
        "\"images\":[{\"u\x5cu0072i\":\"a.png\"}]",
        r#""images":[{"uri":{"href":"a.png"}}]"#,
        r#""extensions":{"EXT_structural_metadata":{"schemaUri":"schema.json"}}"#,
        r#""images":[{"URI":"a.png"}]"#,
    ] {
        assert_eq!(recognise(&glb_with(&format!("{{{asset},{rest}}}"))), outside, "{rest}");
    }
}

#[test]
fn each_type_has_its_own_size_cap() {
    let overhead = png_with(b"").len();
    let png = |len: usize| png_with(&vec![0; len - overhead]);
    let too_big = Err("the file is over the size cap of its type");
    assert_eq!(recognise(&png(MAX_IMAGE_BYTES)), Ok(MediaType::Png));
    assert_eq!(recognise(&png(MAX_IMAGE_BYTES + 1)), too_big);
    assert_eq!(recognise(&glb_of(MAX_MODEL_BYTES)), Ok(MediaType::Glb));
    assert_eq!(recognise(&glb_of(MAX_MODEL_BYTES + 4)), too_big);

    let json = |len: usize| {
        let head = r#"{"asset":{"version":"2.0"}}"#;
        glb_with(&format!("{head}{}", " ".repeat(len - head.len())))
    };
    assert_eq!(recognise(&json(MAX_GLB_JSON_BYTES)), Ok(MediaType::Glb));
    assert_eq!(
        recognise(&json(MAX_GLB_JSON_BYTES + 4)),
        Err("the GLB's JSON is over its size cap")
    );
}
