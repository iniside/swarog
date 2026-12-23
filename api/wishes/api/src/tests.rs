use opsapi::{AuthReq, RetryMode};
use serde_json::json;

use crate::*;

#[test]
fn the_list_is_the_signed_in_users_and_its_read_is_replayed() {
    let ops = wishlist_rpc::describe().ops;
    assert_eq!(ops.len(), 1);
    let op = &ops[0];
    assert_eq!(
        (op.method.as_str(), op.verb.as_str(), op.path.as_str()),
        ("wishes.myList", "GET", "/wishes/mine")
    );
    assert_eq!(op.auth, AuthReq::User);
    assert_eq!(wishlist_rpc::wire_ops()[0].retry_mode, RetryMode::OnceAfterReconnect);
}

#[test]
fn wire_shape_of_a_list() {
    let list = MyList {
        items: vec![Wish {
            product_id: "p".into(),
            added_at: "2026-01-02T03:04:05.000006Z".into(),
        }],
    };
    let wire = serde_json::to_value(&list).unwrap();
    assert_eq!(
        wire,
        json!({"items": [{"product_id": "p", "added_at": "2026-01-02T03:04:05.000006Z"}]})
    );
    assert_eq!(serde_json::from_value::<MyList>(wire).unwrap(), list);
    assert_eq!(serde_json::to_value(MyList::default()).unwrap(), json!({"items": []}));
}
