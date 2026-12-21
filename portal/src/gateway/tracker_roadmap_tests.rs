//! The roadmap ops through [`Gateway`](crate::gateway::Gateway) against the fake gateway: the refusals the fake takes
//! from the module (`modules/tracker/src/{roadmaps,milestones}.rs`), the milestone's roadmap, the counts, delete's
//! move to no roadmap and the public twins.

use crate::gateway::tests::{client, BEARER};
use crate::gateway::tracker::{MilestoneEdit, NewMilestone, NewRoadmap, RoadmapEdit};
use crate::gateway::OpError;

const UNKNOWN: &str = "10000000-0000-4000-8000-0000000000ff";

fn seed(fake: &crate::fake_gateway::FakeGateway) {
    let mut state = fake.state.lock().unwrap();
    let t = &mut state.tracker;
    t.add_project("RM", "Roadmaps", false);
    t.add_project("PUB", "Public", true);
}

fn new(name: &str) -> NewRoadmap<'_> {
    NewRoadmap {
        name,
        ..Default::default()
    }
}

fn on<'a>(title: &'a str, roadmap: &'a str) -> NewMilestone<'a> {
    NewMilestone {
        title,
        roadmap: Some(roadmap),
        ..Default::default()
    }
}

#[tokio::test]
async fn roadmap_writes_refuse_what_the_module_refuses() {
    let (gateway, fake) = client(Vec::new()).await;
    seed(&fake);
    let user = gateway.tracker(Some(BEARER));

    for name in ["", &"x".repeat(256)] {
        assert!(
            matches!(user.create_roadmap("RM", &new(name)).await, Err(OpError::Invalid(_))),
            "{name:?}"
        );
    }
    let long = NewRoadmap {
        name: "Long",
        description: &"d".repeat(4097),
        ..Default::default()
    };
    assert!(matches!(
        user.create_roadmap("RM", &long).await,
        Err(OpError::Invalid(_))
    ));
    let alpha = user.create_roadmap("RM", &new("Alpha")).await.unwrap();
    assert_eq!((alpha.state.as_str(), alpha.version), ("open", 1));
    assert!(
        matches!(user.create_roadmap("RM", &new("aLPHA")).await, Err(OpError::Invalid(_))),
        "a name is unique case-insensitively"
    );
    assert!(matches!(
        user.create_roadmap("NOPE", &new("Beta")).await,
        Err(OpError::NotFound)
    ));

    let edit = |expected_version, name, description, clear| RoadmapEdit {
        expected_version,
        name,
        description,
        clear,
        ..Default::default()
    };
    let (unknown_field, both) = (["name".to_string()], ["description".to_string()]);
    let repeated = ["description".to_string(), "description".to_string()];
    assert!(matches!(
        user.edit_roadmap("RM", &alpha.id, &edit(5, "N", "", &[])).await,
        Err(OpError::Conflict(_))
    ));
    for (id, version, what) in [(&alpha.id[..], 0, "no version"), ("not-a-uuid", 1, "malformed id")] {
        assert!(
            matches!(
                user.edit_roadmap("RM", id, &edit(version, "N", "", &[])).await,
                Err(OpError::Invalid(_))
            ),
            "{what}"
        );
    }
    assert!(matches!(
        user.edit_roadmap("RM", UNKNOWN, &edit(1, "N", "", &[])).await,
        Err(OpError::NotFound)
    ));
    for (e, what) in [
        (edit(1, "", "", &[]), "a write that changes nothing"),
        (edit(1, "", "", &unknown_field), "a field not clearable"),
        (edit(1, "", "d", &both), "given and cleared"),
        (edit(1, "", "", &repeated), "a repeated clear"),
        (edit(1, "Alpha", "", &[]), "the same name changes nothing"),
    ] {
        assert!(
            matches!(user.edit_roadmap("RM", &alpha.id, &e).await, Err(OpError::Invalid(_))),
            "{what}"
        );
    }
    let beta = user.create_roadmap("RM", &new("Beta")).await.unwrap();
    assert!(
        matches!(
            user.edit_roadmap("RM", &beta.id, &edit(1, "ALPHA", "", &[])).await,
            Err(OpError::Invalid(_))
        ),
        "a name held by another roadmap"
    );
    let renamed = user
        .edit_roadmap("RM", &alpha.id, &edit(1, "Alpha 2", "About", &[]))
        .await
        .unwrap();
    assert_eq!((renamed.version, renamed.description.as_str()), (2, "About"));
    let cleared = user
        .edit_roadmap("RM", &alpha.id, &edit(2, "", "", &both))
        .await
        .unwrap();
    assert_eq!((cleared.version, cleared.description.as_str()), (3, ""));

    assert!(
        matches!(
            user.set_roadmap_state("RM", &alpha.id, 3, "open").await,
            Err(OpError::Invalid(_))
        ),
        "already open"
    );
    assert!(matches!(
        user.set_roadmap_state("RM", &alpha.id, 3, "closed").await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        user.set_roadmap_state("RM", &alpha.id, 2, "archived").await,
        Err(OpError::Conflict(_))
    ));
    let archived = user.set_roadmap_state("RM", &alpha.id, 3, "archived").await.unwrap();
    assert_eq!((archived.state.as_str(), archived.version), ("archived", 4));
    assert!(matches!(
        user.set_roadmap_state("RM", &alpha.id, 4, "archived").await,
        Err(OpError::Invalid(_))
    ));
    let reopened = user.set_roadmap_state("RM", &alpha.id, 4, "open").await.unwrap();
    assert_eq!(reopened.version, 5);

    assert!(matches!(
        user.delete_roadmap("RM", &alpha.id, 1).await,
        Err(OpError::Conflict(_))
    ));
    user.delete_roadmap("RM", &alpha.id, 5).await.unwrap();
    assert!(matches!(
        user.get_roadmap("RM", &alpha.id).await,
        Err(OpError::NotFound)
    ));
    assert!(matches!(
        user.delete_roadmap("RM", &alpha.id, 5).await,
        Err(OpError::NotFound)
    ));
}

