use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use giftcardsapi::{GiveBackAnswer, HoldAnswer, Holds, NewHold, ReleaseAnswer, SpendAnswer};
use opsapi::{Error, Status};
use storeapi::{
    CheckoutSession, Order, OrderCardState, OrderState, Storefront, GIFT_CARDS_OFF, GIFT_CARD_ANOTHER,
    GIFT_CARD_BLOCKED, GIFT_CARD_CHANGING, GIFT_CARD_CLOSED, GIFT_CARD_EMPTY, GIFT_CARD_NO_ANSWER,
    GIFT_CARD_ORDER_NOT_OPEN, GIFT_CARD_ORDER_OF_COMPANY, GIFT_CARD_ORDER_RECURRING, GIFT_CARD_OTHER_CURRENCY,
    GIFT_CARD_UNKNOWN, METHOD_CHANGE_PAID, METHOD_CHANGE_STILL_OPEN, NOTHING_TO_PAY,
};
use tokio::sync::Barrier;
use tokio::task::JoinHandle;

use crate::order_tests::{payment, user};
use crate::orders::cancel_expired_on;
use crate::payment_methods::tests::{Kit, Placed};
use crate::{PaidOutcome, VerifiedPayment};

pub(crate) const CARD: &str = "00000000-0000-4000-8000-00000000000a";
pub(crate) const OTHER: &str = "00000000-0000-4000-8000-00000000000b";

/// What an order of `Kit::placed` costs.
pub(crate) const TOTAL: i64 = 5_000;

/// How the next calls of `Cards` go.
#[derive(Clone, Debug, Default)]
pub(crate) enum Goes {
    #[default]
    Well,
    /// The call is made and its answer lost.
    AnswerLost,
    /// The call does not arrive.
    Away,
    Says(HoldAnswer),
    /// What a return is answered; nothing goes back.
    GivesBack(GiveBackAnswer),
}

#[derive(Default)]
struct Kept {
    /// What is left on each card; every card is everybody's.
    left: HashMap<String, i64>,
    /// What was asked under each key and the answer it has for good; a key released before its hold has no contents.
    holds: HashMap<String, (Option<NewHold>, HoldAnswer)>,
    /// What went back, by the keys of the hold and of the return.
    returned: HashMap<(String, String), i64>,
    asked: Vec<String>,
}

/// A `giftcards` that keeps its promises about keys.
#[derive(Default)]
pub(crate) struct Cards {
    kept: Mutex<Kept>,
    goes: Mutex<Goes>,
    /// The next hold waits here twice before it is made: when it came, and until it may go on.
    gate: Mutex<Option<Arc<Barrier>>>,
}

impl Cards {
    pub(crate) fn with(cards: &[(&str, i64)]) -> Arc<Cards> {
        let made = Cards::default();
        let left = cards.iter().map(|(id, left)| ((*id).to_owned(), *left)).collect();
        made.kept.lock().unwrap().left = left;
        Arc::new(made)
    }

    pub(crate) fn go(&self, goes: Goes) {
        *self.goes.lock().unwrap() = goes;
    }

    pub(crate) fn left(&self, card: &str) -> i64 {
        self.kept.lock().unwrap().left[card]
    }

    /// Forgets every hold, as a database restored from a copy would.
    pub(crate) fn forget(&self) {
        self.kept.lock().unwrap().holds.clear();
    }

    /// The calls since the last question.
    pub(crate) fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.kept.lock().unwrap().asked)
    }

    fn arrive(&self, call: &str) -> Result<Goes, Error> {
        self.kept.lock().unwrap().asked.push(call.to_owned());
        match self.goes.lock().unwrap().clone() {
            Goes::Away => Err(Error::unavailable("away")),
            goes => Ok(goes),
        }
    }
}

fn leave<T>(goes: &Goes, answer: T) -> Result<T, Error> {
    match goes {
        Goes::AnswerLost => Err(Error::unavailable("lost")),
        _ => Ok(answer),
    }
}

