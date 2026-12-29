//! Probes for `tools/conformance`: each drives the module against a pool that cannot connect and without `accounts`.

use std::sync::Arc;

use controlplane::{InvokeCall, Provider as _};
use giftcardsapi::{Cards, Holds, NewHold, NewPurchase, Sales};
use opsapi::{Error, Identity, Status};

use crate::reading::MALFORMED_CURSOR;
use crate::Service;

/// The byte cap the provider applies to every `cp.invoke` input value.
pub const CP_INVOKE_INPUT_VALUE_BYTES: usize = controlplane::MAX_INPUT_VALUE_BYTES;

const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable";

fn dead_service() -> Service {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy(DEAD_DSN)
        .expect("lazy pool from a well-formed DSN");
    Service {
        pool,
        contacts: Default::default(),
        pages: Default::default(),
        charges: Default::default(),
        bus: Arc::new(bus::Bus::new()),
        shop: None,
    }
}

fn refusal<T>(asked: impl AsyncFnOnce(Service) -> Result<T, Error>) -> Option<Error> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    rt.block_on(async { asked(dead_service()).await }).err()
}

/// Whether `card_history` refuses a cursor of `len` bytes for its length. No cursor of a page is as long as the cap, so
/// one at the cap is refused too, as malformed, and the message tells the two apart.
#[doc(hidden)]
pub fn conformance_cursor_rejected(len: usize) -> bool {
    let refused = refusal(async |svc: Service| {
        svc.card_history(Identity::user("a-person"), String::new(), "1".repeat(len), 0)
            .await
    });
    refused.is_some_and(|e| e.status == Status::Invalid && e.msg != MALFORMED_CURSOR)
}

/// Whether `add_card` refuses a code of `len` bytes for its length. At the cap it goes on to `accounts`, which is not
/// there.
#[doc(hidden)]
pub fn conformance_code_rejected(len: usize) -> bool {
    let refused = refusal(async |svc: Service| svc.add_card(Identity::user("a-person"), "A".repeat(len)).await);
    refused.is_some_and(|e| e.status == Status::Invalid)
}

fn invalid<T>(asked: impl AsyncFnOnce(Service) -> Result<T, Error>) -> bool {
    refusal(asked).is_some_and(|e| e.status == Status::Invalid)
}

fn new_hold() -> NewHold {
    NewHold {
        key: "order".into(),
        card_id: "00000000-0000-4000-8000-000000000001".into(),
        user_id: "00000000-0000-4000-8000-000000000002".into(),
        order_id: None,
        currency: "PLN".into(),
        at_most: 1,
        least_left: 0,
    }
}

/// Whether every call of `Holds` refuses a key of `len` bytes as invalid.
#[doc(hidden)]
pub fn conformance_hold_key_rejected(len: usize) -> bool {
    let key = "k".repeat(len);
    let hold = NewHold {
        key: key.clone(),
        ..new_hold()
    };
    let refused = [
        invalid(async |svc: Service| svc.hold(hold).await),
        invalid(async |svc: Service| svc.release(key.clone()).await),
        invalid(async |svc: Service| svc.spend(key.clone()).await),
        invalid(async |svc: Service| svc.give_back(key.clone(), "return".into(), 1).await),
    ];
    assert!(refused.iter().all(|one| *one == refused[0]), "{refused:?} at {len}");
    refused[0]
}

/// Whether a hold for an order whose id has `len` bytes is refused as invalid.
#[doc(hidden)]
pub fn conformance_order_id_rejected(len: usize) -> bool {
    let hold = NewHold {
        order_id: Some("o".repeat(len)),
        ..new_hold()
    };
    invalid(async |svc: Service| svc.hold(hold).await)
}

/// Whether a return under a key of `len` bytes is refused as invalid.
#[doc(hidden)]
pub fn conformance_return_key_rejected(len: usize) -> bool {
    invalid(async |svc: Service| svc.give_back("order".into(), "r".repeat(len), 1).await)
}

/// Whether `buy_card` refuses a purchase whose text `field` has `len` bytes for its length. At the cap one can be refused for what
/// it says, and the message tells the two apart.
#[doc(hidden)]
pub fn conformance_purchase_text_rejected(field: &str, len: usize) -> bool {
    let mut purchase = NewPurchase {
        amount: 5_000,
        currency: "PLN".into(),
        recipient_email: "eva@mail.example".into(),
        recipient_name: "Eva".into(),
        message: String::new(),
        day: "2027-01-31".into(),
        language: "pl".into(),
        return_url: "https://shop.example/".into(),
    };
    let text = "a".repeat(len);
    match field {
        "recipient_email" => purchase.recipient_email = text,
        "recipient_name" => purchase.recipient_name = text,
        "message" => purchase.message = text,
        "return_url" => purchase.return_url = text,
        other => panic!("a purchase has no text {other}"),
    }
    let key = "00000000-0000-4000-8000-000000000001".to_owned();
    let refused = refusal(async |svc: Service| svc.buy_card(Identity::user("a-person"), key, purchase).await);
    refused.is_some_and(|e| e.status == Status::Invalid && e.msg.starts_with(&format!("{field} exceeds")))
}

/// Whether `send_again` refuses an address of `len` bytes for its length, as `conformance_purchase_text_rejected`.
#[doc(hidden)]
pub fn conformance_send_again_email_rejected(len: usize) -> bool {
    let id = "00000000-0000-4000-8000-000000000001".to_owned();
    let asked = async |svc: Service| {
        let me = Identity::user("a-person");
        Sales::send_again(&svc, me, id, "a".repeat(len), 1).await
    };
    refusal(asked).is_some_and(|e| e.status == Status::Invalid && e.msg.starts_with("recipient_email exceeds"))
}

/// Whether `my_purchases` refuses a cursor of `len` bytes for its length, as `conformance_cursor_rejected`.
#[doc(hidden)]
pub fn conformance_purchases_cursor_rejected(len: usize) -> bool {
    let refused = refusal(async |svc: Service| svc.my_purchases(Identity::user("a-person"), "1".repeat(len), 0).await);
    refused.is_some_and(|e| e.status == Status::Invalid && e.msg != MALFORMED_CURSOR)
}

/// Whether an address of `len` bytes in the form that issues a card is refused as invalid. At the cap it is refused as no
/// address, beside its field.
#[doc(hidden)]
pub fn conformance_cp_invoke_input_rejected(len: usize) -> bool {
    let call = InvokeCall {
        module: crate::admin::MODULE.into(),
        action: crate::admin::ISSUE.into(),
        entity: None,
        input: [(crate::admin::FIELD_EMAIL.to_owned(), "a".repeat(len))].into(),
        expected_revision: Some(0),
        reason: None,
        operator: "an operator".into(),
        item: None,
        items: Vec::new(),
        request_id: Some("a form".into()),
    };
    invalid(async |svc: Service| {
        let admin = crate::admin::GiftcardsAdmin {
            pool: svc.pool,
            contacts: svc.contacts,
            bus: Arc::new(bus::Bus::new()),
            shop: None,
        };
        admin.invoke(call).await
    })
}

/// The cards of a person, asked while the database is away: an error, never "switched off" or "no cards".
#[doc(hidden)]
pub async fn conformance_database_outage() -> Result<(), Error> {
    dead_service().my_cards(Identity::user("a-person")).await.map(drop)
}
