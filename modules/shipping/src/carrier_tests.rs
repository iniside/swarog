use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;

use super::*;

const SOON: Duration = Duration::from_millis(50);

/// Answers each call with the next of its answers, and never once they are used up.
struct Scripted {
    answers: Mutex<Vec<anyhow::Result<Answer>>>,
    asked: Mutex<Vec<String>>,
}

fn scripted(answers: Vec<anyhow::Result<Answer>>) -> Arc<Scripted> {
    Arc::new(Scripted {
        answers: Mutex::new(answers),
        asked: Mutex::default(),
    })
}

#[async_trait]
impl CarrierProvider for Scripted {
    fn name(&self) -> &str {
        "scripted"
    }

    fn takes_earlier_orders(&self) -> bool {
        true
    }

    async fn track(&self, _parcel_id: &str, tracking: &str) -> anyhow::Result<Answer> {
        self.asked.lock().unwrap().push(tracking.to_owned());
        let next = self.answers.lock().unwrap().pop();
        match next {
            Some(answer) => answer,
            None => std::future::pending().await,
        }
    }
}

fn event(key: &str) -> ParcelEvent {
    ParcelEvent {
        key: key.into(),
        at: SystemTime::now(),
        state: Some(ParcelState::Accepted),
        word: "NADANA".into(),
        place: "Warszawa".into(),
    }
}

fn found(parcel: Tracked) -> Answer {
    Answer {
        parcel: Some(parcel),
        ask_again: Duration::from_secs(60),
    }
}

async fn told(answer: Answer) -> Result<Answer, String> {
    Carrier::new(Some(scripted(vec![Ok(answer)]))).track("p", " T 1 ").await
}

#[tokio::test]
async fn a_carrier_that_fails_or_is_silent_is_an_error_and_gives_its_place_back() {
    assert_eq!(Carrier::new(None).name(), None);
    assert!(Carrier::new(None).track("p", "T").await.is_err());

    let provider = scripted(vec![
        Ok(Answer {
            parcel: None,
            ask_again: Duration::from_secs(60),
        }),
        Err(anyhow::anyhow!("line one\nline two")),
    ]);
    let carrier = Carrier::with_share(Some(provider.clone()), Share::new(1, SOON));
    assert_eq!(carrier.name(), Some("scripted"));
    assert_eq!(carrier.track("p", " T 1 ").await.unwrap_err(), "line oneline two");
    assert_eq!(carrier.track("p", "T").await.unwrap().parcel, None);
    assert_eq!(provider.asked.lock().unwrap()[0], "T 1");

    // One place: the second of two silent calls waits for it no longer than the limit.
    let (first, second) = tokio::join!(carrier.track("p", "T"), carrier.track("p", "T"));
    for silent in [first, second] {
        assert!(silent.unwrap_err().contains("in time"));
    }
    provider.answers.lock().unwrap().push(Ok(found(Tracked::default())));
    assert!(carrier.track("p", "T").await.is_ok());
}

#[tokio::test]
async fn an_answer_that_cannot_be_kept_is_refused_whole() {
    let year_10000 = UNIX_EPOCH + Duration::from_secs(253_402_300_800);
    let at = |at| ParcelEvent { at, ..event("a") };
    let with = |events| Tracked {
        events,
        ..Tracked::default()
    };
    for bad in [
        with(vec![event("a"), event("")]),
        with(vec![event(&"k".repeat(129))]),
        with(vec![event("a\0b")]),
        with(vec![at(UNIX_EPOCH - Duration::from_secs(1))]),
        with(vec![at(year_10000)]),
        with((0..=MAX_EVENTS).map(|n| event(&n.to_string())).collect()),
        Tracked {
            estimate: Some(year_10000),
            ..Tracked::default()
        },
    ] {
        assert!(told(found(bad.clone())).await.is_err(), "{bad:?}");
    }
    let most = with((0..MAX_EVENTS).map(|n| event(&n.to_string())).collect());
    assert_eq!(told(found(most.clone())).await.unwrap(), found(most));
}

#[tokio::test]
async fn texts_the_page_and_the_pause_are_made_fit() {
    let odd = Tracked {
        page: Some(Url::parse("http://carrier.example/T1").unwrap()),
        events: vec![ParcelEvent {
            word: format!(" W\0\u{202e}{}", "ł".repeat(400)),
            place: "Łódź\u{200b}\n".into(),
            ..event("a")
        }],
        ..Tracked::default()
    };
    let kept = told(found(odd)).await.unwrap().parcel.unwrap();
    assert_eq!(kept.page, None);
    assert_eq!(kept.events[0].place, "Łódź");
    assert!(kept.events[0].word.starts_with("Wł"));
    assert!(kept.events[0].word.chars().count() <= MAX_TEXT_CHARS);

    let page = Url::parse("https://carrier.example/T1").unwrap();
    let safe = Tracked {
        page: Some(page.clone()),
        ..Tracked::default()
    };
    assert_eq!(told(found(safe)).await.unwrap().parcel.unwrap().page, Some(page));

    for (said, bound) in [(Duration::ZERO, SOONEST_AGAIN), (Duration::MAX, LATEST_AGAIN)] {
        let answer = Answer {
            parcel: None,
            ask_again: said,
        };
        assert_eq!(told(answer).await.unwrap().ask_again, bound);
    }
}
