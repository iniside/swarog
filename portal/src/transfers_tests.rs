//! The places of the transfers and the wait for them, and the time a transfer has, on a paused clock.

use std::future::pending;
use std::net::Ipv4Addr;

use futures::FutureExt as _;

use super::*;

fn user(name: &str) -> Reader {
    Reader::User(name.to_string())
}

fn visitor(last: u8) -> Reader {
    Reader::Visitor(IpAddr::V4(Ipv4Addr::new(192, 0, 2, last)))
}

/// The place `reader` gets at once, if there is one.
fn now(slots: &Arc<Slots>, reader: Reader) -> Option<Slot> {
    slots.acquire(reader).now_or_never().and_then(Result::ok)
}

fn take(slots: &Arc<Slots>, reader: &Reader, count: usize) -> Vec<Slot> {
    (0..count)
        .map(|i| now(slots, reader.clone()).unwrap_or_else(|| panic!("{reader:?} has no place {i}")))
        .collect()
}

/// Waits of `reader` that have begun, each on a task of its own.
async fn waits(slots: &Arc<Slots>, reader: &Reader, count: usize) -> Vec<tokio::task::JoinHandle<Result<Slot, Busy>>> {
    let before = slots.load().1;
    let tasks = (0..count)
        .map(|_| {
            let (slots, reader) = (slots.clone(), reader.clone());
            tokio::spawn(async move { slots.acquire(reader).await })
        })
        .collect();
    while slots.load().1 < before + count {
        tokio::task::yield_now().await;
    }
    tasks
}

#[test]
fn a_visitor_is_their_address_and_an_ipv6_one_its_64() {
    let reader = |ip: &str| Reader::of(None, Visitor(ip.parse().unwrap()));
    assert_eq!(reader("2001:db8::1"), reader("2001:db8::ffff"));
    assert_ne!(reader("2001:db8::1"), reader("2001:db8:0:1::1"));
    assert_eq!(reader("::ffff:192.0.2.1"), visitor(1));
}

#[tokio::test(start_paused = true)]
async fn a_reader_has_8_places_visitors_32_and_the_portal_64() {
    let slots = Slots::new(Limits::TRANSFERS);
    let mut held = take(&slots, &visitor(1), 8);
    assert!(now(&slots, visitor(1)).is_none(), "a ninth for one address");
    for last in 2..=4 {
        held.extend(take(&slots, &visitor(last), 8));
    }
    assert!(now(&slots, visitor(5)).is_none(), "a 33rd for visitors");
    for name in ["a", "b", "c", "d"] {
        held.extend(take(&slots, &user(name), 8));
        assert!(now(&slots, user(name)).is_none(), "a ninth for one user");
    }
    assert!(now(&slots, user("e")).is_none(), "a 65th");
    assert_eq!(slots.load(), (64, 0), "a wait given up leaves the queue");
    drop(held);
    assert_eq!(slots.load(), (0, 0));
    assert!(slots.lock().readers.is_empty(), "no reader is kept");
}

#[tokio::test(start_paused = true)]
async fn at_most_16_wait_for_a_reader_and_128_in_the_portal() {
    let slots = Slots::new(Limits::TRANSFERS);
    let mut held = Vec::new();
    let mut waiting = Vec::new();
    for name in 0..8 {
        let reader = user(&name.to_string());
        held.extend(take(&slots, &reader, 8));
        waiting.extend(waits(&slots, &reader, 16).await);
        let started = Instant::now();
        assert_eq!(slots.acquire(reader).await.err(), Some(Busy), "a 17th waits");
        assert_eq!(started.elapsed(), Duration::ZERO);
    }
    assert_eq!(slots.load(), (64, 128));
    let started = Instant::now();
    assert_eq!(slots.acquire(user("new")).await.err(), Some(Busy));
    assert_eq!(started.elapsed(), Duration::ZERO, "a 129th waits");
    for wait in waiting {
        assert_eq!(wait.await.unwrap().err(), Some(Busy));
    }
    assert_eq!(started.elapsed().as_secs(), 10, "the wait is 10 seconds");
    assert_eq!(slots.load(), (64, 0));
}

