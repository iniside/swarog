//! The Lore client against the in-process fake loreserver: the list, branch and tree reads with
//! their metadata on every call, the D6 mapping of loreserver's refusals, the request bound on a
//! stalled server, the lookup's scan time under a short request bound, TLS through the configured
//! CA, and the session binding (the login token for the gateway's list, which loreserver's own list
//! refuses, the exchanged token for a repository, no call for a repository the user may not read).
//! The lock calls: the resource Lore's CLI builds, a release of the resource `Query` answered, a
//! branch name resolved through `BranchGet` by name, and "mine" ignoring the owner id's case. The history
//! calls' own behaviour is in `history::tests`.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lore_wire::lore::model::v1::{Address, Branch, BranchPoint, Fragment, Repository, RevisionIdentifier};
use lore_wire::lore::thin_client::v1::revision_tree_request::Query as TreeAt;
use lore_wire::lore::thin_client::v1::revision_tree_response::Payload;
use lore_wire::lore::thin_client::v1::{
    DiffPartition, NodeType, Revision, RevisionTreeHeader, RevisionTreeResponse, TreeNode, TreeRevision,
};
use lore_wire::urc::lock::{Lock as LoreLock, QueryRequest, Resource};
use tonic::codegen::Bytes;
use tonic::Code;
use url::Url;

use super::browse::{repositories, BrowseError, Repo};
use super::content::Content;
use super::fake_lore::{FakeLore, Seen};
use super::history::{HistoryQuery, RevisionRef};
use super::linked::Link;
use super::{BranchQuery, Lookup, Lore, LoreError, RepositoryId, TreeEntry, TreeQuery, LISTING_CAP};
use crate::auth::Timeouts;
use crate::config;
use crate::fake_gateway::FakeGateway;
use crate::fake_issuer::{FakeIssuer, HANDLE, REPO_DENIED, USER_ID};
use crate::session::{random_token, Login, Session};
use crate::Portal;

const REPO_HEX: &str = "0123456789abcdef0123456789abcdef";
const REPO: RepositoryId = RepositoryId([
    0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef,
]);
const TOKEN: &str = "repo-token";

fn http(addr: SocketAddr) -> Url {
    Url::parse(&format!("http://{addr}")).unwrap()
}

/// A tree query of the root level of a pushed revision.
fn pinned() -> TreeQuery {
    TreeQuery {
        revision: Bytes::from_static(&[1; 32]),
        ..Default::default()
    }
}

fn lore_at(addr: SocketAddr) -> Lore {
    Lore::new(&http(addr), None, Timeouts::DEFAULT).unwrap()
}

fn branch(id: &[u8], name: &str) -> Branch {
    Branch {
        id: Bytes::copy_from_slice(id),
        name: name.to_string(),
        latest: Bytes::from_static(b"tip-signature"),
        stack: vec![BranchPoint {
            branch_id: Bytes::from_static(b"root"),
            revision_signature: Bytes::new(),
        }],
        ..Default::default()
    }
}

/// A fake holding one repository, branches `main` and `feature`, and a tree of one folder and
/// one file whose last revision is the tree's revision 0.
fn stocked() -> FakeLore {
    let fake = FakeLore::default();
    let mut state = fake.state.lock().unwrap();
    state.repositories = vec![
        Repository {
            id: Bytes::copy_from_slice(&REPO.0),
            name: "game".to_string(),
            description: "the game".to_string(),
            default_branch_name: "main".to_string(),
            ..Default::default()
        },
        Repository {
            id: Bytes::from_static(b"short"),
            name: "broken".to_string(),
            ..Default::default()
        },
    ];
    state.public = state.repositories.clone();
    state.branches = vec![branch(b"main-id", "main"), branch(b"feature-id", "feature")];
    let identifier = RevisionIdentifier {
        branch_id: Bytes::from_static(b"main-id"),
        number: 7,
    };
    let node = |path: &str, node_type: NodeType, size: u64| TreeNode {
        path: path.to_string(),
        node_type: node_type as i32,
        address: Some(Address {
            hash: Bytes::from_static(&[7; 32]),
            context: Bytes::new(),
        }),
        size,
        last_revision_index: 0,
        ..Default::default()
    };
    let revision = Revision {
        signature: Bytes::from_static(b"rev-7"),
        identifier: Some(identifier.clone()),
        commit_message: "add the readme".to_string(),
        ..Default::default()
    };
    state.tree = vec![
        RevisionTreeResponse {
            payload: Some(Payload::Header(RevisionTreeHeader {
                identifier: Some(identifier),
                signature: Bytes::from_static(b"rev-7"),
                last_revision_included: true,
            })),
        },
        RevisionTreeResponse {
            payload: Some(Payload::Revision(TreeRevision {
                index: 0,
                revision: Some(Box::new(revision)),
                link_repository_index: 0,
            })),
        },
        RevisionTreeResponse {
            payload: Some(Payload::Node(node("docs", NodeType::Directory, 12))),
        },
        RevisionTreeResponse {
            payload: Some(Payload::Node(node("docs/README.md", NodeType::File, 12))),
        },
    ];
    drop(state);
    fake
}

