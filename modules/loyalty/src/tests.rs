use loyaltyapi::{HistoryPage, MyPoints, OrderAnswer, Points};
use opsapi::{Identity, Status};

use crate::Service;

#[tokio::test]
async fn points_are_switched_off_and_a_history_that_makes_no_sense_is_refused() {
    let ann = || Identity::user("ann");
    assert_eq!(Service.my_points(ann()).await.unwrap(), MyPoints { standing: None });
    let order = Service.order_points(ann(), "an order".into()).await.unwrap();
    assert_eq!(order, OrderAnswer { points: None });

    let history = async |cursor: &str, limit| Service.my_history(ann(), cursor.into(), limit).await;
    assert_eq!(history("", 0).await.unwrap(), HistoryPage::default());
    assert_eq!(history("", 1_000).await.unwrap(), HistoryPage::default());
    assert_eq!(history("", -1).await.unwrap_err().status, Status::Invalid);
    assert_eq!(history("a cursor", 0).await.unwrap_err().status, Status::Invalid);
}
