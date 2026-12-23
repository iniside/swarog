use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use opsapi::{Error, Identity, Status};
use shippingapi::{ProblemChoice, ShipmentStatus, Shipments, SOURCE_ERP};
use storeapi::{OrderProblems, ProblemAnswer, ProblemRefusal};
use testdb::test_pool;

use crate::returns_tests::bought;
use crate::tests::*;

type Call = (String, String, storeapi::ProblemChoice);

/// An order as the fake store knows it: a repeat of the recorded choice is accepted before the refusal counts.
struct Known {
    owner: Identity,
    chosen: Option<storeapi::ProblemChoice>,
    refusal: Option<ProblemRefusal>,
}

#[derive(Default)]
pub(crate) struct FakeProblems {
    known: Mutex<HashMap<String, Known>>,
    calls: Mutex<Vec<Call>>,
    down: Mutex<Option<Status>>,
    silent: Mutex<bool>,
    /// Ships the order while store decides, over its own connection.
    ships: Mutex<Option<Arc<dyn Shipments>>>,
}

impl FakeProblems {
    fn knows(&self, order_id: &str, owner: &Identity) {
        let known = Known {
            owner: owner.clone(),
            chosen: None,
            refusal: None,
        };
        self.known.lock().unwrap().insert(order_id.into(), known);
    }

    fn refuses(&self, order_id: &str, refusal: ProblemRefusal) {
        self.known.lock().unwrap().get_mut(order_id).unwrap().refusal = Some(refusal);
    }

    fn chosen(&self, order_id: &str) -> Option<storeapi::ProblemChoice> {
        self.known.lock().unwrap()[order_id].chosen
    }

