//! `public_search`: what a query and a topic match, the order and its cursor, and that only what the
//! anonymous client reads now is found.

use super::user::{assert_refused, insert_named, ops, registered_at, Handles, Loreserver, Ops, ANONYMOUS};
use super::*;
use crate::details::MALFORMED_TOPIC;
use crate::search::MALFORMED_QUERY;
use crate::service::READ;
use lorehubapi::{Repository, RepositoryPage, User, MAX_CURSOR_BYTES, MAX_QUERY_BYTES, MAX_TOPIC_BYTES};

/// A granted repository the anonymous client reads.
async fn public(t: &Ops, name: &str, description: Option<&str>, topics: &[&str], pushed: Option<&str>) -> RepositoryId {
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, name).await;
    sqlx::query(
        "UPDATE lorehub.repositories SET description = $2, topics = $3, last_push_at = $4::text::timestamptz, \
         last_push_by = CASE WHEN $4 IS NULL THEN NULL ELSE 'p9' END WHERE id = $1",
    )
    .bind(&id[..])
    .bind(description)
    .bind(super::names(topics))
    .bind(pushed)
    .execute(&t.pool)
    .await
    .unwrap();
    t.authz.holds_on(&format!("client {ANONYMOUS}"), &id, &[READ]);
    id
}

async fn search(t: &Ops, query: &str, topic: &str, cursor: &str, limit: u32) -> Result<RepositoryPage, Error> {
    t.user
        .public_search(query.into(), topic.into(), cursor.into(), limit)
        .await
}

/// The names found, sorted.
async fn found(t: &Ops, query: &str, topic: &str) -> Vec<String> {
    let page = search(t, query, topic, "", 100).await.unwrap();
    let mut names: Vec<String> = page.repositories.into_iter().map(|r| r.name).collect();
    names.sort();
    names
}

async fn searchable() -> Option<Ops> {
    let mut t = ops(Loreserver::Absent, Some(ANONYMOUS)).await?;
    t.user.users = Arc::new(Handles(vec![("p9".into(), "Pusher#0009".into())]));
    Some(t)
}

#[tokio::test]
async fn a_query_matches_a_part_of_the_name_description_or_a_topic_and_a_topic_the_whole_one() {
    let Some(t) = searchable().await else { return };
    public(&t, "games/Castle", None, &["unreal", "rpg"], None).await;
    public(&t, "games/moat", Some("Around a CASTLE, 100% wet"), &["unreal-5"], None).await;
    public(&t, "tools/snake_case", Some("50 percent"), &["castle-kit"], None).await;
    public(&t, "tools/plain", None, &[], None).await;

    assert_eq!(
        found(&t, "cAsTlE", "").await,
        ["games/Castle", "games/moat", "tools/snake_case"]
    );
    assert_eq!(found(&t, "100%", "").await, ["games/moat"]);
    assert_eq!(found(&t, "%", "").await, ["games/moat"], "% is itself");
    assert_eq!(found(&t, "_", "").await, ["tools/snake_case"], "_ is itself");
    assert_eq!(found(&t, "\\", "").await, Vec::<String>::new());

    assert_eq!(found(&t, "", "unreal").await, ["games/Castle"], "not unreal-5");
    assert_eq!(found(&t, "", "Unreal").await, ["games/Castle"]);
    assert_eq!(found(&t, "castle", "unreal-5").await, ["games/moat"], "both must match");
    assert_eq!(found(&t, "plain", "unreal").await, Vec::<String>::new());
    assert_eq!(found(&t, "", "").await.len(), 4, "both empty lists all");
}

/// Equal push times and never pushed rows are the places a cursor by time alone loses or repeats.
#[tokio::test]
async fn paging_is_latest_push_first_and_loses_and_repeats_nothing() {
    let Some(t) = searchable().await else { return };
    let (old, new) = ("2026-12-10 08:00:00.000001+00", "2026-12-10 08:00:00.000002+00");
    let mut want = Vec::new();
    for pushed in [Some(new), Some(old), None] {
        let mut same = Vec::new();
        for _ in 0..3 {
            same.push(to_hex(&public(&t, "games/paged", None, &[], pushed).await));
        }
        same.sort();
        want.extend(same);
    }
    for limit in 1..=9 {
        let (mut got, mut cursor) = (Vec::new(), String::new());
        loop {
            let page = search(&t, "paged", "", &cursor, limit).await.unwrap();
            assert!(page.repositories.len() <= limit as usize);
            got.extend(page.repositories.into_iter().map(|r| r.id));
            cursor = page.next;
            if cursor.is_empty() || got.len() > want.len() {
                break;
            }
        }
        assert_eq!(got, want, "pages of {limit}");
    }
}

