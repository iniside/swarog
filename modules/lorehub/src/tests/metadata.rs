//! A revision's commit metadata from its metadata blob: the reference's own stored fragments read
//! through `revision_metadata` over the fake loreserver, the fields a wrong type leaves out, and the
//! blobs the decoder refuses.

use super::blobs::client_over;
use super::fake_lore::FakeLore;
use super::*;
use crate::metadata::{decode, Error, Meta};
use lore_wire::lore::model::v1::Fragment;

const REPO: RepositoryId = [7; 16];

// The stored fragment of one metadata (`timestamp`, a multi-byte UTF-8 `message`, `created-by`,
// `committed-by`, in that order) written by `Metadata::serialize` of lore-revision at reference
// commit ff0e65de98db84c8d258d2739a9335c029aaf0e2 on its in-memory store, and read back with
// `ImmutableStore::get`: once with compression off, once under the default mode (Zstd).
const MESSAGE: &str = "Naprawa: zażółć gęślą jaźń, TRK-12 — 日本語 ✓\n\nZażółć gęślą jaźń: TRK-12, TRK-7 i jeszcze raz zażółć gęślą jaźń.";
const STORED_FLAGS: u32 = 0x110000;
const STORED_SIZE: u64 = 310;
/// The stored `timestamp`, and `created-by` and `committed-by`, of the reference fragment.
const TIMESTAMP: u64 = 0x693d_6030;
const AUTHOR: &str = "Zofia Gęś <zofia@example.com>";
const STORED: &[&str] = &[
    "6174656d0100000009000000080000000500000074696d657374616d7030603d69000000000700000092000000060000",
    "006d6573736167654e6170726177613a207a61c5bcc3b3c582c4872067c499c59b6cc485206a61c5bac5842c2054524b",
    "2d313220e2809420e697a5e69cace8aa9e20e29c930a0a5a61c5bcc3b3c582c4872067c499c59b6cc485206a61c5bac5",
    "843a2054524b2d31322c2054524b2d372069206a65737a637a652072617a207a61c5bcc3b3c582c4872067c499c59b6c",
    "c485206a61c5bac5842e0a0000001f00000006000000637265617465642d62795a6f6669612047c499c59b203c7a6f66",
    "6961406578616d706c652e636f6d3e0c0000001f00000006000000636f6d6d69747465642d62795a6f6669612047c499",
    "c59b203c7a6f666961406578616d706c652e636f6d3e",
];
const ZSTD_FLAGS: u32 = 0x110008;
const ZSTD: &[&str] = &[
    "28b52ffd60360065060052cb2b32604dd301ae2d0ae2ce0fa62f07fc836a06f49173ba94dd4c4e9b7d83dc64dc6051c3",
    "01464112dc41c08681c166ad85023605f1755f1b84be26882dac978213a4812ae83e894baa807822382e6713c07f0792",
    "9b29cb4942aef4694124390e87c669c8480a89d6897874da61c129c1c0b3d0e0a00118d3646ea5199b05323f364a35b6",
    "8b59827232576ab4139b61cbc0d442c8fdfff27fe33fe6ffdfc18300d61b21f78bff2dff33ff35ff2bcd71030900b47a",
    "34ac58c1b4f1a95d28cb8a384205012f90099e176506",
];

