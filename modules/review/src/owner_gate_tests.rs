//! The code owners in the merge gate: what `get`, `list` and `public_get` say of them. One test at a time holds
//! `OWNER_PASSES`, as the passes that read which rules a merge request touches need.

use reviewapi::{
    CodeOwnersGate, MergeRequestView, RepositoryRules, TouchedRule, TouchedRuleOwner, LIFTED_BY_NO_REVIEW,
    LIFTED_BY_OVERRIDE, LIFTED_BY_ROUND_LIMIT, OWNERS_KNOWN, OWNERS_READING, OWNERS_UNREADABLE, RULE_MET,
    RULE_UNMEETABLE, RULE_WAITING, VERDICT_APPROVE, VERDICT_REQUEST_CHANGES,
};

use super::merge_checks::push_by;
use super::owner_reads::{at, diff, down, make_due, owner_pass, OWNER_PASSES};
use super::path_owners::{admin, save, Listed};
use super::purge::reader;
use super::*;
use crate::owner_gate::OwnersAnswer;
use crate::store_owner_reads::{OwnersTouched, RuleTouch, TouchState};
use crate::store_path_owners::{Owner, StoredOwners, StoredRule};

pub(super) const MAPS: &str = "Content/Maps/";
pub(super) const UMAPS: &str = "**/*.umap";
pub(super) const LOBBY: &str = "Content/Maps/Lobby.umap";
const NOTES: &str = "Content/Maps/notes.txt";
const CODE: &str = "Source/Game.cpp";
const WAITS: &str = "waiting for code owners";
const READING: &str = "still being read";
const FAILED: &str = "could not be read";

/// A repository of the test with an author, its admin and saved code owners; no approvals are asked for, so that
/// only the owners can block.
pub(super) struct Scene {
    pub(super) repository: String,
    pub(super) boss: String,
    pub(super) author: String,
    target: String,
}

