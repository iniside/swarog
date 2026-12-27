//! Activity: only readable, registered repositories' branch events, newest first through a keyset cursor,
//! each actor labelled agent, person or unknown from accounts, a failed lookup never failing the page.

use super::user::{as_user, assert_refused, insert_named, ops, Handles, Loreserver, NoAccounts, Ops};
use super::*;
use crate::service::READ;
use accountsapi::{AgentParent, Agents};
use lorehubapi::{ActivityEvent, ActivityPage, User, ACTOR_AGENT, ACTOR_PERSON, ACTOR_UNKNOWN};
use lorehubevents::{
    BranchCreated, BranchDeleted, BranchPushed, PushedRevision, BRANCH_CREATED, BRANCH_DELETED, BRANCH_PUSHED,
    LOCK_CHANGED,
};

/// accounts' agent relation over a fixed agent-to-parent list.
pub(super) struct Parents(Vec<(String, String)>);

#[async_trait]
impl Agents for Parents {
    async fn parents_of(&self, ids: Vec<String>) -> Result<Vec<AgentParent>, Error> {
        assert!(
            ids.iter().all(|id| !id.starts_with("client:")),
            "a client is never asked about: {ids:?}"
        );
        let known = self.0.iter().filter(|(agent, _)| ids.contains(agent));
        Ok(known
            .map(|(agent_id, parent_id)| AgentParent {
                agent_id: agent_id.clone(),
                parent_id: parent_id.clone(),
            })
            .collect())
    }
}

/// accounts' agent relation, unreachable.
pub(super) struct NoAgents;

#[async_trait]
impl Agents for NoAgents {
    async fn parents_of(&self, _: Vec<String>) -> Result<Vec<AgentParent>, Error> {
        Err(Error::unavailable("accounts unreachable"))
    }
}

fn handles(pairs: &[(&str, &str)]) -> Arc<Handles> {
    Arc::new(Handles(
        pairs
            .iter()
            .map(|(id, handle)| (id.to_string(), handle.to_string()))
            .collect(),
    ))
}

pub(super) fn parents(pairs: &[(&str, &str)]) -> Arc<Parents> {
    Arc::new(Parents(
        pairs.iter().map(|(a, p)| (a.to_string(), p.to_string())).collect(),
    ))
}

/// A user id no other test uses.
async fn someone(pool: &PgPool, tag: &str) -> String {
    format!("{tag}-{}", to_hex(&fresh_id(pool).await))
}

/// Deletes the events of `ids`, which have no foreign key to the rows `Inserted` forgets.
async fn forget_events(pool: &PgPool, ids: &[RepositoryId]) {
    let ids: Vec<Vec<u8>> = ids.iter().map(|id| id.to_vec()).collect();
    sqlx::query("DELETE FROM lorehub.events WHERE repository = ANY($1)")
        .bind(ids)
        .execute(pool)
        .await
        .unwrap();
}

/// A `lorehub.events` row as `event_log::record` writes it, at `at` (now when `None`).
async fn event(
    pool: &PgPool,
    id: &RepositoryId,
    topic: &str,
    actor: Option<&str>,
    summary: serde_json::Value,
    at: Option<&str>,
) {
    sqlx::query(
        "INSERT INTO lorehub.events (repository, topic, branch, actor, summary, at) \
         VALUES ($1, $2, $3, $4, $5::text::jsonb, COALESCE($6::timestamptz, now()))",
    )
    .bind(&id[..])
    .bind(topic)
    .bind(vec![7u8; 16])
    .bind(actor)
    .bind(summary.to_string())
    .bind(at)
    .execute(pool)
    .await
    .unwrap();
}

/// A push on `branch` by `actor` whose newest revision says `message` and declares someone else as
/// its committer and creator.
async fn push(pool: &PgPool, id: &RepositoryId, branch: &str, actor: Option<&str>, message: &str, at: Option<&str>) {
    let revision = |message: &str| PushedRevision {
        signature: "bb".repeat(32),
        message: message.into(),
        committed_by: Some("declared-committer".into()),
        created_by: Some("declared-creator".into()),
        ..PushedRevision::default()
    };
    let pushed = BranchPushed {
        repository: to_hex(id),
        branch: "07".repeat(16),
        branch_name: branch.into(),
        previous_head: "aa".repeat(32),
        head: "bb".repeat(32),
        pushed_by: actor.map(str::to_owned),
        revision_number: Some(9),
        first_push: false,
        revisions: vec![revision(message), revision("older")],
        revisions_truncated: true,
        on_default_branch: false,
    };
    event(
        pool,
        id,
        BRANCH_PUSHED.topic(),
        actor,
        serde_json::to_value(pushed).unwrap(),
        at,
    )
    .await;
}

