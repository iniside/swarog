use opsapi::Status;
use testdb::test_pool;

use super::*;
use crate::projection;
use crate::returns_operator::{Moved, ReturnMove, SeenReturn};
use crate::returns_tests::{ask, delivered, request};
use crate::tests::{cleanup, drop_database, kit, mark_refunded, own_database, uid, user, uuid, Kit};

const PANELS: [&str; 7] = [
    RETURN_HEADER,
    RETURN_FACTS,
    RETURN_MOVES,
    RETURN_REFUNDS,
    RETURN_LINES,
    RETURN_NOTE,
    RETURN_HISTORY,
];

/// A panel of the page of one entity.
pub(crate) async fn page(a: &ShippingAdmin, contribution: &str, kind: &str, id: &str) -> Result<PanelBody, Error> {
    a.panel(PanelQuery {
        module: MODULE.into(),
        contribution: contribution.into(),
        entity: Some(EntityRef {
            kind: kind.into(),
            id: id.into(),
        }),
        search: None,
        cursor: None,
        before: None,
        queue_state: None,
        range: None,
        params: BTreeMap::new(),
        refs: Vec::new(),
    })
    .await
}

pub(crate) async fn shown(a: &ShippingAdmin, contribution: &str, id: &str) -> PanelBody {
    page(a, contribution, RETURN_KIND, id).await.unwrap()
}

/// The rows of a panel that is a table.
pub(crate) async fn rows(a: &ShippingAdmin, contribution: &str, id: &str) -> Vec<Row> {
    match shown(a, contribution, id).await.primitive {
        Primitive::DataTable(t) => {
            assert!(t.rows.iter().all(|r| r.cells.len() == t.columns.len()));
            t.rows
        }
        other => panic!("expected a table, got {other:?}"),
    }
}

/// Each change, the newest first: who, the new state, the summary and the text.
pub(crate) async fn history(a: &ShippingAdmin, id: &str) -> Vec<(String, String, String, Option<String>)> {
    match shown(a, RETURN_HISTORY, id).await.primitive {
        Primitive::Timeline(t) => t
            .entries
            .into_iter()
            .map(|e| (e.actor.unwrap().value, e.title.unwrap(), e.summary, e.detail))
            .collect(),
        other => panic!("expected a timeline, got {other:?}"),
    }
}

fn change(who: &str, state: &str, summary: &str, words: Option<&str>) -> (String, String, String, Option<String>) {
    (who.into(), state.into(), summary.into(), words.map(String::from))
}

async fn moved(k: &Kit, id: &str, what: ReturnMove, state: &str, changes: i32, words: Option<&str>) {
    let seen = SeenReturn { id, state, changes };
    let done = k.svc.move_return(what, &seen, "ola", words).await.unwrap();
    assert_eq!(done, Moved::Done { user_gone: false });
}

#[tokio::test(flavor = "multi_thread")]
async fn the_page_shows_the_lines_the_note_and_who_did_what() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let order = delivered(&k, &owner).await;
    let mut asked = request(&[(0, 2), (1, 1)]);
    asked.note = Some("too small\nfor us".into());
    let made = k
        .delivery
        .ask_return(owner.clone(), order.clone(), asked)
        .await
        .unwrap();
    moved(&k, &made.id, ReturnMove::Accept, "requested", 1, Some("ul. Prosta 1")).await;
    moved(&k, &made.id, ReturnMove::Receive, "accepted", 2, None).await;
    mark_refunded(&k, &order).await;

    match shown(&a, RETURN_HEADER, &made.id).await.primitive {
        Primitive::EntityHeader(h) => assert_eq!(h.status.unwrap().value, "stopped"),
        other => panic!("expected a header, got {other:?}"),
    }
    let facts = shown(&a, RETURN_FACTS, &made.id).await;
    assert!(facts.foot.unwrap().contains("by hand in the ERP"));
    match facts.primitive {
        Primitive::PropertyList(p) => {
            let of = |key: &str| p.items.iter().find(|(k, _)| k == key).unwrap().1.value.clone();
            assert_eq!(of("Order"), order);
            assert_eq!(of("Buyer"), uid(&owner));
            assert_eq!(of("Reason"), "too small");
            assert_eq!(of("Value of the products"), price(250, "PLN"));
            assert!(!of("Asked").is_empty() && !of("Changed").is_empty());
        }
        other => panic!("expected facts, got {other:?}"),
    }
    match shown(&a, RETURN_LINES, &made.id).await.primitive {
        Primitive::DataTable(t) => {
            let rows: Vec<Vec<String>> = t
                .rows
                .into_iter()
                .map(|r| r.cells.into_iter().map(|c| c.value).collect())
                .collect();
            assert_eq!(
                rows,
                [
                    ["0", "Pan 0", "2", &price(100, "PLN")],
                    ["1", "Pan 1", "1", &price(50, "PLN")]
                ]
            );
        }
        other => panic!("expected lines, got {other:?}"),
    }
    match shown(&a, RETURN_NOTE, &made.id).await.primitive {
        Primitive::PropertyList(p) => {
            assert_eq!(p.items[0].1.value, "customer");
            assert_eq!(p.code.as_deref(), Some("too small\nfor us"));
        }
        other => panic!("expected the note, got {other:?}"),
    }
    assert_eq!(
        history(&a, &made.id).await,
        [
            change("store", "stopped", "The whole payment was refunded.", None),
            change("operator ola", "received", "", None),
            change("operator ola", "accepted", "", Some("ul. Prosta 1")),
            change("customer", "requested", "", None),
        ]
    );
    cleanup(&pool, &order).await;
}