impl Scene {
    pub(super) async fn new(f: &Fixture, repository: &str, rules: &[Listed<'_>]) -> Scene {
        let scene = Scene {
            repository: repository.to_string(),
            boss: admin(f, repository),
            author: reader(f, repository, "Zed#0009"),
            target: lore_id(),
        };
        f.lore.repositories.lock().unwrap().push(scene.repository.clone());
        f.lore.public.lock().unwrap().push(scene.repository.clone());
        scene.rules(f, true, 9, 0).await;
        save(f, &scene.boss, repository, rules, 0).await.unwrap();
        scene
    }

    /// Saves the merge rules over `revision`.
    async fn rules(&self, f: &Fixture, review_required: bool, round_limit: i64, revision: i64) {
        let rules = RepositoryRules {
            review_required,
            round_limit,
            approvals_required: 0,
            override_allowed: true,
            ..RepositoryRules::default()
        };
        let boss = Identity::user(&self.boss);
        f.svc
            .set_rules(boss, self.repository.clone(), rules, revision)
            .await
            .unwrap();
    }

    /// An open merge request by `author` that changes `paths`, not read yet.
    pub(super) async fn request_by(&self, f: &Fixture, author: &str, paths: &[&str]) -> MergeRequest {
        let mr = create_plain(f, author, &self.repository, &lore_id(), &self.target)
            .await
            .unwrap();
        diff(f, &head_of(&self.target), &mr.source_head, paths);
        mr
    }

    /// The same by the author, read.
    pub(super) async fn read_request(&self, f: &Fixture, paths: &[&str]) -> MergeRequest {
        let mr = self.request_by(f, &self.author, paths).await;
        owner_pass(f, &self.repository).await;
        mr
    }
}

async fn verdict(f: &Fixture, who: &str, id: &str, verdict: &str) {
    let (none, body) = (String::new, "Seen".to_string());
    f.svc
        .review(
            Identity::user(who),
            id.to_string(),
            verdict.to_string(),
            body,
            none(),
            none(),
            none(),
            Vec::new(),
        )
        .await
        .unwrap();
}

pub(super) async fn approve(f: &Fixture, who: &str, id: &str) {
    verdict(f, who, id, VERDICT_APPROVE).await;
}

pub(super) async fn view(f: &Fixture, who: &str, id: &str) -> MergeRequestView {
    f.svc
        .get(Identity::user(who), id.to_string(), String::new(), 0)
        .await
        .unwrap()
}

/// What `get` answers the author, once `list` and `public_get` agreed with it.
async fn agreed(f: &Fixture, scene: &Scene, id: &str) -> MergeRequestView {
    let mine = view(f, &scene.author, id).await;
    let page = f
        .svc
        .list(
            Identity::user(&scene.author),
            scene.repository.clone(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            0,
            true,
        )
        .await
        .unwrap();
    let listed = page.review_states.iter().find(|s| s.merge_request_id == id).unwrap();
    assert_eq!(listed.merge_allowed, mine.merge_allowed, "list and get");
    let public = f.svc.public_get(id.to_string(), String::new(), 0).await.unwrap();
    assert_eq!(public.merge_allowed, mine.merge_allowed, "publicGet and get");
    assert_eq!(public.review_blocked, mine.review_blocked);
    let expected = CodeOwnersGate {
        rules: Vec::new(),
        ..mine.code_owners.clone()
    };
    assert_eq!(public.code_owners, expected);
    let known_waits = mine.code_owners.awaited && mine.code_owners.state == OWNERS_KNOWN;
    assert_eq!(public.merge_blockers.iter().any(|l| l == WAITS), known_waits);
    assert!(
        !public.merge_blockers.iter().any(|l| l.contains(MAPS)),
        "{:?}",
        public.merge_blockers
    );
    let sent = serde_json::to_string(&mine.code_owners).unwrap();
    assert!(!sent.contains("7e000000-"), "a user id in {sent}");
    assert_eq!(mine.review_blocked, mine.code_owners.awaited || !mine.merge_allowed);
    mine
}

fn states(view: &MergeRequestView) -> Vec<(&str, &str)> {
    let rules = view.code_owners.rules.iter();
    rules.map(|r| (r.pattern.as_str(), r.state.as_str())).collect()
}

fn waits_for(pattern: &str, owners: &str) -> String {
    format!("waiting for a code owner of {pattern} to approve the current head: {owners}")
}

/// The rules and the answer come from two reads, so a push or a save can fall between them.
#[test]
fn an_answer_about_another_head_or_list_is_none() {
    let mr = MergeRequest {
        state: STATE_OPEN.into(),
        source_head: rev('a'),
        ..MergeRequest::default()
    };
    let owner = Owner {
        user_id: ID.into(),
        handle: "Ann#0001".into(),
    };
    let owners = StoredOwners {
        rules: vec![StoredRule {
            pattern: MAPS.into(),
            owners: vec![owner],
        }],
        revision: 3,
    };
    let answer = |head: char, revision, rules| OwnersTouched {
        source_head: rev(head),
        revision,
        state: TouchState::Known(vec![
            RuleTouch {
                count: 0,
                example: None
            };
            rules
        ]),
    };
    let known = answer('a', 3, 1);
    let read = OwnersAnswer::of(&mr, &owners, Some(&known), &[]);
    assert!(matches!(read, OwnersAnswer::Touched(_)));
    for other in [
        answer('b', 3, 1),
        answer('a', 2, 1),
        answer('a', 3, 2),
        answer('a', 3, 0),
    ] {
        let read = OwnersAnswer::of(&mr, &owners, Some(&other), &[]);
        assert!(matches!(read, OwnersAnswer::Reading), "{other:?}");
    }
    assert!(matches!(
        OwnersAnswer::of(&mr, &owners, None, &[]),
        OwnersAnswer::Reading
    ));
}

#[tokio::test]
async fn a_merge_waits_for_an_owner_of_each_rule_it_touches() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        let ann = reader(&f, &repository, "Ann#0001");
        let bob = reader(&f, &repository, "Bob#0002");
        reader(&f, &repository, "Cid#0003");
        let rules: [Listed<'_>; 3] = [
            (MAPS, &["Ann#0001"]),
            (UMAPS, &["Bob#0002", "Cid#0003"]),
            ("Docs/", &["Cid#0003"]),
        ];
        let scene = Scene::new(&f, &repository, &rules).await;

        let none = scene.read_request(&f, &[CODE]).await;
        let seen = agreed(&f, &scene, &none.id).await;
        assert!(seen.merge_allowed, "{:?}", seen.merge_blockers);
        assert_eq!((seen.code_owners.state.as_str(), states(&seen)), (OWNERS_KNOWN, vec![]));

        let one = scene.read_request(&f, &[NOTES]).await;
        let seen = agreed(&f, &scene, &one.id).await;
        assert_eq!(seen.merge_blockers, [waits_for(MAPS, "Ann#0001")]);
        let owner = TouchedRuleOwner {
            handle: "Ann#0001".into(),
            may_review: Some(true),
            ..TouchedRuleOwner::default()
        };
        assert_eq!(
            seen.code_owners,
            CodeOwnersGate {
                state: OWNERS_KNOWN.into(),
                awaited: true,
                lifted: String::new(),
                rules: vec![TouchedRule {
                    pattern: MAPS.into(),
                    state: RULE_WAITING.into(),
                    count: 1,
                    example: NOTES.into(),
                    owners: vec![owner],
                }],
            }
        );

        let two = scene.read_request(&f, &[LOBBY]).await;
        let seen = agreed(&f, &scene, &two.id).await;
        assert_eq!(
            seen.merge_blockers,
            [waits_for(MAPS, "Ann#0001"), waits_for(UMAPS, "Bob#0002, Cid#0003")]
        );
        approve(&f, &ann, &two.id).await;
        let seen = agreed(&f, &scene, &two.id).await;
        assert_eq!(states(&seen), [(MAPS, RULE_MET), (UMAPS, RULE_WAITING)]);
        assert_eq!(seen.merge_blockers, [waits_for(UMAPS, "Bob#0002, Cid#0003")]);
        let met = &seen.code_owners.rules[0].owners[0];
        assert!(met.reviewer && met.approved && !met.author);
        approve(&f, &bob, &two.id).await;
        let seen = agreed(&f, &scene, &two.id).await;
        assert!(
            seen.merge_allowed && !seen.code_owners.awaited,
            "{:?}",
            seen.merge_blockers
        );

        // The approvals stay on the old head.
        at(&f, &two.source_branch, &rev('b'));
        diff(&f, &head_of(&scene.target), &rev('b'), &[LOBBY]);
        push_by(
            &f,
            &p,
            &repository,
            &two.source_branch,
            &two.source_head,
            &rev('b'),
            None,
        )
        .await;
        let seen = agreed(&f, &scene, &two.id).await;
        assert_eq!(seen.code_owners.state, OWNERS_READING);
        assert!(!seen.merge_allowed && seen.merge_blockers[0].contains(READING));
        owner_pass(&f, &repository).await;
        let seen = agreed(&f, &scene, &two.id).await;
        assert_eq!(states(&seen), [(MAPS, RULE_WAITING), (UMAPS, RULE_WAITING)]);
        assert!(!seen.code_owners.rules[0].owners[0].approved);
    })
    .await;
}

