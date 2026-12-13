//! A blob's content from built fragments (plain, LZ4, Zstd, the forms lore does not read, the size
//! limit and a short decode), and `Get` over the fake loreserver: one stream, answers in request order.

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

fn zstd(content: &[u8]) -> Vec<u8> {
    ruzstd::encoding::compress_to_vec(content, ruzstd::encoding::CompressionLevel::Fastest)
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
async fn a_failed_item_or_a_broken_blob_fails_the_fetch() {
    let fake = FakeLore::default();
    let lz4 = lz4_flex::block::compress(&content());
    {
        let mut state = fake.state.lock().unwrap();
        state.item_errors.push((vec![5; 32], Code::Unavailable));
        state.blobs.insert(vec![6; 32], (fragment(LZ4, &lz4, content().len() as u64 + 1), lz4.clone()));
    }
    let lore = client_over(&fake).await;
    let failed = lore.fetch_blob(&REPO, &[5; 32]).await.unwrap_err();
    assert!(format!("{failed:#}").contains("Unavailable"), "{failed:#}");
    let short = lore.fetch_blobs(&REPO, &[vec![6; 32]]).await.unwrap_err();
    assert!(format!("{short:#}").contains("decodes to"), "{short:#}");
}