fn seen(method: &'static str, partition: Option<&RepositoryId>, bearer: &str) -> Seen {
    Seen {
        method,
        partition: partition.map(|id| id.0.to_vec()),
        bearer: Some(format!("Bearer {bearer}")),
        resources: Vec::new(),
    }
}

#[test]
fn a_repository_id_is_32_lowercase_hex_digits() {
    assert_eq!(RepositoryId::parse(REPO_HEX), Some(REPO));
    assert_eq!(REPO.hex(), REPO_HEX);
    for bad in [
        "0123456789ABCDEF0123456789ABCDEF",
        "0123456789abcdef",
        "0123456789abcdef0123456789abcdeg",
        "",
    ] {
        assert_eq!(RepositoryId::parse(bad), None, "{bad}");
    }
}

#[tokio::test]
async fn a_branch_get_answer_with_no_branch_is_a_failure_not_a_not_found() {
    let fake = stocked();
    fake.state.lock().unwrap().hollow = Some("BranchGet");
    let lore = lore_at(fake.serve(None).await);
    let hollow = lore
        .branch(&REPO, TOKEN, BranchQuery::Name("feature".to_string()))
        .await;
    assert!(matches!(hollow, Err(LoreError::Failed { .. })), "{hollow:?}");
}

#[tokio::test]
async fn branches_a_branch_and_a_tree_each_carry_the_repository_and_its_token() {
    let fake = stocked();
    let lore = lore_at(fake.serve(None).await);

    let branches = lore.branches(&REPO, TOKEN).await.unwrap().entries;
    assert_eq!(
        branches.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(),
        ["main", "feature"]
    );
    assert_eq!(
        branches[0].stack[0].branch_id,
        Bytes::from_static(b"root"),
        "the fork point arrives"
    );

    let by_name = lore
        .branch(&REPO, TOKEN, BranchQuery::Name("feature".to_string()))
        .await
        .unwrap();
    assert_eq!(by_name.id, Bytes::from_static(b"feature-id"));
    let by_id = lore
        .branch(&REPO, TOKEN, BranchQuery::Id(Bytes::from_static(b"main-id")))
        .await
        .unwrap();
    assert_eq!(by_id.name, "main");
    let missing = lore.branch(&REPO, TOKEN, BranchQuery::Name("gone".to_string())).await;
    assert!(matches!(missing, Err(LoreError::NotFound)), "{missing:?}");

    let query = TreeQuery {
        revision: Bytes::from_static(b"rev-7"),
        path_prefix: Some("docs".to_string()),
        last_revision: true,
    };
    let tree = lore.tree(&REPO, TOKEN, query).await.unwrap();
    let paths: Vec<_> = tree
        .listing
        .entries
        .iter()
        .map(|entry| match entry {
            TreeEntry::Node(n) => (n.path.as_str(), n.node_type()),
            TreeEntry::Link(link) => panic!("no link here: {link:?}"),
        })
        .collect();
    assert_eq!(
        paths,
        [("docs", NodeType::Directory), ("docs/README.md", NodeType::File)]
    );
    assert_eq!(
        tree.revisions[0].revision.as_ref().unwrap().commit_message,
        "add the readme"
    );

    let expected: Vec<_> = ["BranchList", "BranchGet", "BranchGet", "BranchGet", "RevisionTree"]
        .into_iter()
        .map(|method| seen(method, Some(&REPO), TOKEN))
        .collect();
    assert_eq!(fake.seen(), expected);
    let asked = fake.state.lock().unwrap().trees[0].clone();
    assert_eq!(asked.path_prefix.as_deref(), Some("docs"));
    assert_eq!(asked.max_depth, Some(1), "one folder level per request");
    assert_eq!(
        asked.query,
        Some(TreeAt::Signature(Bytes::from_static(b"rev-7"))),
        "the revision itself, never a tip"
    );
}