async fn readable(t: &Ops, reader: &str, name: &str) -> RepositoryId {
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, name).await;
    t.authz.holds_on(reader, &id, &[READ]);
    id
}

fn branches(page: &ActivityPage) -> Vec<&str> {
    page.items.iter().map(|e| e.branch_name.as_str()).collect()
}

fn item<'a>(page: &'a ActivityPage, branch: &str) -> &'a ActivityEvent {
    page.items
        .iter()
        .find(|e| e.branch_name == branch)
        .unwrap_or_else(|| panic!("no {branch} in {page:?}"))
}

#[tokio::test]
async fn only_the_readable_registered_repositories_branch_events_show_as_a_fixed_view() {
    let Some(mut t) = ops(Loreserver::Absent, None).await else {
        return;
    };
    let u = someone(&t.pool, "act").await;
    let pusher = someone(&t.pool, "pusher").await;
    t.user.users = handles(&[(&pusher, "Ann#0001")]);
    t.user.agents = parents(&[]);
    let shown = readable(&t, &u, "games/shown").await;
    let hidden = fresh_id(&t.pool).await;
    insert_named(&t.rows, &hidden, "games/hidden").await;
    let pending = fresh_id(&t.pool).await;
    t.rows.insert(&pending, "games/pending", false).await;
    t.authz.holds_on(&u, &pending, &[READ]);
    let unregistered = fresh_id(&t.pool).await;
    t.authz.holds_on(&u, &unregistered, &[READ]);
    let all = [shown, hidden, pending, unregistered];

    push(
        &t.pool,
        &shown,
        "feature/door",
        Some(&pusher),
        "Fix the door\n\nTask: SWG-1",
        None,
    )
    .await;
    push(&t.pool, &hidden, "hidden", Some(&pusher), "x", None).await;
    push(&t.pool, &pending, "pending", Some(&pusher), "x", None).await;
    push(&t.pool, &unregistered, "unregistered", Some(&pusher), "x", None).await;
    let deleted = BranchDeleted {
        repository: to_hex(&shown),
        branch: "07".repeat(16),
        branch_name: "old".into(),
        last_head: "cc".repeat(32),
    };
    event(
        &t.pool,
        &shown,
        BRANCH_DELETED.topic(),
        None,
        serde_json::to_value(deleted).unwrap(),
        None,
    )
    .await;
    let lock = serde_json::json!({"repository": to_hex(&shown), "branch": "07".repeat(16), "path": "a", "hash": "", "owner": pusher, "locked": true});
    event(&t.pool, &shown, LOCK_CHANGED.topic(), Some(&pusher), lock, None).await;

    // The lock row is the newest: a page of two holds both branch events and no next only when SQL,
    // not the summary parse, leaves the lock out.
    let page = t.user.activity(as_user(&u), String::new(), 2).await.unwrap();
    forget_events(&t.pool, &all).await;
    assert_eq!(branches(&page), ["old", "feature/door"], "{page:?}");
    assert!(page.next.is_empty(), "{page:?}");
    let pushed = item(&page, "feature/door");
    assert_eq!(
        (pushed.repository.as_str(), pushed.repository_name.as_str()),
        (to_hex(&shown).as_str(), "games/shown")
    );
    assert_eq!(pushed.kind, "pushed");
    assert_eq!(
        pushed.actor_id.as_deref(),
        Some(pusher.as_str()),
        "the verified pusher, never the declared committer"
    );
    assert_eq!(
        (pushed.actor_handle.as_deref(), pushed.actor_kind.as_str()),
        (Some("Ann#0001"), ACTOR_PERSON)
    );
    assert_eq!(pushed.message.as_deref(), Some("Fix the door"));
    assert_eq!(
        (
            pushed.revision_number,
            pushed.revision_count,
            pushed.revisions_truncated
        ),
        (Some(9), 2, true)
    );
    let gone = item(&page, "old");
    assert_eq!(
        (gone.kind.as_str(), gone.actor_id.as_deref(), gone.actor_kind.as_str()),
        ("branch_deleted", None, ACTOR_UNKNOWN)
    );
    assert_eq!((gone.revision_count, gone.message.as_deref()), (0, None));
}

