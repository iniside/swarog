use paymentsapi::PayoutLineKind as Kind;

use super::super::payouts::PAYOUTS;
use super::*;
use crate::admin::tests::{admin, query};
use crate::payouts::tests::{line, Desk, TOTAL};

fn failed(trouble: PayoutTrouble) -> Option<FailedLook> {
    Some(FailedLook {
        at: "2027-01-31T10:20:30.000Z".into(),
        trouble,
    })
}

fn look(failed: Option<FailedLook>, lines_failed: Option<FailedLook>) -> PayoutLook {
    PayoutLook {
        provider: "stripe".into(),
        ended_at: None,
        failed,
        lines_failed,
    }
}

#[test]
fn each_trouble_has_its_words_and_what_to_do() {
    use PayoutTrouble::*;
    let seen = |look| banner_of(Ok(vec![look])).unwrap();
    for (trouble, tone, words) in [
        (
            KeyRefused,
            Tone::Err,
            "does not accept the key. Enter a valid one on Economy",
        ),
        (
            NoRight,
            Tone::Err,
            "the key may not read payouts. At the provider, give the restricted key",
        ),
        (
            NoAnswer,
            Tone::Warn,
            "gave no usable answer. There is nothing to do now",
        ),
        (Other, Tone::Warn, "something unexpected went wrong"),
    ] {
        let banner = seen(look(failed(trouble), failed(trouble)));
        assert_eq!(banner.tone, tone, "{trouble:?}");
        let start = "The last look for payouts at stripe failed on 2027-01-31 10:20 UTC: ";
        assert!(
            banner.text.starts_with(start) && banner.text.contains(words),
            "{}",
            banner.text
        );
        assert!(banner.text.contains("No look has worked yet."), "{}", banner.text);
        assert!(!banner.text.contains("what is in a payout"), "one failure is told once");
    }
    let earlier = PayoutLook {
        ended_at: Some("2027-01-30T09:00:00.000Z".into()),
        ..look(failed(NoAnswer), None)
    };
    let banner = seen(earlier);
    assert!(
        banner.text.contains("worked ended on 2027-01-30 09:00 UTC."),
        "{}",
        banner.text
    );
    let banner = seen(look(None, failed(NoRight)));
    assert_eq!(banner.tone, Tone::Err);
    assert!(
        banner.text.contains("the key may not read what is in a payout."),
        "{}",
        banner.text
    );
}

#[test]
fn nothing_is_said_when_the_looks_worked_or_an_older_payments_cannot_tell() {
    assert!(banner_of(Ok(Vec::new())).is_none());
    assert!(banner_of(Ok(vec![look(None, None)])).is_none());
    assert!(banner_of(Err(Error::not_found("unknown method"))).is_none());
}

/// Above the empty page as above the list, and a `payments` that is away does not take the list with it.
#[tokio::test(flavor = "multi_thread")]
async fn the_page_tells_of_a_failed_look_with_and_without_payouts() {
    let Some(d) = Desk::new().await else { return };
    let a = admin(d.w.k.s.svc(), &d.w.k.pool, None);
    let page = async || a.panel(query(PAYOUTS, None, None)).await.unwrap();
    assert!(page().await.banner.is_none());
    *d.till.looks.lock().unwrap() = vec![look(failed(PayoutTrouble::NoRight), None)];
    let empty = page().await;
    assert!(matches!(empty.primitive, Primitive::Empty { .. }));
    assert!(empty.banner.unwrap().text.contains("the key may not read payouts"));

    d.till.pays("p", vec![line("l", Kind::Payment, TOTAL, "nobody")]);
    d.told("p").await;
    let listed = page().await;
    assert!(matches!(listed.primitive, Primitive::DataTable(_)));
    assert!(listed.banner.unwrap().text.contains("the key may not read payouts"));

    d.till.hangs();
    let away = page().await;
    assert!(matches!(away.primitive, Primitive::DataTable(_)));
    assert!(away.banner.unwrap().text.contains("does not answer"));
    d.w.k.close().await;
}