const LINKED: RepositoryId = RepositoryId([9; 16]);

fn tree_answer(payload: Payload) -> RevisionTreeResponse {
    RevisionTreeResponse { payload: Some(payload) }
}

fn tree_node(path: &str, node_type: NodeType, link_repository_index: u32) -> TreeNode {
    let address = Address {
        hash: Bytes::from_static(&[3; 32]),
        context: Bytes::new(),
    };
    TreeNode {
        path: path.to_string(),
        node_type: node_type as i32,
        address: Some(address),
        link_repository_index,
        ..Default::default()
    }
}

#[tokio::test]
async fn a_link_mount_is_a_link_and_nothing_of_a_linked_repository_is_kept_or_read() {
    let fake = FakeLore::default();
    let announce = |index, bytes: &[u8]| {
        tree_answer(Payload::Partition(DiffPartition {
            index,
            link_partition: Bytes::copy_from_slice(bytes),
        }))
    };
    let mut tracked = tree_node("lib", NodeType::Link, 1);
    tracked.tracking = true;
    let linked_revision = TreeRevision {
        index: 1,
        revision: Some(Box::default()),
        link_repository_index: 1,
    };
    fake.state.lock().unwrap().tree = vec![
        announce(1, &LINKED.0),
        tree_answer(Payload::Node(tracked)),
        tree_answer(Payload::Revision(linked_revision)),
        tree_answer(Payload::Node(tree_node("lib/inner.txt", NodeType::File, 1))),
        tree_answer(Payload::Node(tree_node("lib/deep", NodeType::Directory, 1))),
        announce(2, b"no id"),
        tree_answer(Payload::Node(tree_node("art", NodeType::Link, 2))),
        tree_answer(Payload::Node(tree_node("docs", NodeType::Directory, 0))),
    ];
    let lore = lore_at(fake.serve(None).await);

    let tree = lore.tree(&REPO, TOKEN, pinned()).await.unwrap();
    let lib = Link {
        path: "lib".to_string(),
        repository: Some(LINKED),
        tracking: true,
    };
    let art = Link {
        path: "art".to_string(),
        repository: None,
        tracking: false,
    };
    let docs = tree_node("docs", NodeType::Directory, 0);
    assert_eq!(
        tree.listing.entries,
        vec![TreeEntry::Link(lib), TreeEntry::Link(art), TreeEntry::Node(docs)]
    );
    assert!(tree.revisions.is_empty(), "a linked repository's revision is dropped");
    assert_eq!(
        fake.seen(),
        vec![seen("RevisionTree", Some(&REPO), TOKEN)],
        "no call names a linked partition"
    );
}

#[tokio::test]
async fn only_a_mount_of_the_browsed_repository_is_a_link_and_no_linked_node_is_kept_or_found() {
    let fake = FakeLore::default();
    let announce = |index, bytes: &[u8]| {
        tree_answer(Payload::Partition(DiffPartition {
            index,
            link_partition: Bytes::copy_from_slice(bytes),
        }))
    };
    fake.state.lock().unwrap().tree = vec![
        announce(1, &LINKED.0),
        announce(2, &[8; 16]),
        tree_answer(Payload::Node(tree_node("lib", NodeType::Link, 1))),
        // A link of the linked repository, mounted in it: nested, so never shown (D12 Q19).
        tree_answer(Payload::Node(tree_node("lib/vendor", NodeType::Link, 2))),
        // A node of the linked repository, judged by its index.
        tree_answer(Payload::Node(tree_node("lib/README.md", NodeType::File, 1))),
        // A mount at index 0 names no announced repository: the view's "linked from another" note.
        tree_answer(Payload::Node(tree_node("zero", NodeType::Link, 0))),
        tree_answer(Payload::Node(tree_node("library", NodeType::Directory, 0))),
    ];
    let lore = lore_at(fake.serve(None).await);

    let tree = lore.tree(&REPO, TOKEN, pinned()).await.unwrap();
    let lib = Link {
        path: "lib".to_string(),
        repository: Some(LINKED),
        tracking: false,
    };
    let zero = Link {
        path: "zero".to_string(),
        repository: None,
        tracking: false,
    };
    let library = tree_node("library", NodeType::Directory, 0);
    let expected = vec![TreeEntry::Link(lib), TreeEntry::Link(zero), TreeEntry::Node(library)];
    assert_eq!(tree.listing.entries, expected);

    let readme = lore
        .find(&REPO, TOKEN, pinned(), |node| node.path.ends_with("README.md"))
        .await;
    assert!(matches!(readme, Ok(Lookup::Missing)), "{readme:?}");
}

