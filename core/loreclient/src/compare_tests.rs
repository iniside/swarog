use std::sync::mpsc;
use std::time::Instant;

use super::*;

/// `lines` lines, no two texts of different `seed`s sharing one.
fn text(seed: usize, lines: usize) -> String {
    (0..lines).map(|line| format!("{seed} {line}\n")).collect()
}

/// `text` with every `nth` line changed.
fn edited(text: &str, nth: usize) -> String {
    let lines = text.lines().enumerate();
    lines
        .map(|(at, line)| match at % nth {
            0 => format!("edited {line}\n"),
            _ => format!("{line}\n"),
        })
        .collect()
}

#[tokio::test]
async fn a_dropped_comparison_holds_its_permit_until_it_ends() {
    let permits = Arc::new(Semaphore::new(1));
    let (started, starts) = mpsc::channel();
    let (end, ends) = mpsc::channel::<()>();
    let work = blocking(&permits, move || {
        started.send(()).expect("a waiting test");
        let _ = ends.recv();
    });
    // The build is dropped as a caller's timeout drops it, in the middle of the comparison.
    assert!(tokio::time::timeout(Duration::from_millis(100), work).await.is_err());
    starts
        .recv_timeout(Duration::from_secs(10))
        .expect("a started comparison");
    assert_eq!(permits.available_permits(), 0, "given back while it still computes");

    let asked = Instant::now();
    assert!(matches!(blocking(&permits, || ()).await, Err(BuildError::Busy)));
    assert!(asked.elapsed() < BUSY_AFTER * 3, "queued for {:?}", asked.elapsed());

    end.send(()).expect("a comparison that waits");
    let freed = tokio::time::timeout(Duration::from_secs(10), permits.acquire()).await;
    let _freed = freed.expect("the permit comes back").expect("an open semaphore");
}

#[test]
fn counted_edits_are_the_fewest() {
    let split = |text: &'static str| -> Vec<&'static str> { text.split_inclusive(' ').collect() };
    for (from, to, count) in [
        ("", "", 0),
        ("a b c ", "a b c ", 0),
        ("a b c a b b a ", "c b a b a c ", 5),
        ("", "a b ", 2),
        ("a b ", "", 2),
        ("a b c ", "a x c ", 2),
    ] {
        let (from, to) = (split(from), split(to));
        assert_eq!(edits(&from, &to, 10), Some(count), "{from:?} {to:?}");
        assert_eq!(edits(&from, &to, count), Some(count), "{from:?} {to:?}");
        if count > 0 {
            assert_eq!(edits(&from, &to, count - 1), None, "{from:?} {to:?}");
        }
    }
}

#[test]
fn all_files_of_a_build_share_its_steps() {
    // A long table edited on both sides, at both ends, costs little.
    let base = text(0, LINES_MAX);
    let (ours, theirs) = (format!("ours\n{base}"), format!("{base}theirs\n"));
    let mut steps = STEPS_MAX;
    assert!(
        matches!(compare(&base, &ours, &theirs, &mut steps), Compared::TooLarge),
        "a line too many"
    );
    assert_eq!(steps, STEPS_MAX);
    let base = text(0, LINES_MAX - 1);
    let (ours, theirs) = (format!("ours\n{base}"), format!("{base}theirs\n"));
    match compare(&base, &ours, &theirs, &mut steps) {
        Compared::Merged(text) => assert_eq!(text, format!("ours\n{base}theirs\n")),
        _ => panic!("not merged"),
    }
    assert!(steps > STEPS_MAX / 10 * 9, "{steps}");

    // Rewritten texts cost what they do, and the next one is measured against what is left.
    let (base, ours, theirs) = (text(0, 400), text(1, 400), text(2, 400));
    let cost = 4 * 401_u64.pow(2);
    let mut steps = cost * 2 - 1;
    assert!(matches!(compare(&base, &ours, &theirs, &mut steps), Compared::Conflict));
    assert_eq!(steps, cost - 1);
    assert!(matches!(compare(&base, &ours, &theirs, &mut steps), Compared::TooLarge));
    assert_eq!(steps, cost / 2 - 1, "finding out is not free");
}

#[test]
fn a_long_text_with_scattered_edits_is_merged_within_the_steps() {
    let base = text(0, LINES_MAX);
    let ours = edited(&base, LINES_MAX / 260);
    let mut steps = STEPS_MAX;
    match compare(&base, &ours, &base, &mut steps) {
        Compared::Merged(text) => assert_eq!(text, ours),
        _ => panic!("not merged"),
    }

    // Texts too far apart are found out within the steps left, however few those are.
    let far = text(1, LINES_MAX);
    for left in [STEPS_MAX, 10_000_000, 200_000] {
        let mut steps = left;
        assert!(matches!(compare(&base, &far, &far, &mut steps), Compared::TooLarge));
        let counted = cost(
            &base.split_inclusive('\n').collect::<Vec<_>>(),
            &far.split_inclusive('\n').collect::<Vec<_>>(),
            left,
        );
        assert!(counted.counting <= left, "{} of {left}", counted.counting);
    }
}

/// `scripts/lore-live-test/loreserver.sh loreclient-measure` prints it: texts with nothing in common,
/// texts that share lines at random, and long ones with the edits [`cost`] counts.
#[test]
#[ignore = "a measurement of a release build"]
fn measures_merges_of_texts() {
    let alike = |edits: usize| {
        let base: String = (0..LINES_MAX)
            .map(|line| format!("{}\n", (line * line / 7) % 3))
            .collect();
        let (ours, theirs) = (edited(&base, LINES_MAX / edits), edited(&base, LINES_MAX / edits - 1));
        [base, ours, theirs]
    };
    let random = |lines: usize, values: u64| {
        [1_u64, 2, 3].map(|mut state| -> String {
            let mut next = || {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                (state >> 33) % values
            };
            (0..lines).map(|_| format!("{}\n", next())).collect()
        })
    };
    for (what, [base, ours, theirs]) in [
        (
            "7000 lines, none in common",
            [text(0, 7000), text(1, 7000), text(2, 7000)],
        ),
        (
            "3500 lines, none in common",
            [text(0, 3500), text(1, 3500), text(2, 3500)],
        ),
        ("7000 lines of 65536 at random", random(7000, 65_536)),
        ("7000 lines of 5000 at random", random(7000, 5000)),
        ("7000 lines of 100 at random", random(7000, 100)),
        ("7000 lines of 2 at random", random(7000, 2)),
        ("20000 lines, 490 changed", alike(490)),
        ("20000 lines, 240 changed", alike(240)),
        ("20000 lines, 100 changed", alike(100)),
    ] {
        let mut steps = u64::MAX;
        let started = Instant::now();
        compare(&base, &ours, &theirs, &mut steps);
        let (took, steps) = (started.elapsed(), u64::MAX - steps);
        let whole = took.as_secs_f64() * STEPS_MAX as f64 / steps as f64;
        println!("{what:<44} {took:>8.1?} for {steps} steps, a whole build's would take {whole:.1} s");
        assert!(whole < 3.0, "a build does not fit its time");
    }
}