#[async_trait]
impl Holds for Cards {
    async fn hold(&self, hold: NewHold) -> Result<HoldAnswer, Error> {
        let gate = self.gate.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.wait().await;
            gate.wait().await;
        }
        let goes = self.arrive("hold")?;
        let kept = &mut *self.kept.lock().unwrap();
        if let Some((asked, answer)) = kept.holds.get(&hold.key) {
            assert!(
                asked.as_ref().is_none_or(|asked| *asked == hold),
                "{asked:?} is not {hold:?}"
            );
            return leave(&goes, answer.clone());
        }
        let left = kept.left.get_mut(&hold.card_id);
        let answer = match (&goes, left) {
            (Goes::Says(answer), _) => answer.clone(),
            (_, None) => HoldAnswer::NoSuchCard,
            (_, Some(left)) => {
                let amount = if *left >= hold.at_most {
                    hold.at_most
                } else {
                    (*left).min(hold.at_most - hold.least_left)
                };
                if amount > 0 {
                    *left -= amount;
                    let number = Some("GC-1".into());
                    HoldAnswer::Held { amount, number }
                } else {
                    HoldAnswer::Nothing
                }
            }
        };
        kept.holds.insert(hold.key.clone(), (Some(hold), answer.clone()));
        leave(&goes, answer)
    }

    async fn release(&self, key: String) -> Result<ReleaseAnswer, Error> {
        let goes = self.arrive("release")?;
        let kept = &mut *self.kept.lock().unwrap();
        let (hold, answer) = kept.holds.entry(key).or_insert((None, HoldAnswer::Released));
        if let (Some(hold), HoldAnswer::Held { amount, .. }) = (hold, &*answer) {
            *kept.left.get_mut(&hold.card_id).unwrap() += amount;
            *answer = HoldAnswer::Released;
        }
        if let HoldAnswer::Spent { amount } = *answer {
            return leave(&goes, ReleaseAnswer::Spent { amount });
        }
        leave(&goes, ReleaseAnswer::Released)
    }

    async fn spend(&self, key: String) -> Result<SpendAnswer, Error> {
        let goes = self.arrive("spend")?;
        let kept = &mut *self.kept.lock().unwrap();
        let told = match kept.holds.get_mut(&key).map(|(_, answer)| answer) {
            None => SpendAnswer::NoSuchHold,
            Some(answer) => match *answer {
                HoldAnswer::Held { amount, .. } | HoldAnswer::Spent { amount } => {
                    *answer = HoldAnswer::Spent { amount };
                    SpendAnswer::Spent { amount }
                }
                _ => SpendAnswer::Released,
            },
        };
        leave(&goes, told)
    }

    async fn give_back(&self, key: String, return_key: String, amount: i64) -> Result<GiveBackAnswer, Error> {
        let goes = self.arrive("give back")?;
        if let Goes::GivesBack(answer) = goes {
            return Ok(answer);
        }
        let kept = &mut *self.kept.lock().unwrap();
        let (card, spent) = match kept.holds.get_mut(&key) {
            None => return leave(&goes, GiveBackAnswer::NoSuchHold),
            Some((Some(hold), answer)) => match *answer {
                HoldAnswer::Held { amount, .. } | HoldAnswer::Spent { amount } => {
                    *answer = HoldAnswer::Spent { amount };
                    (hold.card_id.clone(), amount)
                }
                _ => return leave(&goes, GiveBackAnswer::Released),
            },
            Some(_) => return leave(&goes, GiveBackAnswer::Released),
        };
        let of_hold = kept.returned.iter().filter(|((hold, _), _)| *hold == key);
        let left = spent - of_hold.map(|(_, amount)| amount).sum::<i64>();
        let told = match kept.returned.get(&(key.clone(), return_key.clone())) {
            Some(before) if *before == amount => GiveBackAnswer::Returned,
            Some(_) => GiveBackAnswer::OtherContents,
            None if amount > left => GiveBackAnswer::TooMuch { left },
            None => {
                kept.returned.insert((key, return_key), amount);
                *kept.left.get_mut(&card).unwrap() += amount;
                GiveBackAnswer::Returned
            }
        };
        leave(&goes, told)
    }
}

