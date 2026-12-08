//! The Lore client against the in-process fake loreserver: the list, branch and tree reads with
//! their metadata on every call, the D6 mapping of loreserver's refusals, the request bound on a
//! stalled server, TLS through the configured CA, and the session binding (the login token for the
//! list, the exchanged token for a repository, no call for a repository the user may not read).
//! The history calls' own behaviour is in `history::tests`.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lore_wire::lore::model::v1::{Address, Branch, BranchPoint, Fragment, Repository, RevisionIdentifier};
use lore_wire::lore::thin_client::v1::revision_tree_response::Payload;
use lore_wire::lore::thin_client::v1::{
    NodeType, Revision, RevisionTreeHeader, RevisionTreeResponse, TreeNode, TreeRevision,
};
use tonic::codegen::Bytes;
use tonic::Code;
use url::Url;

use super::browse::{repositories, BrowseError, Repo};
use super::content::Content;
use super::fake_lore::{FakeLore, Seen};
use super::history::{HistoryQuery, RevisionRef};
use super::{BranchQuery, ListedRepository, Lore, LoreError, RepositoryId, TreeQuery};
use crate::auth::Timeouts;
use crate::config;
use crate::fake_issuer::{FakeIssuer, HANDLE, REPO_DENIED};
use crate::session::{random_token, Login, Session};
use crate::Portal;

const REPO_HEX: &str = "0123456789abcdef0123456789abcdef";
const REPO: RepositoryId =
    RepositoryId([0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef]);
const TOKEN: &str = "repo-token";

fn http(addr: SocketAddr) -> Url {
    Url::parse(&format!("http://{addr}")).unwrap()
}

fn lore_at(addr: SocketAddr) -> Lore {
    Lore::new(&http(addr), None, Timeouts::DEFAULT).unwrap()
}

fn branch(id: &[u8], name: &str) -> Branch {
    Branch {
        id: Bytes::copy_from_slice(id),
        name: name.to_string(),
        latest: Bytes::from_static(b"tip-signature"),
        stack: vec![BranchPoint { branch_id: Bytes::from_static(b"root"), revision_signature: Bytes::new() }],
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
        Repository { id: Bytes::from_static(b"short"), name: "broken".to_string(), ..Default::default() },
    ];
    state.branches = vec![branch(b"main-id", "main"), branch(b"feature-id", "feature")];
    let identifier = RevisionIdentifier { branch_id: Bytes::from_static(b"main-id"), number: 7 };
    let node = |path: &str, node_type: NodeType, size: u64| TreeNode {
        path: path.to_string(),
        node_type: node_type as i32,
        address: Some(Address { hash: Bytes::from_static(&[7; 32]), context: Bytes::new() }),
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
        RevisionTreeResponse { payload: Some(Payload::Node(node("docs", NodeType::Directory, 12))) },
        RevisionTreeResponse { payload: Some(Payload::Node(node("docs/README.md", NodeType::File, 12))) },
    ];
    drop(state);
    fake
}

fn seen(method: &'static str, partition: Option<&RepositoryId>, bearer: &str) -> Seen {
    Seen { method, partition: partition.map(|id| id.0.to_vec()), bearer: Some(format!("Bearer {bearer}")) }
}

#[test]
fn a_repository_id_is_32_lowercase_hex_digits() {
    assert_eq!(RepositoryId::parse(REPO_HEX), Some(REPO));
    assert_eq!(REPO.hex(), REPO_HEX);
    for bad in ["0123456789ABCDEF0123456789ABCDEF", "0123456789abcdef", "0123456789abcdef0123456789abcdeg", ""] {
        assert_eq!(RepositoryId::parse(bad), None, "{bad}");
    }
}

#[tokio::test]
async fn the_list_carries_the_login_token_and_no_partition() {
    let fake = stocked();
    let lore = lore_at(fake.serve(None).await);

    let listed = lore.repositories("login-token").await.unwrap();
    let game = ListedRepository {
        id: REPO,
        name: "game".to_string(),
        description: "the game".to_string(),
        default_branch: "main".to_string(),
    };
    assert_eq!(listed, vec![game], "an id that is not 16 bytes is skipped");
    assert_eq!(fake.seen(), vec![seen("RepositoryList", None, "login-token")]);
}