#[tokio::test(start_paused = true)]
async fn a_free_place_goes_to_the_first_in_line_it_fits() {
    let limits = Limits {
        reader: 2,
        portal: 3,
        visitors: 1,
        ..Limits::TRANSFERS
    };
    let slots = Slots::new(limits);
    let mut held = take(&slots, &user("a"), 2);
    let visiting = take(&slots, &visitor(1), 1);
    let first = waits(&slots, &visitor(2), 1).await.remove(0);
    let second = waits(&slots, &user("a"), 1).await.remove(0);
    let gone = waits(&slots, &user("b"), 1).await.remove(0);
    let third = waits(&slots, &user("c"), 1).await.remove(0);
    gone.abort();
    assert!(gone.await.is_err());
    assert_eq!(slots.load(), (3, 3), "a wait that is gone leaves the queue");

    held.pop();
    let own = second.await.unwrap().unwrap();
    assert_eq!(own.reader, user("a"), "the visitor before it does not fit");
    drop(visiting);
    assert_eq!(first.await.unwrap().unwrap().reader, visitor(2));
    assert_eq!(third.await.unwrap().unwrap().reader, user("c"));
    drop((held, own));
    assert_eq!(slots.load(), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn a_place_granted_to_a_wait_that_ends_unpolled_is_given_back() {
    let slots = Slots::new(Limits {
        reader: 1,
        ..Limits::TRANSFERS
    });
    let held = take(&slots, &user("a"), 1);
    let mut wait = Box::pin(slots.acquire(user("a")));
    assert!(futures::poll!(&mut wait).is_pending());
    drop(held);
    assert_eq!(slots.load(), (1, 0), "the place is the wait's");
    drop(wait);
    assert_eq!(slots.load(), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn a_transfer_is_dropped_when_it_moves_less_than_a_mebibyte_in_a_minute() {
    let limits = Limits::TRANSFERS;
    let started = Instant::now();
    let second = Duration::from_secs(1);
    let mut pace = Pace::new(&limits, false);
    // 20 KiB a second is enough for as long as it lasts, and a stall after it is not.
    for _ in 0..600 {
        pace.within(tokio::time::sleep(second)).await.unwrap();
        pace.moved += 20 << 10;
    }
    assert!(pace.within(pending::<()>()).await.is_err());
    assert!(started.elapsed() <= 720 * second, "{:?}", started.elapsed());

    let started = Instant::now();
    let mut pace = Pace::new(&limits, false);
    let slow = async {
        loop {
            pace.within(tokio::time::sleep(second)).await?;
            pace.moved += 10 << 10;
        }
    };
    let dropped: Result<(), _> = slow.await;
    assert_eq!(dropped, Err("its client takes too little"));
    assert_eq!(started.elapsed().as_secs(), 60);

    // A client that is never waited for turns no window; the stall that follows still has a whole one.
    let started = Instant::now();
    let mut pace = Pace::new(&limits, false);
    tokio::time::advance(200 * second).await;
    pace.moved = limits.least;
    assert!(pace.within(pending::<()>()).await.is_err());
    assert_eq!(started.elapsed().as_secs(), 260);
}

#[tokio::test(start_paused = true)]
async fn a_transfer_lasts_6_hours_and_a_visitors_1() {
    for (visitor, hours) in [(false, 6), (true, 1)] {
        let started = Instant::now();
        let mut pace = Pace::new(&Limits::TRANSFERS, visitor);
        let why = loop {
            if let Err(why) = pace.within(tokio::time::sleep(Duration::from_secs(30))).await {
                break why;
            }
            pace.moved += 1 << 20;
        };
        assert_eq!(why, "it lasted too long");
        assert_eq!(started.elapsed().as_secs(), hours * 3600);
    }
}

#[tokio::test(start_paused = true)]
async fn images_have_48_places_for_a_reader_64_for_visitors_and_128_in_all_and_as_many_waits() {
    let slots = Slots::new(Limits::IMAGES);
    let mut held = take(&slots, &visitor(1), 48);
    assert!(now(&slots, visitor(1)).is_none(), "a 49th for one address");
    held.extend(take(&slots, &visitor(2), 16));
    assert!(now(&slots, visitor(3)).is_none(), "a 65th for visitors");
    held.extend(take(&slots, &user("a"), 48));
    let mut waiting = waits(&slots, &user("a"), 48).await;
    let started = Instant::now();
    assert_eq!(slots.acquire(user("a")).await.err(), Some(Busy), "a 49th waits");
    held.extend(take(&slots, &user("b"), 16));
    assert!(now(&slots, user("b")).is_none(), "a 129th");
    waiting.extend(waits(&slots, &user("b"), 48).await);
    waiting.extend(waits(&slots, &user("c"), 32).await);
    assert_eq!(slots.load(), (128, 128));
    assert_eq!(slots.acquire(user("d")).await.err(), Some(Busy), "a 129th waits");
    assert_eq!(started.elapsed(), Duration::ZERO);
    for wait in waiting {
        assert_eq!(wait.await.unwrap().err(), Some(Busy));
    }
    assert_eq!(started.elapsed().as_secs(), 30);
}

#[tokio::test(start_paused = true)]
async fn an_image_is_dropped_below_64_kib_a_minute_and_after_10_minutes() {
    for visitor in [false, true] {
        for (kib, why, seconds) in [(1, "its client takes too little", 60), (2, "it lasted too long", 600)] {
            let started = Instant::now();
            let mut pace = Pace::new(&Limits::IMAGES, visitor);
            let dropped = loop {
                if let Err(why) = pace.within(tokio::time::sleep(Duration::from_secs(1))).await {
                    break why;
                }
                pace.moved += kib << 10;
            };
            assert_eq!((dropped, started.elapsed().as_secs()), (why, seconds));
        }
    }
}