#[tokio::test]
async fn every_listing_keeps_the_cap_whole_and_cuts_one_more() {
    let fake = FakeLore::default();
    let lore = lore_at(fake.serve(None).await);
    for count in [LISTING_CAP, LISTING_CAP + 1] {
        let cut = count > LISTING_CAP;
        {
            let mut state = fake.state.lock().unwrap();
            state.branches = (0..count).map(|i| branch(b"id", &format!("b{i}"))).collect();
            // A linked repository's nodes count for nothing.
            state.tree = vec![tree_answer(Payload::Node(tree_node("lib/x", NodeType::File, 1)))];
            let own = (0..count).map(|i| tree_answer(Payload::Node(tree_node(&format!("f{i}"), NodeType::File, 0))));
            state.tree.extend(own);
        }

        let branches = lore.branches(&REPO, TOKEN).await.unwrap();
        assert_eq!(
            (branches.entries.len(), branches.cut),
            (LISTING_CAP, cut),
            "branches of {count}"
        );
        assert_eq!(branches.entries.last().unwrap().name, format!("b{}", LISTING_CAP - 1));
        let tree = lore.tree(&REPO, TOKEN, pinned()).await.unwrap().listing;
        assert_eq!(
            (tree.entries.len(), tree.cut),
            (LISTING_CAP, cut),
            "a tree level of {count}"
        );
    }
}

#[tokio::test]
async fn permission_denied_and_not_found_are_not_found_and_unavailable_is_the_retry_page() {
    let fake = stocked();
    let lore = lore_at(fake.serve(None).await);
    for (code, page) in [
        (Code::PermissionDenied, "not found"),
        (Code::NotFound, "not found"),
        (Code::Unavailable, "retry"),
        (Code::DeadlineExceeded, "retry"),
        (Code::Internal, "failed"),
        (Code::Unauthenticated, "failed"),
    ] {
        fake.state.lock().unwrap().refuse = Some(code);
        let answers = [
            lore.branches(&REPO, TOKEN).await.map(drop),
            lore.branch(&REPO, TOKEN, BranchQuery::Name("main".to_string()))
                .await
                .map(drop),
            lore.tree(&REPO, TOKEN, pinned()).await.map(drop),
            lore.revision(&REPO, TOKEN, RevisionRef::Signature(Bytes::from_static(b"rev-7")))
                .await
                .map(drop),
            lore.diff(
                &REPO,
                TOKEN,
                RevisionRef::Signature(Bytes::new()),
                RevisionRef::Signature(Bytes::new()),
            )
            .await
            .map(drop),
            lore.history(&REPO, TOKEN, HistoryQuery::default()).await.map(drop),
        ];
        for answer in answers {
            let shown = match BrowseError::from(answer.expect_err("refused")) {
                BrowseError::NotFound => "not found",
                BrowseError::Unavailable(_) => "retry",
                BrowseError::Failed(_) => "failed",
                BrowseError::PastCut => "past the cut",
            };
            assert_eq!(shown, page, "{code:?}");
        }
    }
}

#[tokio::test]
async fn a_stalled_server_times_out_into_the_retry_page() {
    let fake = stocked();
    fake.state.lock().unwrap().stall = true;
    let addr = fake.serve(None).await;
    let timeouts = Timeouts {
        connect: Duration::from_secs(10),
        request: Duration::from_millis(300),
    };
    let lore = Lore::new(&http(addr), None, timeouts).unwrap();

    // The server never answers, so the bound is the only way the call ends.
    let answer = tokio::time::timeout(Duration::from_secs(30), lore.branches(&REPO, TOKEN))
        .await
        .expect("bounded");
    let error = answer.expect_err("stalled");
    assert!(matches!(error, LoreError::Timeout), "{error:?}");
    assert!(matches!(BrowseError::from(error), BrowseError::Unavailable(_)));
    // A lookup never answered runs into the same bound, never into a folder too large.
    let answer = tokio::time::timeout(Duration::from_secs(30), big_lookup(&lore))
        .await
        .expect("bounded");
    let error = answer.expect_err("stalled");
    assert!(matches!(error, LoreError::Timeout), "{error:?}");
}

