use loyaltyapi::{OrderAnswer, Points};
use opsapi::{Identity, Status};

use crate::conformance::dead_service;

/// Over a database that is away: what makes no sense is refused before it is asked, and the rest is an error.
#[tokio::test]
async fn a_question_that_makes_no_sense_never_reaches_the_database() {
    let points = dead_service();
    let ann = || Identity::user("ann");
    let history = async |cursor: &str, limit| points.my_history(ann(), cursor.into(), limit).await.unwrap_err().status;
    for cursor in ["a cursor", "0", "-1", "+1", "01", " 1", "9223372036854775808", "1\0"] {
        assert_eq!(history(cursor, 0).await, Status::Invalid, "{cursor:?}");
    }
    assert_eq!(history("", -1).await, Status::Invalid);
    assert_eq!(history("1", 1_000).await, Status::Unavailable);

    for order in [
        "",
        "an order",
        "00000000-0000-4000-8000-00000000000\0",
        &"a".repeat(100_000),
    ] {
        let answer = points.order_points(ann(), order.into()).await.unwrap();
        assert_eq!(answer, OrderAnswer { points: None });
    }
    let order = "00000000-0000-4000-8000-000000000001";
    let away = points.order_points(ann(), order.into()).await.unwrap_err();
    assert_eq!(away.status, Status::Unavailable);
    assert_eq!(points.my_points(ann()).await.unwrap_err().status, Status::Unavailable);
    assert_eq!(
        points.my_points(Identity::none()).await.unwrap_err().status,
        Status::Invalid
    );
}
