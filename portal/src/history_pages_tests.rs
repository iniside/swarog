//! The page deadline of [`gather`]: past it the page keeps what was read and drops the rest.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use super::*;

/// Sets its flag when dropped: the read holding it was abandoned.
struct Dropped(Arc<AtomicBool>);

impl Drop for Dropped {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Answers `n` at once, or never while it holds `stall`.
async fn answer(n: u32, stall: Option<Dropped>) -> u32 {
    if let Some(_held) = stall {
        std::future::pending::<()>().await;
    }
    n
}

#[tokio::test(start_paused = true)]
async fn the_page_deadline_keeps_what_was_read_and_drops_a_read_that_never_answers() {
    let dropped = Arc::new(AtomicBool::new(false));
    let reads = vec![answer(1, None), answer(2, Some(Dropped(dropped.clone()))), answer(3, None)];
    let deadline = tokio::time::Instant::now() + READS_TIME;
    // Without the deadline the stalled read would hold the page forever: this bound fails the test instead.
    let gathered = tokio::time::timeout(READS_TIME * 4, gather(reads, deadline)).await;
    assert_eq!(gathered.expect("gather must give up at its deadline"), (vec![1], true));
    assert!(dropped.load(Ordering::SeqCst), "the stalled read must be dropped, not left running");
    assert!(tokio::time::Instant::now() >= deadline);
}

#[tokio::test(start_paused = true)]
async fn reads_that_all_answer_are_kept_in_order_and_not_late() {
    let reads = (1..=READS_AT_ONCE as u32 + 2).map(|n| answer(n, None)).collect();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    assert_eq!(gather(reads, deadline).await, ((1..=READS_AT_ONCE as u32 + 2).collect(), false));
}