/// The lookup of a missing file in the level `big`, whose one node is `big/a.txt`.
fn big_lookup(lore: &Lore) -> impl Future<Output = Result<Lookup, LoreError>> + '_ {
    let query = TreeQuery {
        revision: Bytes::from_static(b"rev-1"),
        path_prefix: Some("big".to_string()),
        last_revision: false,
    };
    lore.find(&REPO, TOKEN, query, |node| node.path == "big/gone.txt")
}

/// A fake whose level `big` holds one node, `big/a.txt`.
fn big_level() -> FakeLore {
    let fake = FakeLore::default();
    fake.state.lock().unwrap().tree = vec![tree_answer(Payload::Node(tree_node("big/a.txt", NodeType::File, 0)))];
    fake
}

#[tokio::test]
async fn under_a_short_request_bound_a_lookup_scans_for_half_of_it_and_says_too_large() {
    let fake = big_level();
    fake.state.lock().unwrap().endless_tree = true;
    let addr = fake.serve(None).await;
    let timeouts = Timeouts {
        connect: Duration::from_secs(10),
        request: Duration::from_secs(2),
    };
    let lore = Lore::new(&http(addr), None, timeouts).unwrap();

    // The stream sends the level and then nothing, never ending; once it has sent the level the
    // clock is paused, so it jumps to the lookup's deadline instead of a real wait.
    let drained = async {
        while !fake.state.lock().unwrap().drained.contains(&0) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::pause();
        tokio::time::Instant::now()
    };
    let (answer, paused) = tokio::join!(big_lookup(&lore), drained);
    assert!(matches!(answer, Ok(Lookup::TooLarge)), "{answer:?}");
    // The scan's 5 s is cut to half the 2 s bound and counted from the answer, which came before the
    // pause, so it ends within 1 s of paused time. Unhalved, the request bound would cut the scan.
    let took = paused.elapsed();
    assert!(took <= Duration::from_secs(1), "{took:?}");
}

#[tokio::test]
async fn a_lookup_answered_after_its_scan_time_still_reads_the_level() {
    let fake = big_level();
    // Answered past the 2 s scan time, then the level takes another 200 ms.
    fake.state.lock().unwrap().late_tree = Some((Duration::from_millis(2500), Duration::from_millis(200)));
    let addr = fake.serve(None).await;
    let timeouts = Timeouts {
        connect: Duration::from_secs(10),
        request: Duration::from_secs(4),
    };
    let lore = Lore::new(&http(addr), None, timeouts).unwrap();

    // A scan counted from the call instead of the answer would be over before the level came.
    let answer = tokio::time::timeout(Duration::from_secs(30), big_lookup(&lore))
        .await
        .expect("bounded");
    assert!(matches!(answer, Ok(Lookup::Missing)), "{answer:?}");
}

#[tokio::test]
async fn a_lookup_answered_too_late_to_scan_is_the_retry_page_not_a_folder_too_large() {
    let fake = big_level();
    {
        let mut state = fake.state.lock().unwrap();
        state.endless_tree = true;
        // Answered 1.5 s into the 2 s bound, so the request bound cuts the 1 s scan to its last 0.5 s.
        state.late_tree = Some((Duration::from_millis(1500), Duration::ZERO));
    }
    let addr = fake.serve(None).await;
    let timeouts = Timeouts {
        connect: Duration::from_secs(10),
        request: Duration::from_secs(2),
    };
    let lore = Lore::new(&http(addr), None, timeouts).unwrap();

    let answer = tokio::time::timeout(Duration::from_secs(30), big_lookup(&lore))
        .await
        .expect("bounded");
    let error = answer.expect_err("the scan was cut by the request bound");
    assert!(matches!(error, LoreError::Unavailable(_)), "{error:?}");
    assert!(matches!(BrowseError::from(error), BrowseError::Unavailable(_)));
}

#[tokio::test]
async fn a_server_that_is_down_is_the_retry_page() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let answer = tokio::time::timeout(Duration::from_secs(30), lore_at(addr).branches(&REPO, TOKEN))
        .await
        .expect("bounded");
    let error = answer.expect_err("nobody listens");
    assert!(matches!(BrowseError::from(error), BrowseError::Unavailable(_)));
}

