#[path = "savings_support.rs"]
pub(crate) mod support;

use opsapi::Status;
use paymentsapi::{MethodState, SavingState as Stands};
use serde_json::{json, Value};
use testdb::test_pool;

use self::support::{contact, world, world_of, Fate, World, BACK};
use super::*;
use crate::border::WebhookFact;
use crate::facts::{KeptFact, TakeFact, Taking};
use crate::secrets::Saved;
use crate::test_support::someone_waits;

fn word(e: Error) -> (Status, String) {
    (e.status, e.msg.split(':').next().unwrap_or_default().to_owned())
}

/// The events that told of the person's methods, in their order.
pub(crate) async fn events(w: &World) -> Vec<Value> {
    let sql = "SELECT payload::text FROM asyncevents.events \
                WHERE topic = 'payments.method_changed' AND payload->>'user_id' = $1 \
                ORDER BY producer_xid, tie_breaker";
    let told = sqlx::query_scalar::<_, String>(sql).bind(&w.user);
    let told = told.fetch_all(&w.pool).await.unwrap();
    told.iter().map(|told| serde_json::from_str(told).unwrap()).collect()
}

/// What becomes of a fact of the account `account`.
pub(crate) async fn take(w: &World, account: &str, fact: WebhookFact) -> Taken {
    take_again(w, account, fact, 1).await
}

/// [`take`] when the fact is given for the `attempts`th time.
pub(crate) async fn take_again(w: &World, account: &str, fact: WebhookFact, attempts: i32) -> Taken {
    let kept = KeptFact {
        provider: w.name.to_owned(),
        account: ProviderAccount {
            id: account.to_owned(),
            mode: Mode::Test,
        },
        event_id: "e".into(),
        fact,
        attempts,
    };
    let mut tx = w.pool.begin().await.unwrap();
    let taking = Taking {
        bus: w.savings.bus.clone(),
    };
    let taken = taking.take_on(&mut tx, &kept).await.unwrap();
    if taken == Taken::Done {
        tx.commit().await.unwrap();
    }
    taken
}

/// A webhook makes the saving due and asks nobody itself; one of somebody else on the account ends, unless a saving of
/// ours still waits for its reference.
#[tokio::test]
async fn a_webhook_has_its_saving_asked_about_and_one_that_is_not_ours_ends() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let moved = |saving_ref: &str| WebhookFact::Saving {
        saving_ref: saving_ref.to_owned(),
    };
    let removed = |method_ref: &str| WebhookFact::MethodRemoved {
        method_ref: method_ref.to_owned(),
    };
    let started = w.start().await.unwrap();
    let saving_ref = started.url.rsplit('/').next().unwrap().to_owned();
    w.finish(&started, "saved").await;
    assert_eq!(w.savings.ask_due().await.unwrap(), 0, "not due by itself yet");
    assert_eq!(take(&w, "b", moved(&saving_ref)).await, Taken::Done, "another account");
    assert_eq!(w.savings.ask_due().await.unwrap(), 0);
    assert!(matches!(take(&w, "a", removed("theirs")).await, Taken::NotYet(_)));
    for _ in 0..2 {
        assert_eq!(take(&w, "a", moved(&saving_ref)).await, Taken::Done);
        w.savings.ask_due().await.unwrap();
        assert_eq!(w.states().await, ["saved"]);
    }
    assert_eq!(events(&w).await.len(), 1);

    let method: String = sqlx::query_scalar("SELECT method_ref FROM payments.methods WHERE user_id = $1")
        .bind(&w.user)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(take(&w, "b", removed(&method)).await, Taken::Done, "another account");
    assert_eq!(w.methods().await[0].0, "active");
    assert_eq!(take(&w, "a", removed("theirs")).await, Taken::Done);
    assert_eq!(take(&w, "a", moved("theirs")).await, Taken::Done);
    w.provider.fates.lock().unwrap().push_back(Fate::AnswerLost);
    w.start().await.unwrap_err();
    assert!(matches!(take(&w, "a", moved("ours?")).await, Taken::NotYet(_)));

    // One that was given up is asked about again, also when the first lookup fails, and may still bring a method.
    let late = w.start().await.unwrap();
    w.later(72).await;
    w.provider_is_away(true);
    w.ask(6).await;
    assert_eq!(w.states().await, ["saved", "ended", "not_known"]);
    assert!(matches!(take(&w, "a", removed("theirs")).await, Taken::NotYet(_)));
    w.finish(&late, "saved").await;
    let late = late.url.rsplit('/').next().unwrap();
    assert_eq!(take(&w, "a", moved(late)).await, Taken::Done);
    assert_eq!(w.savings.ask_due().await.unwrap(), 1);
    assert_eq!(w.savings.ask_due().await.unwrap(), 0, "after a pause");
    assert_eq!(w.states().await, ["saved", "ended", "not_known"]);
    w.provider_is_away(false);
    w.ask(1).await;
    assert_eq!(w.states().await, ["saved", "ended", "saved"]);
}

