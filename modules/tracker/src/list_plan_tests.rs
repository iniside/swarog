//! The list's `plan:` filter and `plan` field, and the `-field:value` negations, against the local Postgres.

use opsapi::Status;
use trackerapi::{DocumentSynced, ItemPlan, User, STATE_IN_PROGRESS};

use crate::list_tests::{create, items, keys, list_as, project};
use crate::members::UNKNOWN_USER_NAME;
use crate::test_support::{assert_refused, fixture, plan_body, who, Fixture, ALICE};

/// Syncs the document `slug` over `version` with `steps`, each an id and its task's key ("" for a new step).
pub(crate) async fn sync_plan(
    f: &Fixture,
    project: &str,
    slug: &str,
    doc_type: &str,
    version: i64,
    steps: &[(&str, &str)],
) -> DocumentSynced {
    let title = format!("Title of {slug}");
    let steps: Vec<(&str, &str, &str, &str)> = steps.iter().map(|(id, key)| (*id, *key, "Dig", "do it")).collect();
    let (body, steps, sections) = plan_body(&title, "", "", "A marmot plan.", &steps);
    items(f)
        .sync_document(
            who(ALICE),
            project.into(),
            slug.into(),
            doc_type.into(),
            "draft".into(),
            title,
            body,
            steps,
            version,
            String::new(),
            "m".into(),
            String::new(),
            String::new(),
            sections,
        )
        .await
        .unwrap()
}

fn task_keys(synced: &DocumentSynced) -> Vec<String> {
    synced.steps.iter().map(|step| step.key.clone()).collect()
}

#[tokio::test]
async fn the_plan_filter_keeps_the_tasks_of_one_plan_and_the_field_shows_only_when_asked() {
    let f = fixture().await;
    let p = project(&f, "PLF", true).await;
    let other = project(&f, "PLO", true).await;
    let a = task_keys(&sync_plan(&f, &p, "a-plan", "plan", 0, &[("1", ""), ("2", "")]).await);
    let b = task_keys(&sync_plan(&f, &p, "b-plan", "plan", 0, &[("1", "")]).await);
    sync_plan(&f, &p, "a-note", "research", 0, &[]).await;
    sync_plan(&f, &other, "elsewhere", "plan", 0, &[("1", "")]).await;
    let plain = create(&f, &p, "plain wombat", |_| {}).await;

    assert_eq!(keys(&f, &p, "plan:a-plan").await, [a[1].clone(), a[0].clone()]);
    assert_eq!(keys(&f, &p, "plan:b-plan").await, b);
    assert_eq!(keys(&f, &p, "plan:a-plan plan:b-plan").await, Vec::<String>::new());
    assert_eq!(
        keys(&f, &p, "has:plan").await,
        [b[0].clone(), a[1].clone(), a[0].clone()]
    );
    assert_eq!(keys(&f, &p, "no:plan").await, vec![plain.key.clone()]);
    assert_eq!(
        keys(&f, &p, "-plan:a-plan").await,
        [plain.key.clone(), b[0].clone()],
        "an item in no plan stays"
    );
    for query in ["plan:a-note", "plan:elsewhere", "plan:nowhere", "-plan:nowhere"] {
        let slug = query.rsplit(':').next().unwrap();
        assert_refused(
            list_as(&f, ALICE, &p, query, &[], "", 0).await,
            Status::Invalid,
            &format!("plan: no plan with the slug {slug}; the project's plans: a-plan, b-plan"),
        );
    }

    let default = list_as(&f, ALICE, &p, "", &[], "", 0).await.unwrap();
    assert!(default.items.iter().all(|item| item.plan.is_none()));
    let public = items(&f)
        .public_items(p.clone(), "-plan:a-plan".into(), vec!["plan".into()], String::new(), 0)
        .await
        .unwrap();
    let shown: Vec<_> = public.items.into_iter().map(|item| (item.key, item.plan)).collect();
    let plan = ItemPlan {
        slug: "b-plan".into(),
        title: "Title of b-plan".into(),
    };
    assert_eq!(
        shown,
        [
            (plain.key.clone(), Some(ItemPlan::default())),
            (b[0].clone(), Some(plan))
        ]
    );
}