#[tokio::test]
async fn a_dial_that_times_out_is_the_retry_page() {
    // Accepts and never reads, so the TLS handshake stalls past the connect bound.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let held = tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            open.push(socket);
        }
    });
    let (ca, _) = tls_pair();
    let ca_file = std::env::temp_dir().join(format!("portal-lore-ca-{}.pem", random_token()));
    std::fs::write(&ca_file, ca).unwrap();
    let url = Url::parse(&format!("https://{addr}")).unwrap();
    let timeouts = Timeouts {
        connect: Duration::from_millis(200),
        request: Duration::from_secs(10),
    };
    let lore = Lore::new(&url, Some(&ca_file), timeouts).unwrap();

    let answer = tokio::time::timeout(Duration::from_secs(30), lore.branches(&REPO, TOKEN))
        .await
        .expect("bounded");
    let _ = std::fs::remove_file(&ca_file);
    held.abort();
    let error = answer.expect_err("the handshake never finishes");
    assert!(matches!(error, LoreError::Unavailable(_)), "{error:?}");
    assert!(matches!(BrowseError::from(error), BrowseError::Unavailable(_)));
}

/// A test CA, and a server config for `127.0.0.1` with a leaf it signed, offering ALPN `h2`.
fn tls_pair() -> (String, Arc<rustls::ServerConfig>) {
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let key = rcgen::KeyPair::generate().unwrap();
    let mut params = rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()]).unwrap();
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let leaf = params.signed_by(&key, &ca, &ca_key).unwrap();
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into());
    let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![leaf.der().clone()], key)
        .unwrap();
    config.alpn_protocols = vec![b"h2".to_vec()];
    (ca.pem(), Arc::new(config))
}

#[tokio::test]
async fn https_is_verified_against_the_configured_ca() {
    let (ca, server) = tls_pair();
    let (other_ca, _) = tls_pair();
    let fake = stocked();
    let addr = fake.serve(Some(server)).await;
    let url = Url::parse(&format!("https://{addr}")).unwrap();
    let dir = std::env::temp_dir();
    let trusted = dir.join(format!("portal-lore-ca-{}.pem", random_token()));
    let untrusted = dir.join(format!("portal-lore-ca-{}.pem", random_token()));
    std::fs::write(&trusted, ca).unwrap();
    std::fs::write(&untrusted, other_ca).unwrap();

    let read = Lore::new(&url, Some(&trusted), Timeouts::DEFAULT)
        .unwrap()
        .branches(&REPO, TOKEN)
        .await;
    let refused = Lore::new(&url, Some(&untrusted), Timeouts::DEFAULT)
        .unwrap()
        .branches(&REPO, TOKEN)
        .await;
    let _ = std::fs::remove_file(&trusted);
    let _ = std::fs::remove_file(&untrusted);
    assert_eq!(read.unwrap().entries.len(), 2);
    assert!(refused.is_err(), "a server the CA did not sign is refused");
    assert_eq!(fake.seen().len(), 1, "the refused handshake made no call");
}

#[tokio::test]
async fn a_ca_file_with_no_certificate_fails_startup() {
    let path = std::env::temp_dir().join(format!("portal-lore-ca-{}.pem", random_token()));
    std::fs::write(&path, "not a certificate").unwrap();
    let url = Url::parse("https://lore.example:41337").unwrap();
    let built = Lore::new(&url, Some(&path), Timeouts::DEFAULT);
    let _ = std::fs::remove_file(&path);
    assert!(built.is_err());
}

/// A portal whose issuer is `issuer` and whose loreserver is `fake`, served with a fake gateway over
/// it, a session signed in there and that gateway.
async fn signed_in(issuer: &FakeIssuer, fake: &FakeLore) -> (Portal, Arc<Session>, FakeGateway) {
    let gateway = FakeGateway::over(fake);
    let mut vars = crate::tests::complete();
    vars.insert(config::ISSUER, issuer.issuer.to_string());
    vars.insert(config::LORE_GRPC_URL, http(fake.serve(None).await).to_string());
    vars.insert(config::GATEWAY_URL, format!("http://{}", gateway.serve().await));
    let portal = Portal::new(crate::tests::load(&vars).unwrap(), Timeouts::DEFAULT).unwrap();
    let login = Login {
        access_token: issuer.mint_login(),
        refresh_token: None,
        expires: Instant::now() + Duration::from_secs(900),
    };
    (
        portal,
        Session::new(USER_ID.to_string(), HANDLE.to_string(), login),
        gateway,
    )
}