#[tokio::test]
async fn an_owner_who_lost_the_right_does_not_count_and_a_rule_without_any_says_so() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        let ann = reader(&f, &repository, "Ann#0001");
        let bob = reader(&f, &repository, "Bob#0002");
        let scene = Scene::new(&f, &repository, &[(MAPS, &["Ann#0001", "Bob#0002"])]).await;
        let mr = scene.read_request(&f, &[NOTES]).await;
        approve(&f, &ann, &mr.id).await;
        assert!(agreed(&f, &scene, &mr.id).await.merge_allowed);

        f.authz.revoke_write(&ann, &repository);
        let seen = agreed(&f, &scene, &mr.id).await;
        assert_eq!(seen.merge_blockers, [waits_for(MAPS, "Bob#0002")], "Ann cannot meet it");
        let owners = &seen.code_owners.rules[0].owners;
        assert_eq!((owners[0].may_review, owners[0].approved), (Some(false), false));
        assert_eq!(owners[1].may_review, Some(true));

        // One right that cannot be read leaves the page open and claims nothing.
        f.authz.unreachable_for(&bob);
        let seen = view(&f, &scene.author, &mr.id).await;
        let owners = &seen.code_owners.rules[0].owners;
        assert_eq!((owners[1].may_review, owners[1].right_unread), (None, true));
        assert_eq!(states(&seen), [(MAPS, RULE_WAITING)]);
        f.authz.unreachable_for.lock().unwrap().clear();

        f.authz.revoke_write(&bob, &repository);
        let seen = agreed(&f, &scene, &mr.id).await;
        assert_eq!(states(&seen), [(MAPS, RULE_UNMEETABLE)]);
        assert!(
            seen.merge_blockers[0].contains("an admin has to change the code owners list"),
            "{:?}",
            seen.merge_blockers
        );
    })
    .await;
}

