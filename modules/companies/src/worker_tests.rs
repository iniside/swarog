use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tokio::sync::Notify;

use super::*;

/// How often a pass began and ended, and the worker, which is in its first pass.
async fn started(pass_takes: Duration) -> (Arc<[AtomicUsize; 2]>, Worker) {
    let seen = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
    let began = Arc::new(Notify::new());
    let worker = Worker::spawn("test", {
        let (seen, began) = (seen.clone(), began.clone());
        move || {
            let (seen, began) = (seen.clone(), began.clone());
            async move {
                seen[0].fetch_add(1, Ordering::SeqCst);
                began.notify_one();
                tokio::time::sleep(pass_takes).await;
                seen[1].fetch_add(1, Ordering::SeqCst);
                Err(Error::internal("the pass fails"))
            }
        }
    });
    began.notified().await;
    (seen, worker)
}

#[tokio::test]
async fn a_stop_lets_the_running_pass_end_and_begins_no_other() {
    let (seen, worker) = started(Duration::from_millis(200)).await;
    let task = worker.task.abort_handle();
    worker.stop().await;
    assert!(task.is_finished());
    assert_eq!([&seen[0], &seen[1]].map(|n| n.load(Ordering::SeqCst)), [1, 1]);
}

#[tokio::test]
async fn a_pass_that_hangs_is_aborted_after_the_grace() {
    let (seen, worker) = started(Duration::from_secs(600)).await;
    let task = worker.task.abort_handle();
    let stopping = tokio::time::Instant::now();
    worker.stop().await;
    assert!(stopping.elapsed() < Duration::from_secs(5));
    while !task.is_finished() {
        assert!(stopping.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!([&seen[0], &seen[1]].map(|n| n.load(Ordering::SeqCst)), [1, 0]);
}