#[tokio::test]
async fn a_session_lists_with_its_login_token_and_reads_a_repository_with_its_exchanged_token() {
    let issuer = FakeIssuer::start().await;
    let fake = stocked();
    let readme = Fragment {
        flags: 0,
        size_payload: 6,
        size_content: 6,
    };
    fake.state
        .lock()
        .unwrap()
        .blobs
        .insert(vec![7; 32], (readme, b"# game".to_vec()));
    let tip = lore_wire::urc::model::Revision {
        id: Bytes::from_static(b"tip-signature"),
        ..Default::default()
    };
    fake.state.lock().unwrap().graph.insert(b"tip-signature".to_vec(), tip);
    fake.state.lock().unwrap().revision = Some(Revision::default());
    let (portal, session, gateway) = signed_in(&issuer, &fake).await;
    let login = session.login.lock().await.access_token.clone();

    let listed = repositories(&portal, Some(&*session)).await.unwrap();
    assert_eq!(listed.listing.entries[0].id, REPO);
    let repo = Repo::open(&portal, Some(&*session), REPO, Instant::now())
        .await
        .unwrap();
    repo.branches().await.unwrap();
    repo.branch(BranchQuery::Name("main".to_string())).await.unwrap();
    repo.tree(pinned()).await.unwrap();
    let readme = Address {
        hash: Bytes::from_static(&[7; 32]),
        context: Bytes::new(),
    };
    assert_eq!(repo.content(readme).await.unwrap(), Content::Bytes(b"# game".to_vec()));
    let rev = || RevisionRef::Signature(Bytes::from_static(b"tip-signature"));
    repo.revision(rev()).await.unwrap();
    repo.diff(rev(), rev()).await.unwrap();
    repo.history(HistoryQuery {
        branch: Some(Bytes::from_static(b"main-id")),
        ..Default::default()
    })
    .await
    .unwrap();
    let main = branch(b"main-id", "main");
    let mut feature = branch(b"feature-id", "feature");
    feature.stack[0].branch_id = main.id.clone();
    repo.divergence(&feature, &main).await.unwrap();

    let exchanged = session.exchanged.lock().unwrap()[REPO_HEX].token.clone();
    assert_ne!(exchanged, login);
    let listed = gateway.calls();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].bearer.as_deref(), Some(format!("Bearer {login}").as_str()));
    let expected = vec![
        seen("BranchList", Some(&REPO), &exchanged),
        seen("BranchGet", Some(&REPO), &exchanged),
        seen("RevisionTree", Some(&REPO), &exchanged),
        seen("Get", Some(&REPO), &exchanged),
        seen("RevisionInfo", Some(&REPO), &exchanged),
        seen("RevisionDiff", Some(&REPO), &exchanged),
        seen("BranchRevisionList", Some(&REPO), &exchanged),
        seen("BranchRevisionList", Some(&REPO), &exchanged),
        seen("BranchRevisionList", Some(&REPO), &exchanged),
    ];
    assert_eq!(fake.seen(), expected);
    assert_eq!(issuer.exchanges(), 1);
}

#[tokio::test]
async fn a_repository_the_user_may_not_read_is_not_found_and_loreserver_is_never_asked() {
    let issuer = FakeIssuer::start().await;
    let fake = stocked();
    let (portal, session, _gateway) = signed_in(&issuer, &fake).await;
    let denied = RepositoryId::parse(REPO_DENIED).unwrap();

    let opened = Repo::open(&portal, Some(&*session), denied, Instant::now()).await;
    assert!(matches!(opened, Err(BrowseError::NotFound)));
    assert_eq!(fake.seen(), vec![]);
}

/// A lock on `path` of the branch with id `branch`, held by `owner`, as loreserver keeps it.
fn held(branch: &'static [u8], hash: [u8; 32], path: &str, owner: &str) -> LoreLock {
    let resource = Resource {
        branch: Bytes::from_static(branch),
        hash: Bytes::copy_from_slice(&hash),
        description: path.to_string(),
    };
    LoreLock {
        resource: Some(resource),
        owner: owner.to_string(),
        locked_at: None,
    }
}

#[tokio::test]
async fn a_lock_sends_the_blake3_hash_of_the_path_and_the_path_as_its_description() {
    let fake = stocked();
    fake.state.lock().unwrap().lock_owner = USER_ID.to_string();
    let lore = lore_at(fake.serve(None).await);

    let taken = lore
        .lock(&REPO, TOKEN, Bytes::from_static(b"main-id"), "/docs/README.md")
        .await
        .unwrap();

    let expected = Resource {
        branch: Bytes::from_static(b"main-id"),
        hash: Bytes::copy_from_slice(blake3::hash(b"docs/README.md").as_bytes()),
        description: "docs/README.md".to_string(),
    };
    let mut lock = seen("Lock", Some(&REPO), TOKEN);
    lock.resources = vec![expected.clone()];
    assert_eq!(fake.seen(), vec![lock]);
    assert_eq!(taken.len(), 1);
    assert_eq!(taken[0].resource.as_ref(), Some(&expected));
}

