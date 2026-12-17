//! The bridge's leader lock on live Postgres, its supervision on fakes over a paused clock, and its
//! `/readyz` verdict.

use super::bridge_config::{bridge_vars, config_of};
use super::token_cache::Mint;
use super::*;
use crate::bridge::{Bridge, SWEEP_SECS_VAR};
use crate::leader::{
    supervise, BridgeSession, Candidacy, Health, Lead, PgCandidacy, Session, Supervisor, IDLE_SESSION_TIMEOUT,
    LOCK_CLASS, PROBE_PERIOD,
};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::watch;
use tokio::time::Instant;

/// Each test its own lock id, so tests running at once never meet.
fn candidacy(pool: &PgPool, id: i32) -> PgCandidacy {
    PgCandidacy::with_key(pool.clone(), (LOCK_CLASS, id))
}

/// The backend holding the lock (`LOCK_CLASS`, `id`).
async fn holder(pool: &PgPool, id: i32) -> Option<i32> {
    sqlx::query_scalar(
        "SELECT pid FROM pg_locks WHERE locktype = 'advisory' AND classid = $1::bigint::oid \
           AND objid = $2::bigint::oid AND objsubid = 2 AND granted",
    )
    .bind(i64::from(LOCK_CLASS))
    .bind(i64::from(id))
    .fetch_optional(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn two_candidates_never_both_lead() {
    let Some(pool) = test_pool().await else { return };
    let (a, b) = (candidacy(&pool, 1001), candidacy(&pool, 1001));
    let lead = a.try_lead().await.unwrap().expect("the first candidate leads");
    assert!(
        b.try_lead().await.unwrap().is_none(),
        "the second candidate follows while the first leads"
    );
    assert!(b.try_lead().await.unwrap().is_none(), "and on every retry");
    lead.release().await;
    let lead = b
        .try_lead()
        .await
        .unwrap()
        .expect("a released lock goes to the next candidate");
    assert!(a.try_lead().await.unwrap().is_none(), "the first candidate now follows");
    lead.release().await;
}

#[tokio::test]
async fn a_killed_leader_connection_hands_over() {
    let Some(pool) = test_pool().await else { return };
    let (a, b) = (candidacy(&pool, 1002), candidacy(&pool, 1002));
    let mut lead = a.try_lead().await.unwrap().expect("the first candidate leads");
    lead.probe().await.expect("a live leader connection answers its probe");
    assert!(b.try_lead().await.unwrap().is_none());
    let pid = holder(&pool, 1002).await.expect("the leader holds the lock");
    let killed: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1, 5000)")
        .bind(pid)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(killed, "the leader's backend ended");
    lead.probe().await.expect_err("the probe of a killed connection fails");
    let lead = b
        .try_lead()
        .await
        .unwrap()
        .expect("the lock of a killed leader goes to the next candidate");
    lead.release().await;
}

#[tokio::test]
async fn the_lock_connection_bounds_an_idle_session() {
    let Some(pool) = test_pool().await else { return };
    let mut conn = candidacy(&pool, 1004).connect().await.unwrap();
    let timeout: String = sqlx::query_scalar("SHOW idle_session_timeout")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(
        timeout, IDLE_SESSION_TIMEOUT,
        "the server ends a vanished leader's session and frees its lock"
    );
    sqlx::Connection::close(conn).await.unwrap();
}

/// A session that signals each start, then holds the lead.
#[derive(Default)]
struct Holding {
    started: Notify,
}

#[async_trait]
impl Session for Holding {
    async fn run(&self, _: &Health) -> anyhow::Error {
        self.started.notify_one();
        std::future::pending().await
    }
}

#[tokio::test]
async fn stop_is_graceful_and_releases_the_lock() {
    let Some(pool) = test_pool().await else { return };
    let supervisor = Supervisor::new(candidacy(&pool, 1003), Holding::default(), Duration::from_secs(60));
    supervisor.start();
    tokio::time::timeout(Duration::from_secs(30), supervisor.session.started.notified())
        .await
        .expect("the supervisor leads");
    assert!(holder(&pool, 1003).await.is_some(), "the leader holds the lock");
    assert!(supervisor.stop().await, "the loop ends within the grace");
    assert_eq!(holder(&pool, 1003).await, None, "stop released the lock");
    assert_eq!(supervisor.health.check(), Ok(()), "a stopped bridge is not dead");
    let next = candidacy(&pool, 1003)
        .try_lead()
        .await
        .unwrap()
        .expect("another candidate takes the lock");
    next.release().await;
}

/// A candidacy that always leads, recording each try; its probes fail when `lost` is set.
#[derive(Default)]
struct Granting {
    lost: bool,
    tries: Mutex<Vec<Instant>>,
    tried: Notify,
}

struct FakeLead {
    lost: bool,
}

#[async_trait]
impl Candidacy for Granting {
    async fn try_lead(&self) -> anyhow::Result<Option<Box<dyn Lead>>> {
        self.tries.lock().unwrap().push(Instant::now());
        self.tried.notify_one();
        Ok(Some(Box::new(FakeLead { lost: self.lost })))
    }
}

#[async_trait]
impl Lead for FakeLead {
    async fn probe(&mut self) -> anyhow::Result<()> {
        if self.lost {
            anyhow::bail!("connection gone");
        }
        Ok(())
    }

    async fn release(self: Box<Self>) {}
}

/// Seconds from the first instant to each one.
fn offsets(at: &[Instant]) -> Vec<u64> {
    at.iter().map(|t| t.duration_since(at[0]).as_secs()).collect()
}

/// Runs `session` under `candidacy` until `until` holds, then stops it gracefully.
async fn run_until<C: Candidacy + 'static, S: Session + 'static>(
    candidacy: C,
    session: S,
    until: impl Fn(&Supervisor<C, S>) -> bool,
) -> Supervisor<C, S> {
    let supervisor = Supervisor::new(candidacy, session, Duration::from_secs(60));
    supervisor.start();
    while !until(&supervisor) {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(supervisor.stop().await, "the loop ends within the grace");
    supervisor
}

/// A session wrapping `inner`, recording each start.
struct Counting<S> {
    inner: S,
    starts: Mutex<Vec<Instant>>,
}

impl<S> Counting<S> {
    fn new(inner: S) -> Counting<S> {
        Counting {
            inner,
            starts: Mutex::default(),
        }
    }

    fn starts(&self) -> Vec<Instant> {
        self.starts.lock().unwrap().clone()
    }
}

#[async_trait]
impl<S: Session> Session for Counting<S> {
    async fn run(&self, health: &Health) -> anyhow::Error {
        self.starts.lock().unwrap().push(Instant::now());
        self.inner.run(health).await
    }
}

/// A session that fails at once, or after `after`.
struct Failing {
    after: Mutex<VecDeque<Duration>>,
}

#[async_trait]
impl Session for Failing {
    async fn run(&self, _: &Health) -> anyhow::Error {
        let after = self.after.lock().unwrap().pop_front().unwrap_or_default();
        tokio::time::sleep(after).await;
        anyhow::anyhow!("loreserver unreachable")
    }
}

#[tokio::test(start_paused = true)]
async fn a_failing_session_restarts_with_doubling_backoff_capped_at_30s() {
    let session = Counting::new(Failing {
        after: Mutex::default(),
    });
    let supervisor = run_until(Granting::default(), session, |s| s.session.starts().len() >= 8).await;
    assert_eq!(offsets(&supervisor.session.starts()[..8]), [0, 1, 3, 7, 15, 31, 61, 91]);
    assert_eq!(
        supervisor.candidacy.tries.lock().unwrap().len(),
        1,
        "the lead is kept across restarts"
    );
}

#[tokio::test(start_paused = true)]
async fn a_session_that_ran_30s_restarts_after_the_first_backoff() {
    let after = [Duration::ZERO, Duration::ZERO, Duration::from_secs(40)];
    let session = Counting::new(Failing {
        after: Mutex::new(after.into()),
    });
    let supervisor = run_until(Granting::default(), session, |s| s.session.starts().len() >= 5).await;
    // 0 fails, 1 s; 1 fails, 2 s; 3 runs 40 s, fails at 43, 1 s; 44 fails, 2 s.
    assert_eq!(offsets(&supervisor.session.starts()[..5]), [0, 1, 3, 44, 46]);
}

#[tokio::test(start_paused = true)]
async fn a_refused_mint_backs_off_instead_of_spinning() {
    let mut vars = bridge_vars("http://127.0.0.1:1");
    vars.push((SWEEP_SECS_VAR, "60".into()));
    let config = config_of(&vars).unwrap().unwrap();
    let mint = Mint::answering(vec![Err(Error::new(Status::Unauthorized, "unknown client"))]);
    // Never dialed: the refused mint ends each run first.
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://nobody@127.0.0.1:1/none")
        .unwrap();
    let session = Counting::new(BridgeSession {
        bridge: Arc::new(Bridge::new(config, mint.clone())),
        pool,
        bus: Arc::new(bus::Bus::new()),
    });
    let supervisor = run_until(Granting::default(), session, |s| s.session.starts().len() >= 4).await;
    assert_eq!(offsets(&supervisor.session.starts()[..4]), [0, 1, 3, 7]);
    assert_eq!(
        mint.calls(),
        1,
        "a refused setup is not minted again within the sweep period"
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_probe_returns_to_candidacy() {
    let granting = Granting {
        lost: true,
        ..Granting::default()
    };
    let session = Counting::new(Holding::default());
    let supervisor = run_until(granting, session, |s| s.candidacy.tries.lock().unwrap().len() >= 3).await;
    let tries = supervisor.candidacy.tries.lock().unwrap().clone();
    assert_eq!(
        offsets(&tries[..3]),
        [0, PROBE_PERIOD.as_secs(), 2 * PROBE_PERIOD.as_secs()]
    );
    assert_eq!(
        supervisor.session.starts().len(),
        3,
        "each lead starts the session afresh"
    );
}

#[tokio::test(start_paused = true)]
async fn a_flapping_leader_with_no_sweep_turns_red() {
    let granting = Granting {
        lost: true,
        ..Granting::default()
    };
    let supervisor = Supervisor::new(granting, Holding::default(), Duration::from_secs(60));
    supervisor.start();
    supervisor.candidacy.tried.notified().await;
    tokio::time::sleep(Duration::from_secs(179)).await;
    assert_eq!(
        supervisor.health.check(),
        Ok(()),
        "under three sweep periods since the first lead"
    );
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        supervisor.candidacy.tries.lock().unwrap().len() >= 30,
        "the lead was lost and retaken every probe"
    );
    let red = supervisor
        .health
        .check()
        .expect_err("a re-lead after a lost probe keeps the stall clock");
    assert!(red.contains("no complete sweep"), "{red}");
    assert!(supervisor.stop().await, "the loop ends within the grace");
}

/// A candidacy answering each try from `answers` (an error, or `None` for another process
/// leading), then following.
#[derive(Default)]
struct Scripted {
    answers: Mutex<VecDeque<Option<&'static str>>>,
    tries: Mutex<Vec<Instant>>,
}

#[async_trait]
impl Candidacy for Scripted {
    async fn try_lead(&self) -> anyhow::Result<Option<Box<dyn Lead>>> {
        self.tries.lock().unwrap().push(Instant::now());
        let answer = self.answers.lock().unwrap().pop_front();
        match answer {
            Some(Some(e)) => Err(anyhow::anyhow!(e)),
            _ => Ok(None),
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_follower_answer_resets_the_error_retry() {
    let answers = [
        Some("database unreachable"),
        Some("database unreachable"),
        None,
        Some("database unreachable"),
    ];
    let scripted = Scripted {
        answers: Mutex::new(answers.into()),
        ..Scripted::default()
    };
    let supervisor = run_until(scripted, Holding::default(), |s| {
        s.candidacy.tries.lock().unwrap().len() >= 5
    })
    .await;
    let tries = supervisor.candidacy.tries.lock().unwrap().clone();
    // 0 fails, 1 s; 1 fails, 2 s; 3 follows, 5 s; 8 fails, 1 s again; 9.
    assert_eq!(offsets(&tries[..5]), [0, 1, 3, 8, 9]);
}

/// A session that panics.
struct Panicking;

#[async_trait]
impl Session for Panicking {
    async fn run(&self, _: &Health) -> anyhow::Error {
        panic!("the session broke")
    }
}

#[tokio::test(start_paused = true)]
async fn a_panicking_loop_turns_readiness_red() {
    let supervisor = Supervisor::new(Granting::default(), Panicking, Duration::from_secs(60));
    supervisor.start();
    supervisor.candidacy.tried.notified().await;
    while supervisor.health.check().is_ok() {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(supervisor.health.check(), Err("lorehub bridge task died".to_string()));
    supervisor.stop().await;
}

#[tokio::test(start_paused = true)]
async fn readiness_is_red_on_a_stalled_sweep_and_green_on_a_follower() {
    let health = Health::new(Duration::from_secs(60));
    assert_eq!(health.check(), Ok(()), "a candidate is green");
    health.lead();
    tokio::time::advance(Duration::from_secs(180)).await;
    assert_eq!(
        health.check(),
        Ok(()),
        "three sweep periods since the lead was taken are not a stall"
    );
    tokio::time::advance(Duration::from_secs(1)).await;
    let red = health
        .check()
        .expect_err("a leader with no sweep in over three periods is red");
    assert!(red.contains("no complete sweep"), "{red}");
    health.swept();
    assert_eq!(health.check(), Ok(()), "a complete sweep turns it green");
    tokio::time::advance(Duration::from_secs(181)).await;
    health.check().expect_err("a stalled sweep after a complete one is red");
    health.follow();
    assert_eq!(health.check(), Ok(()), "a follower is green");
    health.swept();
    tokio::time::advance(Duration::from_secs(1000)).await;
    assert_eq!(health.check(), Ok(()), "a follower stays green with no sweep");
}

#[tokio::test(start_paused = true)]
async fn a_sweep_ending_after_a_lost_lead_records_nothing() {
    let health = Health::new(Duration::from_secs(60));
    health.lead();
    tokio::time::advance(Duration::from_secs(181)).await;
    health.check().expect_err("a stalled leader is red");
    health.unlead();
    health.swept();
    health.lead();
    health
        .check()
        .expect_err("a sweep recorded while not leading would hide the stall");
}

#[tokio::test(start_paused = true)]
async fn only_a_lead_after_following_restarts_the_stall_clock() {
    let health = Health::new(Duration::from_secs(60));
    health.lead();
    tokio::time::advance(Duration::from_secs(170)).await;
    health.lead();
    tokio::time::advance(Duration::from_secs(11)).await;
    health.check().expect_err("a re-lead keeps the first lead's stamp");
    health.follow();
    health.lead();
    assert_eq!(health.check(), Ok(()), "a lead after following starts afresh");
}

/// A candidacy that leads once on a connection whose probe fails, then finds the lock out of reach
/// until `reachable` is set, then leads on a live connection.
#[derive(Default)]
struct LostThenUnreachable {
    reachable: AtomicBool,
    tries: Mutex<Vec<Instant>>,
    tried: Notify,
}

#[async_trait]
impl Candidacy for LostThenUnreachable {
    async fn try_lead(&self) -> anyhow::Result<Option<Box<dyn Lead>>> {
        let first = {
            let mut tries = self.tries.lock().unwrap();
            tries.push(Instant::now());
            tries.len() == 1
        };
        self.tried.notify_one();
        if first {
            return Ok(Some(Box::new(FakeLead { lost: true })));
        }
        if self.reachable.load(Ordering::SeqCst) {
            return Ok(Some(Box::new(FakeLead { lost: false })));
        }
        anyhow::bail!("database unreachable")
    }
}

#[tokio::test(start_paused = true)]
async fn a_lost_lead_with_the_lock_out_of_reach_is_green_until_it_leads_again() {
    let supervisor = Supervisor::new(
        LostThenUnreachable::default(),
        Holding::default(),
        Duration::from_secs(60),
    );
    supervisor.start();
    supervisor.candidacy.tried.notified().await;
    tokio::time::sleep(Duration::from_secs(400)).await;
    let tries = supervisor.candidacy.tries.lock().unwrap().len();
    assert!(
        tries >= 3,
        "the lead was lost and the lock then stayed out of reach ({tries} tries)"
    );
    assert_eq!(
        supervisor.health.check(),
        Ok(()),
        "a process that lost its lead and cannot take the lock does not lead"
    );
    supervisor.candidacy.reachable.store(true, Ordering::SeqCst);
    while supervisor.candidacy.tries.lock().unwrap().len() == tries {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let red = supervisor
        .health
        .check()
        .expect_err("a re-lead keeps the stall clock of the lead lost 400 s ago");
    assert!(red.contains("no complete sweep"), "{red}");
    assert!(supervisor.stop().await, "the loop ends within the grace");
}

#[tokio::test(start_paused = true)]
async fn supervise_returns_once_stopped_while_following() {
    struct Following;
    #[async_trait]
    impl Candidacy for Following {
        async fn try_lead(&self) -> anyhow::Result<Option<Box<dyn Lead>>> {
            Ok(None)
        }
    }
    let (stop, stopping) = watch::channel(false);
    let health = Health::new(Duration::from_secs(60));
    let holding = Holding::default();
    let run = supervise(&Following, &holding, &health, stopping);
    let stopper = async {
        tokio::time::sleep(Duration::from_secs(12)).await;
        stop.send(true).unwrap();
    };
    tokio::join!(run, stopper);
    assert_eq!(health.check(), Ok(()));
}
