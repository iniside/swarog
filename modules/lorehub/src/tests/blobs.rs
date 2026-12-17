//! `Get` over the fake loreserver: one stream, answers in request order, a blob failed alone `None`
//! beside the others. The decoder's own rules are tested in `lorefragment`.

use super::bridge_config::{bridge_vars, config_of};
use super::fake_lore::FakeLore;
use super::token_cache::{token, Mint};
use super::*;
use crate::client::LoreClient;
use crate::token::TokenCache;
use lore_wire::lore::model::v1::Fragment;
use lorefragment::{LZ4, OODLE2};

const REPO: RepositoryId = [7; 16];

fn content() -> Vec<u8> {
    b"message: fix the build, TRK-12 and TRK-7\n".repeat(20)
}

fn fragment(flags: u32, payload: &[u8], size: u64) -> Fragment {
    Fragment {
        flags,
        size_payload: payload.len() as u32,
        size_content: size,
    }
}

pub(super) async fn client_over(fake: &FakeLore) -> LoreClient {
    fake.state.lock().unwrap().accept = Some("t1".into());
    let addr = fake.serve(None).await;
    let config = config_of(&bridge_vars(&format!("http://{addr}"))).unwrap().unwrap();
    LoreClient::new(
        &config,
        Arc::new(TokenCache::new(Mint::answering(vec![token("t1")]), &config)),
    )
    .unwrap()
}

#[tokio::test]
async fn fetch_blobs_reads_one_get_stream_and_answers_in_request_order() {
    let fake = FakeLore::default();
    let plain = b"plain metadata".to_vec();
    let packed = content();
    let lz4 = lz4_flex::block::compress(&packed);
    {
        let mut state = fake.state.lock().unwrap();
        state
            .blobs
            .insert(vec![1; 32], (fragment(0, &plain, plain.len() as u64), plain.clone()));
        state
            .blobs
            .insert(vec![2; 32], (fragment(LZ4, &lz4, packed.len() as u64), lz4.clone()));
        state
            .blobs
            .insert(vec![3; 32], (fragment(OODLE2, b"oo", 9), b"oo".to_vec()));
    }
    let lore = client_over(&fake).await;

    let hashes = [vec![2; 32], vec![4; 32], vec![1; 32], vec![3; 32], vec![2; 32]];
    let blobs = lore.fetch_blobs(&REPO, &hashes).await.unwrap();
    assert_eq!(
        blobs,
        [Some(packed.clone()), None, Some(plain.clone()), None, Some(packed)]
    );
    assert_eq!(lore.fetch_blob(&REPO, &[1; 32]).await.unwrap(), Some(plain));
    assert_eq!(
        lore.fetch_blobs(&REPO, &[]).await.unwrap(),
        Vec::<Option<Vec<u8>>>::new()
    );

    let state = fake.state.lock().unwrap();
    let mut got: Vec<_> = state.got.iter().map(|address| address.hash.to_vec()).collect();
    assert!(
        state.got.iter().all(|address| address.context.is_empty()),
        "an empty addressing context"
    );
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
        state.blobs.insert(
            vec![6; 32],
            (fragment(LZ4, &lz4, content().len() as u64 + 1), lz4.clone()),
        );
        state
            .blobs
            .insert(vec![1; 32], (fragment(0, &plain, plain.len() as u64), plain.clone()));
    }
    let lore = client_over(&fake).await;
    assert_eq!(
        lore.fetch_blob(&REPO, &[5; 32]).await.unwrap(),
        None,
        "a per-item UNAVAILABLE"
    );
    let blobs = lore
        .fetch_blobs(&REPO, &[vec![5; 32], vec![1; 32], vec![6; 32]])
        .await
        .unwrap();
    assert_eq!(
        blobs,
        [None, Some(plain), None],
        "UNAVAILABLE and a corrupt LZ4 blob beside a good one"
    );
}

#[tokio::test]
async fn an_unanswered_blob_is_none_and_an_unasked_answer_is_dropped() {
    let fake = FakeLore::default();
    let plain = b"plain metadata".to_vec();
    let other = b"never asked for".to_vec();
    {
        let mut state = fake.state.lock().unwrap();
        state
            .blobs
            .insert(vec![1; 32], (fragment(0, &plain, plain.len() as u64), plain.clone()));
        state
            .blobs
            .insert(vec![2; 32], (fragment(0, &plain, plain.len() as u64), plain.clone()));
        state
            .blobs
            .insert(vec![9; 32], (fragment(0, &other, other.len() as u64), other.clone()));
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
        state
            .blobs
            .insert(vec![1; 32], (fragment(0, &plain, plain.len() as u64), plain.clone()));
        state
            .blobs
            .insert(vec![2; 32], (fragment(0, &plain, plain.len() as u64), plain.clone()));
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
