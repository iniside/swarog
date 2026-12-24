use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use lifecycle::Context;
use opsapi::{Caller, Error, Status};
use shippingapi::{Delivery, Locker, LOCKER_NO_ANSWER, LOCKER_NO_PROVIDER, MAX_LOCKERS_FOUND};
use tokio::sync::Notify;

use super::{provider_named, Points, PointsProvider, Share};
use crate::points_fake::FakePoints;
use crate::Service;

const SOON: Duration = Duration::from_millis(50);
const LATE: Duration = Duration::from_secs(30);

fn fake() -> Points {
    Points::new(Some(Arc::new(FakePoints::new())))
}

async fn codes(points: &Points, query: &str) -> Vec<String> {
    let found = points.search(query).await.unwrap();
    found.into_iter().map(|l| l.code).collect()
}

fn unavailable<T: std::fmt::Debug>(said: Result<T, Error>, word: &str) {
    let e = said.unwrap_err();
    assert_eq!(e.status, Status::Unavailable, "{}", e.msg);
    assert!(e.msg.starts_with(&format!("{word}: ")), "{}", e.msg);
}

/// What the scripted provider does with a call.
enum Script {
    Silent,
    Fails,
    /// Answers more than it is asked for.
    TooMany,
    /// Searches wait until they are let go; a lookup answers at once.
    HoldsSearches,
}

struct Scripted {
    script: Script,
    begun: AtomicUsize,
    let_go: Notify,
}

impl Scripted {
    fn new(script: Script) -> Arc<Scripted> {
        Arc::new(Scripted {
            script,
            begun: AtomicUsize::new(0),
            let_go: Notify::new(),
        })
    }

    async fn play(&self, search: bool) -> anyhow::Result<Vec<Locker>> {
        self.begun.fetch_add(1, Ordering::SeqCst);
        match self.script {
            Script::Silent => std::future::pending().await,
            Script::Fails => anyhow::bail!("scripted failure"),
            Script::HoldsSearches if search => self.let_go.notified().await,
            Script::HoldsSearches | Script::TooMany => {}
        }
        let one = FakePoints::new().find("WAW01TEST").await?.unwrap();
        Ok(vec![one; MAX_LOCKERS_FOUND + 5])
    }