#[tokio::test]
async fn an_owner_as_the_author_meets_the_rule_and_an_owners_agent_does_not() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        let ann = reader(&f, &repository, "Ann#0001");
        let agent = reader(&f, &repository, "Ann agent#0004");
        f.agents.insert(&agent, &ann);
        let scene = Scene::new(&f, &repository, &[(MAPS, &["Ann#0001"])]).await;
        let own = scene.request_by(&f, &ann, &[NOTES]).await;
        let by_agent = scene.request_by(&f, &agent, &[NOTES]).await;
        owner_pass(&f, &repository).await;

        let seen = agreed(&f, &scene, &own.id).await;
        assert!(seen.merge_allowed, "{:?}", seen.merge_blockers);
        assert_eq!(states(&seen), [(MAPS, RULE_MET)]);
        assert!(seen.code_owners.rules[0].owners[0].author);
        let seen = agreed(&f, &scene, &by_agent.id).await;
        assert_eq!(seen.merge_blockers, [waits_for(MAPS, "Ann#0001")]);
        assert!(!seen.code_owners.rules[0].owners[0].author);
    })
    .await;
}

#[tokio::test]
async fn what_lifts_the_approvals_lifts_the_owners_and_changes_requested_still_block() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        reader(&f, &repository, "Ann#0001");
        let bob = reader(&f, &repository, "Bob#0002");
        let scene = Scene::new(&f, &repository, &[(MAPS, &["Ann#0001"])]).await;
        let mr = scene.read_request(&f, &[NOTES]).await;
        assert!(!agreed(&f, &scene, &mr.id).await.merge_allowed);

        scene.rules(&f, false, 9, 1).await;
        let seen = agreed(&f, &scene, &mr.id).await;
        assert!(seen.merge_allowed, "{:?}", seen.merge_blockers);
        assert_eq!(seen.code_owners.lifted, LIFTED_BY_NO_REVIEW);
        assert_eq!(
            states(&seen),
            [(MAPS, RULE_WAITING)],
            "the page still shows who was not asked"
        );

        scene.rules(&f, true, 1, 2).await;
        assert!(!agreed(&f, &scene, &mr.id).await.merge_allowed);
        verdict(&f, &bob, &mr.id, VERDICT_REQUEST_CHANGES).await;
        let seen = agreed(&f, &scene, &mr.id).await;
        assert_eq!(seen.code_owners.lifted, LIFTED_BY_ROUND_LIMIT);
        assert_eq!(seen.merge_blockers, ["Bob#0002 requested changes at the current head"]);
        assert!(!seen.code_owners.awaited);
        approve(&f, &bob, &mr.id).await;
        assert!(agreed(&f, &scene, &mr.id).await.merge_allowed);

        scene.rules(&f, true, 9, 3).await;
        assert!(!agreed(&f, &scene, &mr.id).await.merge_allowed);
        override_at(&f, &scene, &mr).await;
        let seen = agreed(&f, &scene, &mr.id).await;
        assert!(seen.merge_allowed, "{:?}", seen.merge_blockers);
        assert_eq!(seen.code_owners.lifted, LIFTED_BY_OVERRIDE);
    })
    .await;
}

async fn override_at(f: &Fixture, scene: &Scene, mr: &MergeRequest) {
    let (author, head) = (Identity::user(&scene.author), mr.source_head.clone());
    f.svc
        .override_review(author, mr.id.clone(), head, "No owner is around".into())
        .await
        .unwrap();
}

