use giftcardsapi::{Cards, HistoryPage, MyCards};
use opsapi::{Identity, Status};

use crate::Service;

#[tokio::test]
async fn gift_cards_are_switched_off_and_a_history_that_makes_no_sense_is_refused() {
    let ann = || Identity::user("ann");
    assert_eq!(Service.my_cards(ann()).await.unwrap(), MyCards { cards: None });

    let history = async |cursor: &str, limit| Service.card_history(ann(), "a card".into(), cursor.into(), limit).await;
    assert_eq!(history("", 0).await.unwrap(), HistoryPage::default());
    assert_eq!(history("", 1_000).await.unwrap(), HistoryPage::default());
    assert_eq!(history("", -1).await.unwrap_err().status, Status::Invalid);
    assert_eq!(history("a cursor", 0).await.unwrap_err().status, Status::Invalid);
}