    async fn wait_for_calls(&self, calls: usize) {
        while self.begun.load(Ordering::SeqCst) < calls {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
}

#[async_trait]
impl PointsProvider for Scripted {
    async fn search(&self, _text: &str, _limit: usize) -> anyhow::Result<Vec<Locker>> {
        self.play(true).await
    }

    async fn find(&self, _code: &str) -> anyhow::Result<Option<Locker>> {
        Ok(self.play(false).await?.pop())
    }
}

#[tokio::test]
async fn a_search_finds_by_town_postal_code_and_code() {
    let points = fake();
    let sacz = ["NSA01TEST", "NSA02TEST"];
    for query in [
        "Nowy Sącz",
        "nowy sacz",
        "  SĄCZ ",
        "Sa\u{328}cz",
        "33-3",
        "333",
        "33 3",
        "nsa 0",
        "nsa",
        "sącz 33-3",
    ] {
        assert_eq!(codes(&points, query).await, sacz, "{query:?}");
    }
    assert_eq!(codes(&points, "łódź").await, codes(&points, "LODZ").await);
    assert_eq!(codes(&points, "lodz").await.len(), 4);
    assert_eq!(codes(&points, "30-902").await, ["KRA02TEST"]);
    assert_eq!(codes(&points, "kra02test").await, ["KRA02TEST"]);
    assert_eq!(codes(&points, "Kraków 30-902").await, ["KRA02TEST"]);
}

#[tokio::test]
async fn nothing_found_is_an_empty_answer() {
    for query in ["Radom", "99-999", "Kraków 00-901", "--", "%%", "zz"] {
        assert_eq!(codes(&fake(), query).await, [""; 0], "{query:?}");
    }
}

#[tokio::test]
async fn a_search_answers_at_most_twenty() {
    assert_eq!(codes(&fake(), "Warszawa").await.len(), MAX_LOCKERS_FOUND);
    let points = Points::new(Some(Scripted::new(Script::TooMany)));
    assert_eq!(codes(&points, "Warszawa").await.len(), MAX_LOCKERS_FOUND);
}

/// The length counts characters, not bytes, without the space around them, and is judged before the provider.
#[tokio::test]
async fn a_text_outside_the_length_is_refused_before_anybody_is_asked() {
    let provider = Scripted::new(Script::TooMany);
    let asked = Points::new(Some(provider.clone()));
    for points in [&asked, &Points::new(None)] {
        for query in ["", "a", "ł", "  a  ", &" ".repeat(10), &"ł".repeat(61), &"a".repeat(61)] {
            let e = points.search(query).await.unwrap_err();
            assert_eq!(e.status, Status::Invalid, "{query:?}");
        }
    }
    assert_eq!(provider.begun.load(Ordering::SeqCst), 0);
    for query in ["ab", "łó", &"ł".repeat(60), &format!(" {} ", "a".repeat(60))] {
        asked.search(query).await.unwrap();
    }
}

#[tokio::test]
async fn without_a_provider_nothing_is_answered() {
    let points = Points::new(provider_named(" ").unwrap());
    unavailable(points.search("Warszawa").await, LOCKER_NO_PROVIDER);
    unavailable(points.find("WAW01TEST").await, LOCKER_NO_PROVIDER);
}

#[tokio::test]
async fn a_provider_that_fails_or_is_silent_is_no_answer_now() {
    for script in [Script::Silent, Script::Fails] {
        let points = Points::with_shares(Some(Scripted::new(script)), Share::new(1, SOON), Share::new(1, SOON));
        // The second round shows that a call that ended gave its place back.
        for _ in 0..2 {
            unavailable(points.search("Warszawa").await, LOCKER_NO_ANSWER);
            unavailable(points.find("WAW01TEST").await, LOCKER_NO_ANSWER);
        }
    }
}

#[tokio::test]
async fn searches_over_the_cap_are_refused_at_once_and_leave_the_lookups_their_share() {
    let provider = Scripted::new(Script::HoldsSearches);
    let points = Arc::new(Points::with_shares(
        Some(provider.clone()),
        Share::new(2, LATE),
        Share::new(1, LATE),
    ));
    let held: Vec<_> = (0..2)
        .map(|_| {
            let points = points.clone();
            tokio::spawn(async move { points.search("Warszawa").await })
        })
        .collect();
    provider.wait_for_calls(2).await;

    unavailable(points.search("Warszawa").await, LOCKER_NO_ANSWER);
    assert_eq!(
        provider.begun.load(Ordering::SeqCst),
        2,
        "the refused search was never sent"
    );
    assert!(points.find("WAW01TEST").await.unwrap().is_some());

    for _ in 0..2 {
        provider.let_go.notify_one();
    }
    for search in held {
        assert_eq!(search.await.unwrap().unwrap().len(), MAX_LOCKERS_FOUND);
    }
    provider.let_go.notify_one();
    assert!(
        points.search("Warszawa").await.is_ok(),
        "a finished search gives its place back"
    );
}

#[tokio::test]
async fn a_lookup_over_its_cap_waits_no_longer_than_the_limit() {
    let provider = Scripted::new(Script::Silent);
    let points = Points::with_shares(Some(provider.clone()), Share::new(1, SOON), Share::new(1, SOON));
    let (first, second) = tokio::join!(points.find("WAW01TEST"), points.find("WAW02TEST"));
    unavailable(first, LOCKER_NO_ANSWER);
    unavailable(second, LOCKER_NO_ANSWER);
}

#[tokio::test]
async fn a_lookup_answers_the_locker_of_the_code() {
    let points = fake();
    assert!(points.find("KRA 02\u{a0}TEST").await.unwrap().is_some());
    let locker = points.find(" kra02test ").await.unwrap().unwrap();
    assert_eq!(
        (locker.code.as_str(), locker.city.as_str(), locker.postal_code.as_str()),
        ("KRA02TEST", "Kraków", "30-902")
    );
    for code in ["", "KRA", "KRA99TEST"] {
        assert_eq!(points.find(code).await.unwrap(), None, "{code:?}");
    }
    let provider = Scripted::new(Script::TooMany);
    let points = Points::new(Some(provider.clone()));
    assert_eq!(points.find(&"A".repeat(65)).await.unwrap(), None);
    assert_eq!(provider.begun.load(Ordering::SeqCst), 0);
}

/// Codes are unique, every name says "test" and every field fits an address.
#[tokio::test]
async fn the_invented_lockers_are_usable_and_say_test() {
    let points = fake();
    let mut seen = std::collections::BTreeSet::new();
    for town in ["Warszawa", "Kraków", "Łódź", "Gdańsk", "Nowy Sącz"] {
        for l in points.search(town).await.unwrap() {
            assert!(l.name.to_lowercase().contains("test"), "{}", l.name);
            assert_eq!(l.city, town);
            crate::address::check_address(&shippingapi::Address {
                recipient: l.name,
                line1: l.line1,
                line2: l.line2,
                postal_code: l.postal_code,
                city: l.city,
                country: l.country,
                phone: String::new(),
            })
            .unwrap();
            assert!(seen.insert(l.code));
        }
    }
}

#[test]
fn the_provider_is_named_by_the_setting() {
    for unset in ["", "  "] {
        assert!(provider_named(unset).unwrap().is_none());
    }
    assert!(provider_named(" fake ").unwrap().is_some());
    for bad in ["inpost", "FAKE", "1"] {
        let e = provider_named(bad).err().expect("refused").to_string();
        assert!(e.contains("SHIPPING_POINTS_PROVIDER"), "{bad}: {e}");
    }
}

/// The operation through the client of another process, as in the split: the three answers stay apart. Its database
/// cannot be reached, so a search needs none.
#[tokio::test]
async fn the_answers_stay_apart_over_the_edge() {
    let silent = Points::with_shares(
        Some(Scripted::new(Script::Silent)),
        Share::new(1, SOON),
        Share::new(1, SOON),
    );
    for (points, want) in [
        (fake(), Ok(2)),
        (Points::new(None), Err(LOCKER_NO_PROVIDER)),
        (silent, Err(LOCKER_NO_ANSWER)),
    ] {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")
            .unwrap();
        let mut svc = Service::new(pool, Arc::new(bus::Bus::new()));
        svc.points = points;
        let ca = edge::DevCA::generate().unwrap();
        let mut server = edge::Server::new();
        shippingrpc::delivery_rpc::register_server(&mut server, Arc::new(svc));
        let running = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
        let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(running.local_addr(), &ca).await.unwrap());
        let ctx = Context::new();
        shippingrpc::delivery_rpc::provide_remote(ctx.registry(), caller);
        let client = ctx
            .registry()
            .require::<dyn Delivery>(shippingapi::delivery_rpc::REGISTRY_KEY);
        match want {
            Ok(count) => {
                assert_eq!(client.search_lockers("Sącz".into()).await.unwrap().len(), count);
                assert!(client.search_lockers("Radom".into()).await.unwrap().is_empty());
            }
            Err(word) => unavailable(client.search_lockers("Sącz".into()).await, word),
        }
        running.close();
    }
}
