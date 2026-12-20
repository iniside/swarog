use crate::{user_rpc, Envelope, EnvelopeResource, LastDelivery, Subscription, DELIVERY_DELIVERED, STATE_ACTIVE};
use opsapi::{ArgSource, AuthReq, RetryMode};
use std::collections::BTreeMap;

const READS: [&str; 4] = [
    "webhooks.deliveries",
    "webhooks.delivery",
    "webhooks.list",
    "webhooks.sources",
];

const MUTATIONS: [&str; 6] = [
    "webhooks.create",
    "webhooks.delete",
    "webhooks.ping",
    "webhooks.redeliver",
    "webhooks.rotateSecret",
    "webhooks.update",
];

#[test]
fn every_op_is_a_user_post_and_only_reads_are_retry_safe() {
    let ops = user_rpc::describe().ops;
    for op in &ops {
        assert_eq!(op.auth, AuthReq::User, "{}", op.method);
        assert_eq!(op.verb, "POST", "{}", op.method);
    }
    let by_method: BTreeMap<String, RetryMode> = ops.into_iter().map(|o| (o.method, o.retry_mode)).collect();
    let expected: BTreeMap<String, RetryMode> = READS
        .iter()
        .map(|m| (m.to_string(), RetryMode::OnceAfterReconnect))
        .chain(MUTATIONS.iter().map(|m| (m.to_string(), RetryMode::Never)))
        .collect();
    assert_eq!(by_method, expected);
}

#[test]
fn ids_ride_the_path() {
    for op in user_rpc::describe().ops {
        let path_args: Vec<_> = op
            .args
            .iter()
            .filter(|a| matches!(a.source, ArgSource::Path { .. }))
            .collect();
        let (param, prefix) = match op.method.as_str() {
            "webhooks.sources" | "webhooks.list" | "webhooks.create" => {
                assert!(path_args.is_empty(), "{}", op.method);
                continue;
            }
            "webhooks.delivery" | "webhooks.redeliver" => ("delivery_id", "/webhooks/deliveries/{id}/"),
            _ => ("subscription_id", "/webhooks/subscriptions/{id}/"),
        };
        assert_eq!(path_args.len(), 1, "{}", op.method);
        assert_eq!(path_args[0].param, param, "{}", op.method);
        assert_eq!(
            path_args[0].source,
            ArgSource::Path { wildcard: "id".into() },
            "{}",
            op.method
        );
        assert!(op.path.starts_with(prefix), "{}", op.path);
    }
}

#[test]
fn envelope_wire_shape() {
    let envelope = Envelope {
        event_type: "branch.pushed".to_string(),
        version: 1,
        timestamp: "2026-12-20T09:50:00Z".to_string(),
        resource: EnvelopeResource {
            kind: "lorehub".to_string(),
            id: "0123456789abcdef0123456789abcdef".to_string(),
        },
        data: serde_json::json!({"branch": "main"}),
    };
    let json = serde_json::to_value(&envelope).expect("serializes");
    assert_eq!(
        json,
        serde_json::json!({
            "type": "branch.pushed",
            "version": 1,
            "timestamp": "2026-12-20T09:50:00Z",
            "resource": {"kind": "lorehub", "id": "0123456789abcdef0123456789abcdef"},
            "data": {"branch": "main"},
        })
    );
    assert_eq!(serde_json::from_value::<Envelope>(json).expect("decodes"), envelope);
}

fn subscription(last_delivery: Option<LastDelivery>) -> Subscription {
    Subscription {
        id: "s1".to_string(),
        kind: "lorehub".to_string(),
        resource: "0123456789abcdef0123456789abcdef".to_string(),
        url: "https://example.com/hook".to_string(),
        event_types: vec!["branch.pushed".to_string()],
        description: String::new(),
        state: STATE_ACTIVE.to_string(),
        disabled_reason: None,
        consecutive_failures: 0,
        creator_id: Some("u1".to_string()),
        revision: 1,
        created_at: "2026-12-20T09:50:00Z".to_string(),
        last_delivery,
    }
}

#[test]
fn a_subscription_without_last_delivery_decodes_as_none() {
    let mut json = serde_json::to_value(subscription(None)).expect("serializes");
    json.as_object_mut().expect("object").remove("last_delivery");
    assert_eq!(
        serde_json::from_value::<Subscription>(json).expect("decodes"),
        subscription(None)
    );
    let delivered = subscription(Some(LastDelivery {
        delivery_id: "d1".to_string(),
        state: DELIVERY_DELIVERED.to_string(),
        attempted_at: Some("2026-12-20T09:50:05Z".to_string()),
        status: Some(200),
    }));
    let json = serde_json::to_value(&delivered).expect("serializes");
    assert_eq!(
        serde_json::from_value::<Subscription>(json).expect("decodes"),
        delivered
    );
}
