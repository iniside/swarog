//! The one writer of `lorehub.events`: no emit outside `event_log.rs` but the webhooks source declaration and the watch notices, and the lock times the
//! reconcile writes as `timestamptz` literals.

use crate::client::micros;
use crate::reconcile::timestamp;

/// Every `.rs` file under `dir`, recursively.
fn sources(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            found.push(path);
        }
    }
}

#[test]
fn only_the_event_log_emits() {
    // Built from parts, so this file holds no match of its own.
    let needle = ["emit", "_tx"].concat();
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let helper = src.join("event_log.rs");
    // The prune test emits scheduler's `scheduler.fired`, not a `lorehub.*` event: only that line
    // is exempt, every other emit in the file is still reported.
    let prune_test = src.join("tests").join("prune.rs");
    let fired = ["schedulerevents::", "FIRED"].concat();
    // The webhooks source declaration is no `lorehub.*` event: only its one line is exempt.
    let declaring = src.join("webhook_source.rs");
    let declared = ["webhooksevents::", "SOURCE_DECLARED"].concat();
    // A watch notice is no fact about a repository, so it has no `lorehub.events` row.
    let notices = src.join("watch_notices.rs");
    let notified = ["lorehubevents::", "WATCH_NOTIFIED"].concat();
    let mut files = Vec::new();
    sources(&src, &mut files);
    assert!(files.contains(&helper), "the scan sees {}", helper.display());
    assert!(files.contains(&prune_test), "the scan sees {}", prune_test.display());
    assert!(files.contains(&declaring), "the scan sees {}", declaring.display());
    assert!(files.contains(&notices), "the scan sees {}", notices.display());
    let mut bare = Vec::new();
    for file in files.iter().filter(|file| **file != helper) {
        let text = std::fs::read_to_string(file).unwrap();
        for (n, line) in text.lines().enumerate() {
            let exempt = line.contains(&fired)
                || (*file == declaring && line.contains(&declared))
                || (*file == notices && line.contains(&notified));
            if line.contains(&needle) && !exempt {
                bare.push(format!("{}:{}", file.display(), n + 1));
            }
        }
    }
    assert!(
        bare.is_empty(),
        "emit through event_log::record, which writes the lorehub.events row: {bare:?}"
    );
    let own = std::fs::read_to_string(&helper).unwrap();
    assert!(own.contains(&needle), "the needle matches the helper's own emit");
}

#[test]
fn lock_times_format_exactly_within_years_1_to_9999() {
    assert_eq!(timestamp(0), "1970-01-01 00:00:00.000000+00");
    assert_eq!(timestamp(-1), "1969-12-31 23:59:59.999999+00");
    assert_eq!(timestamp(951_782_400_000_000), "2000-02-29 00:00:00.000000+00");
    assert_eq!(timestamp(1_700_000_000_123_456), "2023-11-14 22:13:20.123456+00");
    let (first, last) = (
        micros(-62_135_596_800, 0).unwrap(),
        micros(253_402_300_799, 999_999_999).unwrap(),
    );
    assert_eq!(timestamp(first), "0001-01-01 00:00:00.000000+00");
    assert_eq!(timestamp(last), "9999-12-31 23:59:59.999999+00");
    assert_eq!(micros(-62_135_596_801, 0), None);
    assert_eq!(micros(253_402_300_800, 0), None);
    assert_eq!(micros(0, -1), None);
    assert_eq!(micros(0, 1_000_000_000), None);
    assert_eq!(micros(1, 1_999), Some(1_000_001), "sub-microsecond digits are dropped");
}