/// The person comes back before the job (as a webhook makes it) has asked, after it, and with it.
#[tokio::test]
async fn a_method_is_saved_and_told_once_whoever_asks_first() {
    let Some(pool) = test_pool().await else { return };
    for first in ["person", "job", "both"] {
        let w = world(&pool).await;
        let started = w.start().await.unwrap();
        assert_eq!(w.read(&started.saving_id).await.unwrap().state, Stands::Open);
        let back = w.finish(&started, "saved").await;
        let expected = format!(
            "https://shop.test/account?tab=cards&payment_saving={}#/cards",
            started.saving_id
        );
        assert_eq!(back, expected);
        w.later(0).await;
        match first {
            "person" => assert_eq!(w.read(&started.saving_id).await.unwrap().state, Stands::Saved),
            "job" => assert_eq!(w.savings.ask_due().await.unwrap(), 1),
            _ => {
                let answers = tokio::join!(
                    w.read(&started.saving_id),
                    w.savings.ask_due(),
                    w.read(&started.saving_id)
                );
                assert_eq!(answers.0.unwrap(), answers.2.unwrap());
            }
        }
        w.later(0).await;
        w.savings.ask_due().await.unwrap();
        let read = w.read(&started.saving_id).await.unwrap();
        assert_eq!(read.state, Stands::Saved, "{first}");
        let method = read.method.expect("a saved method is shown");
        assert_eq!(
            (method.brand.as_str(), method.last_four.as_str(), method.state),
            ("pretended", "0001", MethodState::Active)
        );
        assert_eq!(w.methods().await, [("active".into(), Some("0001".into()))], "{first}");
        let told = serde_json::json!({
            "method_id": method.id, "user_id": w.user, "change": "saved", "provider": w.name,
        });
        assert_eq!(events(&w).await, [told], "{first}");
    }
}

#[tokio::test]
async fn what_the_person_agreed_to_is_kept_word_for_word_and_the_email_is_not() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let shown = w.savings.saving_consent("pl".into()).await.unwrap();
    let started = w.start().await.unwrap();
    let kept: (String, String, String, bool, Option<String>) = sqlx::query_as(
        "SELECT c.version, c.language, c.content, c.agreed_at > now() - interval '1 hour', s.email \
           FROM payments.consents c JOIN payments.savings s ON s.id = c.saving_id WHERE s.id = $1 AND c.user_id = $2",
    )
    .bind(&started.saving_id)
    .bind(&w.user)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kept, (shown.version, shown.language, shown.text, true, None));
    assert_eq!(w.provider.starts.lock().unwrap()[0].email, "a@shop.test");
    let english = w.savings.saving_consent("en".into()).await.unwrap();
    assert!(english.text.starts_with("I agree"));
    let other = w.savings.saving_consent("de".into()).await.unwrap_err();
    assert_eq!(other.status, Status::Invalid);
}

