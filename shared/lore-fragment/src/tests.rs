//! One leaf decoded: plain, LZ4 and Lore's Zstd frames round trip; the size limit comes first; the
//! forms not decoded here are `None`; a short or long decode, a Zstd window past the leaf and bytes
//! past a frame are errors.

use super::{decode, Error, FRAGMENTED, LZ4, OODLE2, ZSTD};

const OBLITERATED: u32 = 0b1_0000_0000;
const MAX: u64 = 1 << 20;

fn content() -> Vec<u8> {
    b"message: fix the build, TRK-12 and TRK-7\n".repeat(20)
}

/// Rewrites a frame from ruzstd's encoder to the single-segment header Lore's one-shot libzstd
/// writes: no window descriptor, the window being the content size given as Frame_Content_Size.
fn single_segment(frame: &[u8], size: u64) -> Vec<u8> {
    let descriptor = frame[4];
    assert_eq!(
        descriptor & 0b1110_0011,
        0,
        "ruzstd writes a window descriptor, no content size or dictionary"
    );
    let size = u16::try_from(size - 256).expect("a fixture of 256..=65791 bytes");
    // Frame_Content_Size_flag 1 (two bytes, less 256) and Single_Segment_flag; the checksum flag kept.
    let mut out = frame[..4].to_vec();
    out.push(0b0110_0000 | (descriptor & 0b100));
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&frame[6..]);
    out
}

/// Lore's frame for `content`: ruzstd's encoding under a single-segment header.
fn zstd(content: &[u8]) -> Vec<u8> {
    let frame = ruzstd::encoding::compress_to_vec(content, ruzstd::encoding::CompressionLevel::Fastest);
    single_segment(&frame, content.len() as u64)
}

/// A Zstd frame declaring `window_descriptor` and holding 64 RLE blocks of `block` bytes of `x`.
fn rle_frame(window_descriptor: u8, block: u32) -> Vec<u8> {
    let mut frame = vec![0x28, 0xb5, 0x2f, 0xfd, 0, window_descriptor];
    for i in 0..64 {
        let last = u32::from(i == 63);
        let header = block << 3 | 1 << 1 | last;
        frame.extend_from_slice(&header.to_le_bytes()[..3]);
        frame.push(b'x');
    }
    frame
}

#[test]
fn plain_lz4_and_zstd_payloads_round_trip() {
    let content = content();
    let size = content.len() as u64;
    assert_eq!(decode(0, size, &content, MAX).unwrap(), Some(content.clone()), "plain");
    let lz4 = lz4_flex::block::compress(&content);
    assert_ne!(lz4, content);
    assert_eq!(decode(LZ4, size, &lz4, MAX).unwrap(), Some(content.clone()), "LZ4");
    assert_eq!(decode(ZSTD, size, &zstd(&content), MAX).unwrap(), Some(content), "Zstd");
}

#[test]
fn a_size_over_the_limit_is_refused_before_anything_else() {
    for flags in [0, LZ4, ZSTD, OODLE2, FRAGMENTED, OBLITERATED] {
        let refused = decode(flags, MAX + 1, b"abc", MAX).unwrap_err();
        assert_eq!(
            refused,
            Error::TooLarge {
                size: MAX + 1,
                max: MAX
            },
            "flags {flags:#b}"
        );
    }
    let at_limit = vec![0; MAX as usize];
    assert_eq!(
        decode(0, MAX, &at_limit, MAX).unwrap().map(|c| c.len()),
        Some(at_limit.len())
    );
}

#[test]
fn oodle2_a_fragment_list_and_an_obliterated_payload_are_none() {
    let content = content();
    let size = content.len() as u64;
    for flags in [
        OODLE2,
        FRAGMENTED,
        FRAGMENTED | LZ4,
        OBLITERATED,
        OBLITERATED << 1,
        0b1000_0000,
    ] {
        assert_eq!(decode(flags, size, &content, MAX).unwrap(), None, "flags {flags:#b}");
    }
}

#[test]
fn a_decode_of_another_size_is_an_error() {
    let content = content();
    let longer = content.len() as u64 + 1;
    let lz4 = lz4_flex::block::compress(&content);
    let frame = zstd(&content);
    for (what, flags, payload) in [("plain", 0, &content), ("LZ4", LZ4, &lz4), ("Zstd", ZSTD, &frame)] {
        let short = decode(flags, longer, payload, MAX).unwrap_err();
        assert_eq!(
            short,
            Error::Size {
                decoded: content.len() as u64,
                size: longer
            },
            "{what}"
        );
    }
    let shorter = content.len() as u64 - 1;
    assert!(
        decode(ZSTD, shorter, &frame, MAX).is_err(),
        "a Zstd leaf past its fragment's size"
    );
    assert!(
        decode(LZ4, shorter, &lz4, MAX).is_err(),
        "an LZ4 leaf past its fragment's size"
    );
    assert!(
        decode(0, shorter, &content, MAX).is_err(),
        "a plain leaf past its fragment's size"
    );
}

#[test]
fn a_zstd_window_past_the_leaf_is_refused_before_decoding() {
    // A 1 KiB window (Window_Descriptor 0), under the limit but past the 16-byte leaf, with 64 RLE
    // blocks of 1 KiB: 262 bytes that would decode 64 KiB.
    let refused = decode(ZSTD, 16, &rle_frame(0, 1024), MAX).unwrap_err();
    assert!(matches!(&refused, Error::Zstd(e) if e.contains("window")), "{refused}");
    // A 128 MiB window (exponent 17) with 64 RLE blocks of 128 KiB: 8 MiB for a 16-byte leaf.
    let refused = decode(ZSTD, 16, &rle_frame(17 << 3, 128 * 1024), MAX).unwrap_err();
    assert!(matches!(&refused, Error::Zstd(e) if e.contains("window")), "{refused}");
}

#[test]
fn bytes_past_a_zstd_frame_are_an_error() {
    let content = content();
    let mut frame = zstd(&content);
    frame.extend_from_slice(b"trailing");
    assert_eq!(
        decode(ZSTD, content.len() as u64, &frame, MAX).unwrap_err(),
        Error::PastFrame
    );
}