#[tokio::test]
async fn a_release_unlocks_the_resource_its_query_answered() {
    let fake = stocked();
    // A hash no path hashes to: Unlock must send what Query answered, not a resource built anew.
    let stored = held(b"main-id", [9; 32], "docs/README.md", USER_ID);
    let elsewhere = held(b"feature-id", [8; 32], "docs/README.md", USER_ID);
    fake.state.lock().unwrap().locks = vec![stored.clone(), elsewhere.clone()];
    let lore = lore_at(fake.serve(None).await);

    let released = lore
        .release(&REPO, TOKEN, Bytes::from_static(b"main-id"), "/docs/README.md")
        .await
        .unwrap();

    let state = fake.state.lock().unwrap();
    let query = QueryRequest {
        branch: Some(Bytes::from_static(b"main-id")),
        owner: None,
        description: Some("docs/README.md".to_string()),
    };
    assert_eq!(state.lock_queries, vec![query]);
    let mut unlock = seen("Unlock", Some(&REPO), TOKEN);
    unlock.resources = vec![stored.resource.clone().unwrap()];
    assert_eq!(state.seen, vec![seen("Query", Some(&REPO), TOKEN), unlock]);
    assert_eq!(released, vec![stored.resource.clone().unwrap()]);
    assert_eq!(
        state.locks,
        vec![elsewhere],
        "the other branch's lock on the path stays"
    );
}

#[tokio::test]
async fn a_release_of_a_path_nobody_holds_sends_no_unlock() {
    let fake = stocked();
    let lore = lore_at(fake.serve(None).await);

    let released = lore
        .release(&REPO, TOKEN, Bytes::from_static(b"main-id"), "docs/README.md")
        .await
        .unwrap();

    assert!(released.is_empty());
    assert_eq!(fake.seen(), vec![seen("Query", Some(&REPO), TOKEN)]);
}

#[tokio::test]
async fn a_branch_name_becomes_its_id_through_branch_get_and_an_unknown_one_is_not_found() {
    let issuer = FakeIssuer::start().await;
    let fake = stocked();
    let (portal, session, _gateway) = signed_in(&issuer, &fake).await;
    let repo = Repo::open(&portal, Some(&*session), REPO, Instant::now())
        .await
        .unwrap();

    assert_eq!(
        repo.branch_id("feature").await.unwrap(),
        Bytes::from_static(b"feature-id")
    );
    let unknown = repo.branch_id("gone").await;
    assert!(matches!(unknown, Err(BrowseError::NotFound)), "{unknown:?}");
    let methods: Vec<_> = fake.seen().iter().map(|call| call.method).collect();
    assert_eq!(methods, ["BranchGet", "BranchGet"], "by name, never the capped listing");
}

#[tokio::test]
async fn query_repo_reads_every_lock_of_the_repository_and_holds_ignores_the_owner_ids_case() {
    let issuer = FakeIssuer::start().await;
    let fake = stocked();
    let upper = USER_ID.to_ascii_uppercase();
    assert_ne!(upper, USER_ID, "the test needs an owner id that differs in case");
    let mine = held(b"main-id", [1; 32], "docs/README.md", &upper);
    let theirs = held(b"feature-id", [2; 32], "docs/other.md", "someone-else");
    fake.state.lock().unwrap().locks = vec![mine.clone(), theirs];
    let (portal, session, _gateway) = signed_in(&issuer, &fake).await;
    let repo = Repo::open(&portal, Some(&*session), REPO, Instant::now())
        .await
        .unwrap();

    let held = repo.query_repo().await.unwrap();
    let mine_only: Vec<_> = held
        .into_iter()
        .filter(|lock| super::locks::holds(lock, USER_ID))
        .collect();
    assert_eq!(mine_only, vec![mine]);
    let queries = fake.state.lock().unwrap().lock_queries.clone();
    assert_eq!(
        queries,
        vec![QueryRequest {
            branch: None,
            owner: None,
            description: None
        }],
        "no exact owner match"
    );
}
