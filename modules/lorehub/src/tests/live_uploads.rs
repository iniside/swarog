//! What `docs/reference/lorehub.md` (**Uploading content**) asks of an uploader, done with nothing of Lore's own crates:
//! files stored over gRPC `Put`, compared with the same files stored by the CLI, committed by `lorehub.commitChange` and
//! read back by the CLI. `#[ignore]`d as `live_lore.rs`.

use std::path::{Path, PathBuf};

use super::changes::file;
use super::live_changes::{changes, named, new_branch};
use super::live_lore::{var, Live};
use super::members;
use super::user::{as_user, insert_named};
use super::*;
use fastcdc::v2020::{FastCDC, Normalization};
use lore_wire::lore::model::v1::{Address, Fragment};
use lore_wire::lore::storage::v1::storage_service_client::StorageServiceClient;
use lore_wire::lore::storage::v1::PutRequest;
use lorehubapi::{Changes, CommitState, CreateOutcome, FileAction, FileChange, StoredContent, User};
use tonic::Request;

const KIB: u32 = 1024;

struct Uploader<'a> {
    live: &'a Live,
    repository: RepositoryId,
}

impl Uploader<'_> {
    /// Stores fragments, each its bytes, flags and size of content, and answers only once every one was taken.
    async fn put(&self, file: [u8; 16], fragments: Vec<(Vec<u8>, u32, u64)>) -> Vec<[u8; 32]> {
        let hashes: Vec<[u8; 32]> = fragments.iter().map(|(bytes, ..)| blake3::hash(bytes).into()).collect();
        let requests = fragments.into_iter().zip(hashes.clone());
        let requests = requests.map(move |((bytes, flags, size_content), hash)| PutRequest {
            address: Some(Address {
                hash: hash.to_vec().into(),
                context: file.to_vec().into(),
            }),
            fragment: Some(Fragment {
                flags,
                size_payload: bytes.len() as u32,
                size_content,
            }),
            payload: Some(bytes.into()),
        });
        let mut request = Request::new(futures::stream::iter(requests.collect::<Vec<_>>()));
        let bearer = format!("Bearer {}", var("LORE_TEST_WRITE_TOKEN")).parse().unwrap();
        request.metadata_mut().insert("authorization", bearer);
        let partition = tonic::metadata::BinaryMetadataValue::from_bytes(&self.repository);
        request
            .metadata_mut()
            .insert_bin(crate::client::PARTITION_KEY, partition);
        let mut storage = StorageServiceClient::new(self.live.channel.clone());
        let mut answers = storage.put(request).await.unwrap().into_inner();
        let mut taken = 0;
        while let Some(answer) = answers.message().await.unwrap() {
            let status = answer.status.unwrap_or_default();
            assert_eq!(status.code, 0, "{}", status.message);
            taken += 1;
        }
        assert_eq!(taken, hashes.len());
        hashes
    }

    async fn upload(&self, file: [u8; 16], bytes: &[u8]) -> StoredContent {
        let hash = if bytes.is_empty() {
            [0; 32]
        } else if bytes.len() <= 256 * KIB as usize {
            self.put(file, vec![(bytes.to_vec(), 0, bytes.len() as u64)]).await[0]
        } else {
            let cut = FastCDC::with_level(bytes, 32 * KIB, 64 * KIB, 256 * KIB, Normalization::Level1);
            let cut: Vec<_> = cut.map(|part| (part.offset, part.length)).collect();
            let part = |(at, len): &(usize, usize)| (bytes[*at..at + len].to_vec(), 0, *len as u64);
            let hashes = self.put(file, cut.iter().map(part).collect()).await;
            let entry =
                |(hash, (at, _)): (&[u8; 32], &(usize, usize))| [&hash[..], &(*at as u64).to_le_bytes()].concat();
            let list = hashes.iter().zip(&cut).flat_map(entry).collect();
            self.put(file, vec![(list, 1, bytes.len() as u64)]).await[0]
        };
        StoredContent {
            hash: to_hex(&hash),
            file: to_hex(&file),
            size: bytes.len() as u64,
        }
    }
}

fn lore(directory: &Path, args: &[&str]) {
    let out = std::process::Command::new("lore")
        .args(args)
        .current_dir(directory)
        .output()
        .expect("the lore CLI");
    assert!(out.status.success(), "lore {args:?}: {out:?}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver: scripts/lore-live-test/loreserver.sh starts one and runs this"]
async fn a_real_loreserver_takes_uploads_that_equal_the_clis_own() {
    let live = Live::connect().await;
    let changes = Arc::new(changes(&live));
    let (repository, _) = live.repository().await;
    let uploader = Uploader {
        live: &live,
        repository,
    };
    let work = PathBuf::from(var("LORE_TEST_WORK"));
    let by_cli = std::fs::read_to_string(work.join("uploads")).unwrap();
    let mut uploaded: Vec<(String, Vec<u8>)> = Vec::new();
    let mut files = Vec::new();
    for line in by_cli.lines() {
        let (name, hash) = line.split_once(' ').unwrap();
        let bytes = std::fs::read(work.join("uploaded").join(name)).unwrap();
        let stored = uploader.upload(rand::random(), &bytes).await;
        assert_eq!(stored.hash, hash, "{name}");
        let path = format!("Uploads/{name}");
        files.push(FileChange {
            stored: Some(stored),
            ..file(FileAction::Add, &path, None)
        });
        uploaded.push((path, bytes));
    }
    assert_eq!(uploaded.len(), 6, "{by_cli}");
    files.push(FileChange {
        stored: Some(uploader.upload(rand::random(), b"").await),
        ..file(FileAction::Add, "Uploads/empty.bin", None)
    });
    uploaded.push(("Uploads/empty.bin".into(), Vec::new()));
    files.push(file(FileAction::Replace, "Texts/one.txt", Some(b"beside uploads\n")));
    uploaded.push(("Texts/one.txt".into(), b"beside uploads\n".to_vec()));

    let (fork, head) = named(&live, &repository, "fork").await;
    let topic = new_branch(&repository, "browser-uploads", &fork, &head);
    let made = changes.create_branch(topic.clone()).await.unwrap();
    assert!(matches!(made, CreateOutcome::Created { .. }), "{made:?}");
    let mut t = members::ops(&[]).await.expect("a test database");
    insert_named(&t.rows, &repository, "games/live-uploads").await;
    t.authz.grant_on("writer", &repository, "developer");
    t.user.merges = changes;
    let commit = t.user.commit_change(
        as_user("writer"),
        to_hex(&repository),
        topic.branch.clone(),
        head,
        "Upload".into(),
        files,
        var("LORE_TEST_WRITE_TOKEN"),
    );
    let answer = commit.await.unwrap();
    assert_eq!(answer.state, CommitState::Committed, "{answer:?}");

    let copy = work.join("repo");
    lore(&copy, &["branch", "switch", "browser-uploads"]);
    for (path, bytes) in uploaded {
        assert!(std::fs::read(copy.join(&path)).unwrap() == bytes, "{path}");
    }
}