#[tokio::test]
async fn a_removed_steps_task_is_in_no_plan() {
    let f = fixture().await;
    let p = project(&f, "PLR", true).await;
    let first = sync_plan(&f, &p, "a-plan", "plan", 0, &[("1", ""), ("2", "")]).await;
    let tasks = task_keys(&first);
    sync_plan(&f, &p, "a-plan", "plan", first.version, &[("1", &tasks[0])]).await;
    assert_eq!(keys(&f, &p, "plan:a-plan").await, [tasks[0].clone()]);
    for query in ["no:plan", "-plan:a-plan"] {
        assert_eq!(keys(&f, &p, query).await, [tasks[1].clone()], "{query}");
    }
    assert_eq!(keys(&f, &p, "has:plan").await, [tasks[0].clone()]);
    let page = list_as(&f, ALICE, &p, "no:plan", &["plan"], "", 0).await.unwrap();
    assert_eq!(page.items[0].plan, Some(ItemPlan::default()));
}

/// A slug names a plan only within the item's project, so a link to another project's document puts the item on none.
#[tokio::test]
async fn a_link_to_another_projects_plan_is_no_plan() {
    let f = fixture().await;
    let p = project(&f, "PLH", true).await;
    let other = project(&f, "PLX", true).await;
    let own = task_keys(&sync_plan(&f, &p, "a-plan", "plan", 0, &[("1", "")]).await);
    sync_plan(&f, &other, "a-plan", "plan", 0, &[]).await;
    let stray = create(&f, &p, "stray wombat", |_| {}).await;
    let pool = testdb::test_pool().await.unwrap();
    sqlx::query(
        "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source) \
         SELECT gen_random_uuid(), 'item', $1, 'part-of', 'document', id::text, 'sync' FROM tracker.documents \
         WHERE project_id = $2::uuid",
    )
    .bind(&stray.id)
    .bind(&other)
    .execute(&pool)
    .await
    .unwrap();
    for query in ["plan:a-plan", "has:plan"] {
        assert_eq!(keys(&f, &p, query).await, own, "{query}");
    }
    let public = items(&f)
        .public_items(p.clone(), "no:plan".into(), vec!["plan".into()], String::new(), 0)
        .await
        .unwrap();
    let shown: Vec<_> = public.items.into_iter().map(|item| (item.key, item.plan)).collect();
    assert_eq!(shown, [(stray.key, Some(ItemPlan::default()))]);
}

/// A plan stored without its structure has no `plan_steps` rows, which does not read as every step removed.
#[tokio::test]
async fn a_plan_stored_without_structure_keeps_its_tasks() {
    let f = fixture().await;
    let p = project(&f, "PLL", true).await;
    let tasks = task_keys(&sync_plan(&f, &p, "a-plan", "plan", 0, &[("1", "")]).await);
    let pool = testdb::test_pool().await.unwrap();
    for table in ["plan_steps", "plan_revisions", "plan_prose"] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM tracker.{table}")))
            .execute(&pool)
            .await
            .unwrap();
    }
    for query in ["plan:a-plan", "has:plan"] {
        assert_eq!(keys(&f, &p, query).await, tasks, "{query}");
    }
    let page = list_as(&f, ALICE, &p, "", &["plan"], "", 0).await.unwrap();
    assert_eq!(page.items[0].plan.as_ref().unwrap().slug, "a-plan");
}

#[tokio::test]
async fn an_unknown_plan_names_twenty_plans_at_most() {
    let f = fixture().await;
    let p = project(&f, "PLN", true).await;
    let err = list_as(&f, ALICE, &p, "plan:nowhere", &[], "", 0).await.unwrap_err();
    assert!(err.msg.ends_with("the project's plans: none"), "{}", err.msg);
    for n in 10..31 {
        sync_plan(&f, &p, &format!("plan-{n}"), "plan", 0, &[]).await;
    }
    let err = list_as(&f, ALICE, &p, "plan:nowhere", &[], "", 0).await.unwrap_err();
    assert!(err.msg.ends_with("plan-28, plan-29"), "{}", err.msg);
}

