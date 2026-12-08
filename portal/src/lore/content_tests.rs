//! The content read against the fake loreserver: answers matched by address whatever their order,
//! a two-level fragmented blob with a hole, LZ4 and Zstd leaves, Oodle refused, the cap stopping a
//! walk at its root, a lying leaf or a self-naming list refused, and the call's metadata.

use std::net::SocketAddr;

use lore_wire::lore::model::v1::{Address, Fragment};
use tonic::codegen::Bytes;
use tonic::Code;

use super::{Content, CONTENT_CAP, FRAGMENTED, LZ4, ZSTD};
use crate::auth::Timeouts;
use crate::lore::fake_lore::{FakeLore, Seen};
use crate::lore::{Lore, LoreError, RepositoryId};

const REPO: RepositoryId = RepositoryId([9; 16]);
const TOKEN: &str = "repo-token";
const OODLE: u32 = 0b100;
const HOLE: [u8; 32] = [0; 32];

fn hash(n: u8) -> [u8; 32] {
    [n; 32]
}

/// A fragment list: each reference's hash and absolute content offset, as Lore lays them out.
fn list(references: &[([u8; 32], u64)]) -> Vec<u8> {
    let mut payload = Vec::new();
    for (hash, offset) in references {
        payload.extend_from_slice(hash);
        payload.extend_from_slice(&offset.to_le_bytes());
    }
    payload
}

/// Stores a blob under `hash` whose payload decodes to `size` bytes of content.
fn put(fake: &FakeLore, hash: [u8; 32], flags: u32, payload: Vec<u8>, size: u64) {
    let fragment = Fragment { flags, size_payload: payload.len() as u32, size_content: size };
    fake.state.lock().unwrap().blobs.insert(hash.to_vec(), (fragment, payload));
}

fn raw(fake: &FakeLore, hash: [u8; 32], content: &[u8]) {
    put(fake, hash, 0, content.to_vec(), content.len() as u64);
}

async fn read(fake: &FakeLore, root: [u8; 32]) -> Result<Content, LoreError> {
    let addr: SocketAddr = fake.serve(None).await;
    let lore = Lore::new(&format!("http://{addr}").parse().unwrap(), None, Timeouts::DEFAULT).unwrap();
    let address = Address { hash: Bytes::copy_from_slice(&root), context: Bytes::from_static(b"ctx") };
    lore.content(&REPO, TOKEN, address).await
}

fn gets(fake: &FakeLore) -> Vec<Vec<u8>> {
    fake.state.lock().unwrap().gets.clone()
}

#[tokio::test]
async fn answers_out_of_order_land_by_address_and_the_call_carries_its_metadata() {
    let fake = FakeLore::default();
    put(&fake, hash(1), FRAGMENTED, list(&[(hash(2), 0), (hash(3), 4), (hash(4), 8)]), 12);
    raw(&fake, hash(2), b"aaaa");
    raw(&fake, hash(3), b"bbbb");
    raw(&fake, hash(4), b"cccc");
    fake.state.lock().unwrap().order = vec![hash(4).to_vec(), hash(2).to_vec(), hash(3).to_vec()];

    assert_eq!(read(&fake, hash(1)).await.unwrap(), Content::Bytes(b"aaaabbbbcccc".to_vec()));
    assert_eq!(gets(&fake), vec![hash(1).to_vec(), hash(2).to_vec(), hash(3).to_vec(), hash(4).to_vec()]);
    let seen = Seen { method: "Get", partition: Some(REPO.0.to_vec()), bearer: Some(format!("Bearer {TOKEN}")) };
    assert_eq!(fake.seen(), vec![seen]);
}

#[tokio::test]
async fn a_two_level_blob_reads_its_hole_as_zeros() {
    let fake = FakeLore::default();
    // Root: a list (0..8), a hole (8..12), a leaf (12..16); the list: two leaves.
    put(&fake, hash(1), FRAGMENTED, list(&[(hash(2), 0), (HOLE, 8), (hash(5), 12)]), 16);
    put(&fake, hash(2), FRAGMENTED, list(&[(hash(3), 0), (hash(4), 4)]), 8);
    raw(&fake, hash(3), b"aaaa");
    raw(&fake, hash(4), b"bbbb");
    raw(&fake, hash(5), b"dddd");

    assert_eq!(read(&fake, hash(1)).await.unwrap(), Content::Bytes(b"aaaabbbb\0\0\0\0dddd".to_vec()));
    assert!(!gets(&fake).contains(&HOLE.to_vec()), "a hole is never asked for");
}