#[tokio::test]
async fn who_may_not_save_a_method_and_where_nobody_is_sent_back_to() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let version = w.savings.saving_consent("pl".into()).await.unwrap().version;
    let away = (Status::Unavailable, "the account cannot be checked now; try again");
    for (contact, expected) in [
        (Ok(contact(true, Some(true))), (Status::Forbidden, GUEST_ACCOUNT)),
        (Ok(contact(false, Some(false))), (Status::Forbidden, EMAIL_NOT_VERIFIED)),
        (Ok(UserContact::NoAddress), (Status::Forbidden, EMAIL_NOT_VERIFIED)),
        // An accounts process from before the question.
        (Ok(contact(true, None)), away),
        (Err(Error::not_found("no such method")), away),
    ] {
        w.accounts.others.lock().unwrap().insert(w.user.clone(), contact);
        let (status, why) = word(w.start().await.unwrap_err());
        assert_eq!((status, why.as_str()), expected);
    }
    w.accounts.others.lock().unwrap().clear();
    for foreign in [
        "https://evil.test/account",
        "https://shop.test.evil.test/",
        "/account",
        "javascript:alert(1)",
        "",
    ] {
        let refused = w.start_with(&w.user, &version, foreign).await.unwrap_err();
        assert_eq!(refused.status, Status::Invalid, "{foreign}");
    }
    let old = w.start_with(&w.user, "2020-01-01", BACK).await.unwrap_err();
    assert_eq!(word(old), (Status::Conflict, CONSENT_CHANGED.into()));

    assert!(w.provider.starts.lock().unwrap().is_empty());
    assert_eq!(w.states().await, Vec::<String>::new());
    let started = w.start().await.unwrap();
    let stranger = w.savings.saving(Identity::user("somebody"), started.saving_id.clone());
    assert_eq!(stranger.await.unwrap_err().status, Status::NotFound);
    assert_eq!(w.read("not-an-id").await.unwrap_err().status, Status::NotFound);
}

#[tokio::test]
async fn a_person_has_so_many_methods_and_starts_so_many_savings_an_hour() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    for _ in 0..MAX_SAVINGS_PER_HOUR {
        let started = w.start().await.unwrap();
        w.finish(&started, "ended").await;
        assert_eq!(w.read(&started.saving_id).await.unwrap().state, Stands::Ended);
    }
    let refused = |e| (Status::Conflict, String::from(e));
    assert_eq!(word(w.start().await.unwrap_err()), refused(TOO_MANY_SAVINGS));
    w.later(2).await;
    // Saved ones and open pages count together.
    for i in 0..MAX_METHODS_PER_PERSON {
        let started = w.start().await.unwrap();
        if i % 2 == 0 {
            w.finish(&started, "saved").await;
            assert_eq!(w.read(&started.saving_id).await.unwrap().state, Stands::Saved);
        }
    }
    w.later(2).await;
    assert_eq!(word(w.start().await.unwrap_err()), refused(TOO_MANY_METHODS));
}

#[tokio::test]
async fn savings_started_at_once_make_one_customer() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let started = tokio::join!(w.start(), w.start(), w.start(), w.start());
    let started = [started.0, started.1, started.2, started.3].map(Result::unwrap);
    assert_eq!(w.founders().len(), 1);
    let refs: Vec<&str> = started.iter().map(|s| s.url.rsplit('/').next().unwrap()).collect();
    let customers: i64 =
        sqlx::query_scalar("SELECT count(DISTINCT customer_ref) FROM payments.fake_savings WHERE ref = ANY ($1)")
            .bind(refs)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(customers, 1);
}

/// The first saving, which makes the customer, gets no answer: nothing else is sent without a customer until it is
/// answered, by the next saving or by the job.
#[tokio::test]
async fn a_lost_answer_leaves_no_second_customer_behind() {
    let Some(pool) = test_pool().await else { return };
    for fate in [Fate::AnswerLost, Fate::RequestLost] {
        for job_first in [false, true] {
            let w = world(&pool).await;
            w.provider.fates.lock().unwrap().extend([fate, Fate::RequestLost]);
            for _ in 0..2 {
                assert_eq!(w.start().await.unwrap_err().status, Status::Unavailable);
            }
            assert_eq!(w.states().await, ["starting", "ended"], "the second was never sent");
            if job_first {
                w.later(1).await;
                w.savings.ask_due().await.unwrap();
                assert_eq!(w.states().await, ["open", "ended"]);
            }
            w.start().await.unwrap();
            assert_eq!(w.states().await, ["open", "ended", "open"]);
            assert_eq!(w.founders().len(), 1);
            let starts = w.provider.starts.lock().unwrap();
            assert!(starts.iter().skip(1).any(|s| *s == starts[0]), "the same request again");
        }
    }
}

