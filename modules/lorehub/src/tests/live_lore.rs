//! `Revisions::archive_branch` and `touched_patterns` against a real loreserver. `#[ignore]`d:
//! `scripts/lore-live-test/loreserver.sh` starts a stock loreserver on throwaway data, pushes the revisions
//! they read and runs them. They pin loreserver's words, which `archive.rs` reads refusals from, and
//! the shape of its diffs, which `touched.rs` reads, so run them when the pinned Lore version changes.

use super::bridge_config::{bridge_vars, config_of};
use super::token_cache::{token, Mint};
use super::*;
use crate::archive::{DEFAULT_BRANCH, NO_ACCESS, PROTECTED};
use crate::bridge::Bridge;
use crate::client::{Answered, LoreClient};
use crate::revisions::{LorehubRevisions, PublicAccess};
use crate::service::to_hex;
use crate::store::Store;
use crate::token::TokenCache;
use lore_wire::lore::model::v1::BranchPoint;
use lore_wire::lore::repository::v1::repository_get_request::Query;
use lore_wire::lore::repository::v1::repository_service_client::RepositoryServiceClient;
use lore_wire::lore::repository::v1::RepositoryGetRequest;
use lore_wire::lore::revision::v1::revision_service_client::RevisionServiceClient;
use lore_wire::lore::revision::v1::BranchCreateRequest;
use lore_wire::urc::lock::lock_service_client::LockServiceClient;
use lore_wire::urc::lock::{LockRequest, Resource};
use lorehubapi::{ArchiveOutcome, ArchiveRefusal, Revisions};
use tonic::codegen::Bytes;
use tonic::metadata::BinaryMetadataValue;
use tonic::transport::{Channel, Endpoint};
use tonic::{Code, Request};

/// A loreserver and the tokens `loreserver.sh` minted for it.
pub(super) struct Live {
    pub(super) url: String,
    /// Holds `read`, `write` and `admin`.
    pub(super) admin: String,
    pub(super) channel: Channel,
}

pub(super) fn var(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is unset: run scripts/lore-live-test/loreserver.sh"))
}

impl Live {
    pub(super) async fn connect() -> Live {
        let url = var("LORE_TEST_URL");
        let channel = Endpoint::from_shared(url.clone()).unwrap().connect().await.unwrap();
        Live {
            url,
            admin: var("LORE_TEST_ADMIN_TOKEN"),
            channel,
        }
    }

    /// The script's repository: its id and its default branch's.
    pub(super) async fn repository(&self) -> (RepositoryId, Bytes) {
        let by_name = RepositoryGetRequest {
            query: Some(Query::Name(var("LORE_TEST_REPOSITORY"))),
        };
        let found = RepositoryServiceClient::new(self.channel.clone())
            .repository_get(self.request(by_name, None))
            .await
            .unwrap();
        let repository = found.into_inner().repository.unwrap();
        (
            RepositoryId::try_from(&repository.id[..]).unwrap(),
            repository.default_branch_id,
        )
    }

    pub(super) fn request<M>(&self, message: M, repository: Option<&RepositoryId>) -> Request<M> {
        let mut request = Request::new(message);
        let bearer = format!("Bearer {}", self.admin).parse().unwrap();
        request.metadata_mut().insert("authorization", bearer);
        if let Some(repository) = repository {
            request.metadata_mut().insert_bin(
                crate::client::PARTITION_KEY,
                BinaryMetadataValue::from_bytes(repository),
            );
        }
        request
    }

    pub(super) fn client(&self) -> LoreClient {
        let config = config_of(&bridge_vars(&self.url)).unwrap().unwrap();
        let tokens = TokenCache::new(Mint::answering(vec![token(&self.admin)]), &config);
        LoreClient::new(&config, Arc::new(tokens)).unwrap()
    }