#[tokio::test]
async fn lz4_and_zstd_leaves_decode() {
    let first = "lore portal lz4 ".repeat(64).into_bytes();
    let second = "lore portal zstd ".repeat(64).into_bytes();
    let lz4 = lz4_flex::block::compress(&first);
    // A standard frame, as Lore's ZSTD_decompressDCtx reads.
    let zstd = ruzstd::encoding::compress_to_vec(&second[..], ruzstd::encoding::CompressionLevel::Fastest);
    assert!(lz4.len() < first.len() && zstd.len() < second.len(), "both leaves are really compressed");
    let fake = FakeLore::default();
    let split = first.len() as u64;
    let size = split + second.len() as u64;
    put(&fake, hash(1), FRAGMENTED, list(&[(hash(2), 0), (hash(3), split)]), size);
    put(&fake, hash(2), LZ4, lz4, split);
    put(&fake, hash(3), ZSTD, zstd, second.len() as u64);

    assert_eq!(read(&fake, hash(1)).await.unwrap(), Content::Bytes([first, second].concat()));
}

#[tokio::test]
async fn oodle_content_cannot_be_previewed() {
    let fake = FakeLore::default();
    put(&fake, hash(1), OODLE, b"oodle".to_vec(), 10);
    assert_eq!(read(&fake, hash(1)).await.unwrap(), Content::CannotPreview { size: 10 });

    let fake = FakeLore::default();
    put(&fake, hash(1), FRAGMENTED, list(&[(hash(2), 0), (hash(3), 4)]), 14);
    raw(&fake, hash(2), b"aaaa");
    put(&fake, hash(3), OODLE, b"oodle".to_vec(), 10);
    assert_eq!(read(&fake, hash(1)).await.unwrap(), Content::CannotPreview { size: 14 });
}

#[tokio::test]
async fn the_cap_stops_a_walk_at_its_root() {
    let fake = FakeLore::default();
    let half = CONTENT_CAP / 2 + 1;
    put(&fake, hash(1), FRAGMENTED, list(&[(hash(2), 0), (hash(3), half)]), 2 * half);
    raw(&fake, hash(2), &vec![b'a'; half as usize]);
    raw(&fake, hash(3), &vec![b'b'; half as usize]);

    assert_eq!(read(&fake, hash(1)).await.unwrap(), Content::TooLarge { size: 2 * half });
    assert_eq!(gets(&fake), vec![hash(1).to_vec()], "no leaf is asked for");
}

#[tokio::test]
async fn a_leaf_larger_than_its_window_is_refused() {
    let fake = FakeLore::default();
    put(&fake, hash(1), FRAGMENTED, list(&[(hash(2), 0), (hash(3), 4)]), 8);
    raw(&fake, hash(2), b"aaaa");
    put(&fake, hash(3), 0, b"bbbbb".to_vec(), 4);

    match read(&fake, hash(1)).await {
        Err(LoreError::Failed { code: Code::DataLoss, .. }) => {}
        other => panic!("a lying leaf must be refused, got {other:?}"),
    }
}

#[tokio::test]
async fn a_list_naming_itself_stops_at_lores_depth() {
    let fake = FakeLore::default();
    put(&fake, hash(1), FRAGMENTED, list(&[(hash(1), 0)]), 4);

    match read(&fake, hash(1)).await {
        Err(LoreError::Failed { code: Code::DataLoss, .. }) => {}
        other => panic!("a self-naming list must be refused, got {other:?}"),
    }
    assert_eq!(gets(&fake).len(), 9, "the root and eight nested levels");
}

#[tokio::test]
async fn a_leaf_loreserver_will_not_serve_is_not_found() {
    let fake = FakeLore::default();
    put(&fake, hash(1), FRAGMENTED, list(&[(hash(2), 0)]), 4);

    assert!(matches!(read(&fake, hash(1)).await, Err(LoreError::NotFound)));
    fake.state.lock().unwrap().refuse = Some(Code::PermissionDenied);
    assert!(matches!(read(&fake, hash(1)).await, Err(LoreError::NotFound)));
}