/// Stripe repeats an answered 500 under the same key for a day, so the saving that got one ends at once, whichever of its
/// two requests it was, and the next one is sent under keys of its own.
#[tokio::test]
async fn an_outage_of_stripe_stops_nobody_from_the_next_try() {
    use outbound::testing::Reply;
    let Some(pool) = test_pool().await else { return };
    let customer = |id: &str| Reply::status(200).body(json!({ "id": id }).to_string());
    for page_fails in [false, true] {
        let (rx, _, stripe) = crate::stripe::tests::double().await;
        rx.repeat_by("idempotency-key");
        let w = world_of(&pool, stripe).await;
        if page_fails {
            rx.reply(customer("cus_1"));
        }
        rx.reply(Reply::status(500));
        rx.reply(customer("cus_2"));
        let url = "https://checkout.stripe.com/c/pay/cs_1";
        rx.reply(Reply::status(200).body(json!({"id": "cs_1", "customer": "cus_2", "url": url}).to_string()));

        assert_eq!(w.start().await.unwrap_err().status, Status::Unavailable);
        let (unanswered, email): (i32, Option<String>) = sqlx::query_as(
            "SELECT unanswered::int, email FROM payments.savings WHERE user_id = $1 AND state = 'ended'",
        )
        .bind(&w.user)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((unanswered, email), (1, None), "its customer is looked for");
        assert_eq!(w.start().await.unwrap().url, url);
        assert_eq!(w.states().await, ["ended", "open"]);
        let sent = rx.received();
        let mut keys: Vec<_> = sent.iter().filter_map(|r| r.header("idempotency-key")).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), sent.len(), "nothing is sent twice");
    }
}

/// A refusal ends a saving that surely did nothing, and not one that may have worked before. After 23 hours a start is
/// never sent again.
#[tokio::test]
async fn a_start_without_an_answer_is_given_up_only_when_it_did_nothing_or_is_too_old() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    w.provider.fates.lock().unwrap().push_back(Fate::Refused);
    w.start().await.unwrap_err();
    assert_eq!(w.states().await, ["ended"]);

    let fates = [Fate::AnswerLost, Fate::Refused];
    w.provider.fates.lock().unwrap().extend(fates);
    w.start().await.unwrap_err();
    w.later(1).await;
    w.savings.ask_due().await.unwrap();
    assert_eq!(w.states().await, ["ended", "starting"]);

    w.later(23).await;
    let sent = w.provider.starts.lock().unwrap().len();
    w.savings.ask_due().await.unwrap();
    assert_eq!(w.states().await, ["ended", "ended"]);
    assert_eq!(w.provider.starts.lock().unwrap().len(), sent);
    w.start().await.unwrap();
}

