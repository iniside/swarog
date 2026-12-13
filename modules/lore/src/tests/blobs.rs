//! A blob's content from built fragments (plain, LZ4, Zstd, the forms lore does not read, the size
//! limit, a short decode and bytes past a Zstd frame), and `Get` over the fake loreserver: one stream,
//! answers in request order, a blob failed alone `None` beside the others.

use super::bridge_config::{bridge_vars, config_of};
use super::fake_lore::FakeLore;
use super::token_cache::{token, Mint};
use super::*;
use crate::client::LoreClient;
use crate::fragment::{decode, MAX_BLOB_SIZE};
use crate::token::TokenCache;
use lore_wire::lore::model::v1::Fragment;

const REPO: RepositoryId = [7; 16];
const LZ4: u32 = 0b10;
const OODLE2: u32 = 0b100;
const ZSTD: u32 = 0b1000;
const FRAGMENTED: u32 = 0b1;
const OBLITERATED: u32 = 0b1_0000_0000;

fn content() -> Vec<u8> {
    b"message: fix the build, TRK-12 and TRK-7\n".repeat(20)
}

fn fragment(flags: u32, payload: &[u8], size: u64) -> Fragment {
    Fragment { flags, size_payload: payload.len() as u32, size_content: size }
}

/// Rewrites a frame from ruzstd's encoder to the single-segment header Lore's one-shot libzstd
/// writes: no window descriptor, the window being the content size given as Frame_Content_Size.
fn single_segment(frame: &[u8], size: u64) -> Vec<u8> {
    let descriptor = frame[4];
    assert_eq!(descriptor & 0b1110_0011, 0, "ruzstd writes a window descriptor, no content size or dictionary");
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

#[test]
fn plain_lz4_and_zstd_payloads_round_trip() {
    let content = content();
    let size = content.len() as u64;
    assert_eq!(decode(&fragment(0, &content, size), &content).unwrap(), Some(content.clone()), "plain");
    let lz4 = lz4_flex::block::compress(&content);
    assert_ne!(lz4, content);
    assert_eq!(decode(&fragment(LZ4, &lz4, size), &lz4).unwrap(), Some(content.clone()), "LZ4");
    let frame = zstd(&content);
    assert_eq!(decode(&fragment(ZSTD, &frame, size), &frame).unwrap(), Some(content), "Zstd");
}

#[test]
fn a_size_over_the_limit_is_refused_before_anything_else() {
    for flags in [0, LZ4, ZSTD, OODLE2, FRAGMENTED, OBLITERATED] {
        let refused = decode(&fragment(flags, b"abc", MAX_BLOB_SIZE + 1), b"abc").unwrap_err();
        assert!(format!("{refused:#}").contains("over the"), "flags {flags:#b}: {refused:#}");
    }
    let at_limit = vec![0; MAX_BLOB_SIZE as usize];
    assert_eq!(decode(&fragment(0, &at_limit, MAX_BLOB_SIZE), &at_limit).unwrap().map(|c| c.len()), Some(at_limit.len()));
}

#[test]
fn oodle2_a_fragment_list_and_an_obliterated_payload_are_none() {
    let content = content();
    let size = content.len() as u64;
    for flags in [OODLE2, FRAGMENTED, FRAGMENTED | LZ4, OBLITERATED, OBLITERATED << 1] {
        assert_eq!(decode(&fragment(flags, &content, size), &content).unwrap(), None, "flags {flags:#b}");
    }
}

#[test]
fn a_short_decode_is_an_error() {
    let content = content();
    let longer = content.len() as u64 + 1;
    let lz4 = lz4_flex::block::compress(&content);
    let frame = zstd(&content);
    for (what, flags, payload) in [("plain", 0, &content), ("LZ4", LZ4, &lz4), ("Zstd", ZSTD, &frame)] {
        let short = decode(&fragment(flags, payload, longer), payload).unwrap_err();
        assert!(format!("{short:#}").contains("decodes to"), "{what}: {short:#}");
    }
    let shorter = content.len() as u64 - 1;
    assert!(decode(&fragment(ZSTD, &frame, shorter), &frame).is_err(), "a Zstd blob past its fragment's size");
    assert!(decode(&fragment(LZ4, &lz4, shorter), &lz4).is_err(), "an LZ4 blob past its fragment's size");
}
#[test]
fn a_zstd_window_past_the_blob_is_refused_before_decoding() {
    // A 1 KiB window (Window_Descriptor 0), under the blob limit but past the 16-byte blob, and 64
    // RLE blocks of 1 KiB each: 262 bytes that would decode 64 KiB for it.
    let mut frame = vec![0x28, 0xb5, 0x2f, 0xfd, 0, 0];
    for block in 0..64 {
        let last = u32::from(block == 63);
        let header = 1024 << 3 | 1 << 1 | last;
        frame.extend_from_slice(&header.to_le_bytes()[..3]);
        frame.push(b'x');
    }
    let refused = decode(&fragment(ZSTD, &frame, 16), &frame).unwrap_err();
    assert!(format!("{refused:#}").contains("window"), "{refused:#}");
}

#[test]
fn bytes_past_a_zstd_frame_are_an_error() {
    let content = content();
    let mut frame = zstd(&content);
    frame.extend_from_slice(b"trailing");
    let refused = decode(&fragment(ZSTD, &frame, content.len() as u64), &frame).unwrap_err();
    assert!(format!("{refused:#}").contains("past its frame"), "{refused:#}");
}

async fn client_over(fake: &FakeLore) -> LoreClient {
    fake.state.lock().unwrap().accept = Some("t1".into());
    let addr = fake.serve(None).await;
    let config = config_of(&bridge_vars(&format!("http://{addr}"))).unwrap().unwrap();
    LoreClient::new(&config, Arc::new(TokenCache::new(Mint::answering(vec![token("t1")]), &config))).unwrap()
}

#[tokio::test]
async fn fetch_blobs_reads_one_get_stream_and_answers_in_request_order() {
    let fake = FakeLore::default();
    let plain = b"plain metadata".to_vec();
    let packed = content();
    let lz4 = lz4_flex::block::compress(&packed);
    {
        let mut state = fake.state.lock().unwrap();
        state.blobs.insert(vec![1; 32], (fragment(0, &plain, plain.len() as u64), plain.clone()));
        state.blobs.insert(vec![2; 32], (fragment(LZ4, &lz4, packed.len() as u64), lz4.clone()));
        state.blobs.insert(vec![3; 32], (fragment(OODLE2, b"oo", 9), b"oo".to_vec()));
    }
    let lore = client_over(&fake).await;

    let hashes = [vec![2; 32], vec![4; 32], vec![1; 32], vec![3; 32], vec![2; 32]];
    let blobs = lore.fetch_blobs(&REPO, &hashes).await.unwrap();
    assert_eq!(blobs, [Some(packed.clone()), None, Some(plain.clone()), None, Some(packed)]);
    assert_eq!(lore.fetch_blob(&REPO, &[1; 32]).await.unwrap(), Some(plain));
    assert_eq!(lore.fetch_blobs(&REPO, &[]).await.unwrap(), Vec::<Option<Vec<u8>>>::new());

    let state = fake.state.lock().unwrap();
    let mut got: Vec<_> = state.got.iter().map(|address| address.hash.to_vec()).collect();
    assert!(state.got.iter().all(|address| address.context.is_empty()), "an empty addressing context");
    got.sort();
    let expected: Vec<Vec<u8>> = vec![vec![1; 32], vec![1; 32], vec![2; 32], vec![3; 32], vec![4; 32]];
    assert_eq!(got, expected, "each distinct hash once per stream");
    let gets: Vec<_> = state.seen.iter().filter(|seen| seen.method == "Get").collect();
    assert_eq!(gets.len(), 2, "one stream per fetch, none for no hashes");
    for call in gets {
        assert_eq!(call.partition.as_deref(), Some(&REPO[..]));
        assert_eq!(call.bearer.as_deref(), Some("Bearer t1"));
    }
}

#[tokio::test]
async fn a_failed_item_or_a_broken_blob_is_none_beside_the_others() {
    let fake = FakeLore::default();
    let plain = b"plain metadata".to_vec();
    let lz4 = lz4_flex::block::compress(&content());
    {
        let mut state = fake.state.lock().unwrap();
        state.item_errors.push((vec![5; 32], Code::Unavailable));
        state.blobs.insert(vec![6; 32], (fragment(LZ4, &lz4, content().len() as u64 + 1), lz4.clone()));
        state.blobs.insert(vec![1; 32], (fragment(0, &plain, plain.len() as u64), plain.clone()));
    }
    let lore = client_over(&fake).await;
    assert_eq!(lore.fetch_blob(&REPO, &[5; 32]).await.unwrap(), None, "a per-item UNAVAILABLE");
    let blobs = lore.fetch_blobs(&REPO, &[vec![5; 32], vec![1; 32], vec![6; 32]]).await.unwrap();
    assert_eq!(blobs, [None, Some(plain), None], "UNAVAILABLE and a corrupt LZ4 blob beside a good one");
}

#[tokio::test]
async fn an_unanswered_blob_is_none_and_an_unasked_answer_is_dropped() {
    let fake = FakeLore::default();
    let plain = b"plain metadata".to_vec();
    let other = b"never asked for".to_vec();
    {
        let mut state = fake.state.lock().unwrap();
        state.blobs.insert(vec![1; 32], (fragment(0, &plain, plain.len() as u64), plain.clone()));
        state.blobs.insert(vec![2; 32], (fragment(0, &plain, plain.len() as u64), plain.clone()));
        state.blobs.insert(vec![9; 32], (fragment(0, &other, other.len() as u64), other.clone()));
        state.unanswered.push(vec![2; 32]);
        state.unasked.push(vec![9; 32]);
    }
    let lore = client_over(&fake).await;
    let blobs = lore.fetch_blobs(&REPO, &[vec![2; 32], vec![1; 32]]).await.unwrap();
    assert_eq!(blobs, [None, Some(plain)]);
}

#[tokio::test]
async fn a_stream_broken_after_an_answer_keeps_it_and_before_any_fails_the_fetch() {
    let fake = FakeLore::default();
    let plain = b"plain metadata".to_vec();
    {
        let mut state = fake.state.lock().unwrap();
        state.blobs.insert(vec![1; 32], (fragment(0, &plain, plain.len() as u64), plain.clone()));
        state.blobs.insert(vec![2; 32], (fragment(0, &plain, plain.len() as u64), plain.clone()));
        state.break_after = Some(1);
    }
    let lore = client_over(&fake).await;
    // The fake answers in reverse order, so blob 2 is answered and the stream breaks before blob 1.
    let blobs = lore.fetch_blobs(&REPO, &[vec![1; 32], vec![2; 32]]).await.unwrap();
    assert_eq!(blobs, [None, Some(plain)]);
    fake.state.lock().unwrap().break_after = Some(0);
    let broken = lore.fetch_blobs(&REPO, &[vec![1; 32], vec![2; 32]]).await.unwrap_err();
    assert!(format!("{broken:#}").contains("Unavailable"), "{broken:#}");
}
