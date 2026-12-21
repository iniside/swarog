//! The item list: each filter, presence, words, `linked:` through a private project, field
//! selection, paging and the caps, against the local Postgres, the in-memory authz and directory.

use opsapi::{Error, Status};
use trackerapi::{
    Item, ItemPage, ItemSummary, Items, User, CONTRIBUTOR_ROLE, DEFAULT_SUMMARY_FIELDS, MAX_CURSOR_BYTES,
    MAX_HANDLE_BYTES, MAX_QUERY_BYTES, MAX_QUERY_TOKENS, PRESENCE_FIELDS, QUERY_FIELDS, SIMILARITY_THRESHOLD, STATES,
    STATE_IN_PROGRESS,
};

use crate::items::CreateItem;
use crate::list_plan_tests::sync_plan;
use crate::members::UNKNOWN_USER_NAME;
use crate::query::{encode_cursor, parse, Query, FOREIGN_CURSOR, NOT_AN_ITEM_KEY};
use crate::service::MALFORMED_CURSOR;
use crate::test_support::{assert_refused, fixture, new_item, who, Fixture, ALICE, BOB};

pub(crate) fn items(f: &Fixture) -> &dyn Items {
    &f.projects
}

pub(crate) async fn list_as(
    f: &Fixture,
    user: &str,
    project: &str,
    query: &str,
    fields: &[&str],
    cursor: &str,
    limit: i64,
) -> Result<ItemPage, Error> {
    let fields = fields.iter().map(|field| field.to_string()).collect();
    items(f)
        .list_items(who(user), project.into(), query.into(), fields, cursor.into(), limit)
        .await
}

/// The keys ALICE's list of `project` answers for `query`.
pub(crate) async fn keys(f: &Fixture, project: &str, query: &str) -> Vec<String> {
    let page = list_as(f, ALICE, project, query, &[], "", 0).await.unwrap();
    page.items.into_iter().map(|item| item.key).collect()
}

pub(crate) async fn create(f: &Fixture, project: &str, title: &str, set: impl FnOnce(&mut CreateItem)) -> Item {
    let mut new = new_item(project, title);
    new.distinct_because = "a test item".into();
    set(&mut new);
    f.create_item(ALICE, new).await.unwrap()
}

/// A public project `KEY` of ALICE where BOB is a contributor.
pub(crate) async fn project(f: &Fixture, key: &str, public: bool) -> String {
    let id = f.create(ALICE, key, public).await.unwrap().id;
    f.authz.grants(BOB, &id, CONTRIBUTOR_ROLE);
    id
}

#[tokio::test]
async fn each_field_filter_keeps_only_the_items_holding_its_value() {
    let f = fixture().await;
    let p = project(&f, "LST", true).await;
    let area = f
        .projects
        .add_area(who(ALICE), p.clone(), "backend".into())
        .await
        .unwrap();
    let plain = create(&f, &p, "plain wombat", |_| {}).await;
    let full = create(&f, &p, "full quokka", |new| {
        new.item_type = "feature".into();
        new.priority = "now".into();
        new.flags = vec!["security".into(), "unconfirmed".into()];
        new.area = area.id.clone();
        new.owner = "Bob#0002".into();
        new.model = "opus".into();
    })
    .await;
    let version = full.version;
    let none = String::new;
    items(&f)
        .set_state(
            who(ALICE),
            full.key.clone(),
            version,
            STATE_IN_PROGRESS.into(),
            none(),
            none(),
            none(),
            none(),
            none(),
            none(),
        )
        .await
        .unwrap();
    let only_full = vec![full.key.clone()];
    for query in [
        "state:in-progress",
        "type:feature",
        "priority:now",
        "flag:security",
        "flag:security flag:unconfirmed",
        &format!("area:{}", area.id),
        "area:backend",
        "owner:Bob#0002",
        "model:opus",
    ] {
        assert_eq!(keys(&f, &p, query).await, only_full, "{query}");
    }
    assert_eq!(keys(&f, &p, "state:open").await, vec![plain.key.clone()]);
    assert_eq!(keys(&f, &p, "owner:Alice#0001").await, vec![plain.key.clone()]);
    assert_eq!(keys(&f, &p, "state:open type:feature").await, Vec::<String>::new());
    assert_eq!(keys(&f, &p, "").await, vec![full.key.clone(), plain.key.clone()]);
}