    fn calls(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

#[async_trait]
impl OrderProblems for FakeProblems {
    async fn choose_on_problem(
        &self,
        user_id: String,
        order_id: String,
        choice: storeapi::ProblemChoice,
    ) -> Result<ProblemAnswer, Error> {
        self.calls
            .lock()
            .unwrap()
            .push((user_id.clone(), order_id.clone(), choice));
        if *self.silent.lock().unwrap() {
            std::future::pending::<()>().await;
        }
        if let Some(status) = *self.down.lock().unwrap() {
            return Err(Error::new(status, "scripted answer"));
        }
        let ships = self.ships.lock().unwrap().take();
        if let Some(shipments) = ships {
            shipments
                .record_status(
                    order_id.clone(),
                    ShipmentStatus::Shipped,
                    "T-1".into(),
                    SOURCE_ERP.into(),
                    "dispatch".into(),
                )
                .await?;
        }
        let mut known = self.known.lock().unwrap();
        let Some(order) = known.get_mut(&order_id).filter(|o| uid(&o.owner) == user_id) else {
            return Ok(ProblemAnswer::UnknownOrder);
        };
        match order.refusal {
            Some(refusal) if order.chosen != Some(choice) => Ok(ProblemAnswer::Refused(refusal)),
            _ => {
                order.chosen = Some(choice);
                Ok(ProblemAnswer::Accepted(Box::new(bought(&order_id, &order.owner))))
            }
        }
    }
}

async fn choose(k: &Kit, who: &Identity, order_id: &str, choice: ProblemChoice) -> Result<(), Error> {
    k.delivery
        .choose_on_problem(who.clone(), order_id.into(), Some(choice))
        .await
}

fn status(answer: Result<(), Error>) -> Status {
    answer.unwrap_err().status
}

/// An order with an awaiting shipment.
async fn awaiting(k: &Kit, owner: &Identity) -> String {
    let id = shipment(k, owner).await;
    k.problems.knows(&id, owner);
    id
}

/// An order without an address, so without a shipment.
fn unaddressed(k: &Kit, owner: &Identity) -> String {
    let id = order(k, owner);
    k.problems.knows(&id, owner);
    id
}

#[tokio::test(flavor = "multi_thread")]
async fn each_choice_reaches_store_with_the_callers_id() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    for (choice, asked) in [
        (ProblemChoice::Wait, storeapi::ProblemChoice::Wait),
        (ProblemChoice::Refund, storeapi::ProblemChoice::Refund),
        (
            ProblemChoice::ReturnMismatched,
            storeapi::ProblemChoice::ReturnMismatched,
        ),
    ] {
        let id = awaiting(&k, &owner).await;
        choose(&k, &owner, &id, choice).await.unwrap();
        let last = k.problems.calls.lock().unwrap().last().cloned();
        assert_eq!(last, Some((uid(&owner), id.clone(), asked)));
        assert_eq!(stored(&pool, &id).await.unwrap().0, "awaiting");
        cleanup(&pool, &id).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_without_an_address_takes_a_choice() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = unaddressed(&k, &owner);
    choose(&k, &owner, &id, ProblemChoice::Wait).await.unwrap();
    choose(&k, &owner, &id, ProblemChoice::Refund).await.unwrap();
    assert_eq!(k.problems.chosen(&id), Some(storeapi::ProblemChoice::Refund));
    assert_eq!(stored(&pool, &id).await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn another_users_order_reads_as_an_unknown_one() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let sent = awaiting(&k, &owner).await;
    record(&k, &sent, ShipmentStatus::Shipped, "T-1", "k1").await.unwrap();
    let waiting = awaiting(&k, &owner).await;
    let bare = unaddressed(&k, &owner);
    for id in [&waiting, &bare] {
        choose(&k, &owner, id, ProblemChoice::Wait).await.unwrap();
    }

    let unknown = choose(&k, &user(), &uuid(), ProblemChoice::Wait).await.unwrap_err();
    assert_eq!(unknown.status, Status::NotFound);
    for id in [&sent, &waiting, &bare] {
        for choice in [ProblemChoice::Wait, ProblemChoice::Refund] {
            let e = choose(&k, &user(), id, choice).await.unwrap_err();
            assert_eq!((e.status, &e.msg), (unknown.status, &unknown.msg));
        }
    }
    for id in [&waiting, &bare] {
        assert_eq!(k.problems.chosen(id), Some(storeapi::ProblemChoice::Wait));
    }

    // Nor does an outage tell them apart.
    *k.problems.down.lock().unwrap() = Some(Status::Unavailable);
    for id in [&sent, &uuid()] {
        assert_eq!(
            status(choose(&k, &user(), id, ProblemChoice::Wait).await),
            Status::Unavailable
        );
    }
    for id in [&sent, &waiting] {
        cleanup(&pool, id).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_id_a_missing_caller_and_no_choice_never_reach_store() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    assert_eq!(
        status(choose(&k, &user(), "not-an-id", ProblemChoice::Wait).await),
        Status::NotFound
    );
    assert_eq!(
        status(choose(&k, &Identity::none(), &uuid(), ProblemChoice::Wait).await),
        Status::Invalid
    );
    let owner = user();
    let id = unaddressed(&k, &owner);
    let unnamed = k.delivery.choose_on_problem(owner, id, None).await;
    assert_eq!(status(unnamed), Status::Invalid);
    assert_eq!(k.problems.calls(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_parcel_that_was_sent_refuses_every_choice() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = awaiting(&k, &owner).await;
    choose(&k, &owner, &id, ProblemChoice::Wait).await.unwrap();
    for (moved, key) in [(ShipmentStatus::Shipped, "k1"), (ShipmentStatus::Delivered, "k2")] {
        record(&k, &id, moved, "", key).await.unwrap();
        for choice in [
            ProblemChoice::Wait,
            ProblemChoice::Refund,
            ProblemChoice::ReturnMismatched,
        ] {
            let e = choose(&k, &owner, &id, choice).await.unwrap_err();
            assert_eq!(e.status, Status::Conflict);
            assert!(e.msg.starts_with("already_sent: "), "{}", e.msg);
        }
    }
    assert_eq!(k.problems.calls(), 1);
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_shipment_does_not_refuse() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = awaiting(&k, &owner).await;
    record(&k, &id, ShipmentStatus::Cancelled, "", "k1").await.unwrap();
    choose(&k, &owner, &id, ProblemChoice::Refund).await.unwrap();
    assert_eq!(k.problems.chosen(&id), Some(storeapi::ProblemChoice::Refund));
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repeat_after_the_refund_was_made_is_still_accepted() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = awaiting(&k, &owner).await;
    mark_paid(&k, &id, &owner).await;
    choose(&k, &owner, &id, ProblemChoice::Refund).await.unwrap();
    k.problems.refuses(&id, ProblemRefusal::RefundChosen);
    mark_refunded(&k, &id).await;
    assert_eq!(stored(&pool, &id).await.unwrap().0, "cancelled");

    choose(&k, &owner, &id, ProblemChoice::Refund).await.unwrap();
    let e = choose(&k, &owner, &id, ProblemChoice::Wait).await.unwrap_err();
    assert!(e.msg.starts_with("refund_chosen: "), "{}", e.msg);
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_of_store_is_a_conflict_with_its_word() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = unaddressed(&k, &owner);
    for (refusal, word) in [
        (ProblemRefusal::NotPaid, "not_paid"),
        (ProblemRefusal::Fulfilled, "fulfilled"),
        (ProblemRefusal::ChargedBack, "charged_back"),
        (ProblemRefusal::NotShort, "not_short"),
        (ProblemRefusal::RefundChosen, "refund_chosen"),
        (ProblemRefusal::RefundBegun, "refund_begun"),
        (ProblemRefusal::NoMismatch, "no_mismatch"),
        (ProblemRefusal::AlreadyPaid, "already_paid"),
    ] {
        k.problems.refuses(&id, refusal);
        let e = choose(&k, &owner, &id, ProblemChoice::Wait).await.unwrap_err();
        assert_eq!(e.status, Status::Conflict);
        assert_eq!(e.msg.split(": ").next(), Some(word));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn no_error_of_store_is_a_refusal() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = awaiting(&k, &owner).await;
    // An older store answers `NotFound`: it does not know the method.
    for down in [
        Status::NotFound,
        Status::Unavailable,
        Status::Internal,
        Status::Conflict,
        Status::Invalid,
        Status::Forbidden,
    ] {
        *k.problems.down.lock().unwrap() = Some(down);
        let said = choose(&k, &owner, &id, ProblemChoice::Refund).await;
        assert_eq!(status(said), Status::Unavailable, "{down:?}");
    }
    *k.problems.down.lock().unwrap() = None;

    *k.problems.silent.lock().unwrap() = true;
    let asked = k.svc.choose_within(
        owner.clone(),
        id.clone(),
        ProblemChoice::Refund,
        Duration::from_millis(100),
    );
    let said = tokio::time::timeout(Duration::from_secs(30), asked)
        .await
        .expect("a silent store must not hold the customer");
    assert_eq!(status(said), Status::Unavailable);
    *k.problems.silent.lock().unwrap() = false;

    choose(&k, &owner, &id, ProblemChoice::Refund).await.unwrap();
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dispatch_recorded_while_store_decides_neither_blocks_nor_undoes_the_choice() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = awaiting(&k, &owner).await;
    *k.problems.ships.lock().unwrap() = Some(k.shipments.clone());

    let said = tokio::time::timeout(Duration::from_secs(30), choose(&k, &owner, &id, ProblemChoice::Refund));
    said.await.expect("shipping holds no lock while it asks store").unwrap();
    assert_eq!(k.problems.chosen(&id), Some(storeapi::ProblemChoice::Refund));
    assert_eq!(stored(&pool, &id).await, Some(("shipped".into(), "T-1".into())));

    let e = choose(&k, &owner, &id, ProblemChoice::Refund).await.unwrap_err();
    assert!(e.msg.starts_with("already_sent: "), "{}", e.msg);
    cleanup(&pool, &id).await;
}