#[tokio::test]
async fn a_project_holds_at_most_fifty_roadmaps() {
    let (gateway, fake) = client(Vec::new()).await;
    seed(&fake);
    let user = gateway.tracker(Some(BEARER));
    for n in 0..50 {
        user.create_roadmap("RM", &new(&format!("Roadmap {n}"))).await.unwrap();
    }
    assert!(matches!(
        user.create_roadmap("RM", &new("One more")).await,
        Err(OpError::Invalid(_))
    ));
    assert!(user.create_roadmap("PUB", &new("Other project")).await.is_ok());
}

#[tokio::test]
async fn a_milestone_takes_a_roadmap_that_is_open_and_the_roadmap_counts_its_milestones() {
    let (gateway, fake) = client(Vec::new()).await;
    seed(&fake);
    let user = gateway.tracker(Some(BEARER));
    let h1 = user.create_roadmap("RM", &new("H1")).await.unwrap();
    let h2 = user.create_roadmap("RM", &new("H2")).await.unwrap();

    assert!(matches!(
        user.create_milestone("RM", &on("Bad", "not-a-uuid")).await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        user.create_milestone("RM", &on("Lost", UNKNOWN)).await,
        Err(OpError::NotFound)
    ));
    let a = user.create_milestone("RM", &on("A", &h1.id)).await.unwrap();
    assert_eq!(a.roadmap.as_ref().map(|r| r.name.as_str()), Some("H1"));
    let dated = NewMilestone {
        title: "B",
        due_date: "2026-03-01",
        roadmap: Some(&h1.id),
        ..Default::default()
    };
    let b = user.create_milestone("RM", &dated).await.unwrap();
    let loose = user
        .create_milestone(
            "RM",
            &NewMilestone {
                title: "Loose",
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(loose.roadmap, None);

    let all = user.list_roadmaps("RM").await.unwrap();
    assert_eq!(all.roadmaps.len(), 2);
    let row = &all.roadmaps[0];
    assert_eq!((row.roadmap.name.as_str(), row.open, row.closed), ("H1", 2, 0));
    assert_eq!(row.next_due.as_ref().map(|d| d.title.as_str()), Some("B"));
    assert_eq!((all.roadmaps[1].open, all.roadmaps[1].next_due.is_none()), (0, true));
    assert_eq!(all.no_roadmap.len(), 1);
    let detail = user.get_roadmap("RM", &h1.id).await.unwrap();
    assert_eq!(detail.milestones.len(), 2);

    // Moving: another roadmap, the same one (no change), none through clear.
    let edit = |expected_version, roadmap, clear| MilestoneEdit {
        expected_version,
        roadmap,
        clear,
        ..Default::default()
    };
    let moved = user
        .edit_milestone("RM", &a.id, &edit(1, Some(&h2.id), &[]))
        .await
        .unwrap();
    assert_eq!(moved.roadmap.as_ref().map(|r| r.id.as_str()), Some(h2.id.as_str()));
    assert!(
        matches!(
            user.edit_milestone("RM", &a.id, &edit(2, Some(&h2.id), &[])).await,
            Err(OpError::Invalid(_))
        ),
        "the same roadmap changes nothing"
    );
    let clear_roadmap = ["roadmap".to_string()];
    assert!(
        matches!(
            user.edit_milestone("RM", &a.id, &edit(2, Some(&h2.id), &clear_roadmap))
                .await,
            Err(OpError::Invalid(_))
        ),
        "a roadmap given and cleared together"
    );
    assert!(matches!(
        user.edit_milestone("RM", &a.id, &edit(2, Some("not-a-uuid"), &[]))
            .await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        user.edit_milestone("RM", &a.id, &edit(2, Some(UNKNOWN), &[])).await,
        Err(OpError::NotFound)
    ));

    // An archived roadmap takes no new milestone and keeps those on it, which stay editable (D2).
    user.set_roadmap_state("RM", &h2.id, 1, "archived").await.unwrap();
    assert!(matches!(
        user.create_milestone("RM", &on("C", &h2.id)).await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(
        user.edit_milestone("RM", &b.id, &edit(1, Some(&h2.id), &[])).await,
        Err(OpError::Invalid(_))
    ));
    let renamed = MilestoneEdit {
        expected_version: 2,
        title: "A2",
        roadmap: Some(&h2.id),
        ..Default::default()
    };
    let kept = user.edit_milestone("RM", &a.id, &renamed).await.unwrap();
    assert_eq!((kept.title.as_str(), kept.roadmap.is_some()), ("A2", true));
    let listed = user.list_roadmaps("RM").await.unwrap();
    assert_eq!(
        listed.roadmaps[1].roadmap.state, "archived",
        "archived roadmaps list last"
    );

    // Deleting the roadmap moves its milestones to none and bumps their version.
    user.delete_roadmap("RM", &h2.id, 2).await.unwrap();
    let detail = user.get_milestone("RM", &a.id).await.unwrap();
    let after = detail.row.milestone;
    assert_eq!((after.roadmap, after.version), (None, kept.version + 1));
    // ... and its history names the roadmap it left, newest row first.
    let left = &detail.activity[0];
    assert_eq!(left.item, "", "a row of the milestone itself");
    assert_eq!(left.changes.len(), 1);
    let pair = &left.changes["roadmap"];
    assert_eq!(pair[0]["id"], h2.id.as_str());
    assert_eq!(pair[0]["name"], "H2");
    assert!(pair[1].is_null(), "it moved to no roadmap");
    user.edit_milestone("RM", &a.id, &edit(after.version, Some(&h1.id), &[]))
        .await
        .unwrap();
    assert_eq!(user.get_roadmap("RM", &h1.id).await.unwrap().milestones.len(), 2);
}

#[tokio::test]
async fn the_public_twins_read_a_public_project_and_refuse_a_private_one() {
    let (gateway, fake) = client(Vec::new()).await;
    seed(&fake);
    let id = {
        let mut state = fake.state.lock().unwrap();
        let t = &mut state.tracker;
        t.add_roadmap("RM", "Hidden");
        t.add_roadmap("PUB", "Shown")["id"].as_str().unwrap().to_string()
    };
    let anon = gateway.tracker(None);
    let listed = anon.list_roadmaps("PUB").await.unwrap();
    assert_eq!(listed.roadmaps.len(), 1);
    assert_eq!(anon.get_roadmap("PUB", &id).await.unwrap().row.roadmap.name, "Shown");
    assert!(matches!(anon.list_roadmaps("RM").await, Err(OpError::NotFound)));
    assert!(matches!(anon.get_roadmap("RM", &id).await, Err(OpError::NotFound)));
    assert!(matches!(
        anon.get_roadmap("PUB", "not-a-uuid").await,
        Err(OpError::Invalid(_))
    ));
    assert!(matches!(anon.get_roadmap("PUB", UNKNOWN).await, Err(OpError::NotFound)));
    let calls = fake.calls();
    assert!(calls
        .iter()
        .all(|c| c.path.starts_with("/tracker/public/") && c.bearer.is_none()));
}

#[tokio::test]
async fn a_milestone_write_checks_its_roadmap_before_the_cap_and_the_title() {
    let (gateway, fake) = client(Vec::new()).await;
    seed(&fake);
    let user = gateway.tracker(Some(BEARER));
    let h1 = user.create_roadmap("RM", &new("H1")).await.unwrap();
    user.create_milestone("RM", &on("Held", &h1.id)).await.unwrap();

    // A taken title on an unknown roadmap is the unknown roadmap: the module resolves the target first.
    assert!(matches!(
        user.create_milestone("RM", &on("held", UNKNOWN)).await,
        Err(OpError::NotFound)
    ));
    // The full project too: the unknown roadmap answers before the 200 cap.
    for n in 0..199 {
        user.create_milestone(
            "RM",
            &NewMilestone {
                title: &format!("M{n}"),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    }
    assert!(matches!(
        user.create_milestone("RM", &on("Over", UNKNOWN)).await,
        Err(OpError::NotFound)
    ));

    let full = user
        .create_milestone(
            "RM",
            &NewMilestone {
                title: "Other",
                ..Default::default()
            },
        )
        .await;
    assert!(full.is_err(), "the project holds 200");
}

#[tokio::test]
async fn an_edit_checks_an_archived_roadmap_before_a_taken_title() {
    let (gateway, fake) = client(Vec::new()).await;
    seed(&fake);
    let user = gateway.tracker(Some(BEARER));
    let h2 = user.create_roadmap("RM", &new("H2")).await.unwrap();
    let held = user
        .create_milestone(
            "RM",
            &NewMilestone {
                title: "Held",
                ..Default::default()
            },
        )
        .await
        .unwrap();
    user.create_milestone(
        "RM",
        &NewMilestone {
            title: "M0",
            ..Default::default()
        },
    )
    .await
    .unwrap();
    // A taken title moved onto an archived roadmap is the archived roadmap, not the taken title.
    user.set_roadmap_state("RM", &h2.id, 1, "archived").await.unwrap();
    let edit = MilestoneEdit {
        expected_version: 1,
        title: "M0",
        roadmap: Some(&h2.id),
        ..Default::default()
    };
    match user.edit_milestone("RM", &held.id, &edit).await {
        Err(OpError::Invalid(m)) => assert!(m.contains("archived"), "{m}"),
        other => panic!("{other:?}"),
    }
    // Without the roadmap move the same title is the taken title.
    let plain = MilestoneEdit {
        expected_version: 1,
        title: "M0",
        ..Default::default()
    };
    match user.edit_milestone("RM", &held.id, &plain).await {
        Err(OpError::Invalid(m)) => assert!(m.contains("taken"), "{m}"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_roadmap_sums_its_milestones_counts_and_names_the_next_due_in_the_module_order() {
    let (gateway, fake) = client(Vec::new()).await;
    seed(&fake);
    let user = gateway.tracker(Some(BEARER));
    let h1 = user.create_roadmap("RM", &new("H1")).await.unwrap();
    let due = |title, due_date| NewMilestone {
        title,
        due_date,
        roadmap: Some(&h1.id),
        ..Default::default()
    };
    // Created in the order Beta, Alpha, Gone, Late; Beta and Alpha tie on an overdue date.
    let beta = user.create_milestone("RM", &due("Beta", "2020-01-05")).await.unwrap();
    let alpha = user.create_milestone("RM", &due("alpha", "2020-01-05")).await.unwrap();
    let gone = user.create_milestone("RM", &due("Gone", "2019-01-01")).await.unwrap();
    let late = user.create_milestone("RM", &due("Late", "2030-01-01")).await.unwrap();
    {
        let mut state = fake.state.lock().unwrap();
        let t = &mut state.tracker;
        // A closed milestone is never the next due, whatever its date.
        let closed = t
            .milestones
            .iter_mut()
            .find(|(_, m)| m["id"] == gone.id.as_str())
            .unwrap();
        closed.1["state"] = serde_json::json!("closed");
        for (title, state_name, milestone) in [
            ("b1", "done", &beta.id),
            ("b2", "done", &beta.id),
            ("b3", "open", &beta.id),
            ("b4", "obsolete", &beta.id),
            ("a1", "done", &alpha.id),
            ("a2", "duplicate", &alpha.id),
        ] {
            let key = t.add_item("RM", title, "task", state_name)["key"]
                .as_str()
                .unwrap()
                .to_string();
            t.put_on_milestone(&key, milestone);
        }
    }

    let row = user.list_roadmaps("RM").await.unwrap().roadmaps.remove(0);
    assert_eq!((row.open, row.closed), (3, 1));
    // Beta 2 of 3 (the obsolete one is not counted), alpha 1 of 1 (the duplicate is not counted).
    assert_eq!((row.done, row.total), (3, 4));
    let due_next = row.next_due.unwrap();
    assert_eq!(
        (due_next.title.as_str(), due_next.due_date.as_str()),
        ("alpha", "2020-01-05"),
        "a tie on the date goes to lower(title)"
    );

    // The roadmap lists its milestones in the module's order: open by date, then title, closed last.
    let detail = user.get_roadmap("RM", &h1.id).await.unwrap();
    let titles: Vec<&str> = detail.milestones.iter().map(|m| m.milestone.title.as_str()).collect();
    assert_eq!(titles, ["alpha", "Beta", "Late", "Gone"]);
    assert_eq!((detail.row.done, detail.row.total), (3, 4));
    assert_eq!(late.roadmap.as_ref().map(|r| r.name.as_str()), Some("H1"));
}