/// One item holds a value in every negatable field, the other in none that may be empty: each negation drops the
/// first and keeps the second.
#[tokio::test]
async fn every_negation_drops_the_holder_and_keeps_an_item_with_no_value() {
    let f = fixture().await;
    let p = project(&f, "NEG", true).await;
    let area = f
        .projects
        .add_area(who(ALICE), p.clone(), "store".into())
        .await
        .unwrap();
    let synced = sync_plan(&f, &p, "a-plan", "plan", 0, &[("1", "")]).await;
    let plan_task = task_keys(&synced)[0].clone();
    let full = create(&f, &p, "full quokka", |new| {
        new.item_type = "feature".into();
        new.priority = "now".into();
        new.flags = vec!["security".into(), "unconfirmed".into()];
        new.area = area.id.clone();
        new.owner = "Bob#0002".into();
        new.delegate = "Bob#0002".into();
        new.on_behalf_of = "Bob#0002".into();
        new.model = "opus".into();
    })
    .await;
    let milestone = f.new_milestone(ALICE, &p, "Ashfall Alpha").await.unwrap();
    let none = String::new;
    let on = items(&f)
        .set_item_milestone(who(ALICE), full.key.clone(), full.version, milestone.id, none(), none())
        .await
        .unwrap();
    items(&f)
        .claim(who(ALICE), full.key.clone(), "Bob#0002".into(), none(), 0)
        .await
        .unwrap();
    let pool = testdb::test_pool().await.unwrap();
    sqlx::query("UPDATE tracker.items SET state = $2 WHERE id = $1::uuid")
        .bind(&on.id)
        .bind(STATE_IN_PROGRESS)
        .execute(&pool)
        .await
        .unwrap();
    let bare = create(&f, &p, "bare wombat", |_| {}).await;
    sqlx::query("UPDATE tracker.items SET owner = NULL WHERE id = $1::uuid")
        .bind(&bare.id)
        .execute(&pool)
        .await
        .unwrap();
    for query in [
        "-state:in-progress",
        "-type:feature",
        "-priority:now",
        "-flag:security",
        "-flag:security -flag:unconfirmed",
        "-area:store",
        &format!("-area:{}", area.id),
        "-owner:Bob#0002",
        "-delegate:Bob#0002",
        "-claimed_for:Bob#0002",
        "-on_behalf_of:Bob#0002",
        "-model:opus",
        "-milestone:\"ashfall ALPHA\"",
    ] {
        assert_eq!(
            keys(&f, &p, query).await,
            [bare.key.clone(), plan_task.clone()],
            "{query}"
        );
    }
    assert_eq!(keys(&f, &p, "-plan:a-plan").await, [bare.key.clone(), full.key.clone()]);
    assert_eq!(keys(&f, &p, "-type:feature -plan:a-plan").await, vec![bare.key.clone()]);
    for (query, msg) in [
        ("-owner:Nobody#9999", "owner: no user has the handle Nobody#9999"),
        (
            "-milestone:Gamma",
            "milestone: no milestone titled Gamma; the project's milestones: Ashfall Alpha",
        ),
    ] {
        assert_refused(list_as(&f, ALICE, &p, query, &[], "", 0).await, Status::Invalid, msg);
    }
}

/// A user the purge cleared from `on_behalf_of` matches no handle, so a negation keeps the item.
#[tokio::test]
async fn a_negation_keeps_an_item_whose_user_was_purged() {
    let f = fixture().await;
    let p = project(&f, "NGP", true).await;
    let item = create(&f, &p, "for bob", |new| new.on_behalf_of = "Bob#0002".into()).await;
    let pool = testdb::test_pool().await.unwrap();
    sqlx::query("UPDATE tracker.items SET on_behalf_of = NULL, on_behalf_of_deleted = true WHERE id = $1::uuid")
        .bind(&item.id)
        .execute(&pool)
        .await
        .unwrap();
    let page = list_as(&f, ALICE, &p, "-on_behalf_of:Bob#0002", &["on_behalf_of"], "", 0)
        .await
        .unwrap();
    assert_eq!(page.items[0].on_behalf_of.as_deref(), Some(UNKNOWN_USER_NAME));
}