/// A store with gift cards: `CARD` with `left` on it, and `OTHER` that covers any order.
pub(crate) async fn with_card(left: i64) -> Option<(Kit, Arc<Cards>)> {
    let k = Kit::new().await?;
    let cards = Cards::with(&[(CARD, left), (OTHER, 100_000)]);
    k.svc().connect_gift_cards(cards.clone()).unwrap();
    Some((k, cards))
}

pub(crate) async fn put(k: &Kit, p: &Placed, card: &str) -> Result<Order, Error> {
    Storefront::put_card_on_order(k.svc().as_ref(), p.who.clone(), p.id.clone(), card.into()).await
}

pub(crate) async fn take_off(k: &Kit, p: &Placed) -> Result<Order, Error> {
    Storefront::take_card_off_order(k.svc().as_ref(), p.who.clone(), p.id.clone()).await
}

fn putting(k: &Kit, p: &Placed) -> JoinHandle<Result<Order, Error>> {
    let (svc, who, id) = (k.svc().clone(), p.who.clone(), p.id.clone());
    tokio::spawn(async move { svc.put_card_on_order(who, id, CARD.into()).await })
}

/// State, amount, number and what is left to pay of the card the order shows.
pub(crate) fn card_of(o: &Order) -> Option<(OrderCardState, Option<i64>, Option<&str>, i64)> {
    let card = o.card.as_ref()?;
    Some((card.state, card.amount, card.number.as_deref(), card.left_to_pay))
}

/// The states of the order's attempts, oldest first.
pub(crate) async fn attempts(k: &Kit, p: &Placed) -> Vec<String> {
    sqlx::query_scalar("SELECT state FROM store.order_cards WHERE order_id = $1 ORDER BY created_at")
        .bind(&p.id)
        .fetch_all(&k.pool)
        .await
        .unwrap()
}

pub(crate) async fn run(k: &Kit, sql: &'static str, p: &Placed) {
    sqlx::query(sql).bind(&p.id).execute(&k.pool).await.unwrap();
}

/// The amounts of the order's sessions that are open at the provider.
pub(crate) async fn open_at_fake(k: &Kit, p: &Placed) -> Vec<i64> {
    sqlx::query_scalar("SELECT amount FROM store.fake_sessions WHERE order_id = $1 AND state = 'open'")
        .bind(&p.id)
        .fetch_all(&k.pool)
        .await
        .unwrap()
}

#[track_caller]
pub(crate) fn assert_refused<T: std::fmt::Debug>(answer: Result<T, Error>, word: &str) {
    let e = answer.unwrap_err();
    let status = if word == GIFT_CARD_NO_ANSWER {
        Status::Unavailable
    } else {
        Status::Conflict
    };
    assert_eq!((e.status, e.msg.split(':').next()), (status, Some(word)), "{}", e.msg);
}

const LET_IT_BE_DUE: &str =
    "UPDATE store.order_cards SET next_attempt_at = now() WHERE order_id = $1 AND next_attempt_at IS NOT NULL";

/// A pass of the worker once every card of the order is due.
pub(crate) async fn pass_when_due(k: &Kit, p: &Placed) {
    run(k, LET_IT_BE_DUE, p).await;
    k.svc().cards_pass(10).await.unwrap();
}

const END_NOW: &str = "UPDATE store.orders SET expires_at = now() WHERE id = $1";

