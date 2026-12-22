use std::collections::HashMap;
use std::time::Duration;

use lore_wire::lore::model::v1::Address;
use lore_wire::lore::notification::notification_service_client::NotificationServiceClient;
use lore_wire::lore::notification::{event, SubscribeRequest};
use lore_wire::lore::repository::v1::repository_service_client::RepositoryServiceClient;
use lore_wire::lore::repository::v1::{repository_get_request, RepositoryGetRequest};
use lore_wire::lore::revision::v1::revision_service_client::RevisionServiceClient;
use lore_wire::lore::revision::v1::{revision_list_request, RevisionListRequest};
use lore_wire::lore::storage::v1::storage_service_client::StorageServiceClient;
use sha2::{Digest, Sha256};
use tonic::codegen::Bytes;
use tonic::metadata::BinaryMetadataValue;
use tonic::transport::Endpoint;
use tonic::{Code, Request};

use super::{encode_lore_metadata_v1, id, wire_branch, FakeLore, Repo, PARTITION_KEY};

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

async fn start_ephemeral(fake: &FakeLore) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = fake.router();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (format!("http://{addr}"), handle)
}

fn with_partition<T>(message: T, repository: &[u8]) -> Request<T> {
    let mut request = Request::new(message);
    request
        .metadata_mut()
        .insert_bin(PARTITION_KEY, BinaryMetadataValue::from_bytes(repository));
    request
}

#[test]
fn encode_lore_metadata_v1_layout_and_sha256() {
    let message = "feat(tracker): close step 1\n\nFixes TRK-1\nTask: TRK-1";
    let committed_by = "00000000-0000-0000-0000-000000000001";
    let created_by = "00000000-0000-0000-0000-000000000002";
    let ts: u64 = 1_765_630_000_123;

    let (hash, payload) = encode_lore_metadata_v1(message, committed_by, created_by, ts);

    assert_eq!(hash, <[u8; 32]>::from(Sha256::digest(&payload)));
    assert_eq!(u32_at(&payload, 0), 0x6D65_7461, "header magic");
    assert_eq!(u32_at(&payload, 4), 1, "metadata version 1");

    let mut offset = 8usize;
    let mut decoded: Vec<(String, u32, Vec<u8>)> = Vec::new();
    while offset < payload.len() {
        let key_len = u32_at(&payload, offset) as usize;
        let val_len = u32_at(&payload, offset + 4) as usize;
        let tag = u32_at(&payload, offset + 8);
        let key_start = offset + 12;
        let val_start = key_start + key_len;
        let key = std::str::from_utf8(&payload[key_start..val_start]).unwrap().to_owned();
        let val = payload[val_start..val_start + val_len].to_vec();
        decoded.push((key, tag, val));
        offset = val_start + val_len;
    }
    assert_eq!(offset, payload.len());
    assert_eq!(
        decoded,
        vec![
            ("message".to_owned(), 6, message.as_bytes().to_vec()),
            ("committed-by".to_owned(), 6, committed_by.as_bytes().to_vec()),
            ("created-by".to_owned(), 6, created_by.as_bytes().to_vec()),
            ("timestamp".to_owned(), 5, ts.to_le_bytes().to_vec()),
        ]
    );
}

