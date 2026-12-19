//! The milestone, duplicate-pair and merge ops through [`Gateway`](super::Gateway) against the fake gateway: the
//! refusals the fake takes from the module, the query rules of the Items list, and the merge's moves.

use serde_json::json;

use super::{LinkChange, MilestoneEdit, NewMilestone};
use crate::gateway::tests::{client, BEARER};
use crate::gateway::OpError;

fn seed(fake: &crate::fake_gateway::FakeGateway, items: usize) {
    let mut state = fake.state.lock().unwrap();
    let t = &mut state.tracker;
    t.add_project("MS", "Milestones", false);
    for n in 1..=items {
        t.add_item("MS", &format!("Item {n}"), "task", "open");
    }
}

fn new(title: &str) -> NewMilestone<'_> {
    NewMilestone {
        title,
        ..Default::default()
    }
}

#[tokio::test]
async fn milestone_writes_refuse_what_the_module_refuses() {
    let (gateway, fake) = client(Vec::new()).await;
    seed(&fake, 1);
    let user = gateway.tracker(Some(BEARER));

    for title in ["", &"x".repeat(256)] {
        assert!(
            matches!(user.create_milestone("MS", &new(title)).await, Err(OpError::Invalid(_))),
            "{title:?}"
        );
    }
    let bad_date = NewMilestone {
        title: "Dated",
        due_date: "2026-02-30",
        ..Default::default()
    };
    assert!(matches!(
        user.create_milestone("MS", &bad_date).await,
        Err(OpError::Invalid(_))
    ));
    let alpha = user.create_milestone("MS", &new("Alpha")).await.unwrap();
    assert_eq!((alpha.state.as_str(), alpha.version), ("open", 1));
    assert!(
        matches!(
            user.create_milestone("MS", &new("aLPHA")).await,
            Err(OpError::Invalid(_))
        ),
        "a title is unique case-insensitively"
    );

    let edit = |expected_version, description, due_date, clear| MilestoneEdit {
        expected_version,
        description,
        due_date,
        clear,
        ..Default::default()
    };
    assert!(matches!(
        user.edit_milestone("MS", &alpha.id, &edit(5, "d", "", &[])).await,
        Err(OpError::Conflict(_))
    ));
    assert!(
        matches!(
            user.edit_milestone("MS", &alpha.id, &edit(1, "", "", &[])).await,
            Err(OpError::Invalid(_))
        ),
        "a write that changes nothing"
    );
    let unknown_field = ["title".to_string()];
    let both = ["description".to_string()];
    assert!(matches!(
        user.edit_milestone("MS", &alpha.id, &edit(1, "", "", &unknown_field))
            .await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        user.edit_milestone("MS", &alpha.id, &edit(1, "d", "", &both)).await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        user.edit_milestone("MS", "not-a-uuid", &edit(1, "d", "", &[])).await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        user.edit_milestone("MS", "10000000-0000-4000-8000-0000000000ff", &edit(1, "d", "", &[]))
            .await,
        Err(OpError::NotFound)
    ));
    let dated = user
        .edit_milestone("MS", &alpha.id, &edit(1, "", "2026-12-31", &[]))
        .await
        .unwrap();
    assert_eq!((dated.version, dated.due_date.as_str()), (2, "2026-12-31"));
    let cleared = ["due_date".to_string()];
    let none = user
        .edit_milestone("MS", &alpha.id, &edit(2, "", "", &cleared))
        .await
        .unwrap();
    assert_eq!((none.version, none.due_date.as_str()), (3, ""));

    assert!(
        matches!(
            user.set_milestone_state("MS", &alpha.id, 3, "open").await,
            Err(OpError::Invalid(_))
        ),
        "already open"
    );
    assert!(matches!(
        user.set_milestone_state("MS", &alpha.id, 3, "archived").await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        user.set_milestone_state("MS", &alpha.id, 2, "closed").await,
        Err(OpError::Conflict(_))
    ));

    // Deleting keeps the item, on no milestone, with one history entry that clears it.
    let item = user.get_item("MS-1").await.unwrap().item;
    user.set_item_milestone("MS-1", item.version, &alpha.id).await.unwrap();
    assert!(matches!(
        user.delete_milestone("MS", &alpha.id, 1).await,
        Err(OpError::Conflict(_))
    ));
    user.delete_milestone("MS", &alpha.id, 3).await.unwrap();
    let after = user.get_item("MS-1").await.unwrap().item;
    assert_eq!(after.milestone, None);
    assert_eq!(after.version, item.version + 2);
    let history = user.item_history("MS-1", "", 10).await.unwrap();
    assert_eq!(
        history.entries[0].changes["milestone"],
        vec![json!({ "id": alpha.id, "title": "Alpha" }), json!(null)]
    );
    assert!(matches!(
        user.get_milestone("MS", &alpha.id).await,
        Err(OpError::NotFound)
    ));

    // Without write on the project every write is Forbidden; a read still answers.
    fake.state.lock().unwrap().tracker.projects[0]["actions"] = json!(["read"]);
    assert!(matches!(
        user.create_milestone("MS", &new("Beta")).await,
        Err(OpError::Forbidden(_))
    ));
    assert!(matches!(
        user.set_item_milestone("MS-1", after.version, &alpha.id).await,
        Err(OpError::Forbidden(_))
    ));
    assert!(user.list_milestones("MS").await.unwrap().milestones.is_empty());
}