    fn revisions(&self, bearer: &str, pool: &PgPool, authz: &Arc<FakeAuthz>) -> LorehubRevisions {
        let config = config_of(&bridge_vars(&self.url)).unwrap().unwrap();
        let revisions = LorehubRevisions::default();
        let bridge = Bridge::new(config, Mint::answering(vec![token(bearer)]));
        revisions.wire(Some(Arc::new(bridge))).unwrap();
        let access = PublicAccess {
            store: Store::new(pool.clone()),
            query: authz.clone(),
            public_client: None,
        };
        revisions.wire_access(access).unwrap();
        revisions
    }

    /// Creates branch `id`, or restores it when it is archived, forked from `main` at `head`.
    async fn branch(&self, repository: &RepositoryId, id: [u8; 16], name: &str, main: &[u8], head: &[u8]) {
        let message = BranchCreateRequest {
            id: id.to_vec().into(),
            name: name.into(),
            stack: vec![BranchPoint {
                branch_id: main.to_vec().into(),
                revision_signature: head.to_vec().into(),
            }],
            ..Default::default()
        };
        RevisionServiceClient::new(self.channel.clone())
            .branch_create(self.request(message, Some(repository)))
            .await
            .unwrap();
    }
}

/// loreserver's code and words for a delete it refuses.
async fn refusal(lore: &LoreClient, repository: &RepositoryId, branch: &[u8]) -> (Code, String) {
    let e = lore.delete_branch(repository, branch).await.unwrap_err();
    let answer = e
        .downcast_ref::<Answered>()
        .unwrap_or_else(|| panic!("no answer: {e:#}"));
    (answer.code, answer.message.clone())
}

#[tokio::test]
#[ignore = "needs a real loreserver: scripts/lore-live-test/loreserver.sh starts one and runs this"]
async fn a_real_loreserver_archives_refuses_and_restores() {
    let live = Live::connect().await;
    let (repo, main) = live.repository().await;
    let (pool, _, authz, _) = super::reconcile::bridge().await.expect("a test database");
    let rows = Inserted::new(&pool);
    insert_row(&rows, &repo).await;
    let lore = live.client();
    let head = lore.branch_get(&repo, &main).await.unwrap().unwrap().head;
    let [topic, protected, locked]: [[u8; 16]; 3] = std::array::from_fn(|_| rand::random());
    for (id, name) in [(topic, "topic"), (protected, "protected"), (locked, "locked")] {
        live.branch(&repo, id, name, &main, &head).await;
    }

    let revisions = live.revisions(&live.admin, &pool, &authz);
    let archive = |branch: Vec<u8>, expected: Vec<u8>| {
        revisions.archive_branch(to_hex(&repo), to_hex(&branch), to_hex(&expected))
    };
    let refused = |refusal| ArchiveOutcome::Refused(refusal);

    lore.protect(&repo, &protected, true).await.unwrap();
    assert_eq!(
        refusal(&lore, &repo, &protected).await,
        (Code::FailedPrecondition, PROTECTED.into())
    );
    assert_eq!(
        archive(protected.to_vec(), head.clone()).await.unwrap(),
        refused(ArchiveRefusal::Protected)
    );

    assert_eq!(
        refusal(&lore, &repo, &main).await,
        (Code::FailedPrecondition, DEFAULT_BRANCH.into())
    );
    assert_eq!(
        archive(main.to_vec(), head.clone()).await.unwrap(),
        refused(ArchiveRefusal::DefaultBranch)
    );
    assert_eq!(
        archive(vec![9; 16], head.clone()).await.unwrap(),
        refused(ArchiveRefusal::UnknownBranch)
    );
    assert_eq!(
        archive(topic.to_vec(), vec![1; 32]).await.unwrap(),
        refused(ArchiveRefusal::HeadMoved { head: to_hex(&head) })
    );

    let resource = Resource {
        branch: locked.to_vec().into(),
        hash: vec![5; 32].into(),
        description: "text.txt".into(),
    };
    let message = LockRequest {
        resources: vec![resource],
    };
    LockServiceClient::new(live.channel.clone())
        .lock(live.request(message, Some(&repo)))
        .await
        .unwrap();
    assert_eq!(
        archive(locked.to_vec(), head.clone()).await.unwrap(),
        refused(ArchiveRefusal::Locked)
    );

    let reader = live.revisions(&var("LORE_TEST_READ_TOKEN"), &pool, &authz);
    assert_eq!(
        reader
            .archive_branch(to_hex(&repo), to_hex(&topic), to_hex(&head))
            .await
            .unwrap(),
        refused(ArchiveRefusal::NotSetUp),
        "a client without write: loreserver's words are no longer {NO_ACCESS:?}"
    );

    let (name, at) = ("topic".to_string(), Some(to_hex(&head)));
    let archived = ArchiveOutcome::Archived {
        name: name.clone(),
        head: at.clone(),
    };
    assert_eq!(archive(topic.to_vec(), head.clone()).await.unwrap(), archived);
    assert_eq!(
        archive(topic.to_vec(), head.clone()).await.unwrap(),
        ArchiveOutcome::AlreadyArchived { name, head: at }
    );
    assert!(lore.branch_get(&repo, &topic).await.unwrap().is_none());

    live.branch(&repo, topic, "topic", &main, &head).await;
    let restored = lore.branch_get(&repo, &topic).await.unwrap().unwrap();
    assert_eq!((restored.name.as_str(), &restored.head), ("topic", &head));
    assert_eq!(archive(topic.to_vec(), head).await.unwrap(), archived);
}