#[tokio::test(flavor = "multi_thread")]
async fn a_card_is_put_on_and_taken_off_and_repeats_change_nothing() {
    let Some((k, cards)) = with_card(1_800).await else {
        return;
    };
    let p = k.placed().await;
    let whole = k.press(&p, None).await.unwrap();
    assert_eq!(k.order(&p).await.card, None);
    for _ in 0..2 {
        let o = put(&k, &p, CARD).await.unwrap();
        assert_eq!(
            card_of(&o),
            Some((OrderCardState::On, Some(1_800), Some("GC-1"), 3_200))
        );
        assert_eq!((o.total, o.card.as_ref().unwrap().card_id.as_str()), (TOTAL, CARD));
        assert_eq!(cards.left(CARD), 0);
    }
    assert_eq!(cards.asked(), ["hold"]);
    assert_eq!(
        open_at_fake(&k, &p).await,
        [0_i64; 0],
        "the page for the total is closed first"
    );
    assert_refused(put(&k, &p, OTHER).await, GIFT_CARD_ANOTHER);
    let rest = k.press(&p, None).await.unwrap();
    assert_ne!(rest.redirect_url, whole.redirect_url);
    assert_eq!(open_at_fake(&k, &p).await, [3_200]);

    for _ in 0..2 {
        assert_eq!(take_off(&k, &p).await.unwrap().card, None);
        assert_eq!(cards.left(CARD), 1_800);
    }
    assert_eq!(cards.asked(), ["release"]);
    assert_eq!(open_at_fake(&k, &p).await, [0_i64; 0]);
    k.press(&p, None).await.unwrap();
    assert_eq!(open_at_fake(&k, &p).await, [TOTAL]);
    put(&k, &p, OTHER).await.unwrap();
    assert_eq!(attempts(&k, &p).await, ["released", "held"], "an attempt is a new row");
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_card_does_not_cover_can_always_be_paid() {
    for (left, amount) in [
        (4_800, 4_800),
        (4_900, 4_800),
        (4_999, 4_800),
        (5_000, 5_000),
        (9_000, 5_000),
    ] {
        let Some((k, cards)) = with_card(left).await else {
            return;
        };
        let p = k.placed().await;
        let o = put(&k, &p, CARD).await.unwrap();
        let on = (OrderCardState::On, Some(amount), Some("GC-1"), TOTAL - amount);
        assert_eq!(card_of(&o), Some(on), "{left}");
        assert_eq!(cards.left(CARD), left - amount);
        if amount == TOTAL {
            assert_refused(k.press(&p, None).await, NOTHING_TO_PAY);
        } else {
            k.press(&p, None).await.unwrap();
            assert_eq!(open_at_fake(&k, &p).await, [TOTAL - amount]);
        }
        k.close().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_lost_answer_the_same_attempt_goes_on() {
    for goes in [Goes::AnswerLost, Goes::Away] {
        let Some((k, cards)) = with_card(1_800).await else {
            return;
        };
        let p = k.placed().await;
        cards.go(goes.clone());
        assert_refused(put(&k, &p, CARD).await, GIFT_CARD_NO_ANSWER);
        assert_eq!(
            card_of(&k.order(&p).await),
            Some((OrderCardState::Adding, None, None, TOTAL))
        );
        assert_refused(k.press(&p, None).await, GIFT_CARD_CHANGING);
        assert_refused(put(&k, &p, OTHER).await, GIFT_CARD_CHANGING);
        cards.go(Goes::Well);
        put(&k, &p, CARD).await.unwrap();
        assert_eq!((cards.left(CARD), attempts(&k, &p).await), (0, vec!["held".into()]));

        // The answer about the release is lost: the order can be paid at once, and the worker tells it again.
        cards.go(goes.clone());
        assert_eq!(take_off(&k, &p).await.unwrap().card, None);
        assert_refused(put(&k, &p, CARD).await, GIFT_CARD_CHANGING);
        k.press(&p, None).await.unwrap();
        assert_eq!(open_at_fake(&k, &p).await, [TOTAL]);
        cards.go(Goes::Well);
        pass_when_due(&k, &p).await;
        assert_eq!(
            (cards.left(CARD), attempts(&k, &p).await),
            (1_800, vec!["released".into()])
        );

        // Taking the card off also ends an attempt that has no answer.
        cards.go(goes);
        assert_refused(put(&k, &p, CARD).await, GIFT_CARD_NO_ANSWER);
        cards.go(Goes::Well);
        assert_eq!(take_off(&k, &p).await.unwrap().card, None);
        assert_eq!(cards.left(CARD), 1_800);
        k.press(&p, None).await.unwrap();
        k.close().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_that_is_not_surely_closed_leaves_everything_as_it_was() {
    let Some((k, cards)) = with_card(1_800).await else {
        return;
    };
    let p = k.placed().await;
    let whole = k.press(&p, None).await.unwrap();
    k.watched.refuses_expiry.store(true, Ordering::SeqCst);
    assert_refused(put(&k, &p, CARD).await, METHOD_CHANGE_STILL_OPEN);
    assert_eq!((k.order(&p).await.card, cards.left(CARD)), (None, 1_800));
    assert_eq!(k.press(&p, None).await.unwrap().redirect_url, whole.redirect_url);
    k.watched.refuses_expiry.store(false, Ordering::SeqCst);

    put(&k, &p, CARD).await.unwrap();
    let rest = k.press(&p, None).await.unwrap();
    k.watched.refuses_expiry.store(true, Ordering::SeqCst);
    assert_refused(take_off(&k, &p).await, METHOD_CHANGE_STILL_OPEN);
    assert_eq!(k.press(&p, None).await.unwrap().redirect_url, rest.redirect_url);
    k.watched.refuses_expiry.store(false, Ordering::SeqCst);

    // The customer paid what was left, and the store does not know it yet.
    let hook = k.pay(&rest).await;
    assert_refused(take_off(&k, &p).await, METHOD_CHANGE_PAID);
    k.deliver(&hook).await;
    let paid = k.order(&p).await;
    assert_eq!((paid.state, cards.left(CARD)), (OrderState::Paid, 0));
    assert_eq!(card_of(&paid).unwrap().1, Some(1_800));
    assert_refused(take_off(&k, &p).await, GIFT_CARD_ORDER_NOT_OPEN);

    let p = k.placed().await;
    let whole = k.press(&p, None).await.unwrap();
    k.pay(&whole).await;
    assert_refused(put(&k, &p, OTHER).await, METHOD_CHANGE_PAID);
    assert_eq!((k.order(&p).await.card, cards.left(OTHER)), (None, 100_000));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_that_brought_a_mismatched_payment_does_not_stop_the_card() {
    let Some((k, _)) = with_card(1_800).await else { return };
    let p = k.placed().await;
    let session: CheckoutSession = k.press(&p, None).await.unwrap();
    k.pay(&session).await;
    let session_id = crate::payment_tests::session_id(&session.redirect_url);
    let other = VerifiedPayment {
        payment_ref: format!("{}{session_id}", crate::fake::PAYMENT_PREFIX),
        amount: TOTAL - 1,
        ..payment(&k.order(&p).await)
    };
    assert_eq!(k.svc().mark_paid(other).await.unwrap(), PaidOutcome::Mismatch);
    put(&k, &p, CARD).await.unwrap();
    k.press(&p, None).await.unwrap();
    assert_eq!(open_at_fake(&k, &p).await, [3_200]);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_tabs_put_one_card_on_once_and_one_that_takes_it_off_wins_over_a_late_hold() {
    let Some((k, cards)) = with_card(1_800).await else {
        return;
    };
    let p = k.placed().await;
    k.press(&p, None).await.unwrap();
    for one in [putting(&k, &p), putting(&k, &p)] {
        assert_eq!(card_of(&one.await.unwrap().unwrap()).unwrap().1, Some(1_800));
    }
    assert_eq!((cards.left(CARD), attempts(&k, &p).await.len()), (0, 1));
    take_off(&k, &p).await.unwrap();

    let gate = Arc::new(Barrier::new(2));
    *cards.gate.lock().unwrap() = Some(gate.clone());
    let late = putting(&k, &p);
    gate.wait().await;
    assert_eq!(take_off(&k, &p).await.unwrap().card, None);
    gate.wait().await;
    assert_refused(late.await.unwrap(), GIFT_CARD_CHANGING);
    assert_eq!((k.order(&p).await.card, cards.left(CARD)), (None, 1_800));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_call_that_takes_the_card_off_does_not_undo_a_page_opened_since() {
    let Some((k, cards)) = with_card(1_800).await else {
        return;
    };
    let p = k.placed().await;
    put(&k, &p, CARD).await.unwrap();
    k.press(&p, None).await.unwrap();
    let barrier = k.watched.hold("session state");
    let (svc, who, id) = (k.svc().clone(), p.who.clone(), p.id.clone());
    let slow = tokio::spawn(async move { svc.take_card_off_order(who, id).await });
    k.watched.reached().await;
    assert_eq!(card_of(&k.order(&p).await).unwrap().0, OrderCardState::Removing);
    assert_refused(k.press(&p, None).await, GIFT_CARD_CHANGING);
    pass_when_due(&k, &p).await;
    assert_eq!(
        card_of(&k.order(&p).await).unwrap().0,
        OrderCardState::On,
        "nobody ended it in time"
    );
    k.press(&p, None).await.unwrap();
    // The second one that takes it off is stopped at the new page, so the card is being taken off once more.
    k.watched.refuses_expiry.store(true, Ordering::SeqCst);
    let again = k.watched.hold("expire");
    let (svc, who, id) = (k.svc().clone(), p.who.clone(), p.id.clone());
    let second = tokio::spawn(async move { svc.take_card_off_order(who, id).await });
    k.watched.reached().await;
    barrier.wait().await;
    assert_refused(slow.await.unwrap(), GIFT_CARD_CHANGING);
    assert_eq!(card_of(&k.order(&p).await).unwrap().0, OrderCardState::Removing);
    again.wait().await;
    assert_refused(second.await.unwrap(), METHOD_CHANGE_STILL_OPEN);
    assert_eq!((open_at_fake(&k, &p).await, cards.left(CARD)), (vec![3_200], 0));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payment_that_was_starting_gives_out_no_page_while_a_card_is_put_on() {
    let Some((k, cards)) = with_card(1_800).await else {
        return;
    };
    let p = k.placed().await;
    let barrier = k.watched.hold("create None");
    let (svc, who, id) = (k.svc().clone(), p.who.clone(), p.id.clone());
    let starting = tokio::spawn(async move { svc.begin_payment(who, id, crate::FAKE.into(), None, None).await });
    k.watched.reached().await;
    cards.go(Goes::AnswerLost);
    assert_refused(put(&k, &p, CARD).await, GIFT_CARD_NO_ANSWER);
    barrier.wait().await;
    assert_eq!(starting.await.unwrap().unwrap_err().status, Status::Conflict);
    assert_eq!(k.rows("payment_session_amounts").await, 0);
    k.svc().drain_payment_jobs(10).await.unwrap();
    assert_eq!(open_at_fake(&k, &p).await, [0_i64; 0]);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hold_for_an_order_that_ran_out_meanwhile_is_let_go() {
    let Some((k, cards)) = with_card(1_800).await else {
        return;
    };
    for swept in [false, true] {
        let p = k.placed().await;
        let gate = Arc::new(Barrier::new(2));
        *cards.gate.lock().unwrap() = Some(gate.clone());
        let late = putting(&k, &p);
        gate.wait().await;
        run(&k, END_NOW, &p).await;
        if swept {
            let mut conn = k.pool.acquire().await.unwrap();
            assert_eq!(cancel_expired_on(&mut conn, 10).await.unwrap(), 2);
        }
        gate.wait().await;
        assert_refused(late.await.unwrap(), GIFT_CARD_ORDER_NOT_OPEN);
        assert_eq!((k.order(&p).await.card, cards.left(CARD)), (None, 0));
        k.svc().cards_pass(10).await.unwrap();
        assert_eq!(
            (attempts(&k, &p).await, cards.left(CARD)),
            (vec!["released".into()], 1_800)
        );
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_refusal_of_the_gift_cards_has_its_word_and_frees_the_order() {
    let Some((k, cards)) = with_card(1_800).await else {
        return;
    };
    let p = k.placed().await;
    for (says, word) in [
        (HoldAnswer::SwitchedOff, GIFT_CARDS_OFF),
        (HoldAnswer::NoSuchCard, GIFT_CARD_UNKNOWN),
        (HoldAnswer::CardBlocked, GIFT_CARD_BLOCKED),
        (HoldAnswer::CardClosed, GIFT_CARD_CLOSED),
        (HoldAnswer::OtherCurrency, GIFT_CARD_OTHER_CURRENCY),
        (HoldAnswer::Nothing, GIFT_CARD_EMPTY),
        (HoldAnswer::OtherContents, GIFT_CARD_NO_ANSWER),
    ] {
        cards.go(Goes::Says(says));
        assert_refused(put(&k, &p, CARD).await, word);
        assert_eq!(k.order(&p).await.card, None, "{word}");
        k.press(&p, None).await.unwrap();
    }
    cards.go(Goes::Well);
    put(&k, &p, CARD).await.unwrap();
    assert_eq!(attempts(&k, &p).await, [vec!["released"; 7], vec!["held"]].concat());
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_that_takes_no_card_is_refused_before_the_gift_cards_are_asked() {
    const OF_COMPANY: &str = "INSERT INTO store.order_companies VALUES ($1, 'c', 'n', 't', 'l', '', 'p', 'c', 'PL')";
    const RECURRING: &str = "INSERT INTO store.recurring_orders (order_id, percent, list_price) VALUES ($1, 0, 5000)";
    let Some((k, cards)) = with_card(1_800).await else {
        return;
    };
    for (sql, word) in [
        (OF_COMPANY, GIFT_CARD_ORDER_OF_COMPANY),
        (RECURRING, GIFT_CARD_ORDER_RECURRING),
        ("UPDATE store.orders SET total = 0 WHERE id = $1", NOTHING_TO_PAY),
        (END_NOW, GIFT_CARD_ORDER_NOT_OPEN),
        (
            "UPDATE store.orders SET state = 'cancelled' WHERE id = $1",
            GIFT_CARD_ORDER_NOT_OPEN,
        ),
        (
            "UPDATE store.orders SET state = 'paid' WHERE id = $1",
            GIFT_CARD_ORDER_NOT_OPEN,
        ),
    ] {
        let p = k.placed().await;
        run(&k, sql, &p).await;
        assert_refused(put(&k, &p, CARD).await, word);
    }
    let p = k.placed().await;
    assert_refused(put(&k, &p, "no-card\0").await, GIFT_CARD_UNKNOWN);
    let somebody_else = Placed {
        who: user(),
        id: p.id.clone(),
    };
    let unknown = Placed {
        who: p.who.clone(),
        id: CARD.into(),
    };
    let malformed = Placed {
        who: p.who.clone(),
        id: "no\0order".into(),
    };
    for not_theirs in [somebody_else, unknown, malformed] {
        assert_eq!(put(&k, &not_theirs, CARD).await.unwrap_err().status, Status::NotFound);
        assert_eq!(take_off(&k, &not_theirs).await.unwrap_err().status, Status::NotFound);
    }
    assert_eq!((cards.asked(), k.rows("order_cards").await), (vec![], 0));
    k.close().await;
}