#[tokio::test]
async fn each_user_field_filter_reads_its_own_column() {
    let f = fixture().await;
    let p = project(&f, "LSU", true).await;
    // One item per user field, BOB in that field alone.
    let owner = create(&f, &p, "owner wombat", |new| new.owner = "Bob#0002".into()).await;
    let delegate = create(&f, &p, "delegate quokka", |new| new.delegate = "Bob#0002".into()).await;
    // An on_behalf_of item is owned by that user unless an owner is named.
    let on_behalf_of = create(&f, &p, "behalf numbat", |new| {
        new.on_behalf_of = "Bob#0002".into();
        new.owner = "Alice#0001".into();
    })
    .await;
    let claimed_for = create(&f, &p, "claimed bilby", |_| {}).await;
    items(&f)
        .claim(who(ALICE), claimed_for.key.clone(), "Bob#0002".into(), String::new(), 0)
        .await
        .unwrap();
    for (field, item) in [
        ("owner", &owner),
        ("delegate", &delegate),
        ("on_behalf_of", &on_behalf_of),
        ("claimed_for", &claimed_for),
    ] {
        assert_eq!(
            keys(&f, &p, &format!("{field}:Bob#0002")).await,
            vec![item.key.clone()],
            "{field}"
        );
    }
}

#[tokio::test]
async fn has_claimed_for_needs_claimed_for_not_only_a_claim() {
    let f = fixture().await;
    let p = project(&f, "PRC", true).await;
    let own = create(&f, &p, "own claim", |_| {}).await;
    items(&f)
        .claim(who(ALICE), own.key.clone(), String::new(), String::new(), 0)
        .await
        .unwrap();
    let for_bob = create(&f, &p, "claim for bob", |_| {}).await;
    items(&f)
        .claim(who(ALICE), for_bob.key.clone(), "Bob#0002".into(), String::new(), 0)
        .await
        .unwrap();
    assert_eq!(keys(&f, &p, "has:claimed_for").await, vec![for_bob.key.clone()]);
    assert_eq!(keys(&f, &p, "no:claimed_for").await, vec![own.key.clone()]);
}

#[tokio::test]
async fn has_and_no_split_the_items_on_every_presence_field() {
    let f = fixture().await;
    let p = project(&f, "PRS", true).await;
    let area = f.projects.add_area(who(ALICE), p.clone(), "ui".into()).await.unwrap();
    let pool = testdb::test_pool().await.unwrap();
    // One item per presence field holding that field alone, so a filter reading another field's
    // column answers another item.
    let mut holders = Vec::new();
    for field in PRESENCE_FIELDS.iter() {
        let item = create(&f, &p, &format!("only {field}"), |new| match *field {
            "priority" => new.priority = "later".into(),
            "flag" => new.flags = vec!["security".into()],
            "area" => new.area = area.id.clone(),
            "owner" => {}
            "delegate" => new.delegate = "Bob#0002".into(),
            "claimed_for" => {}
            "on_behalf_of" => new.on_behalf_of = "Bob#0002".into(),
            "model" => new.model = "opus".into(),
            "milestone" => {}
            "plan" => {}
            other => panic!("no item sets the presence field {other}"),
        })
        .await;
        if *field == "claimed_for" {
            items(&f)
                .claim(who(ALICE), item.key.clone(), "Bob#0002".into(), String::new(), 0)
                .await
                .unwrap();
        }
        if *field == "milestone" {
            let milestone = f.new_milestone(ALICE, &p, "Ashfall Alpha").await.unwrap();
            items(&f)
                .set_item_milestone(
                    who(ALICE),
                    item.key.clone(),
                    item.version,
                    milestone.id,
                    String::new(),
                    String::new(),
                )
                .await
                .unwrap();
        }
        if *field == "plan" {
            sync_plan(&f, &p, "a-plan", "plan", 0, &[("1", "")]).await;
            let sql = "UPDATE tracker.links SET from_id = $1 WHERE kind = 'part-of' AND from_id IN \
                       (SELECT id::text FROM tracker.items WHERE project_id = $2::uuid)";
            sqlx::query(sql).bind(&item.id).bind(&p).execute(&pool).await.unwrap();
            sqlx::query("DELETE FROM tracker.items WHERE project_id = $1::uuid AND type = 'task'")
                .bind(&p)
                .execute(&pool)
                .await
                .unwrap();
        }
        if *field != "owner" {
            sqlx::query("UPDATE tracker.items SET owner = NULL WHERE id = $1::uuid")
                .bind(&item.id)
                .execute(&pool)
                .await
                .unwrap();
        }
        holders.push((*field, item.key));
    }
    let newest_first: Vec<String> = holders.iter().rev().map(|(_, key)| key.clone()).collect();
    for (field, key) in &holders {
        let others: Vec<String> = newest_first.iter().filter(|other| *other != key).cloned().collect();
        assert_eq!(
            keys(&f, &p, &format!("has:{field}")).await,
            vec![key.clone()],
            "has:{field}"
        );
        assert_eq!(keys(&f, &p, &format!("no:{field}")).await, others, "no:{field}");
    }
    assert_refused(
        list_as(&f, ALICE, &p, "no:state", &[], "", 0).await,
        Status::Invalid,
        &format!("no: one of {}", PRESENCE_FIELDS.join(", ")),
    );
    assert_refused(
        list_as(&f, ALICE, &p, "has:title", &[], "", 0).await,
        Status::Invalid,
        &format!("has: one of {}", PRESENCE_FIELDS.join(", ")),
    );
}

