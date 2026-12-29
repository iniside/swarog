use super::*;

#[tokio::test]
async fn a_job_that_panics_is_seen_and_one_that_is_stopped_is_not() {
    let died = Arc::new(AtomicBool::new(false));
    let until_stopped = |mut stop: watch::Receiver<bool>| async move { drop(stop.changed().await) };
    Job::spawn("waits", died.clone(), until_stopped).stop().await;
    assert!(!died.load(Ordering::SeqCst));
    let job = Job::spawn("panics", died.clone(), |_| async { panic!("a pass went wrong") });
    job.task.await.unwrap();
    assert!(died.load(Ordering::SeqCst));
}