#[tokio::test]
async fn an_agent_is_labelled_with_its_owner_and_a_human_as_a_person() {
    let Some(mut t) = ops(Loreserver::Absent, None).await else {
        return;
    };
    let u = someone(&t.pool, "act").await;
    let (agent, owner, human) = (
        someone(&t.pool, "agent").await,
        someone(&t.pool, "owner").await,
        someone(&t.pool, "human").await,
    );
    t.user.users = handles(&[(&agent, "Bot#0001"), (&owner, "Owner#0002"), (&human, "Ann#0003")]);
    t.user.agents = parents(&[(&agent, &owner)]);
    let id = readable(&t, &u, "games/agents").await;
    push(&t.pool, &id, "by-agent", Some(&agent), "a", None).await;
    push(&t.pool, &id, "by-human", Some(&human), "h", None).await;
    push(&t.pool, &id, "by-client", Some("client:ci"), "c", None).await;

    let page = t.user.activity(as_user(&u), String::new(), 10).await.unwrap();
    forget_events(&t.pool, &[id]).await;
    let by_agent = item(&page, "by-agent");
    assert_eq!(
        (
            by_agent.actor_kind.as_str(),
            by_agent.actor_handle.as_deref(),
            by_agent.agent_of_handle.as_deref()
        ),
        (ACTOR_AGENT, Some("Bot#0001"), Some("Owner#0002"))
    );
    let by_human = item(&page, "by-human");
    assert_eq!(
        (by_human.actor_kind.as_str(), by_human.agent_of_handle.as_deref()),
        (ACTOR_PERSON, None)
    );
    let by_client = item(&page, "by-client");
    assert_eq!(
        (by_client.actor_kind.as_str(), by_client.actor_handle.as_deref()),
        (ACTOR_UNKNOWN, None)
    );
}

#[tokio::test]
async fn accounts_down_labels_every_row_unknown_and_a_deleted_actor_is_unknown() {
    let Some(mut t) = ops(Loreserver::Absent, None).await else {
        return;
    };
    let u = someone(&t.pool, "act").await;
    let (agent, owner, human, deleted) = (
        someone(&t.pool, "agent").await,
        someone(&t.pool, "owner").await,
        someone(&t.pool, "human").await,
        someone(&t.pool, "gone").await,
    );
    let id = readable(&t, &u, "games/down").await;
    push(&t.pool, &id, "by-agent", Some(&agent), "a", None).await;
    push(&t.pool, &id, "by-human", Some(&human), "h", None).await;
    push(&t.pool, &id, "by-deleted", Some(&deleted), "d", None).await;
    let known = [
        (agent.as_str(), "Bot#0001"),
        (owner.as_str(), "Owner#0002"),
        (human.as_str(), "Ann#0003"),
    ];
    let kinds = |page: &ActivityPage| -> Vec<(String, String)> {
        page.items
            .iter()
            .map(|e| (e.branch_name.clone(), e.actor_kind.clone()))
            .collect()
    };
    let unknown = |page: &ActivityPage| {
        page.items
            .iter()
            .all(|e| e.actor_kind == ACTOR_UNKNOWN && e.agent_of_handle.is_none())
    };

    t.user.users = Arc::new(NoAccounts);
    t.user.agents = parents(&[(&agent, &owner)]);
    let page = t
        .user
        .activity(as_user(&u), String::new(), 10)
        .await
        .expect("a failed users lookup never fails the page");
    assert!(unknown(&page) && page.items.len() == 3, "{:?}", kinds(&page));
    assert!(page.items.iter().all(|e| e.actor_handle.is_none()));

    t.user.users = handles(&known);
    t.user.agents = Arc::new(NoAgents);
    let page = t
        .user
        .activity(as_user(&u), String::new(), 10)
        .await
        .expect("a failed parents lookup never fails the page");
    assert!(unknown(&page) && page.items.len() == 3, "{:?}", kinds(&page));
    assert_eq!(item(&page, "by-human").actor_handle.as_deref(), Some("Ann#0003"));

    t.user.agents = parents(&[(&agent, &owner)]);
    let page = t.user.activity(as_user(&u), String::new(), 10).await.unwrap();
    forget_events(&t.pool, &[id]).await;
    let gone = item(&page, "by-deleted");
    assert_eq!(
        (gone.actor_kind.as_str(), gone.actor_handle.as_deref()),
        (ACTOR_UNKNOWN, None),
        "a user accounts no longer knows"
    );
    assert_eq!(item(&page, "by-human").actor_kind, ACTOR_PERSON);
}