#[tokio::test]
async fn the_items_list_knows_milestone_titles_presence_and_quoted_values() {
    let (gateway, fake) = client(Vec::new()).await;
    seed(&fake, 3);
    let user = gateway.tracker(Some(BEARER));
    let ashfall = user.create_milestone("MS", &new("Ashfall Alpha")).await.unwrap();
    let beta = user.create_milestone("MS", &new("Beta")).await.unwrap();
    user.set_item_milestone("MS-1", 1, &ashfall.id).await.unwrap();
    user.set_item_milestone("MS-2", 1, &beta.id).await.unwrap();

    let keys = |query: &'static str| {
        let user = gateway.tracker(Some(BEARER));
        async move {
            user.list_items("MS", query, &[], "", 50)
                .await
                .map(|page| page.items.into_iter().map(|i| i.key).collect::<Vec<_>>())
        }
    };
    assert_eq!(keys(r#"milestone:"Ashfall Alpha""#).await.unwrap(), ["MS-1"]);
    assert_eq!(keys(r#"milestone:"ashfall alpha" state:open"#).await.unwrap(), ["MS-1"]);
    assert_eq!(keys("milestone:beta").await.unwrap(), ["MS-2"]);
    assert_eq!(
        keys(r#"state:"open""#).await.unwrap().len(),
        3,
        "a quoted value after any field"
    );
    assert_eq!(keys("has:milestone").await.unwrap(), ["MS-2", "MS-1"]);
    assert_eq!(keys("no:milestone").await.unwrap(), ["MS-3"]);
    assert!(matches!(keys("milestone:Nope").await, Err(OpError::Invalid(_))));
    assert!(
        matches!(keys(r#"milestone:"Ashfall""#).await, Err(OpError::Invalid(_))),
        "the whole title, not a prefix"
    );

    let selected = user
        .list_items("MS", "", &["milestone".to_string()], "", 50)
        .await
        .unwrap();
    let title_of = |key: &str| {
        let item = selected.items.iter().find(|i| i.key == key).unwrap();
        item.milestone.clone().map(|m| (m.id.is_empty(), m.title))
    };
    assert_eq!(title_of("MS-1"), Some((false, "Ashfall Alpha".to_string())));
    assert_eq!(
        title_of("MS-3"),
        Some((true, String::new())),
        "none answers an empty id and title"
    );

    // The counts follow the items' states, and an item on no milestone is unassigned.
    {
        let mut s = fake.state.lock().unwrap();
        s.tracker.items.iter_mut().find(|i| i["key"] == "MS-2").unwrap()["state"] = json!("done");
    }
    let rows = user.list_milestones("MS").await.unwrap();
    assert_eq!(rows.unassigned_open, 1);
    let by_title = |t: &str| rows.milestones.iter().find(|r| r.milestone.title == t).unwrap();
    let beta_row = by_title("Beta");
    assert_eq!((beta_row.done, beta_row.total, beta_row.top.len()), (1, 1, 0));
    let ashfall_row = by_title("Ashfall Alpha");
    assert_eq!((ashfall_row.done, ashfall_row.total), (0, 1));
    assert_eq!(ashfall_row.not_done[0].state, "open");

    // A closed milestone takes no item; the item's own refusals.
    user.set_milestone_state("MS", &beta.id, 1, "closed").await.unwrap();
    assert!(
        matches!(
            user.set_item_milestone("MS-3", 1, &beta.id).await,
            Err(OpError::Invalid(_))
        ),
        "closed"
    );
    assert!(
        matches!(
            user.set_item_milestone("MS-1", 2, &ashfall.id).await,
            Err(OpError::Invalid(_))
        ),
        "already on it"
    );
    assert!(
        matches!(user.set_item_milestone("MS-3", 1, "").await, Err(OpError::Invalid(_))),
        "on none already"
    );
    assert!(matches!(
        user.set_item_milestone("MS-3", 9, &ashfall.id).await,
        Err(OpError::Conflict(_))
    ));
    assert!(matches!(
        user.set_item_milestone("MS-3", 1, "10000000-0000-4000-8000-0000000000ff")
            .await,
        Err(OpError::NotFound)
    ));
    let moved = user.set_item_milestone("MS-1", 2, "").await.unwrap();
    assert_eq!((moved.milestone, moved.version), (None, 3));
}

#[tokio::test]
async fn pairs_page_by_similarity_resolve_once_and_merge_moves_what_the_module_moves() {
    let (gateway, fake) = client(Vec::new()).await;
    seed(&fake, 3);
    {
        let mut s = fake.state.lock().unwrap();
        s.tracker.add_pair("MS", "MS-1", "MS-2", 0.6);
        s.tracker.add_pair("MS", "MS-1", "MS-3", 0.9);
        s.tracker.add_project("OTHER", "Other", false);
        s.tracker.add_item("OTHER", "Elsewhere", "task", "open");
    }
    let user = gateway.tracker(Some(BEARER));
    let first = user.duplicate_pairs("MS", "", 1).await.unwrap();
    assert_eq!(first.pairs[0].higher.key, "MS-3", "the most alike pair first");
    assert!(!first.next.is_empty());
    assert_eq!(
        user.duplicate_pairs("MS", &first.next, 1).await.unwrap().pairs[0]
            .higher
            .key,
        "MS-2"
    );

    let id = first.pairs[0].id.clone();
    assert!(matches!(
        user.resolve_pair("MS", &id, "merge").await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        user.resolve_pair("MS", "nope", "later").await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        user.resolve_pair("MS", "10000000-0000-4000-8000-0000000000ff", "later")
            .await,
        Err(OpError::NotFound)
    ));
    let later = user.resolve_pair("MS", &id, "later").await.unwrap();
    assert_eq!(
        (later.state.as_str(), later.resolved_by.as_str()),
        ("later", "Ann#1234")
    );
    assert!(matches!(
        user.resolve_pair("MS", &id, "dismiss").await,
        Err(OpError::Conflict(_))
    ));
    assert_eq!(
        user.duplicate_pairs("MS", "", 10).await.unwrap().pairs.len(),
        1,
        "a resolved pair leaves the list"
    );

    // MS-2 holds a link, a comment and a milestone; MS-1 holds no milestone.
    let beta = user.create_milestone("MS", &new("Beta")).await.unwrap();
    user.set_item_milestone("MS-2", 1, &beta.id).await.unwrap();
    user.comment("MS-2", "from the merged one", "", "").await.unwrap();
    let blocks = LinkChange {
        kind: "blocks",
        to_kind: "item",
        to: "MS-3",
        ..Default::default()
    };
    user.link("MS-2", &blocks).await.unwrap();

    let version = |key: &'static str| {
        let user = gateway.tracker(Some(BEARER));
        async move { user.get_item(key).await.unwrap().item.version }
    };
    let (v1, v2) = (version("MS-1").await, version("MS-2").await);
    assert!(
        matches!(user.merge_items("MS-1", "MS-1", v1, v1).await, Err(OpError::Invalid(_))),
        "an item into itself"
    );
    assert!(
        matches!(
            user.merge_items("MS-1", "OTHER-1", v1, 1).await,
            Err(OpError::Invalid(_))
        ),
        "two projects"
    );
    assert!(matches!(
        user.merge_items("MS-2", "MS-1", v2 + 7, v1).await,
        Err(OpError::Conflict(_))
    ));
    assert!(matches!(
        user.merge_items("MS-2", "MS-1", v2, v1 + 7).await,
        Err(OpError::Conflict(_))
    ));
    let step = LinkChange {
        kind: "part-of",
        to_kind: "document",
        to: "plan-x",
        ..Default::default()
    };
    user.link("MS-3", &step).await.unwrap();
    let v3 = version("MS-3").await;
    assert!(
        matches!(user.merge_items("MS-3", "MS-1", v3, v1).await, Err(OpError::Invalid(_))),
        "a plan step's task"
    );

    let merged = user.merge_items("MS-2", "MS-1", v2, v1).await.unwrap();
    assert_eq!(
        (merged.merged.state.as_str(), merged.merged.version),
        ("duplicate", v2 + 1)
    );
    assert_eq!(
        (merged.into.version, merged.moved_links, merged.moved_comments),
        (v1 + 1, 2, 1)
    );
    assert_eq!(merged.into.milestone.map(|m| m.title), Some("Beta".to_string()));
    // The merge writes the milestone's two history rows as the module does: [ref, null] and [null, ref].
    let beta_ref = json!({ "id": beta.id, "title": "Beta" });
    let from_history = user.item_history("MS-2", "", 10).await.unwrap();
    assert_eq!(
        from_history.entries[0].changes["milestone"],
        vec![beta_ref.clone(), json!(null)]
    );
    let into_history = user.item_history("MS-1", "", 10).await.unwrap();
    assert_eq!(
        into_history.entries[0].changes["milestone"],
        vec![json!(null), beta_ref]
    );
    let links = user.get_item("MS-1").await.unwrap().links;
    assert!(
        links.iter().any(|l| l.kind == "blocks" && l.to == "MS-3"),
        "the user-written link moved"
    );
    assert_eq!(user.item_comments("MS-1", "", 10).await.unwrap().comments.len(), 1);
    assert!(user.item_comments("MS-2", "", 10).await.unwrap().comments.is_empty());
    assert!(
        fake.state
            .lock()
            .unwrap()
            .tracker
            .pairs
            .iter()
            .any(|(_, p)| p["higher"]["key"] == "MS-2" && p["state"] == "merged"),
        "the pair of the two becomes merged"
    );
    assert!(
        matches!(
            user.merge_items("MS-2", "MS-1", v2 + 1, v1 + 1).await,
            Err(OpError::Invalid(_))
        ),
        "a closed from"
    );

    // Admin is the merge's and the pair list's bar; write is not enough.
    fake.state.lock().unwrap().tracker.projects[0]["actions"] = json!(["read", "write"]);
    assert!(matches!(
        user.duplicate_pairs("MS", "", 10).await,
        Err(OpError::Forbidden(_))
    ));
    assert!(matches!(
        user.merge_items("MS-3", "MS-1", v3, v1 + 1).await,
        Err(OpError::Forbidden(_))
    ));
}

#[tokio::test]
async fn merge_keeps_a_closed_milestone_and_releases_the_claim_of_the_merged_item() {
    let (gateway, fake) = client(Vec::new()).await;
    seed(&fake, 2);
    let user = gateway.tracker(Some(BEARER));
    let alpha = user.create_milestone("MS", &new("Alpha")).await.unwrap();
    user.set_item_milestone("MS-1", 1, &alpha.id).await.unwrap();
    user.set_milestone_state("MS", &alpha.id, 1, "closed").await.unwrap();
    {
        let mut s = fake.state.lock().unwrap();
        let from = s.tracker.items.iter_mut().find(|i| i["key"] == "MS-1").unwrap();
        from["state"] = json!("in-progress");
        from["claimed_by"] = json!("Ann#1234");
        from["claim_expires_at"] = json!("2026-12-31T00:00:00Z");
    }

    let merged = user.merge_items("MS-1", "MS-2", 2, 1).await.unwrap();
    assert_eq!(
        merged.merged.milestone.map(|m| m.title),
        Some("Alpha".to_string()),
        "a closed one stays"
    );
    assert_eq!(merged.into.milestone, None);
    assert_eq!(merged.moved_links, 0);
    let history = user.item_history("MS-1", "", 10).await.unwrap();
    assert!(history.entries[0].changes.get("milestone").is_none());
    let state = fake.state.lock().unwrap();
    let from = state.tracker.items.iter().find(|i| i["key"] == "MS-1").unwrap();
    assert_eq!(
        (
            from["state"].as_str(),
            from["claimed_by"].as_str(),
            from["claim_expires_at"].as_str()
        ),
        (Some("duplicate"), Some(""), Some(""))
    );
}

#[tokio::test]
async fn merge_checks_the_versions_first_and_refuses_a_needs_decision_source() {
    let (gateway, fake) = client(Vec::new()).await;
    seed(&fake, 3);
    let user = gateway.tracker(Some(BEARER));
    {
        let mut s = fake.state.lock().unwrap();
        s.tracker.items.iter_mut().find(|i| i["key"] == "MS-1").unwrap()["state"] = json!("needs-decision");
        s.tracker.items.iter_mut().find(|i| i["key"] == "MS-3").unwrap()["state"] = json!("done");
    }
    assert!(
        matches!(user.merge_items("MS-3", "MS-2", 9, 1).await, Err(OpError::Conflict(_))),
        "a stale version before a closed from"
    );
    assert!(matches!(
        user.merge_items("MS-3", "MS-2", 1, 1).await,
        Err(OpError::Invalid(_))
    ));
    assert!(
        matches!(user.merge_items("MS-1", "MS-2", 1, 9).await, Err(OpError::Conflict(_))),
        "a stale version before the state move"
    );
    assert!(
        matches!(user.merge_items("MS-1", "MS-2", 1, 1).await, Err(OpError::Invalid(_))),
        "with decide the decision is still missing"
    );
    fake.state.lock().unwrap().tracker.projects[0]["actions"] = json!(["read", "write", "admin"]);
    assert!(
        matches!(user.merge_items("MS-1", "MS-2", 1, 1).await, Err(OpError::Forbidden(_))),
        "without decide"
    );
    let state = fake.state.lock().unwrap();
    let from = state.tracker.items.iter().find(|i| i["key"] == "MS-1").unwrap();
    assert_eq!(
        (from["state"].as_str(), from["version"].as_i64()),
        (Some("needs-decision"), Some(1))
    );
}

#[tokio::test]
async fn the_milestone_link_is_in_no_link_list_and_no_link_write_takes_it() {
    let (gateway, fake) = client(Vec::new()).await;
    seed(&fake, 1);
    let user = gateway.tracker(Some(BEARER));
    let alpha = user.create_milestone("MS", &new("Alpha")).await.unwrap();
    user.set_item_milestone("MS-1", 1, &alpha.id).await.unwrap();
    assert!(user.get_item("MS-1").await.unwrap().links.is_empty());
    assert!(user.item_links("MS-1", "", 10).await.unwrap().links.is_empty());

    let edge = LinkChange {
        kind: "milestone",
        to_kind: "milestone",
        to: &alpha.id,
        ..Default::default()
    };
    assert!(matches!(user.link("MS-1", &edge).await, Err(OpError::Invalid(_))));
    assert!(matches!(user.unlink("MS-1", &edge).await, Err(OpError::Invalid(_))));
    let on = user.get_item("MS-1").await.unwrap().item;
    assert_eq!(
        (on.milestone.map(|m| m.title), on.version),
        (Some("Alpha".to_string()), 2)
    );
}

#[tokio::test]
async fn milestone_activity_is_its_own_history_plus_that_of_the_items_on_it_now() {
    let (gateway, fake) = client(Vec::new()).await;
    seed(&fake, 2);
    let user = gateway.tracker(Some(BEARER));
    let beta = user.create_milestone("MS", &new("Beta")).await.unwrap();
    user.set_item_milestone("MS-2", 1, &beta.id).await.unwrap();
    let items_of = |detail: &super::MilestoneDetail| detail.activity.iter().map(|a| a.item.clone()).collect::<Vec<_>>();
    let before = user.get_milestone("MS", &beta.id).await.unwrap();
    assert_eq!(
        items_of(&before),
        ["", "MS-2"],
        "the milestone's creation, then the item's row (equal times sort by item)"
    );

    // The merge moves the milestone to the survivor: the merged item's earlier rows drop out, the survivor's show.
    user.merge_items("MS-2", "MS-1", 2, 1).await.unwrap();
    let merged = user.get_milestone("MS", &beta.id).await.unwrap();
    assert_eq!(items_of(&merged), ["", "MS-1"]);
    assert_eq!(
        merged.activity[1].changes["milestone"],
        vec![json!(null), json!({ "id": beta.id, "title": "Beta" })]
    );

    // Any edit of an item on the milestone shows, a title edit included.
    {
        let mut s = fake.state.lock().unwrap();
        let entry = json!({
            "version": 3, "actor": "Ann#1234", "on_behalf_of": "", "model": "", "at": "2026-12-19T10:00:00Z",
            "reason": "update", "changes": { "title": ["Item 1", "Renamed"] },
        });
        s.tracker.history.entry("MS-1".to_string()).or_default().push(entry);
    }
    let edited = user.get_milestone("MS", &beta.id).await.unwrap();
    assert_eq!(
        (
            edited.activity[0].item.as_str(),
            edited.activity[0].changes.contains_key("title")
        ),
        ("MS-1", true)
    );

    // An item that moved off no longer shows.
    user.set_item_milestone("MS-1", 2, "").await.unwrap();
    let off = user.get_milestone("MS", &beta.id).await.unwrap();
    assert_eq!(items_of(&off), [""]);
}