/// The writer of an open saving holds the secrets it was started under, so a key of another account waits for it and
/// then sees the saving; and a writer that waited for a changed key does not write.
#[tokio::test]
async fn a_key_of_another_account_and_a_new_saving_wait_for_each_other() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let begin =
        "SELECT payments.begin_saving($1, $2, 'a', 'test', 1, 'a@shop.test', 'https://shop.test/?s=', '', 'pl', \
                        'v', 'text', 10, 10, interval '23 hours')::text";
    let mut writer = pool.begin().await.unwrap();
    let begun: String = sqlx::query_scalar(begin)
        .bind(&w.user)
        .bind(w.name)
        .fetch_one(&mut *writer)
        .await
        .unwrap();
    assert!(begun.contains("saving"), "{begun}");
    let changing = async { w.save_key("b", Some(1)).await };
    let committing = async {
        someone_waits(&mut writer).await;
        writer.commit().await.unwrap();
    };
    let (saved, ()) = tokio::join!(changing, committing);
    assert!(matches!(saved, Saved::StillOpen(_)), "{saved:?}");
    assert_eq!(w.save_key("a", Some(1)).await, Saved::Done, "the same account");

    let mut operator = pool.begin().await.unwrap();
    sqlx::query("UPDATE payments.secrets SET version = version + 1 WHERE provider = $1")
        .bind(w.name)
        .execute(&mut *operator)
        .await
        .unwrap();
    let beginning = async {
        let begin = sqlx::query_scalar::<_, String>(&*begin.replace("'test', 1,", "'test', 2,").leak());
        begin.bind(&w.user).bind(w.name).fetch_one(&pool).await.unwrap()
    };
    let committing = async {
        someone_waits(&mut operator).await;
        operator.commit().await.unwrap();
    };
    let (begun, ()) = tokio::join!(beginning, committing);
    assert_eq!(begun, r#"{"refused": "secrets_changed"}"#);
    assert_eq!(w.states().await.len(), 1);
}

/// Pages nobody comes back to end by the provider's answer; without any answer they are given up, so that the account
/// can be changed.
#[tokio::test]
async fn an_abandoned_page_is_asked_about_until_it_ends_or_nobody_can_tell() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let started = w.start().await.unwrap();
    assert!(matches!(w.save_key("b", Some(1)).await, Saved::StillOpen(_)));
    sqlx::query("UPDATE payments.fake_savings SET expires_at = now() WHERE ref = $1")
        .bind(started.url.rsplit('/').next().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    w.later(24).await;
    w.savings.ask_due().await.unwrap();
    assert_eq!(w.states().await, ["ended"]);

    let started = w.start().await.unwrap();
    w.finish(&started, "saved").await;
    w.later(72).await;
    w.provider_is_away(true);
    w.ask(5).await;
    assert_eq!(w.states().await, ["ended", "open"]);
    assert!(matches!(w.save_key("b", Some(1)).await, Saved::StillOpen(_)));
    w.ask(1).await;
    assert_eq!(w.states().await, ["ended", "not_known"]);
    w.ask(1).await;
    w.provider_is_away(false);
    let late = w.read(&started.saving_id).await.unwrap();
    assert_eq!(late.state, Stands::Saved, "the person can still tell");
    assert_eq!(w.save_key("b", Some(1)).await, Saved::Done);
}

/// Nobody asked for three days, as when the process was down: the first pass asks before anything is given up.
#[tokio::test]
async fn a_card_saved_while_nobody_could_ask_is_found_afterwards() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let started = w.start().await.unwrap();
    w.finish(&started, "saved").await;
    w.later(80).await;
    w.savings.ask_due().await.unwrap();
    assert_eq!(w.states().await, ["saved"]);
}

#[tokio::test]
async fn nothing_is_brought_into_use_for_a_deleted_account() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let started = w.start().await.unwrap();
    w.finish(&started, "saved").await;
    w.delete_person().await;
    w.later(0).await;
    w.savings.ask_due().await.unwrap();
    assert_eq!(w.methods().await, [("removing".into(), None)]);
    assert_eq!(events(&w).await, Vec::<Value>::new());
    assert!(
        matches!(w.save_key("b", Some(1)).await, Saved::StillOpen(_)),
        "it is still at the provider"
    );
    assert_eq!(w.start().await.unwrap_err().status, Status::Forbidden);
    assert_eq!(w.states().await, ["saved"]);
}

#[test]
fn the_id_goes_into_the_query_of_the_return_address() {
    for (url, expected) in [
        ("https://a.test", "https://a.test?payment_saving=ID"),
        ("https://a.test/x?y=1", "https://a.test/x?y=1&payment_saving=ID"),
        ("https://a.test/x#/y?z", "https://a.test/x?payment_saving=ID#/y?z"),
    ] {
        let (head, tail) = around_the_id(url);
        assert_eq!(format!("{head}ID{tail}"), expected);
    }
}