#[tokio::test]
async fn fake_lore_serves_storage_repository_metadata_and_push_notifications() {
    let fake = FakeLore::default();
    let repo_id = id("unit-test-repo");
    let branch_id = id("unit-test-branch");
    let rev = crate::review_checks::revision(1, [&crate::review_checks::NONE, &crate::review_checks::NONE], "u1");
    let (meta_hash, meta_payload) = encode_lore_metadata_v1("Fix ✓", "user-1", "user-1", 42_000);
    let missing_hash = [9u8; 32];

    fake.set(
        &repo_id,
        Repo {
            branches: vec![wire_branch(&branch_id, "main", &rev.0)],
            revisions: vec![rev.clone()],
            revision_metadata: HashMap::from([(rev.0.clone(), meta_hash)]),
            metadata_blobs: HashMap::from([(meta_hash, meta_payload.clone())]),
            default_branch: Some(branch_id.clone()),
            ..Default::default()
        },
    );

    let (url, server) = start_ephemeral(&fake).await;
    let channel = Endpoint::from_shared(url).unwrap().connect().await.unwrap();

    // RepositoryService::repository_get returns default_branch when set, NOT_FOUND otherwise.
    let mut repo_client = RepositoryServiceClient::new(channel.clone());
    let got_repo = repo_client
        .repository_get(with_partition(
            RepositoryGetRequest {
                query: Some(repository_get_request::Query::Id(Bytes::copy_from_slice(&repo_id))),
            },
            &repo_id,
        ))
        .await
        .unwrap()
        .into_inner()
        .repository
        .unwrap();
    assert_eq!(got_repo.default_branch_id.as_ref(), branch_id.as_slice());
    assert_eq!(got_repo.default_branch_name, "main");

    let other_repo = id("unit-test-other");
    let missing_repo = repo_client
        .repository_get(with_partition(
            RepositoryGetRequest {
                query: Some(repository_get_request::Query::Id(Bytes::copy_from_slice(&other_repo))),
            },
            &other_repo,
        ))
        .await
        .unwrap_err();
    assert_eq!(missing_repo.code(), Code::NotFound);

    // RevisionService::revision_list attaches RevisionItem.metadata when present.
    let mut rev_client = RevisionServiceClient::new(channel.clone());
    let listed = rev_client
        .revision_list(with_partition(
            RevisionListRequest {
                start: Some(revision_list_request::Start::Signature(Bytes::copy_from_slice(&rev.0))),
            },
            &repo_id,
        ))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(listed.items.len(), 1);
    assert_eq!(listed.items[0].metadata.as_ref(), meta_hash.as_slice());

    // StorageService::get serves stored metadata_blobs and per-item NOT_FOUND for unknown hashes.
    let mut storage_client = StorageServiceClient::new(channel.clone());
    let req_stream = futures::stream::iter(vec![
        Address {
            hash: Bytes::copy_from_slice(&meta_hash),
            context: Bytes::new(),
        },
        Address {
            hash: Bytes::copy_from_slice(&missing_hash),
            context: Bytes::new(),
        },
    ]);
    let mut resp_stream = storage_client
        .get(with_partition(req_stream, &repo_id))
        .await
        .unwrap()
        .into_inner();
    let first = resp_stream.message().await.unwrap().unwrap();
    assert_eq!(first.status.as_ref().unwrap().code, Code::Ok as u32);
    assert_eq!(first.fragment.unwrap().size_payload, meta_payload.len() as u32);
    assert_eq!(first.payload.as_ref(), meta_payload.as_slice());
    let second = resp_stream.message().await.unwrap().unwrap();
    assert_eq!(second.status.as_ref().unwrap().code, Code::NotFound as u32);

    // NotificationService::subscribe stays idle until notify_push fires, then yields BranchPushed.
    let mut notif_client = NotificationServiceClient::new(channel);
    let mut events = notif_client
        .subscribe(with_partition(
            SubscribeRequest {
                repository: Bytes::copy_from_slice(&repo_id),
            },
            &repo_id,
        ))
        .await
        .unwrap()
        .into_inner();
    assert!(
        tokio::time::timeout(Duration::from_millis(50), events.message())
            .await
            .is_err(),
        "stream must stay idle before notify_push"
    );
    assert!(fake.has_subscriber(&repo_id));
    fake.notify_push(&repo_id, &branch_id, &rev.0, "00000000-0000-0000-0000-000000000099");
    let event = tokio::time::timeout(Duration::from_secs(2), events.message())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(event.repository.as_ref(), repo_id.as_slice());
    match event.event {
        Some(event::Event::BranchPushed(pushed)) => {
            assert_eq!(pushed.branch.as_ref(), branch_id.as_slice());
            assert_eq!(pushed.revision.as_ref(), rev.0.as_slice());
            assert_eq!(pushed.user_id, "00000000-0000-0000-0000-000000000099");
        }
        other => panic!("expected BranchPushed event, got {other:?}"),
    }

    server.abort();
}