#[tokio::test]
async fn the_cursor_pages_without_a_gap_or_a_duplicate_at_an_equal_time() {
    let Some(mut t) = ops(Loreserver::Absent, None).await else {
        return;
    };
    t.user.users = handles(&[]);
    t.user.agents = parents(&[]);
    let u = someone(&t.pool, "act").await;
    let id = readable(&t, &u, "games/paged").await;
    let same = "2026-12-01T10:00:00.123456Z";
    for n in 0..5 {
        push(&t.pool, &id, &format!("same-{n}"), None, "m", Some(same)).await;
    }
    push(&t.pool, &id, "earlier-0", None, "m", Some("2026-11-30T10:00:00Z")).await;
    push(&t.pool, &id, "earlier-1", None, "m", Some("2026-11-29T10:00:00Z")).await;
    push(&t.pool, &id, "newest", None, "m", None).await;

    assert_refused(
        t.user.activity(as_user(&u), String::new(), 0).await,
        Status::Invalid,
        ZERO_LIMIT,
    );
    for bad in ["x", "1.", ".2", "1.2.3"] {
        assert_refused(
            t.user.activity(as_user(&u), bad.into(), 2).await,
            Status::Invalid,
            MALFORMED_CURSOR,
        );
    }
    let mut seen = Vec::new();
    let mut cursor = String::new();
    loop {
        let page = t.user.activity(as_user(&u), cursor, 2).await.unwrap();
        assert!(page.items.len() <= 2);
        seen.extend(page.items.iter().map(|e| e.branch_name.clone()));
        if page.next.is_empty() {
            break;
        }
        cursor = page.next;
    }
    forget_events(&t.pool, &[id]).await;
    assert_eq!(
        seen,
        [
            "newest",
            "same-4",
            "same-3",
            "same-2",
            "same-1",
            "same-0",
            "earlier-0",
            "earlier-1"
        ]
    );
}

/// A `branch_created` event as the reconcile writes it; `seeded` for a first sighting of the repository.
async fn created(pool: &PgPool, id: &RepositoryId, branch: &str, seeded: bool, at: Option<&str>) {
    let created = BranchCreated {
        repository: to_hex(id),
        branch: "07".repeat(16),
        branch_name: branch.into(),
        head: "bb".repeat(32),
        pushed_by: None,
        seeded,
        revisions: Vec::new(),
        revisions_truncated: false,
        on_default_branch: false,
    };
    event(
        pool,
        id,
        BRANCH_CREATED.topic(),
        None,
        serde_json::to_value(created).unwrap(),
        at,
    )
    .await;
}

#[tokio::test]
async fn a_seeded_branch_creation_is_nobodys_activity() {
    let Some(mut t) = ops(Loreserver::Absent, None).await else {
        return;
    };
    t.user.users = handles(&[]);
    t.user.agents = parents(&[]);
    let u = someone(&t.pool, "act").await;
    let id = readable(&t, &u, "games/seeded").await;
    created(&t.pool, &id, "new", false, None).await;
    created(&t.pool, &id, "seeded", true, None).await;

    // The seeded row is the newest: a page of one shows "new" with no next only when SQL leaves it out.
    let page = t.user.activity(as_user(&u), String::new(), 1).await.unwrap();
    forget_events(&t.pool, &[id]).await;
    assert_eq!(branches(&page), ["new"], "{page:?}");
    assert!(page.next.is_empty(), "{page:?}");
    assert_eq!(item(&page, "new").kind, "branch_created");
}

#[tokio::test]
async fn a_global_reader_sees_no_pending_or_unregistered_repository() {
    let Some(mut t) = ops(Loreserver::Absent, None).await else {
        return;
    };
    t.user.users = handles(&[]);
    t.user.agents = parents(&[]);
    let u = someone(&t.pool, "act").await;
    t.authz.holds_globally(&u, &[READ]);
    let shown = fresh_id(&t.pool).await;
    insert_named(&t.rows, &shown, "games/global").await;
    let pending = fresh_id(&t.pool).await;
    t.rows.insert(&pending, "games/global-pending", false).await;
    let unregistered = fresh_id(&t.pool).await;
    let all = [shown, pending, unregistered];
    // Far in the future, so no other test's event sits between them.
    push(
        &t.pool,
        &unregistered,
        "global-unregistered",
        None,
        "x",
        Some("2999-01-01T00:00:00.000003Z"),
    )
    .await;
    push(
        &t.pool,
        &pending,
        "global-pending",
        None,
        "x",
        Some("2999-01-01T00:00:00.000002Z"),
    )
    .await;
    push(
        &t.pool,
        &shown,
        "global-shown",
        None,
        "x",
        Some("2999-01-01T00:00:00.000001Z"),
    )
    .await;

    let page = t.user.activity(as_user(&u), String::new(), 1).await.unwrap();
    forget_events(&t.pool, &all).await;
    assert_eq!(branches(&page), ["global-shown"], "{page:?}");
}