/// The script names each head after what was pushed: `FORK` holds the files, `SOURCE` edits a map and
/// `TARGET` a text since, `MERGED` is `SOURCE` with `TARGET` merged in, `TARGET_LATER` edits another text
/// after that, `MOVED` renames `Content` to `content` and deletes `Docs`.
#[tokio::test]
#[ignore = "needs a real loreserver: scripts/lore-live-test/loreserver.sh starts one and runs this"]
async fn a_real_loreserver_tells_what_a_merge_touches() {
    let live = Live::connect().await;
    let (repo, _) = live.repository().await;
    let (pool, _, authz, _) = super::reconcile::bridge().await.expect("a test database");
    let revisions = live.revisions(&live.admin, &pool, &authz);
    let patterns = ["content/maps/", "Docs/", "**/*.umap", "Texts/"];
    let touches = |target: String, source: String| {
        let patterns = patterns.map(String::from).to_vec();
        let asked = revisions.touched_patterns(to_hex(&repo), target, source, patterns);
        async {
            asked
                .await
                .map(|answer| answer.patterns.iter().map(|touch| touch.count).collect::<Vec<_>>())
        }
    };
    let head = |name: &str| var(&format!("LORE_TEST_{name}"));

    let answers = [
        ("a target that did not move", "FORK", "SOURCE", [1, 0, 1, 0]),
        ("a target that moved", "TARGET", "SOURCE", [1, 0, 1, 0]),
        ("a target merged into the source", "TARGET", "MERGED", [1, 0, 1, 0]),
        ("one that moved again after", "TARGET_LATER", "MERGED", [1, 0, 1, 0]),
        ("equal heads", "SOURCE", "SOURCE", [0, 0, 0, 0]),
    ];
    for (what, target, source, counts) in answers {
        assert_eq!(touches(head(target), head(source)).await.unwrap(), counts, "{what}");
    }
    let moved = touches(head("FORK"), head("MOVED")).await.unwrap();
    assert!(moved[0] > 0 && moved[1] > 0 && moved[2] > 0, "{moved:?}");
    assert_eq!(moved[3], 0);

    let unknown = touches(head("FORK"), "ab".repeat(32)).await.unwrap_err();
    assert_eq!(unknown.status, Status::Internal, "{unknown:?}");
}