#[tokio::test]
async fn files_not_read_block_with_their_own_words_until_the_override() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        reader(&f, &repository, "Ann#0001");
        let list: [Listed<'_>; 1] = [("Docs/", &["Ann#0001"])];
        let scene = Scene::new(&f, &repository, &list).await;
        let mr = scene.request_by(&f, &scene.author, &[NOTES]).await;
        let other = scene.request_by(&f, &scene.author, &[NOTES]).await;
        let seen = agreed(&f, &scene, &mr.id).await;
        assert_eq!(seen.code_owners.state, OWNERS_READING);
        assert!(seen.code_owners.awaited && seen.merge_blockers[0].contains(READING));

        *f.lore.touched_failure.lock().unwrap() = Some(down);
        owner_pass(&f, &repository).await;
        let failed = agreed(&f, &scene, &mr.id).await;
        assert_eq!(failed.code_owners.state, OWNERS_UNREADABLE);
        assert!(failed.code_owners.awaited && failed.merge_blockers[0].contains(FAILED));
        assert_ne!(failed.merge_blockers, seen.merge_blockers);
        override_at(&f, &scene, &mr).await;
        assert!(agreed(&f, &scene, &mr.id).await.merge_allowed);

        *f.lore.touched_failure.lock().unwrap() = None;
        make_due(&p, &repository).await;
        owner_pass(&f, &repository).await;
        assert!(agreed(&f, &scene, &other.id).await.merge_allowed, "no rule is touched");

        // The stored answer is of the list before: it says nothing of this one.
        save(&f, &scene.boss, &repository, &[(MAPS, &["Ann#0001"])], 1)
            .await
            .unwrap();
        let seen = agreed(&f, &scene, &other.id).await;
        assert_eq!(seen.code_owners.state, OWNERS_READING);
        assert!(!seen.merge_allowed);

        save(&f, &scene.boss, &repository, &[], 2).await.unwrap();
        let seen = agreed(&f, &scene, &other.id).await;
        assert!(seen.merge_allowed, "an emptied list blocks nothing");
        assert_eq!(seen.code_owners, CodeOwnersGate::default());
    })
    .await;
}

#[tokio::test]
async fn only_a_signed_in_get_asks_for_the_rights_of_owners_and_only_of_unmet_rules() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        let ann = reader(&f, &repository, "Ann#0001");
        let bob = reader(&f, &repository, "Bob#0002");
        let six = ["C#0003", "D#0004", "E#0005", "F#0006", "G#0007", "H#0008"];
        let many: Vec<String> = six.iter().map(|h| reader(&f, &repository, h)).collect();
        let rules: [Listed<'_>; 2] = [(MAPS, &["Ann#0001", "Bob#0002"]), (UMAPS, &six)];
        let scene = Scene::new(&f, &repository, &rules).await;
        let mr = scene.read_request(&f, &[LOBBY]).await;
        approve(&f, &ann, &mr.id).await;

        f.authz.take_asked();
        f.authz.take_peak_in_flight();
        view(&f, &scene.author, &mr.id).await;
        let asked = f.authz.take_asked();
        assert!(!asked.contains(&bob), "the owner of a met rule");
        for owner in &many {
            assert_eq!(asked.iter().filter(|a| *a == owner).count(), 1);
        }
        assert!(f.authz.take_peak_in_flight() <= crate::path_owners::OWNERS_AT_ONCE);

        let list = f.svc.list(
            Identity::user(&scene.author),
            repository.clone(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            0,
            true,
        );
        list.await.unwrap();
        assert_eq!(f.authz.take_asked(), [scene.author.clone(), ann.clone()]);
        f.svc.public_get(mr.id.clone(), String::new(), 0).await.unwrap();
        assert_eq!(f.authz.take_asked(), std::slice::from_ref(&ann));

        override_at(&f, &scene, &mr).await;
        f.authz.take_asked();
        view(&f, &scene.author, &mr.id).await;
        assert_eq!(
            f.authz.take_asked(),
            [scene.author.clone(), ann],
            "nothing waits for them"
        );
    })
    .await;
}
