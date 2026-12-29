use super::*;
use crate::fake_pages::{for_eva, shop, EVA};
use crate::test_support::{admin, movement, on_own_database, run, ANN, BOB};

async fn queue(a: &GiftcardsAdmin, tab: Option<&str>, search: Option<&str>) -> WorkQueue {
    queue_of(a, SALES, tab, search).await
}

async fn queue_of(a: &GiftcardsAdmin, panel: &str, tab: Option<&str>, search: Option<&str>) -> WorkQueue {
    let query = PanelQuery {
        module: MODULE.into(),
        contribution: panel.into(),
        entity: None,
        search: search.map(Into::into),
        cursor: None,
        before: None,
        queue_state: tab.map(Into::into),
        range: None,
        params: Default::default(),
        refs: Vec::new(),
    };
    match a.panel(query).await.unwrap().primitive {
        Primitive::WorkQueue(queue) => queue,
        other => panic!("{other:?}"),
    }
}

fn ids(queue: &WorkQueue) -> Vec<&str> {
    queue.items.iter().map(|i| i.id.as_str()).collect()
}

#[tokio::test]
async fn every_paid_card_is_listed_and_a_stranded_one_stays_so_after_its_money_went_back() {
    on_own_database(async |pool| {
        let (shop, a) = (shop(&pool).await, admin(&pool));
        let _unpaid = shop.buy(ANN, 9, &for_eva(&pool, 0).await).await.unwrap();
        let waiting = shop.bought(ANN, 1, 3).await;
        let sent = shop.sent(ANN, 2).await;
        assert!(movement(&pool, &shop.card_of(&sent).await, "order", -3_000, None).await);
        let stranded = shop.bought(BOB, 3, 3).await;
        shop.deleted(BOB).await;

        let late = "UPDATE giftcards.purchases SET last_error = 'nobody takes the mails' WHERE id = $1";
        run(&pool, late, &waiting).await;

        let all = queue(&a, None, None).await;
        assert_eq!(ids(&all), [&stranded, &sent, &waiting]);
        let counts: Vec<u64> = all.states.iter().map(|s| s.count).collect();
        assert_eq!(counts, [3, 1, 1, 1, 0]);
        assert_eq!(all.items[1].cells[6].value, "30.00 PLN");
        assert_eq!(all.items[2].cells[1].more[0].value, "nobody takes the mails");
        assert!(!format!("{all:?}").contains(EVA), "no recipient is told");

        shop.returns_pass().await.unwrap();
        let gone = queue(&a, Some(STRANDED), None).await;
        assert_eq!(ids(&gone), [&stranded]);
        let cells = &gone.items[0].cells;
        assert_eq!(
            (cells[3].value.as_str(), cells[7].value.as_str()),
            ("a deleted account", "on its way")
        );

        assert_eq!(ids(&queue(&a, None, Some(ANN)).await), [&sent, &waiting]);
        assert_eq!(ids(&queue(&a, Some("sent"), Some(&sent)).await), [&sent]);

        // The portal hands the tab of the page's address to both queues of the page.
        for tab in ["paid", "sent", STRANDED, "taken_back"] {
            assert_eq!(queue_of(&a, CARDS, Some(tab), None).await.selected, TABS[0].0);
        }
        for (tab, _) in TABS {
            assert_eq!(queue(&a, Some(tab), None).await.selected, ALL);
        }
    })
    .await;
}