#[tokio::test]
async fn a_row_carries_the_listed_fields_with_no_action_and_no_user_id() {
    let Some(t) = searchable().await else { return };
    let id = public(
        &t,
        "games/shown",
        Some("open"),
        &["rpg"],
        Some("2026-12-10 08:00:00+00"),
    )
    .await;
    let page = search(&t, "", "", "", 1).await.unwrap();
    let want = Repository {
        id: to_hex(&id),
        name: "games/shown".into(),
        actions: Vec::new(),
        description: Some("open".into()),
        default_branch: None,
        last_push_at: Some("2026-12-10T08:00:00.000000Z".into()),
        last_push_by: None,
        last_push_handle: Some("Pusher#0009".into()),
        locks: None,
        topics: vec!["rpg".into()],
        registered_at: registered_at(&t.pool, &id).await,
        stars: 0,
        watchers: 0,
    };
    assert_eq!(
        page,
        RepositoryPage {
            repositories: vec![want],
            next: String::new()
        }
    );
}

#[tokio::test]
async fn only_what_the_anonymous_client_reads_now_is_found() {
    let Some(mut t) = searchable().await else { return };
    let closing = public(&t, "games/closing", None, &["seen"], None).await;
    public(&t, "games/open", None, &["seen"], None).await;
    let private = public(&t, "games/private", None, &["seen"], None).await;
    let anonymous = format!("client {ANONYMOUS}");
    t.authz.holds_on(&anonymous, &private, &[]);
    t.authz.holds_on("p1", &private, &[READ]);
    let namesake = public(&t, "games/namesake", None, &["seen"], None).await;
    t.authz.holds_on(&anonymous, &namesake, &[]);
    t.authz.holds_on(ANONYMOUS, &namesake, &[READ]);
    let pending = fresh_id(&t.pool).await;
    insert_pending(&t.rows, &pending, "p1").await;
    t.authz.holds_on(&anonymous, &pending, &[READ]);

    assert_eq!(found(&t, "", "").await, ["games/closing", "games/open"]);
    t.authz.holds_on(&anonymous, &closing, &[]);
    assert_eq!(found(&t, "", "seen").await, ["games/open"], "gone on the next call");

    t.user.public_client = None;
    let page = search(&t, "", "", "", 10).await.unwrap();
    assert_eq!(page, RepositoryPage::default(), "no anonymous client, nothing public");
}

#[tokio::test]
async fn each_field_holds_at_its_limit_and_is_refused_past_it() {
    let Some(t) = searchable().await else { return };
    let id = public(&t, "games/limits", None, &[], None).await;
    let at_cap = "a".repeat(MAX_QUERY_BYTES);
    search(&t, &at_cap, "", "", 10).await.unwrap();
    for query in [format!("{at_cap}a"), "a\0".into()] {
        assert_refused(search(&t, &query, "", "", 10).await, Status::Invalid, MALFORMED_QUERY);
    }
    let at_cap = "a".repeat(MAX_TOPIC_BYTES);
    search(&t, "", &at_cap, "", 10).await.unwrap();
    for topic in [format!("{at_cap}a"), "a b".into(), "-a".into()] {
        assert_refused(search(&t, "", &topic, "", 10).await, Status::Invalid, MALFORMED_TOPIC);
    }
    let hex = to_hex(&id);
    let padded = |len: usize| format!("{}.{hex}", "0".repeat(len - hex.len() - 1));
    search(&t, "", "", &padded(MAX_CURSOR_BYTES), 10).await.unwrap();
    search(&t, "", "", &format!("{}.{hex}", i64::MIN), 10).await.unwrap();
    let malformed = [
        padded(MAX_CURSOR_BYTES + 1),
        "x".into(),
        format!("x.{hex}"),
        "-.zz".into(),
        format!("9223372036854775808.{hex}"),
    ];
    for cursor in malformed {
        assert_refused(search(&t, "", "", &cursor, 10).await, Status::Invalid, MALFORMED_CURSOR);
    }
    assert_refused(search(&t, "", "", "", 0).await, Status::Invalid, ZERO_LIMIT);
}

#[tokio::test]
async fn a_limit_over_the_cap_is_clamped() {
    let Some(t) = searchable().await else { return };
    for _ in 0..=MAX_PAGE_LIMIT {
        public(&t, "games/many", None, &[], None).await;
    }
    let page = search(&t, "", "", "", u32::MAX).await.unwrap();
    assert_eq!(page.repositories.len(), MAX_PAGE_LIMIT as usize);
    assert!(!page.next.is_empty());
}
