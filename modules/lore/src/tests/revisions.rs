use super::bridge_config::{bridge_vars, config_of};
use super::fake_lore::{wire_branch, FakeLore};
use super::lore_client::grpc_timeout;
use super::token_cache::{token, Mint};
use super::*;
use crate::bridge::Bridge;
use crate::client::{LoreClient, Revision};
use crate::reconcile::{Branch, READ_DEADLINE};
use crate::revisions::LoreRevisions;
use crate::token::TokenCache;
use lore_wire::lore::model::v1::RevisionItem;
use lore_wire::lore::revision::v1::revision_list_request::Start;
use loreapi::{BranchHead, Revisions, UNKNOWN_BRANCH};
use opsapi::Status;

const REPO: RepositoryId = [7; 16];
const MAIN: [u8; 16] = [1; 16];
const GONE: [u8; 16] = [3; 16];

fn http_config(addr: std::net::SocketAddr) -> crate::bridge::BridgeConfig {
    config_of(&bridge_vars(&format!("http://{addr}"))).unwrap().unwrap()
}

/// A fake accepting only `t1`, holding `main` at `head-a` and a deleted branch.
async fn serve_fake() -> (FakeLore, std::net::SocketAddr) {
    let fake = FakeLore::default();
    {
        let mut state = fake.state.lock().unwrap();
        let mut gone = wire_branch(&GONE, "gone", b"head-g");
        gone.branch.as_mut().unwrap().deleted = true;
        state.branches = vec![wire_branch(&MAIN, "main", b"head-a"), gone];
        state.accept = Some("t1".into());
    }
    let addr = fake.serve(None).await;
    (fake, addr)
}

fn revisions_over(addr: Option<std::net::SocketAddr>) -> LoreRevisions {
    let revisions = LoreRevisions::default();
    let bridge = addr.map(|addr| Arc::new(Bridge::new(http_config(addr), Mint::answering(vec![token("t1")]))));
    revisions.wire(bridge).unwrap();
    revisions
}

#[tokio::test]
async fn branch_get_and_revision_list_carry_partition_bearer_and_deadline() {
    let (fake, addr) = serve_fake().await;
    let item = RevisionItem { number: 4, signature: b"sig-4".to_vec().into(), state: b"state-4".to_vec().into(), ..Default::default() };
    fake.state.lock().unwrap().revisions = vec![item];
    let config = http_config(addr);
    let lore = LoreClient::new(&config, Arc::new(TokenCache::new(Mint::answering(vec![token("t1")]), &config))).unwrap();

    let main = lore.branch_get(&REPO, &MAIN).await.unwrap();
    assert_eq!(main, Some(Branch { id: MAIN.to_vec(), name: "main".into(), head: b"head-a".to_vec() }));
    let page = lore.revision_list(&REPO, b"sig-4").await.unwrap();
    assert_eq!(page, vec![Revision { signature: b"sig-4".to_vec(), state: b"state-4".to_vec() }]);

    assert_eq!(fake.state.lock().unwrap().revision_starts, vec![Some(Start::Signature(b"sig-4".to_vec().into()))]);
    let seen = fake.seen();
    assert_eq!(seen.iter().map(|s| s.method).collect::<Vec<_>>(), ["BranchGet", "RevisionList"]);
    for call in seen {
        assert_eq!(call.partition.as_deref(), Some(&REPO[..]), "{}", call.method);
        assert_eq!(call.bearer.as_deref(), Some("Bearer t1"), "{}", call.method);
        let timeout = call.timeout.unwrap_or_else(|| panic!("{} carries no grpc-timeout", call.method));
        assert_eq!(grpc_timeout(&timeout), READ_DEADLINE, "{}", call.method);
    }
}

#[tokio::test]
async fn branch_head_answers_a_live_branch_and_not_found_otherwise() {
    let (_fake, addr) = serve_fake().await;
    let revisions = revisions_over(Some(addr));
    let repository = crate::service::to_hex(&REPO);

    let main = revisions.branch_head(repository.clone(), crate::service::to_hex(&MAIN)).await.unwrap();
    assert_eq!(main, BranchHead { name: "main".into(), head: crate::service::to_hex(b"head-a") });
    for (branch, what) in [([9u8; 16], "an unknown branch"), (GONE, "a deleted branch")] {
        let e = revisions.branch_head(repository.clone(), crate::service::to_hex(&branch)).await.unwrap_err();
        assert_eq!((e.status, e.msg.as_str()), (Status::NotFound, UNKNOWN_BRANCH), "{what}");
    }
    let e = revisions.branch_head("7".repeat(31), crate::service::to_hex(&MAIN)).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid, "{e:?}");
    let e = revisions.branch_head(repository, "MAIN".into()).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid, "{e:?}");
}

#[tokio::test]
async fn a_refused_token_is_unavailable() {
    let (_fake, addr) = serve_fake().await;
    let revisions = LoreRevisions::default();
    let bridge = Bridge::new(http_config(addr), Mint::answering(vec![token("t2"), token("t3")]));
    revisions.wire(Some(Arc::new(bridge))).unwrap();
    let e = revisions.branch_head(crate::service::to_hex(&REPO), crate::service::to_hex(&MAIN)).await.unwrap_err();
    assert_eq!(e.status, Status::Unavailable, "{e:?}");
}

#[tokio::test]
async fn without_a_loreserver_both_answer_unavailable() {
    let revisions = revisions_over(None);
    let e = revisions.branch_head(crate::service::to_hex(&REPO), crate::service::to_hex(&MAIN)).await.unwrap_err();
    assert_eq!((e.status, e.msg.as_str()), (Status::Unavailable, crate::admin::NO_LORESERVER));
    let e = revisions.merged_heads(crate::service::to_hex(&REPO), "aa".into(), "bb".into(), vec![]).await.unwrap_err();
    assert_eq!((e.status, e.msg.as_str()), (Status::Unavailable, crate::admin::NO_LORESERVER));
}

#[tokio::test]
async fn register_provides_revisions_under_its_key() {
    let (ctx, _module) = try_wired(Arc::new(Silent), env(&[])).unwrap();
    let revisions = ctx.registry().require::<dyn Revisions>(loreapi::revisions_rpc::REGISTRY_KEY);
    let e = revisions.branch_head(crate::service::to_hex(&REPO), crate::service::to_hex(&MAIN)).await.unwrap_err();
    assert_eq!((e.status, e.msg.as_str()), (Status::Unavailable, crate::admin::NO_LORESERVER), "no bridge configured");
    let mut server = edge::Server::new();
    for reg in ctx.contributions(edge::EDGE_SLOT) {
        reg.apply(&mut server);
    }
    let methods = server.methods();
    for method in ["lore.branchHead", "lore.mergedHeads"] {
        assert!(methods.iter().any(|m| m == method), "init serves {method} on the internal edge: {methods:?}");
    }
}
