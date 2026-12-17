//! The content read against the fake loreserver: answers matched by address whatever their order,
//! a two-level fragmented blob with a hole, LZ4 and Zstd leaves, Oodle refused, the cap stopping a
//! walk at its root, a lying leaf or a self-naming list refused, and the call's metadata; then each
//! refusal of a malformed or hostile answer: a leaf that does not decode to its size, a payload
//! unlike its `size_payload`, an in-band refusal, the read budget, a foreign context, a first answer
//! that is not the root, and offsets out of order or past their window. The decoder's own rules are
//! tested in `lorefragment`.

use std::net::SocketAddr;

use lore_wire::lore::model::v1::{Address, Fragment, ItemStatus};
use lore_wire::lore::storage::v1::GetResponse;
use tonic::codegen::Bytes;
use tonic::Code;

use lorefragment::{FRAGMENTED, LZ4, OBLITERATION, OODLE2 as OODLE, ZSTD};

use super::{Content, CONTENT_CAP, REFERENCE_ALLOWANCE};
use crate::auth::Timeouts;
use crate::lore::fake_lore::{FakeLore, Seen};
use crate::lore::{Lore, LoreError, RepositoryId};

const REPO: RepositoryId = RepositoryId([9; 16]);
const TOKEN: &str = "repo-token";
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
    let fragment = Fragment {
        flags,
        size_payload: payload.len() as u32,
        size_content: size,
    };
    fake.state
        .lock()
        .unwrap()
        .blobs
        .insert(hash.to_vec(), (fragment, payload));
}

fn raw(fake: &FakeLore, hash: [u8; 32], content: &[u8]) {
    put(fake, hash, 0, content.to_vec(), content.len() as u64);
}

/// The answer as loreserver sends it for `hash` in the test context.
fn answer(hash: [u8; 32], context: &'static [u8], payload: &[u8]) -> GetResponse {
    let size = payload.len();
    GetResponse {
        address: Some(Address {
            hash: Bytes::copy_from_slice(&hash),
            context: Bytes::from_static(context),
        }),
        fragment: Some(Fragment {
            flags: 0,
            size_payload: size as u32,
            size_content: size as u64,
        }),
        payload: Bytes::copy_from_slice(payload),
        status: None,
    }
}

fn data_loss(result: Result<Content, LoreError>) {
    match result {
        Err(LoreError::Failed {
            code: Code::DataLoss, ..
        }) => {}
        other => panic!("a malformed answer must be DATA_LOSS, got {other:?}"),
    }
}

async fn read(fake: &FakeLore, root: [u8; 32]) -> Result<Content, LoreError> {
    let addr: SocketAddr = fake.serve(None).await;
    let lore = Lore::new(&format!("http://{addr}").parse().unwrap(), None, Timeouts::DEFAULT).unwrap();
    let address = Address {
        hash: Bytes::copy_from_slice(&root),
        context: Bytes::from_static(b"ctx"),
    };
    lore.content(&REPO, TOKEN, address).await
}

fn gets(fake: &FakeLore) -> Vec<Vec<u8>> {
    fake.state.lock().unwrap().gets.clone()
}

#[tokio::test]
async fn answers_out_of_order_land_by_address_and_the_call_carries_its_metadata() {
    let fake = FakeLore::default();
    put(
        &fake,
        hash(1),
        FRAGMENTED,
        list(&[(hash(2), 0), (hash(3), 4), (hash(4), 8)]),
        12,
    );
    raw(&fake, hash(2), b"aaaa");
    raw(&fake, hash(3), b"bbbb");
    raw(&fake, hash(4), b"cccc");
    fake.state.lock().unwrap().order = vec![hash(4).to_vec(), hash(2).to_vec(), hash(3).to_vec()];

    assert_eq!(
        read(&fake, hash(1)).await.unwrap(),
        Content::Bytes(b"aaaabbbbcccc".to_vec())
    );
    assert_eq!(
        gets(&fake),
        vec![hash(1).to_vec(), hash(2).to_vec(), hash(3).to_vec(), hash(4).to_vec()]
    );
    let seen = Seen {
        method: "Get",
        partition: Some(REPO.0.to_vec()),
        bearer: Some(format!("Bearer {TOKEN}")),
        resources: Vec::new(),
    };
    assert_eq!(fake.seen(), vec![seen]);
}

#[tokio::test]
async fn a_two_level_blob_reads_its_hole_as_zeros() {
    let fake = FakeLore::default();
    // Root: a list (0..8), a hole (8..12), a leaf (12..16); the list: two leaves.
    put(
        &fake,
        hash(1),
        FRAGMENTED,
        list(&[(hash(2), 0), (HOLE, 8), (hash(5), 12)]),
        16,
    );
    put(&fake, hash(2), FRAGMENTED, list(&[(hash(3), 0), (hash(4), 4)]), 8);
    raw(&fake, hash(3), b"aaaa");
    raw(&fake, hash(4), b"bbbb");
    raw(&fake, hash(5), b"dddd");

    assert_eq!(
        read(&fake, hash(1)).await.unwrap(),
        Content::Bytes(b"aaaabbbb\0\0\0\0dddd".to_vec())
    );
    assert!(!gets(&fake).contains(&HOLE.to_vec()), "a hole is never asked for");
}