#[tokio::test]
async fn a_cleared_on_behalf_of_still_has_one() {
    let f = fixture().await;
    let p = project(&f, "DEL", true).await;
    let item = create(&f, &p, "for bob", |new| new.on_behalf_of = "Bob#0002".into()).await;
    let pool = testdb::test_pool().await.unwrap();
    sqlx::query("UPDATE tracker.items SET on_behalf_of = NULL, on_behalf_of_deleted = true, created_by = NULL WHERE id = $1::uuid")
        .bind(&item.id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(keys(&f, &p, "has:on_behalf_of").await, vec![item.key.clone()]);
    assert_eq!(keys(&f, &p, "no:on_behalf_of").await, Vec::<String>::new());
    let page = list_as(&f, ALICE, &p, "", &["on_behalf_of", "created_by"], "", 0)
        .await
        .unwrap();
    let shown = &page.items[0];
    assert_eq!(shown.on_behalf_of.as_deref(), Some(UNKNOWN_USER_NAME));
    assert_eq!(shown.created_by.as_deref(), Some(UNKNOWN_USER_NAME));
}

#[tokio::test]
async fn words_match_a_close_title_or_every_word_of_title_and_body() {
    let f = fixture().await;
    let p = project(&f, "TXT", true).await;
    let crash = create(&f, &p, "login crashes on startup", |_| {}).await;
    let body = create(&f, &p, "session trouble", |new| {
        new.body = "the gateway drops sockets".into()
    })
    .await;
    create(&f, &p, "unrelated quokka", |_| {}).await;
    assert_eq!(keys(&f, &p, "login crashes on startp").await, vec![crash.key.clone()]);
    assert_eq!(keys(&f, &p, "gateway sockets").await, vec![body.key.clone()]);
    assert_eq!(keys(&f, &p, "gateway sockets state:done").await, Vec::<String>::new());
    assert_eq!(keys(&f, &p, "zebra").await, Vec::<String>::new());
}

/// A session threshold above the title's similarity does not hide it: the list sets its own for
/// its transaction. The words name no title word, so only the trigram match can answer.
#[tokio::test]
async fn a_session_similarity_threshold_does_not_change_the_words_match() {
    let f = fixture().await;
    let p = project(&f, "THR", true).await;
    create(&f, &p, "login crashes on startup", |_| {}).await;
    let pool = testdb::test_pool().await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL pg_trgm.similarity_threshold = 0.95")
        .execute(&mut *tx)
        .await
        .unwrap();
    let titles: Vec<String> = sqlx::query_scalar(
        "SELECT out_title FROM tracker.list_items($1::uuid, 'new', 0, 9223372036854775807, 10, false, \
         '{}', '{}', '{}', '{}', '{}', '{}', '{}', '{}', '{}', '{}', '{}', '{}', \
         '{}', '{}', '{}', '{}', '{}', '{}', '{}', '{}', '{}', '{}', '{}', '{}', \
         '{}', '{}', '{}', '{}'::bigint[], $2, $3, true, '{}')",
    )
    .bind(&p)
    .bind("login crashs on startp")
    .bind(SIMILARITY_THRESHOLD)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(titles, ["login crashes on startup"]);
}

/// Every name of `QUERY_FIELDS` and every presence field parses into the query, so the list and
/// the parser's match arms cannot drift apart.
#[test]
fn every_listed_query_field_parses() {
    for field in QUERY_FIELDS.iter() {
        let value = match *field {
            "state" => STATES[0],
            _ => "x",
        };
        let token = format!("{field}:{value}");
        assert_ne!(parse(&token).unwrap(), Query::default(), "{token}");
    }
    for prefix in ["has", "no", "linked"] {
        let values: &[&str] = if prefix == "linked" {
            &["LST-1"]
        } else {
            &PRESENCE_FIELDS[..]
        };
        for value in values {
            let token = format!("{prefix}:{value}");
            assert_ne!(parse(&token).unwrap(), Query::default(), "{token}");
        }
    }
}

/// `milestone:` takes the title, double-quoted when it holds a space, in any case; a title the project lacks is Invalid
/// naming the project's titles, and the summary shows the milestone only when it is selected.
#[tokio::test]
async fn the_milestone_filter_matches_a_title_and_the_column_shows_only_when_asked() {
    let f = fixture().await;
    let p = project(&f, "LMS", true).await;
    let other = project(&f, "LMO", true).await;
    let alpha = f.new_milestone(ALICE, &p, "Ashfall Alpha").await.unwrap();
    f.new_milestone(ALICE, &p, "Beta").await.unwrap();
    f.new_milestone(ALICE, &other, "Elsewhere").await.unwrap();
    let on = create(&f, &p, "on alpha", |_| {}).await;
    let off = create(&f, &p, "on none", |_| {}).await;
    items(&f)
        .set_item_milestone(
            who(ALICE),
            on.key.clone(),
            on.version,
            alpha.id.clone(),
            String::new(),
            String::new(),
        )
        .await
        .unwrap();
    for query in [
        "milestone:\"Ashfall Alpha\"",
        "milestone:\"ashfall ALPHA\"",
        "has:milestone",
    ] {
        assert_eq!(keys(&f, &p, query).await, vec![on.key.clone()], "{query}");
    }
    assert_eq!(keys(&f, &p, "no:milestone").await, vec![off.key.clone()]);
    assert_eq!(keys(&f, &p, "milestone:Beta").await, Vec::<String>::new());
    assert_eq!(
        keys(&f, &p, "state:open milestone:\"Ashfall Alpha\"").await,
        vec![on.key.clone()]
    );
    for query in ["milestone:Elsewhere", "milestone:\"Ashfall\""] {
        let err = list_as(&f, ALICE, &p, query, &[], "", 0).await.unwrap_err();
        assert_eq!(err.status, Status::Invalid, "{query}");
        assert!(err.msg.starts_with("milestone: no milestone titled"), "{err:?}");
    }
    let err = list_as(&f, ALICE, &p, "milestone:Gamma", &[], "", 0).await.unwrap_err();
    assert!(err.msg.contains("Ashfall Alpha, Beta"), "{err:?}");
    let plain = list_as(&f, ALICE, &p, "", &[], "", 0).await.unwrap();
    assert!(plain.items.iter().all(|item| item.milestone.is_none()));
    let shown = list_as(&f, ALICE, &p, "", &["milestone"], "", 0).await.unwrap();
    let titles: Vec<(String, String)> = shown
        .items
        .iter()
        .map(|item| (item.key.clone(), item.milestone.clone().unwrap().title))
        .collect();
    assert_eq!(
        titles,
        vec![
            (off.key.clone(), String::new()),
            (on.key.clone(), "Ashfall Alpha".to_string())
        ]
    );
}

#[test]
fn a_quoted_value_keeps_its_spaces_and_a_plain_word_with_a_quote_does_not() {
    let quoted = parse("milestone:\"Ashfall Alpha\" state:open").unwrap();
    assert_eq!(quoted.keep.milestones, ["Ashfall Alpha"]);
    assert_eq!(quoted.keep.states, ["open"]);
    let words = parse("say \"hello world\"").unwrap();
    assert_eq!(words.words, ["say", "\"hello", "world\""]);
    assert_refused(
        parse("milestone:\"\"").map(|_| ()),
        Status::Invalid,
        "milestone: a value is needed",
    );
}

#[tokio::test]
async fn linked_never_matches_through_an_item_the_caller_cannot_read() {
    let f = fixture().await;
    let public = f.create(ALICE, "PUB", true).await.unwrap().id;
    let private = f.create(ALICE, "PRV", false).await.unwrap().id;
    let open = create(&f, &public, "public wombat", |_| {}).await;
    let other = create(&f, &public, "public quokka", |_| {}).await;
    let hidden = create(&f, &private, "private numbat", |_| {}).await;
    let near = create(&f, &public, "public bilby", |_| {}).await;
    let none = String::new;
    items(&f)
        .link(
            who(ALICE),
            hidden.key.clone(),
            "blocks".into(),
            none(),
            open.key.clone(),
            none(),
            none(),
        )
        .await
        .unwrap();
    items(&f)
        .link(
            who(ALICE),
            other.key.clone(),
            "mentions".into(),
            none(),
            hidden.key.clone(),
            none(),
            none(),
        )
        .await
        .unwrap();
    items(&f)
        .link(
            who(ALICE),
            near.key.clone(),
            "blocks".into(),
            none(),
            open.key.clone(),
            none(),
            none(),
        )
        .await
        .unwrap();
    let as_bob = |query: String| {
        let f = &f;
        let public = public.clone();
        async move {
            let page = list_as(f, BOB, &public, &query, &[], "", 0).await.unwrap();
            page.items.into_iter().map(|item| item.key).collect::<Vec<_>>()
        }
    };
    let by_hidden = format!("linked:{}", hidden.key);
    assert_eq!(
        keys(&f, &public, &by_hidden).await,
        vec![other.key.clone(), open.key.clone()]
    );
    assert_eq!(as_bob(by_hidden).await, Vec::<String>::new());
    assert_eq!(as_bob(format!("linked:{}", open.key)).await, vec![near.key.clone()]);
    assert_eq!(as_bob(format!("linked:{}", near.key)).await, vec![open.key.clone()]);
    assert_eq!(as_bob("linked:PUB-99".into()).await, Vec::<String>::new());
    assert_refused(
        list_as(&f, BOB, &public, "linked:pub-1", &[], "", 0).await,
        Status::Invalid,
        NOT_AN_ITEM_KEY,
    );
    // A private project is NotFound to a non-member, not an empty list.
    assert_refused(
        list_as(&f, BOB, &private, "", &[], "", 0).await,
        Status::NotFound,
        crate::service::UNKNOWN_PROJECT,
    );
}

#[tokio::test]
async fn fields_select_what_a_summary_answers() {
    let f = fixture().await;
    let p = project(&f, "FLD", true).await;
    let item = create(&f, &p, "selected wombat", |new| {
        new.body = "a body".into();
        new.delegate = "Bob#0002".into();
    })
    .await;
    let page = list_as(&f, ALICE, &p, "", &["title", "body", "delegate", "version"], "", 0)
        .await
        .unwrap();
    let expected = ItemSummary {
        key: item.key.clone(),
        title: Some(item.title.clone()),
        body: Some("a body".into()),
        delegate: Some("Bob#0002".into()),
        version: Some(1),
        ..ItemSummary::default()
    };
    assert_eq!(page.items, vec![expected]);
    let page = list_as(&f, ALICE, &p, "", &["key"], "", 0).await.unwrap();
    assert_eq!(
        page.items,
        vec![ItemSummary {
            key: item.key.clone(),
            ..ItemSummary::default()
        }]
    );
    let page = list_as(&f, ALICE, &p, "", &[], "", 0).await.unwrap();
    let json = serde_json::to_value(&page.items[0]).unwrap();
    let mut answered: Vec<String> = json.as_object().unwrap().keys().cloned().collect();
    answered.sort();
    let mut default: Vec<String> = DEFAULT_SUMMARY_FIELDS
        .iter()
        .map(|f| f.to_string())
        .chain(["key".to_string()])
        .collect();
    default.sort();
    assert_eq!(answered, default);
    assert_eq!(page.items[0].body, None);
    assert_eq!(page.items[0].owner.as_deref(), Some("Alice#0001"));
    let err = list_as(&f, ALICE, &p, "", &["secret"], "", 0).await.unwrap_err();
    assert_eq!(err.status, Status::Invalid);
    assert!(err.msg.starts_with("fields: one of key, id, title"), "{}", err.msg);
}

#[tokio::test]
async fn pages_run_newest_first_across_the_boundary_and_hold_to_their_project() {
    let f = fixture().await;
    let p = project(&f, "PAG", true).await;
    let other = project(&f, "OTH", true).await;
    let mut made = Vec::new();
    for title in ["first wombat", "second quokka", "third numbat"] {
        made.push(create(&f, &p, title, |_| {}).await.key);
    }
    let first = list_as(&f, ALICE, &p, "", &[], "", 2).await.unwrap();
    assert_eq!(
        first.items.iter().map(|i| i.key.clone()).collect::<Vec<_>>(),
        vec![made[2].clone(), made[1].clone()]
    );
    assert_eq!(first.next, encode_cursor(&p, 2));
    let second = list_as(&f, ALICE, &p, "", &[], &first.next, 2).await.unwrap();
    assert_eq!(
        second.items.iter().map(|i| i.key.clone()).collect::<Vec<_>>(),
        vec![made[0].clone()]
    );
    assert_eq!(second.next, "");
    let exact = list_as(&f, ALICE, &p, "", &[], "", 3).await.unwrap();
    assert_eq!((exact.items.len(), exact.next.as_str()), (3, ""));
    assert_refused(
        list_as(&f, ALICE, &other, "", &[], &first.next, 2).await,
        Status::Invalid,
        FOREIGN_CURSOR,
    );
    for bad in ["not base64!", "bm9waXBl", &encode_cursor(&p, 0), &encode_cursor(&p, -1)] {
        assert_refused(
            list_as(&f, ALICE, &p, "", &[], bad, 2).await,
            Status::Invalid,
            MALFORMED_CURSOR,
        );
    }
}

#[tokio::test]
async fn the_caps_and_unknown_names_are_invalid() {
    let f = fixture().await;
    let p = project(&f, "CAP", true).await;
    let refused = |query: String| {
        let f = &f;
        let p = p.clone();
        async move { list_as(f, ALICE, &p, &query, &[], "", 0).await.unwrap_err() }
    };
    let at_cap = "a".repeat(MAX_QUERY_BYTES);
    assert!(list_as(&f, ALICE, &p, &at_cap, &[], "", 0).await.is_ok());
    let err = refused("a".repeat(MAX_QUERY_BYTES + 1)).await;
    assert_eq!(
        (err.status, err.msg.as_str()),
        (Status::Invalid, "query: at most 512 bytes")
    );
    let tokens = |n: usize| vec!["w"; n].join(" ");
    assert!(list_as(&f, ALICE, &p, &tokens(MAX_QUERY_TOKENS), &[], "", 0)
        .await
        .is_ok());
    let err = refused(tokens(MAX_QUERY_TOKENS + 1)).await;
    assert_eq!(
        (err.status, err.msg.as_str()),
        (Status::Invalid, "query: at most 16 tokens")
    );
    let err = refused("colour:red".into()).await;
    assert_eq!(err.status, Status::Invalid);
    assert_eq!(err.msg, "query: unknown field colour; one of state, type, priority, flag, area, owner, delegate, claimed_for, on_behalf_of, model, milestone, plan, no, has, linked, sort");
    let err = refused("owner:Nobody#9999".into()).await;
    assert_eq!(
        (err.status, err.msg.as_str()),
        (Status::Invalid, "owner: no user has the handle Nobody#9999")
    );
    let err = refused("state:closed".into()).await;
    assert_eq!(err.status, Status::Invalid);
    assert!(err.msg.starts_with("state: one of open, in-progress"), "{}", err.msg);
    for field in ["owner", "delegate", "on_behalf_of"] {
        assert!(list_as(
            &f,
            ALICE,
            &p,
            &format!("{field}:{}", "a".repeat(MAX_HANDLE_BYTES)),
            &[],
            "",
            0
        )
        .await
        .is_err_and(|err| !err.msg.contains("at most")));
        let err = refused(format!("{field}:{}", "a".repeat(MAX_HANDLE_BYTES + 1))).await;
        assert_eq!(
            (err.status, err.msg),
            (Status::Invalid, format!("{field}: at most {MAX_HANDLE_BYTES} bytes"))
        );
    }
    let err = refused("state:".into()).await;
    assert_eq!(
        (err.status, err.msg.as_str()),
        (Status::Invalid, "state: a value is needed")
    );
    let long = "A".repeat(MAX_CURSOR_BYTES + 1);
    let err = list_as(&f, ALICE, &p, "", &[], &long, 0).await.unwrap_err();
    assert_eq!(
        (err.status, err.msg.as_str()),
        (Status::Invalid, "cursor: at most 256 bytes")
    );
    let err = list_as(&f, ALICE, &p, "", &[], "", -1).await.unwrap_err();
    assert_eq!(err.status, Status::Invalid);
    // Only a prefix of lowercase letters and underscores names a field; any other, such as a
    // capitalised one, leaves the token a word.
    assert!(list_as(&f, ALICE, &p, "Http:x", &[], "", 0).await.is_ok());
}
