use opsapi::{ArgSource, AuthReq, RetryMode};
use serde_json::json;

use crate::*;

#[test]
fn every_operation_is_the_signed_in_users_and_only_a_save_is_not_replayed() {
    let ops = author_rpc::describe().ops;
    let wire = author_rpc::wire_ops();
    let want = [
        ("opinions.myReview", "GET", RetryMode::OnceAfterReconnect),
        ("opinions.saveReview", "PUT", RetryMode::Never),
        ("opinions.deleteReview", "DELETE", RetryMode::OnceAfterReconnect),
    ];
    assert_eq!((ops.len(), wire.len()), (want.len(), want.len()));
    for (method, verb, retry) in want {
        let op = ops.iter().find(|op| op.method == method).expect(method);
        assert_eq!(
            (op.verb.as_str(), op.path.as_str()),
            (verb, "/opinions/products/{id}/mine")
        );
        assert_eq!(op.auth, AuthReq::User);
        let product = op.args.iter().find(|a| a.param == "product_id").expect("product_id");
        assert_eq!(product.source, ArgSource::Path { wildcard: "id".into() });
        let wire = wire.iter().find(|op| op.method == method).expect(method);
        assert_eq!(wire.retry_mode, retry, "{method}");
    }
}

fn version(version: i64) -> ReviewVersion {
    ReviewVersion {
        version,
        stars: 4,
        text: "Solid".into(),
        signature: "Ann".into(),
        language: "en".into(),
        sent_at: "2026-01-02T03:04:05.000006Z".into(),
    }
}

#[test]
fn wire_shape_of_a_published_review_with_a_rejected_edit() {
    let review = MyReview {
        product_id: "p".into(),
        published: Some(version(1)),
        sent: Some(SentVersion {
            state: SentState::Rejected,
            reason: Some("names a courier".into()),
            content: version(2),
        }),
        hidden: false,
        hidden_reason: None,
        verified: true,
        reply: Some("Thank you".into()),
    };
    let text = |version: i64| {
        json!({"version": version, "stars": 4, "text": "Solid", "signature": "Ann", "language": "en",
               "sent_at": "2026-01-02T03:04:05.000006Z"})
    };
    let wire = serde_json::to_value(&review).unwrap();
    assert_eq!(
        wire,
        json!({
            "product_id": "p",
            "published": text(1),
            "sent": {"state": "rejected", "reason": "names a courier", "content": text(2)},
            "hidden": false,
            "verified": true,
            "reply": "Thank you",
        })
    );
    assert_eq!(serde_json::from_value::<MyReview>(wire).unwrap(), review);
}

#[test]
fn what_a_review_lacks_is_left_out() {
    let review = MyReview {
        product_id: "p".into(),
        published: None,
        sent: Some(SentVersion {
            state: SentState::Waiting,
            reason: None,
            content: version(1),
        }),
        hidden: false,
        hidden_reason: None,
        verified: true,
        reply: None,
    };
    let wire = serde_json::to_value(&review).unwrap();
    assert!(wire.get("published").is_none() && wire.get("reply").is_none());
    assert_eq!(wire["sent"]["state"], "waiting");
    assert!(wire["sent"].get("reason").is_none());
    assert_eq!(serde_json::from_value::<MyReview>(wire).unwrap(), review);
}

#[test]
fn a_hidden_review_tells_its_author_why_and_an_older_answer_without_the_reason_is_read() {
    let wire = json!({"product_id": "p", "hidden": true, "verified": true});
    let old: MyReview = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(old.hidden_reason, None);
    assert_eq!(serde_json::to_value(&old).unwrap(), wire);
    let new = MyReview {
        hidden_reason: Some("names a courier".into()),
        ..old
    };
    assert_eq!(serde_json::to_value(&new).unwrap()["hidden_reason"], "names a courier");
}

#[test]
fn the_public_list_needs_no_user_and_is_replayed() {
    let ops = reviews_rpc::describe().ops;
    assert_eq!(ops.len(), 1);
    let op = &ops[0];
    assert_eq!(
        (op.method.as_str(), op.verb.as_str(), op.path.as_str()),
        ("opinions.listReviews", "POST", "/opinions/products/{id}/list")
    );
    assert_eq!(op.auth, AuthReq::None);
    assert_eq!(reviews_rpc::wire_ops()[0].retry_mode, RetryMode::OnceAfterReconnect);
    let sorts = [ReviewSort::Newest, ReviewSort::Highest, ReviewSort::Lowest];
    assert_eq!(
        serde_json::to_value(sorts).unwrap(),
        json!(["newest", "highest", "lowest"])
    );
}

/// The whole wire shape, so a field about a person cannot join it unseen.
#[test]
fn wire_shape_of_a_public_page() {
    let review = PublicReview {
        id: "r".into(),
        product_id: Some("p".into()),
        stars: 4,
        text: "Solid".into(),
        signature: "Ann".into(),
        language: "en".into(),
        sent_at: "2026-01-02T03:04:05.000006Z".into(),
        verified: true,
        reply: Some("Thank you".into()),
    };
    let bare = PublicReview {
        product_id: None,
        reply: None,
        ..review.clone()
    };
    let page = ReviewPage {
        totals: ReviewTotals {
            count: 2,
            average_hundredths: Some(400),
            stars_4: 2,
            ..ReviewTotals::default()
        },
        items: vec![review, bare],
        next_cursor: String::new(),
    };
    let wire = serde_json::to_value(&page).unwrap();
    assert_eq!(
        wire,
        json!({
            "totals": {"count": 2, "average_hundredths": 400,
                       "stars_1": 0, "stars_2": 0, "stars_3": 0, "stars_4": 2, "stars_5": 0},
            "items": [
                {"id": "r", "product_id": "p", "stars": 4, "text": "Solid", "signature": "Ann", "language": "en",
                 "sent_at": "2026-01-02T03:04:05.000006Z", "verified": true, "reply": "Thank you"},
                {"id": "r", "stars": 4, "text": "Solid", "signature": "Ann", "language": "en",
                 "sent_at": "2026-01-02T03:04:05.000006Z", "verified": true},
            ],
            "next_cursor": "",
        })
    );
    assert_eq!(serde_json::from_value::<ReviewPage>(wire).unwrap(), page);
    let none = serde_json::to_value(ReviewTotals::default()).unwrap();
    assert!(none.get("average_hundredths").is_none());
}