#[tokio::test]
async fn lz4_and_zstd_leaves_decode() {
    let first = "lore portal lz4 ".repeat(64).into_bytes();
    let second = vec![b'z'; 64];
    let lz4 = lz4_flex::block::compress(&first);
    // A single-segment frame (a one-byte Frame_Content_Size of 64) holding one last RLE block of 64
    // `z`: block header 64 << 3 | 1 << 1 | 1, little-endian.
    let zstd = vec![0x28, 0xb5, 0x2f, 0xfd, 0b0010_0000, 64, 0x03, 0x02, 0x00, b'z'];
    assert!(
        lz4.len() < first.len() && zstd.len() < second.len(),
        "both leaves are really compressed"
    );
    let fake = FakeLore::default();
    let split = first.len() as u64;
    let size = split + second.len() as u64;
    put(
        &fake,
        hash(1),
        FRAGMENTED,
        list(&[(hash(2), 0), (hash(3), split)]),
        size,
    );
    put(&fake, hash(2), LZ4, lz4, split);
    put(&fake, hash(3), ZSTD, zstd, second.len() as u64);

    assert_eq!(
        read(&fake, hash(1)).await.unwrap(),
        Content::Bytes([first, second].concat())
    );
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

/// Each of [`OBLITERATION`]'s two bits alone: either marks a fragment obliterated.
fn obliteration_bits() -> [u32; 2] {
    let low = OBLITERATION & OBLITERATION.wrapping_neg();
    [low, OBLITERATION ^ low]
}

#[tokio::test]
async fn obliterated_content_cannot_be_previewed() {
    for bit in obliteration_bits() {
        let fake = FakeLore::default();
        put(&fake, hash(1), bit, Vec::new(), 10);
        assert_eq!(
            read(&fake, hash(1)).await.unwrap(),
            Content::CannotPreview { size: 10 },
            "{bit:#b}"
        );

        // Nested, in the shape Lore stores it: the obliteration bit alone, no size, no payload,
        // whether its list placed a leaf (4..14) or a list (14..24) there.
        let fake = FakeLore::default();
        put(
            &fake,
            hash(1),
            FRAGMENTED,
            list(&[(hash(2), 0), (hash(3), 4), (hash(4), 14)]),
            24,
        );
        put(&fake, hash(4), FRAGMENTED, list(&[(hash(5), 14)]), 10);
        raw(&fake, hash(2), b"aaaa");
        put(&fake, hash(3), bit, Vec::new(), 0);
        put(&fake, hash(5), bit, Vec::new(), 0);
        assert_eq!(
            read(&fake, hash(1)).await.unwrap(),
            Content::CannotPreview { size: 24 },
            "{bit:#b}"
        );
    }
}

#[tokio::test]
async fn an_obliterated_fragment_list_cannot_be_previewed() {
    for bit in obliteration_bits() {
        // At the root: neither its (empty) payload nor what a list payload would name is read.
        for payload in [Vec::new(), list(&[(hash(2), 0)])] {
            let fake = FakeLore::default();
            put(&fake, hash(1), FRAGMENTED | bit, payload, 10);
            raw(&fake, hash(2), b"aaaaaaaaaa");
            assert_eq!(
                read(&fake, hash(1)).await.unwrap(),
                Content::CannotPreview { size: 10 },
                "{bit:#b}"
            );
            assert_eq!(
                gets(&fake),
                vec![hash(1).to_vec()],
                "nothing past an obliterated root is asked for"
            );
        }

        // One level down, where the list said a list was: Lore cleared FRAGMENTED and the size.
        let fake = FakeLore::default();
        put(&fake, hash(1), FRAGMENTED, list(&[(hash(2), 0), (hash(3), 4)]), 14);
        put(&fake, hash(3), FRAGMENTED, list(&[(hash(4), 4)]), 10);
        raw(&fake, hash(2), b"aaaa");
        put(&fake, hash(4), bit, Vec::new(), 0);
        assert_eq!(
            read(&fake, hash(1)).await.unwrap(),
            Content::CannotPreview { size: 14 },
            "{bit:#b}"
        );
    }
}

#[tokio::test]
async fn the_cap_stops_a_walk_at_its_root() {
    let fake = FakeLore::default();
    let half = CONTENT_CAP / 2 + 1;
    put(
        &fake,
        hash(1),
        FRAGMENTED,
        list(&[(hash(2), 0), (hash(3), half)]),
        2 * half,
    );
    raw(&fake, hash(2), &vec![b'a'; half as usize]);
    raw(&fake, hash(3), &vec![b'b'; half as usize]);

    assert_eq!(
        read(&fake, hash(1)).await.unwrap(),
        Content::TooLarge { size: 2 * half }
    );
    assert_eq!(gets(&fake), vec![hash(1).to_vec()], "no leaf is asked for");
}

#[tokio::test]
async fn a_leaf_larger_than_its_window_is_refused() {
    let fake = FakeLore::default();
    put(&fake, hash(1), FRAGMENTED, list(&[(hash(2), 0), (hash(3), 4)]), 8);
    raw(&fake, hash(2), b"aaaa");
    put(&fake, hash(3), 0, b"bbbbb".to_vec(), 4);

    match read(&fake, hash(1)).await {
        Err(LoreError::Failed {
            code: Code::DataLoss, ..
        }) => {}
        other => panic!("a lying leaf must be refused, got {other:?}"),
    }
}

#[tokio::test]
async fn a_list_naming_itself_stops_at_lores_depth() {
    let fake = FakeLore::default();
    put(&fake, hash(1), FRAGMENTED, list(&[(hash(1), 0)]), 4);

    match read(&fake, hash(1)).await {
        Err(LoreError::Failed {
            code: Code::DataLoss, ..
        }) => {}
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

#[tokio::test]
async fn a_leaf_decoding_to_another_size_is_refused() {
    let content = "lore portal lz4 ".repeat(64).into_bytes();
    let fake = FakeLore::default();
    put(
        &fake,
        hash(1),
        LZ4,
        lz4_flex::block::compress(&content),
        content.len() as u64 + 1,
    );

    data_loss(read(&fake, hash(1)).await);
}

#[tokio::test]
async fn a_payload_unlike_its_size_payload_is_refused() {
    let fake = FakeLore::default();
    let fragment = Fragment {
        flags: 0,
        size_payload: 3,
        size_content: 4,
    };
    fake.state
        .lock()
        .unwrap()
        .blobs
        .insert(hash(1).to_vec(), (fragment, b"aaaa".to_vec()));

    data_loss(read(&fake, hash(1)).await);
}

#[tokio::test]
async fn a_leaf_refused_in_band_is_not_found() {
    let fake = FakeLore::default();
    put(&fake, hash(1), FRAGMENTED, list(&[(hash(2), 0)]), 4);
    let status = ItemStatus {
        code: Code::PermissionDenied as u32,
        message: "not yours".to_string(),
    };
    let refused = GetResponse {
        status: Some(status),
        fragment: None,
        ..answer(hash(2), b"ctx", b"")
    };
    fake.state.lock().unwrap().answers.insert(hash(2).to_vec(), refused);

    assert!(matches!(read(&fake, hash(1)).await, Err(LoreError::NotFound)));
}

#[tokio::test]
async fn reference_lists_past_their_allowance_stop_the_walk() {
    // The content is the cap; one list of 1700 references to one 1-byte leaf reads 68 000 bytes,
    // past the allowance once the rest of the content is read.
    let references = 1700u64;
    assert!(
        references * 40 > REFERENCE_ALLOWANCE + references,
        "the list alone overruns the allowance"
    );
    let fake = FakeLore::default();
    put(
        &fake,
        hash(1),
        FRAGMENTED,
        list(&[(hash(2), 0), (hash(3), references)]),
        CONTENT_CAP,
    );
    let repeated: Vec<_> = (0..references).map(|offset| (hash(4), offset)).collect();
    put(&fake, hash(2), FRAGMENTED, list(&repeated), references);
    raw(&fake, hash(3), &vec![b'b'; (CONTENT_CAP - references) as usize]);
    raw(&fake, hash(4), b"a");

    data_loss(read(&fake, hash(1)).await);
}

#[tokio::test]
async fn an_answer_in_another_context_is_refused() {
    let fake = FakeLore::default();
    put(&fake, hash(1), FRAGMENTED, list(&[(hash(2), 0)]), 4);
    fake.state
        .lock()
        .unwrap()
        .answers
        .insert(hash(2).to_vec(), answer(hash(2), b"other", b"aaaa"));

    data_loss(read(&fake, hash(1)).await);
}

#[tokio::test]
async fn a_first_answer_that_is_not_the_root_is_refused() {
    let fake = FakeLore::default();
    fake.state
        .lock()
        .unwrap()
        .answers
        .insert(hash(1).to_vec(), answer(hash(2), b"ctx", b"aaaa"));

    data_loss(read(&fake, hash(1)).await);
}

#[tokio::test]
async fn offsets_that_do_not_increase_are_refused() {
    let fake = FakeLore::default();
    // The empty leaf's window 4..4 matches its size, so only the order check refuses it.
    put(
        &fake,
        hash(1),
        FRAGMENTED,
        list(&[(hash(2), 0), (hash(3), 4), (hash(4), 4)]),
        8,
    );
    raw(&fake, hash(2), b"aaaa");
    raw(&fake, hash(3), b"");
    raw(&fake, hash(4), b"cccc");

    data_loss(read(&fake, hash(1)).await);
}

#[tokio::test]
async fn an_offset_past_its_window_is_refused() {
    let fake = FakeLore::default();
    put(&fake, hash(1), FRAGMENTED, list(&[(hash(2), 0)]), 8);
    put(&fake, hash(2), FRAGMENTED, list(&[(hash(3), 0), (hash(4), 10)]), 8);
    raw(&fake, hash(3), &[b'a'; 10]);
    raw(&fake, hash(4), b"b");

    data_loss(read(&fake, hash(1)).await);
}
