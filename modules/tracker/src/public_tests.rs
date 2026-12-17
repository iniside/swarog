//! The public project and item reads against the local Postgres and an in-memory authz double.

use opsapi::{Error, Status};
use trackerapi::{Item, ItemPage, Items, User, CREATE_PROJECT, MAX_SHOWN, OBJECT_GIT_COMMIT};

use crate::items::UNKNOWN_ITEM;
use crate::links_tests::{plant_incoming, pool};
use crate::service::{MALFORMED_CURSOR, NEGATIVE_LIMIT, UNKNOWN_PROJECT};
use crate::test_support::{assert_refused, fixture, new_item, who, Fixture, ALICE, BOB};

#[tokio::test]
async fn a_public_project_is_read_without_a_caller_and_without_authz() {
    let f = fixture().await;
    let created = f.create(ALICE, "SWG", true).await.unwrap();
    *f.authz.down.lock().unwrap() = Some(Error::unavailable("authz down"));
    let seen = f.projects.public_project(created.id.clone()).await.unwrap();
    assert_eq!(
        (seen.id.as_str(), seen.key.as_str(), seen.public),
        (created.id.as_str(), "SWG", true)
    );
    assert!(seen.actions.is_empty(), "the anonymous caller holds nothing");
}

#[tokio::test]
async fn a_private_or_pending_project_is_not_found_without_a_caller() {
    let f = fixture().await;
    let private = f.create(ALICE, "SWG", false).await.unwrap();
    assert_refused(
        f.projects.public_project(private.id.clone()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );

    let public = f.create(ALICE, "PUB", true).await.unwrap();
    f.projects.public_project(public.id.clone()).await.unwrap();
    f.projects
        .set_visibility(who(ALICE), public.id.clone(), false, true)
        .await
        .unwrap();
    assert_refused(
        f.projects.public_project(public.id).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );

    let pending = f.pending("EEE", true).await;
    assert_refused(
        f.projects.public_project(pending.id).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    let missing = "00000000-0000-4000-8000-000000000999".to_string();
    assert_refused(
        f.projects.public_project(missing).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        f.projects.public_project("not-a-uuid".into()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
}

#[tokio::test]
async fn public_projects_pages_only_the_granted_public_projects_by_key() {
    let f = fixture().await;
    f.authz.holds_globally(BOB, &[CREATE_PROJECT]);
    f.create(ALICE, "AAA", false).await.unwrap();
    f.create(ALICE, "BBB", true).await.unwrap();
    f.create(BOB, "CCC", true).await.unwrap();
    f.create(BOB, "DDD", false).await.unwrap();
    f.pending("EEE", true).await;
    f.create(ALICE, "FFF", true).await.unwrap();
    *f.authz.down.lock().unwrap() = Some(Error::unavailable("authz down"));

    let mut seen = Vec::new();
    let mut cursor = String::new();
    loop {
        let page = f.projects.public_projects(cursor, 1).await.unwrap();
        assert!(page.projects.len() <= 1);
        assert!(page.projects.iter().all(|p| p.public && p.actions.is_empty()));
        seen.extend(page.projects.iter().map(|p| p.key.clone()));
        if page.next.is_empty() {
            break;
        }
        cursor = page.next;
    }
    assert_eq!(seen, ["BBB", "CCC", "FFF"]);

    let first = f.projects.public_projects(String::new(), 2).await.unwrap();
    assert_eq!(first.next, "CCC");
    let all = f.projects.public_projects(String::new(), 0).await.unwrap();
    assert_eq!(all.projects.len(), 3);
    assert!(all.next.is_empty());
}

#[tokio::test]
async fn public_projects_refuses_a_negative_limit_and_a_malformed_cursor() {
    let f = fixture().await;
    assert_refused(
        f.projects.public_projects(String::new(), -1).await,
        Status::Invalid,
        NEGATIVE_LIMIT,
    );
    for cursor in ["swg", "A", &"A".repeat(300)] {
        assert_refused(
            f.projects.public_projects(cursor.to_string(), 0).await,
            Status::Invalid,
            MALFORMED_CURSOR,
        );
    }
}

fn items(f: &Fixture) -> &dyn Items {
    &f.projects
}

/// An item of `project` titled `title` with `body`, created by ALICE.
async fn item(f: &Fixture, project: &str, title: &str, body: &str) -> Item {
    let mut new = new_item(project, title);
    new.body = body.into();
    new.distinct_because = "a test item".into();
    f.create_item(ALICE, new).await.unwrap()
}

async fn link(f: &Fixture, from: &str, kind: &str, to_kind: &str, to: &str) {
    let none = String::new;
    items(f)
        .link(
            who(ALICE),
            from.into(),
            kind.into(),
            to_kind.into(),
            to.into(),
            none(),
            none(),
        )
        .await
        .unwrap();
}

async fn public_list(f: &Fixture, project: &str, query: &str, cursor: &str, limit: i64) -> Result<ItemPage, Error> {
    items(f)
        .public_items(project.into(), query.into(), Vec::new(), cursor.into(), limit)
        .await
}

async fn public_keys(f: &Fixture, project: &str, query: &str) -> Vec<String> {
    public_list(f, project, query, "", 0)
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|i| i.key)
        .collect()
}

#[tokio::test]
async fn a_public_item_is_read_without_a_caller_and_without_authz() {
    let f = fixture().await;
    let public = f.create(ALICE, "PUB", true).await.unwrap().id;
    let shown = item(&f, &public, "public wombat", "a body").await;
    *f.authz.down.lock().unwrap() = Some(Error::unavailable("authz down"));
    let seen = items(&f).public_item(shown.key.clone()).await.unwrap();
    assert_eq!(seen.item, shown);
    assert_eq!(public_keys(&f, &public, "").await, std::slice::from_ref(&shown.key));
}

#[tokio::test]
async fn an_item_of_a_private_or_pending_project_is_not_found_without_a_caller() {
    let f = fixture().await;
    let private = f.create(ALICE, "PRV", false).await.unwrap().id;
    let hidden = item(&f, &private, "private numbat", "").await;
    assert_refused(
        items(&f).public_item(hidden.key.clone()).await,
        Status::NotFound,
        UNKNOWN_ITEM,
    );
    assert_refused(
        public_list(&f, &private, "", "", 0).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );

    let public = f.create(ALICE, "PUB", true).await.unwrap().id;
    let was_public = item(&f, &public, "public wombat", "").await;
    items(&f).public_item(was_public.key.clone()).await.unwrap();
    f.projects
        .set_visibility(who(ALICE), public.clone(), false, true)
        .await
        .unwrap();
    assert_refused(
        items(&f).public_item(was_public.key).await,
        Status::NotFound,
        UNKNOWN_ITEM,
    );
    assert_refused(
        public_list(&f, &public, "", "", 0).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );

    let pending = f.pending("EEE", true).await;
    assert_refused(
        public_list(&f, &pending.id, "", "", 0).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        items(&f).public_item("PUB-99".into()).await,
        Status::NotFound,
        UNKNOWN_ITEM,
    );
    assert_refused(
        items(&f).public_item("not-a-key".into()).await,
        Status::NotFound,
        UNKNOWN_ITEM,
    );
}

/// A link whose other end is in a private project shows nothing of it to the anonymous caller,
/// either way, and is not counted (MAX_SHOWN hidden links leave more_links unset); a link within the public project and an external one show.
#[tokio::test]
async fn public_item_hides_a_link_to_or_from_a_private_item() {
    let f = fixture().await;
    let public = f.create(ALICE, "PUB", true).await.unwrap().id;
    let private = f.create(ALICE, "PRV", false).await.unwrap().id;
    let shown = item(&f, &public, "shown", "").await;
    let near = item(&f, &public, "near", "").await;
    let hidden = item(&f, &private, "hidden", "").await;
    let blocker = item(&f, &private, "blocker", "").await;
    link(&f, &shown.key, "discovered-from", "", &hidden.key).await;
    link(&f, &blocker.key, "blocks", "", &shown.key).await;
    link(&f, &near.key, "blocks", "", &shown.key).await;
    link(&f, &shown.key, "originates-from", OBJECT_GIT_COMMIT, "abc123").await;

    let member = items(&f).get_item(who(ALICE), shown.key.clone()).await.unwrap();
    assert_eq!(member.links.len(), 4, "ALICE reads both projects");
    // MAX_SHOWN more hidden links, older than the rest: counted, they would set more_links.
    plant_incoming(&pool().await, &private, &shown.id, MAX_SHOWN, "2 hours").await;
    assert!(
        items(&f)
            .get_item(who(ALICE), shown.key.clone())
            .await
            .unwrap()
            .more_links
    );
    let seen = items(&f).public_item(shown.key.clone()).await.unwrap();
    let ends: Vec<(String, String)> = seen.links.iter().map(|l| (l.from.clone(), l.to.clone())).collect();
    assert_eq!(
        ends,
        [
            (near.key.clone(), shown.key.clone()),
            (shown.key.clone(), "abc123".to_string())
        ]
    );
    assert!(!seen.more_links);
}

#[tokio::test]
async fn public_items_linked_never_matches_through_a_private_item() {
    let f = fixture().await;
    let public = f.create(ALICE, "PUB", true).await.unwrap().id;
    let private = f.create(ALICE, "PRV", false).await.unwrap().id;
    let open = item(&f, &public, "public wombat", "").await;
    let other = item(&f, &public, "public quokka", "").await;
    let near = item(&f, &public, "public bilby", "").await;
    let hidden = item(&f, &private, "private numbat", "").await;
    link(&f, &hidden.key, "blocks", "", &open.key).await;
    link(&f, &other.key, "mentions", "", &hidden.key).await;
    link(&f, &near.key, "blocks", "", &open.key).await;

    let by_hidden = format!("linked:{}", hidden.key);
    let member = items(&f)
        .list_items(
            who(ALICE),
            public.clone(),
            by_hidden.clone(),
            Vec::new(),
            String::new(),
            0,
        )
        .await
        .unwrap();
    assert_eq!(member.items.len(), 2, "ALICE reads the private far end");
    *f.authz.down.lock().unwrap() = Some(Error::unavailable("authz down"));
    assert_eq!(public_keys(&f, &public, &by_hidden).await, Vec::<String>::new());
    assert_eq!(
        public_keys(&f, &public, &format!("linked:{}", open.key)).await,
        std::slice::from_ref(&near.key)
    );
}

#[tokio::test]
async fn public_items_pages_newest_first_and_refuses_bad_arguments() {
    let f = fixture().await;
    let public = f.create(ALICE, "PUB", true).await.unwrap().id;
    let mut made = Vec::new();
    for title in ["alpha wombat", "beta quokka", "gamma bilby"] {
        made.push(item(&f, &public, title, "").await.key);
    }
    made.reverse();
    let mut seen = Vec::new();
    let mut cursor = String::new();
    loop {
        let page = public_list(&f, &public, "", &cursor, 1).await.unwrap();
        assert!(page.items.len() <= 1);
        seen.extend(page.items.into_iter().map(|i| i.key));
        if page.next.is_empty() {
            break;
        }
        cursor = page.next;
    }
    assert_eq!(seen, made);
    assert_refused(
        public_list(&f, &public, "", "", -1).await,
        Status::Invalid,
        NEGATIVE_LIMIT,
    );
    assert_eq!(
        public_list(&f, &public, "nofield:x", "", 0).await.unwrap_err().status,
        Status::Invalid
    );
    assert_eq!(
        public_list(&f, &public, "", "garbage", 0).await.unwrap_err().status,
        Status::Invalid
    );
}
