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
        verified: true,
        reply: None,
    };
    let wire = serde_json::to_value(&review).unwrap();
    assert!(wire.get("published").is_none() && wire.get("reply").is_none());
    assert_eq!(wire["sent"]["state"], "waiting");
    assert!(wire["sent"].get("reason").is_none());
    assert_eq!(serde_json::from_value::<MyReview>(wire).unwrap(), review);
}