fn bytes(hex: &[&str]) -> Vec<u8> {
    let hex = hex.concat();
    (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
        .collect()
}

pub(super) fn blob(entries: &[(&[u8], u32, &[u8])]) -> Vec<u8> {
    let mut blob = [0x6D65_7461u32.to_le_bytes(), 1u32.to_le_bytes()].concat();
    for (key, tag, value) in entries {
        blob.extend((key.len() as u32).to_le_bytes());
        blob.extend((value.len() as u32).to_le_bytes());
        blob.extend(tag.to_le_bytes());
        blob.extend(*key);
        blob.extend(*value);
    }
    blob
}

#[tokio::test]
async fn the_reference_fragments_decode_to_their_metadata_through_get() {
    let stored = bytes(STORED);
    let zstd = bytes(ZSTD);
    assert_eq!(stored.len() as u64, STORED_SIZE);
    assert!(
        zstd.len() < stored.len(),
        "the default mode stored a compressed payload"
    );
    let fake = FakeLore::default();
    {
        let mut state = fake.state.lock().unwrap();
        let fragment = |flags, payload: &[u8]| Fragment {
            flags,
            size_payload: payload.len() as u32,
            size_content: STORED_SIZE,
        };
        state
            .blobs
            .insert(vec![1; 32], (fragment(STORED_FLAGS, &stored), stored.clone()));
        state
            .blobs
            .insert(vec![2; 32], (fragment(ZSTD_FLAGS, &zstd), zstd.clone()));
        let bad = b"not metadata".to_vec();
        state.blobs.insert(
            vec![3; 32],
            (
                Fragment {
                    flags: 0,
                    size_payload: 12,
                    size_content: 12,
                },
                bad,
            ),
        );
    }
    let lore = client_over(&fake).await;

    let hashes = [vec![2; 32], vec![0; 32], vec![1; 32], vec![4; 32], vec![3; 32]];
    let metadata = lore.revision_metadata(&REPO, &hashes).await;
    let expected = Some(Meta {
        message: Some(MESSAGE.to_owned()),
        timestamp: Some(TIMESTAMP),
        created_by: Some(AUTHOR.to_owned()),
        committed_by: Some(AUTHOR.to_owned()),
    });
    let empty = Some(Meta::default());
    assert_eq!(
        metadata,
        [expected.clone(), empty, expected, None, None],
        "Zstd, zero hash, plain, missing, not metadata"
    );
    let state = fake.state.lock().unwrap();
    assert!(
        state.got.iter().all(|address| address.hash.iter().any(|b| *b != 0)),
        "the zero hash is never asked for"
    );
    assert_eq!(state.got.len(), 4);
}

#[tokio::test]
async fn a_stored_blob_with_no_entries_is_empty_metadata() {
    let header = blob(&[]);
    assert_eq!(decode(&header), Ok(None));
    let fake = FakeLore::default();
    let fragment = Fragment {
        flags: 0,
        size_payload: header.len() as u32,
        size_content: header.len() as u64,
    };
    fake.state.lock().unwrap().blobs.insert(vec![5; 32], (fragment, header));
    let lore = client_over(&fake).await;
    assert_eq!(
        lore.revision_metadata(&REPO, &[vec![5; 32]]).await,
        [Some(Meta::default())]
    );
    assert_eq!(fake.state.lock().unwrap().got.len(), 1, "the blob was asked for");
}

#[tokio::test]
async fn a_failed_fetch_gives_no_metadata_for_every_hash() {
    let fake = FakeLore::default();
    fake.state.lock().unwrap().break_after = Some(0);
    let lore = client_over(&fake).await;
    assert_eq!(
        lore.revision_metadata(&REPO, &[vec![1; 32], vec![0; 32]]).await,
        [None, None]
    );
    assert_eq!(lore.revision_metadata(&REPO, &[]).await, Vec::<Option<Meta>>::new());
}

#[test]
fn all_four_keys_decode_and_a_missing_one_is_none() {
    let all = blob(&[
        (b"timestamp", 5, &1_765_630_000_123u64.to_le_bytes()),
        (b"message", 6, "Fix ✓".as_bytes()),
        (b"created-by", 6, b"creator"),
        (b"committed-by", 6, b"committer"),
        (b"branch", 3, &[1; 16]),
    ]);
    let want = Meta {
        message: Some("Fix ✓".into()),
        timestamp: Some(1_765_630_000_123),
        created_by: Some("creator".into()),
        committed_by: Some("committer".into()),
    };
    assert_eq!(decode(&all), Ok(Some(want)));
    let no_author = blob(&[(b"message", 6, b"Fix"), (b"timestamp", 5, &7u64.to_le_bytes())]);
    let want = Meta {
        message: Some("Fix".into()),
        timestamp: Some(7),
        ..Meta::default()
    };
    assert_eq!(decode(&no_author), Ok(Some(want)));
}

#[test]
fn a_wrong_typed_field_is_left_out_and_keeps_the_message() {
    let wrong = blob(&[
        (b"message", 6, b"Fix"),
        (b"created-by", 5, &4242u64.to_le_bytes()),
        (b"committed-by", 6, &[0xC5]),
        (b"timestamp", 6, b"yesterday"),
    ]);
    assert_eq!(
        decode(&wrong),
        Ok(Some(Meta {
            message: Some("Fix".into()),
            ..Meta::default()
        }))
    );
    let short = blob(&[(b"timestamp", 5, &[1, 2, 3, 4])]);
    assert_eq!(
        decode(&short),
        Ok(Some(Meta::default())),
        "a numeric timestamp that is no u64"
    );
}

#[test]
fn a_blob_with_no_message_or_no_entries_has_none() {
    assert_eq!(decode(&[]), Ok(None), "empty metadata");
    assert_eq!(decode(&blob(&[])), Ok(None), "a header alone");
    let who = Meta {
        committed_by: Some("who".into()),
        ..Meta::default()
    };
    assert_eq!(decode(&blob(&[(b"committed-by", 6, b"who")])), Ok(Some(who)));
    assert_eq!(
        decode(&blob(&[(b"messages", 6, b"near miss")])),
        Ok(Some(Meta::default()))
    );
}

#[test]
fn the_first_entry_wins_and_the_chain_is_checked_whole() {
    let two = blob(&[
        (b"message", 6, "pierwszy ✓".as_bytes()),
        (b"committed-by", 6, b"first"),
        (b"message", 6, b"second"),
        (b"committed-by", 6, b"second"),
    ]);
    let want = Meta {
        message: Some("pierwszy ✓".into()),
        committed_by: Some("first".into()),
        ..Meta::default()
    };
    assert_eq!(decode(&two), Ok(Some(want)));
    let mut cut = blob(&[(b"message", 6, b"fine"), (b"committed-by", 6, b"who")]);
    cut.pop();
    assert_eq!(
        decode(&cut),
        Err(Error::Truncated { offset: 8 + 12 + 7 + 4 }),
        "an entry past the end after the message"
    );
}

#[test]
fn a_blob_that_is_not_v1_metadata_is_an_error() {
    let good = blob(&[(b"message", 6, b"fine")]);
    let mut magic = good.clone();
    magic[0] ^= 1;
    assert_eq!(decode(&magic), Err(Error::Header));
    assert_eq!(decode(&good[..7]), Err(Error::Header), "shorter than the header");
    let mut version = good.clone();
    version[4] = 2;
    assert_eq!(decode(&version), Err(Error::Version(2)));
    assert_eq!(
        decode(&good[..8 + 11]),
        Err(Error::Truncated { offset: 8 }),
        "an entry header past the end"
    );
    assert_eq!(
        decode(&good[..good.len() - 1]),
        Err(Error::Truncated { offset: 8 }),
        "a value past the end"
    );
    let mut huge = good.clone();
    huge[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    huge[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(
        decode(&huge),
        Err(Error::Truncated { offset: 8 }),
        "lengths far past the end"
    );
    assert_eq!(
        decode(&blob(&[(b"message", 5, &7u64.to_le_bytes())])),
        Err(Error::MessageType(5))
    );
    assert_eq!(decode(&blob(&[(b"message", 6, &[0xC5])])), Err(Error::MessageUtf8));
}