/// The texts disappear with the tombstone, before the purge deletes them, and every panel still answers.
#[tokio::test(flavor = "multi_thread")]
async fn the_page_of_a_deleted_user_says_that_the_texts_are_gone() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let order = delivered(&k, &owner).await;
    let mut asked = request(&[(0, 1)]);
    asked.note = Some("call me at home".into());
    let made = k
        .delivery
        .ask_return(owner.clone(), order.clone(), asked)
        .await
        .unwrap();
    moved(&k, &made.id, ReturnMove::Reject, "requested", 1, Some("worn, Jan")).await;

    let mut purge = pool.begin().await.unwrap();
    projection::plant_purged_user(&mut purge, &uid(&owner)).await.unwrap();
    purge.commit().await.unwrap();
    for swept in [false, true] {
        if swept {
            crate::tests::fire(&k.svc, &pool, projection::PURGE_SCHEDULE_NAME).await;
        }
        for panel in PANELS {
            let drawn = format!("{:?}", shown(&a, panel, &made.id).await);
            assert!(
                !drawn.contains("at home") && !drawn.contains("worn"),
                "{panel}: {drawn}"
            );
        }
        match shown(&a, RETURN_NOTE, &made.id).await.primitive {
            Primitive::Empty { detail, .. } => assert!(detail.contains("account was deleted"), "{detail}"),
            other => panic!("expected an empty note, got {other:?}"),
        }
        let foot = shown(&a, RETURN_HISTORY, &made.id).await.foot.unwrap();
        assert!(foot.contains("account was deleted"), "{foot}");
        assert_eq!(
            history(&a, &made.id).await,
            [
                change("operator ola", "rejected", "", None),
                change("customer", "requested", "", None),
            ]
        );
    }
    cleanup(&pool, &order).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_return_without_a_note_says_so_and_an_unknown_one_is_not_found() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let order = delivered(&k, &owner).await;
    let made = ask(&k, &owner, &order, &[(0, 1)]).await.unwrap();
    match shown(&a, RETURN_NOTE, &made.id).await.primitive {
        Primitive::Empty { title, .. } => assert_eq!(title, "No note"),
        other => panic!("expected an empty note, got {other:?}"),
    }
    for panel in PANELS {
        for unknown in [uuid(), "none".into(), "a\0b".into()] {
            let e = page(&a, panel, RETURN_KIND, &unknown).await.unwrap_err();
            assert_eq!(e.status, Status::NotFound, "{panel} {unknown:?}");
        }
        let e = page(&a, panel, "user", &made.id).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{panel}");
    }
    cleanup(&pool, &order).await;
}

/// The portal links a queue's Ref only to a kind that has a header.
#[test]
fn the_return_kind_has_a_page_and_none_of_its_panels_is_cached() {
    let m = manifest();
    assert_eq!(
        m.entity_kinds.iter().map(|k| k.kind.as_str()).collect::<Vec<_>>(),
        [RETURN_KIND]
    );
    let header = m.contributions.iter().find(|c| c.id == RETURN_HEADER).unwrap();
    assert_eq!(header.point, Point::EntityHeader(RETURN_KIND.into()));
    for panel in PANELS {
        let c = m.contributions.iter().find(|c| c.id == panel).unwrap();
        assert_eq!(c.cache_ttl_s, None, "{panel}");
    }
}