#[tokio::test]
async fn branches_a_branch_and_a_tree_each_carry_the_repository_and_its_token() {
    let fake = stocked();
    let lore = lore_at(fake.serve(None).await);

    let branches = lore.branches(&REPO, TOKEN).await.unwrap();
    assert_eq!(branches.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(), ["main", "feature"]);
    assert_eq!(branches[0].stack[0].branch_id, Bytes::from_static(b"root"), "the fork point arrives");

    let by_name = lore.branch(&REPO, TOKEN, BranchQuery::Name("feature".to_string())).await.unwrap();
    assert_eq!(by_name.id, Bytes::from_static(b"feature-id"));
    let by_id = lore.branch(&REPO, TOKEN, BranchQuery::Id(Bytes::from_static(b"main-id"))).await.unwrap();
    assert_eq!(by_id.name, "main");
    let missing = lore.branch(&REPO, TOKEN, BranchQuery::Name("gone".to_string())).await;
    assert!(matches!(missing, Err(LoreError::NotFound)), "{missing:?}");

    let query = TreeQuery {
        branch_id: Bytes::from_static(b"main-id"),
        path_prefix: Some("docs".to_string()),
        max_depth: Some(1),
        last_revision: true,
        ..Default::default()
    };
    let tree = lore.tree(&REPO, TOKEN, query).await.unwrap();
    assert_eq!(tree.header.unwrap().signature, Bytes::from_static(b"rev-7"));
    let paths: Vec<_> = tree.nodes.iter().map(|n| (n.path.as_str(), n.node_type())).collect();
    assert_eq!(paths, [("docs", NodeType::Directory), ("docs/README.md", NodeType::File)]);
    assert_eq!(tree.revisions[0].revision.as_ref().unwrap().commit_message, "add the readme");

    let expected: Vec<_> = ["BranchList", "BranchGet", "BranchGet", "BranchGet", "RevisionTree"]
        .into_iter()
        .map(|method| seen(method, Some(&REPO), TOKEN))
        .collect();
    assert_eq!(fake.seen(), expected);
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
            lore.repositories("login-token").await.map(drop),
            lore.branches(&REPO, TOKEN).await.map(drop),
            lore.branch(&REPO, TOKEN, BranchQuery::Name("main".to_string())).await.map(drop),
            lore.tree(&REPO, TOKEN, TreeQuery::default()).await.map(drop),
            lore.revision(&REPO, TOKEN, RevisionRef::Signature(Bytes::from_static(b"rev-7"))).await.map(drop),
            lore.diff(&REPO, TOKEN, RevisionRef::Signature(Bytes::new()), RevisionRef::Signature(Bytes::new()))
                .await
                .map(drop),
            lore.history(&REPO, TOKEN, HistoryQuery::default()).await.map(drop),
            lore.locks(&REPO, TOKEN, None).await.map(drop),
        ];
        for answer in answers {
            let shown = match BrowseError::from(answer.expect_err("refused")) {
                BrowseError::NotFound => "not found",
                BrowseError::Unavailable(_) => "retry",
                BrowseError::Failed(_) => "failed",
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
    let timeouts = Timeouts { connect: Duration::from_secs(10), request: Duration::from_millis(300) };
    let lore = Lore::new(&http(addr), None, timeouts).unwrap();

    // The server never answers, so the bound is the only way the call ends.
    let answer = tokio::time::timeout(Duration::from_secs(30), lore.branches(&REPO, TOKEN)).await.expect("bounded");
    let error = answer.expect_err("stalled");
    assert!(matches!(error, LoreError::Timeout), "{error:?}");
    assert!(matches!(BrowseError::from(error), BrowseError::Unavailable(_)));
}

#[tokio::test]
async fn a_server_that_is_down_is_the_retry_page() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let answer = tokio::time::timeout(Duration::from_secs(30), lore_at(addr).repositories("t")).await.expect("bounded");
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
    let timeouts = Timeouts { connect: Duration::from_millis(200), request: Duration::from_secs(10) };
    let lore = Lore::new(&url, Some(&ca_file), timeouts).unwrap();

    let answer = tokio::time::timeout(Duration::from_secs(30), lore.repositories("t")).await.expect("bounded");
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

    let read = Lore::new(&url, Some(&trusted), Timeouts::DEFAULT).unwrap().repositories("t").await;
    let refused = Lore::new(&url, Some(&untrusted), Timeouts::DEFAULT).unwrap().repositories("t").await;
    let _ = std::fs::remove_file(&trusted);
    let _ = std::fs::remove_file(&untrusted);
    assert_eq!(read.unwrap().len(), 1);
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

/// A portal whose issuer is `issuer` and whose loreserver is `addr`, and a session signed in there.
fn signed_in(issuer: &FakeIssuer, addr: SocketAddr) -> (Portal, Arc<Session>) {
    let mut vars = crate::tests::complete();
    vars.insert(config::ISSUER, issuer.issuer.to_string());
    vars.insert(config::LORE_GRPC_URL, http(addr).to_string());
    let portal = Portal::new(crate::tests::load(&vars).unwrap(), Timeouts::DEFAULT).unwrap();
    let login = Login {
        access_token: issuer.mint_login(),
        refresh_token: None,
        expires: Instant::now() + Duration::from_secs(900),
    };
    (portal, Session::new(HANDLE.to_string(), login))
}

#[tokio::test]
async fn a_session_lists_with_its_login_token_and_reads_a_repository_with_its_exchanged_token() {
    let issuer = FakeIssuer::start().await;
    let fake = stocked();
    let readme = Fragment { flags: 0, size_payload: 6, size_content: 6 };
    fake.state.lock().unwrap().blobs.insert(vec![7; 32], (readme, b"# game".to_vec()));
    let tip = lore_wire::urc::model::Revision { id: Bytes::from_static(b"tip-signature"), ..Default::default() };
    fake.state.lock().unwrap().graph.insert(b"tip-signature".to_vec(), tip);
    fake.state.lock().unwrap().revision = Some(Revision::default());
    let (portal, session) = signed_in(&issuer, fake.serve(None).await);
    let login = session.login.lock().await.access_token.clone();

    let listed = repositories(&portal, &session).await.unwrap();
    assert_eq!(listed[0].id, REPO);
    let repo = Repo::open(&portal, &session, REPO, Instant::now()).await.unwrap();
    assert_eq!(repo.id(), REPO);
    repo.branches().await.unwrap();
    repo.branch(BranchQuery::Name("main".to_string())).await.unwrap();
    repo.tree(TreeQuery::default()).await.unwrap();
    let readme = Address { hash: Bytes::from_static(&[7; 32]), context: Bytes::new() };
    assert_eq!(repo.content(readme).await.unwrap(), Content::Bytes(b"# game".to_vec()));
    let rev = || RevisionRef::Signature(Bytes::from_static(b"tip-signature"));
    repo.revision(rev()).await.unwrap();
    repo.diff(rev(), rev()).await.unwrap();
    repo.history(HistoryQuery { branch: Some(Bytes::from_static(b"main-id")), ..Default::default() }).await.unwrap();
    let main = branch(b"main-id", "main");
    let mut feature = branch(b"feature-id", "feature");
    feature.stack[0].branch_id = main.id.clone();
    repo.divergence(&feature, &main).await.unwrap();
    repo.locks(None).await.unwrap();

    let exchanged = session.exchanged.lock().unwrap()[REPO_HEX].token.clone();
    assert_ne!(exchanged, login);
    let expected = vec![
        seen("RepositoryList", None, &login),
        seen("BranchList", Some(&REPO), &exchanged),
        seen("BranchGet", Some(&REPO), &exchanged),
        seen("RevisionTree", Some(&REPO), &exchanged),
        seen("Get", Some(&REPO), &exchanged),
        seen("RevisionInfo", Some(&REPO), &exchanged),
        seen("RevisionDiff", Some(&REPO), &exchanged),
        seen("BranchRevisionList", Some(&REPO), &exchanged),
        seen("BranchRevisionList", Some(&REPO), &exchanged),
        seen("BranchRevisionList", Some(&REPO), &exchanged),
        seen("LockQuery", Some(&REPO), &exchanged),
    ];
    assert_eq!(fake.seen(), expected);
    assert_eq!(issuer.exchanges(), 1);
}

#[tokio::test]
async fn a_repository_the_user_may_not_read_is_not_found_and_loreserver_is_never_asked() {
    let issuer = FakeIssuer::start().await;
    let fake = stocked();
    let (portal, session) = signed_in(&issuer, fake.serve(None).await);
    let denied = RepositoryId::parse(REPO_DENIED).unwrap();

    let opened = Repo::open(&portal, &session, denied, Instant::now()).await;
    assert!(matches!(opened, Err(BrowseError::NotFound)));
    assert_eq!(fake.seen(), vec![]);
}
