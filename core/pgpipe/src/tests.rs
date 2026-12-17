use std::sync::atomic::Ordering;
use std::time::Duration;

use futures::future::{join_all, FutureExt};
use socket2::SockRef;
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
use tokio::time::timeout;
use tokio_postgres::error::SqlState;
use tokio_postgres::types::Type;

use crate::{Config, DialError, Error, Pipe};

const HANG_GUARD: Duration = Duration::from_secs(30);
const LOCK_KEY: i64 = 0x7067_7069_7065_0001;

fn config(clients: usize, tx_connections: usize) -> Config {
    Config {
        clients,
        tx_connections,
        connect_timeout: HANG_GUARD,
        tx_wait_timeout: HANG_GUARD,
        lock_timeout: Duration::from_millis(250),
        statement_timeout: HANG_GUARD,
    }
}

async fn live_pipe(clients: usize, tx_connections: usize) -> Option<Pipe> {
    testdb::test_pool().await?;
    Some(Pipe::new(&testdb::dsn(), config(clients, tx_connections)).unwrap())
}

async fn add_one(pipe: &Pipe, n: i64) -> i64 {
    pipe.query_one("SELECT $1::int8 + 1", &[(&n, Type::INT8)])
        .await
        .unwrap()
        .get(0)
}

#[tokio::test]
async fn concurrent_calls_on_one_client_share_socket_writes() {
    let Some(pipe) = live_pipe(1, 1).await else { return };
    assert_eq!(add_one(&pipe, 0).await, 1);
    let counters = pipe.counters();

    let writes = counters.socket_writes.load(Ordering::Relaxed);
    let statements = counters.statements.load(Ordering::Relaxed);
    let answers = join_all((0..64).map(|n| add_one(&pipe, n))).await;
    assert_eq!(answers, (1..=64).collect::<Vec<i64>>());
    let concurrent_writes = counters.socket_writes.load(Ordering::Relaxed) - writes;
    assert_eq!(counters.statements.load(Ordering::Relaxed) - statements, 64);
    assert!(
        concurrent_writes <= 8,
        "64 concurrent statements took {concurrent_writes} writes"
    );

    let writes = counters.socket_writes.load(Ordering::Relaxed);
    for n in 0..64 {
        assert_eq!(add_one(&pipe, n).await, n + 1);
    }
    assert_eq!(counters.socket_writes.load(Ordering::Relaxed) - writes, 64);
    pipe.close();
}

#[tokio::test]
async fn text_parameter_is_cast_on_the_server() {
    let Some(pipe) = live_pipe(1, 1).await else { return };
    let sql = "SELECT $1::uuid::text";
    let id = "6f1c1f4e-2b0a-4c43-9d2e-6a8f3b5f9e01";
    let row = pipe.query_one(sql, &[(&id, Type::TEXT)]).await.unwrap();
    assert_eq!(row.get::<_, String>(0), id);

    let err = pipe.query_one(sql, &[(&"not-a-uuid", Type::TEXT)]).await.unwrap_err();
    assert_eq!(err.code(), Some(&SqlState::INVALID_TEXT_REPRESENTATION), "{err}");
    pipe.close();
}

#[tokio::test]
async fn failing_statement_leaves_the_next_pipelined_one_intact() {
    let Some(pipe) = live_pipe(1, 1).await else { return };
    let sql = "SELECT $1::uuid::text";
    let id = "6f1c1f4e-2b0a-4c43-9d2e-6a8f3b5f9e01";
    pipe.query_one(sql, &[(&id, Type::TEXT)]).await.unwrap();

    let writes = pipe.counters().socket_writes.load(Ordering::Relaxed);
    let bad_params = [(&"not-a-uuid" as _, Type::TEXT)];
    let good_params = [(&id as _, Type::TEXT)];
    let (bad, good) = tokio::join!(pipe.query_one(sql, &bad_params), pipe.query_one(sql, &good_params));
    assert_eq!(pipe.counters().socket_writes.load(Ordering::Relaxed) - writes, 1);
    assert_eq!(bad.unwrap_err().code(), Some(&SqlState::INVALID_TEXT_REPRESENTATION));
    assert_eq!(good.unwrap().get::<_, String>(0), id);
    pipe.close();
}

#[tokio::test]
async fn killed_client_is_redialled_once_for_concurrent_callers() {
    let Some(pipe) = live_pipe(1, 1).await else { return };
    let Some(killer) = live_pipe(1, 1).await else { return };
    let pid_sql = "SELECT pg_backend_pid()";
    let old_pid: i32 = pipe.query_one(pid_sql, &[]).await.unwrap().get(0);
    let killed: bool = killer
        .query_one("SELECT pg_terminate_backend($1)", &[(&old_pid, Type::INT4)])
        .await
        .unwrap()
        .get(0);
    assert!(killed);
    tokio::time::timeout(HANG_GUARD, pipe.wait_ended(0)).await.unwrap();

    let dials = pipe.counters().dials.load(Ordering::Relaxed);
    let pids = join_all((0..16).map(|_| pipe.query_one(pid_sql, &[]))).await;
    assert_eq!(pipe.counters().dials.load(Ordering::Relaxed) - dials, 1);
    let pids: Vec<i32> = pids.into_iter().map(|row| row.unwrap().get(0)).collect();
    assert!(pids.iter().all(|pid| *pid == pids[0] && *pid != old_pid), "{pids:?}");
    pipe.close();
    killer.close();
}

#[tokio::test]
async fn dropped_transaction_rolls_back_and_releases_its_lock() {
    let Some(pipe) = live_pipe(1, 1).await else { return };
    let Some(other) = live_pipe(1, 1).await else { return };
    {
        let mut conn = pipe.transaction().await.unwrap();
        let tx = conn.transaction().await.unwrap();
        tx.execute("SELECT pg_advisory_xact_lock($1)", &[&LOCK_KEY])
            .await
            .unwrap();
        tx.execute("CREATE TEMP TABLE pgpipe_rollback_probe (id int)", &[])
            .await
            .unwrap();
    }

    let conn = pipe.transaction().await.unwrap();
    let probe: Option<String> = conn
        .query_one("SELECT to_regclass('pg_temp.pgpipe_rollback_probe')::text", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(probe, None);
    drop(conn);

    let mut conn = other.transaction().await.unwrap();
    let tx = conn.transaction().await.unwrap();
    let taken: bool = tx
        .query_one("SELECT pg_try_advisory_xact_lock($1)", &[&LOCK_KEY])
        .await
        .unwrap()
        .get(0);
    assert!(taken);
    tx.commit().await.unwrap();
    pipe.close();
    other.close();
}

#[tokio::test]
async fn session_timeouts_are_set_at_connect() {
    let Some(_db) = testdb::test_pool().await else { return };
    let config = Config {
        lock_timeout: Duration::from_millis(1234),
        statement_timeout: Duration::from_millis(4321),
        ..config(1, 1)
    };
    let pipe = Pipe::new(&testdb::dsn(), config).unwrap();
    let shared: String = pipe.query_one("SHOW lock_timeout", &[]).await.unwrap().get(0);
    assert_eq!(shared, "1234ms");
    let shared: String = pipe.query_one("SHOW statement_timeout", &[]).await.unwrap().get(0);
    assert_eq!(shared, "4321ms");
    let conn = pipe.transaction().await.unwrap();
    let pooled: String = conn.query_one("SHOW lock_timeout", &[]).await.unwrap().get(0);
    assert_ne!(pooled, "1234ms");
    let pooled: String = conn.query_one("SHOW statement_timeout", &[]).await.unwrap().get(0);
    assert_eq!(pooled, "4321ms");
    pipe.close();
}

#[tokio::test]
async fn statement_over_the_timeout_is_cancelled_and_the_client_lives_on() {
    let Some(_db) = testdb::test_pool().await else { return };
    let config = Config {
        statement_timeout: Duration::from_millis(100),
        ..config(1, 1)
    };
    let pipe = Pipe::new(&testdb::dsn(), config).unwrap();
    let err = pipe.query_one("SELECT pg_sleep(5)::text", &[]).await.unwrap_err();
    assert_eq!(err.code(), Some(&SqlState::QUERY_CANCELED), "{err}");
    assert_eq!(add_one(&pipe, 1).await, 2);
    assert_eq!(pipe.counters().dials.load(Ordering::Relaxed), 1);
    pipe.close();
}

#[tokio::test]
async fn statements_counts_every_call_the_server_answered() {
    let Some(pipe) = live_pipe(1, 1).await else { return };
    assert_eq!(add_one(&pipe, 0).await, 1);
    let statements = pipe.counters().statements.load(Ordering::Relaxed);
    let refused = pipe
        .query_one("SELECT $1::int8 + $2::int8", &[(&1i64, Type::INT8)])
        .await;
    assert!(
        matches!(&refused, Err(Error::Db(e)) if e.as_db_error().is_none()),
        "{refused:?}"
    );
    assert_eq!(pipe.counters().statements.load(Ordering::Relaxed), statements);
    let failed = pipe.query_one("SELECT 1 / $1::int8", &[(&0i64, Type::INT8)]).await;
    assert_eq!(failed.unwrap_err().code(), Some(&SqlState::DIVISION_BY_ZERO));
    assert_eq!(pipe.counters().statements.load(Ordering::Relaxed), statements + 1);
    let none = pipe.query_one("SELECT 1 WHERE false", &[]).await;
    assert!(matches!(none, Err(Error::RowCount { returned: 0, .. })), "{none:?}");
    assert_eq!(pipe.counters().statements.load(Ordering::Relaxed), statements + 2);
    let two = pipe.query_opt("SELECT generate_series(1, 2)", &[]).await;
    assert!(matches!(two, Err(Error::RowCount { returned: 2, .. })), "{two:?}");
    assert_eq!(pipe.counters().statements.load(Ordering::Relaxed), statements + 3);
    assert!(pipe.query_opt("SELECT 1 WHERE false", &[]).await.unwrap().is_none());
    assert_eq!(pipe.counters().statements.load(Ordering::Relaxed), statements + 4);
    pipe.close();
}

#[tokio::test]
async fn closed_pipe_refuses_calls() {
    let Some(pipe) = live_pipe(1, 1).await else { return };
    assert_eq!(add_one(&pipe, 1).await, 2);
    pipe.close();
    assert!(matches!(pipe.query_one("SELECT 1", &[]).await, Err(Error::Closed)));
    assert!(matches!(pipe.transaction().await, Err(Error::Closed)));
}

#[tokio::test]
async fn unreachable_pipe_fails_queries_and_transactions() {
    let pipe = Pipe::unreachable();
    assert!(matches!(pipe.query_one("SELECT 1", &[]).await, Err(Error::Dial(_))));
    assert!(matches!(pipe.transaction().await, Err(Error::Pool(_))));
}

#[test]
fn tls_sslmodes_are_refused() {
    for dsn in [
        "postgres://u@localhost/db?sslmode=require",
        "postgres://u@localhost/db?sslmode=prefer",
        "postgres://u@localhost/db",
    ] {
        let err = Pipe::new(dsn, config(1, 1)).err().expect(dsn);
        assert!(matches!(err, Error::Tls(_)), "{dsn}: {err}");
        assert!(err.to_string().contains("storage trial"), "{err}");
    }
    let err = Pipe::new("postgres://u@localhost/db?sslmode=verify-full", config(1, 1)).err();
    assert!(err.expect("verify-full is refused").to_string().contains("sslmode"));
}

#[test]
fn dsn_parse_error_names_the_parse_failure() {
    let err = Pipe::new("postgres://u@localhost:notaport/db?sslmode=disable", config(1, 1))
        .err()
        .expect("a bad port is refused");
    assert!(matches!(err, Error::Config(_)), "{err}");
    let message = err.to_string();
    assert!(message.contains("DSN") && message.contains("port"), "{message}");
    assert!(!message.contains("storage trial"), "{message}");
}

#[test]
fn collectors_read_the_counters_on_every_scrape() {
    let pipe = Pipe::unreachable();
    let read = |pipe: &Pipe| -> Vec<(String, f64)> {
        pipe.collectors()
            .iter()
            .flat_map(|c| c.collect())
            .filter(|family| family.get_name().ends_with("_total"))
            .map(|family| {
                (
                    family.get_name().to_string(),
                    family.get_metric()[0].get_counter().get_value(),
                )
            })
            .collect()
    };
    let names: Vec<String> = read(&pipe).into_iter().map(|(name, _)| name).collect();
    assert_eq!(
        names,
        [
            "pgpipe_socket_writes_total",
            "pgpipe_statements_total",
            "pgpipe_dials_total"
        ]
    );
    pipe.counters().statements.fetch_add(7, Ordering::Relaxed);
    assert_eq!(read(&pipe)[1].1, 7.0);
}

/// A histogram series as scraped: family name, labels, sample count.
type Series = (String, Vec<(String, String)>, u64);

#[tokio::test]
async fn transaction_waits_and_phases_show_up_in_the_collectors() {
    let pipe = Pipe::unreachable();
    let histograms = |pipe: &Pipe| -> Vec<Series> {
        pipe.collectors()
            .iter()
            .flat_map(|c| c.collect())
            .filter(|family| family.get_name().ends_with("_seconds"))
            .flat_map(|family| {
                let name = family.get_name().to_string();
                family
                    .get_metric()
                    .iter()
                    .map(|metric| {
                        let labels = metric
                            .get_label()
                            .iter()
                            .map(|l| (l.get_name().to_string(), l.get_value().to_string()))
                            .collect();
                        (name.clone(), labels, metric.get_histogram().get_sample_count())
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    let before = histograms(&pipe);
    assert_eq!(before, [("pgpipe_tx_acquire_seconds".to_string(), vec![], 0)]);
    // A failed acquire is a wait too.
    assert!(matches!(pipe.transaction().await, Err(Error::Pool(_))));
    pipe.observe_phase("storage.create", "lock", Duration::from_millis(3));
    pipe.observe_phase("storage.create", "lock", Duration::from_millis(40));
    let label = |k: &str, v: &str| (k.to_string(), v.to_string());
    assert_eq!(
        histograms(&pipe),
        [
            ("pgpipe_tx_acquire_seconds".to_string(), vec![], 1),
            (
                "pgpipe_tx_phase_seconds".to_string(),
                vec![label("op", "storage.create"), label("phase", "lock")],
                2,
            ),
        ]
    );
}

#[test]
fn zero_clients_is_a_config_error() {
    let dsn = "postgres://u@localhost/db?sslmode=disable";
    assert!(matches!(Pipe::new(dsn, config(0, 1)), Err(Error::Config(_))));
    assert!(matches!(Pipe::new(dsn, config(1, 0)), Err(Error::Config(_))));
}

#[test]
fn sub_millisecond_session_timeouts_are_config_errors() {
    let dsn = "postgres://u@localhost/db?sslmode=disable";
    for timeout in [Duration::ZERO, Duration::from_micros(999)] {
        let lock = Config {
            lock_timeout: timeout,
            ..config(1, 1)
        };
        assert!(matches!(Pipe::new(dsn, lock), Err(Error::Config(_))), "{timeout:?}");
        let statement = Config {
            statement_timeout: timeout,
            ..config(1, 1)
        };
        assert!(
            matches!(Pipe::new(dsn, statement), Err(Error::Config(_))),
            "{timeout:?}"
        );
    }
}

#[tokio::test]
async fn shared_client_socket_takes_the_dsn_keepalive() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    for (query, keepalive) in [("", true), ("&keepalives=0", false)] {
        let dsn = format!("postgres://u@127.0.0.1:{port}/db?sslmode=disable{query}");
        let pipe = Pipe::new(&dsn, config(1, 1)).unwrap();
        let stream = crate::socket(&pipe.inner.dial).await.unwrap();
        assert_eq!(SockRef::from(&stream).keepalive().unwrap(), keepalive, "{dsn}");
    }
}

#[tokio::test]
async fn dial_abandoned_by_its_waiter_ends_at_its_deadline() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let dsn = format!("postgres://u@127.0.0.1:{port}/db?sslmode=disable");
    let config = Config {
        connect_timeout: Duration::from_millis(200),
        ..config(1, 1)
    };
    let pipe = Pipe::new(&dsn, config).unwrap();
    let mut first = tokio::select! {
        _ = pipe.query_one("SELECT 1", &[]) => panic!("the listener never answers"),
        accepted = listener.accept() => accepted.unwrap().0,
    };
    let mut buf = [0u8; 256];
    timeout(HANG_GUARD, async {
        while matches!(first.read(&mut buf).await, Ok(n) if n > 0) {}
    })
    .await
    .expect("the abandoned dial closes its socket at its deadline");
    let second = tokio::spawn({
        let pipe = pipe.clone();
        async move { pipe.query_one("SELECT 1", &[]).await.err() }
    });
    let _held = timeout(HANG_GUARD, listener.accept())
        .await
        .expect("a fresh dial")
        .unwrap();
    let err = second.await.unwrap().expect("the listener never answers");
    assert!(
        matches!(&err, Error::Dial(e) if matches!(**e, DialError::Timeout(_))),
        "{err}"
    );
    assert_eq!(pipe.counters().dials.load(Ordering::Relaxed), 2);
}

#[test]
fn dial_task_ended_without_settling_frees_its_slot() {
    let pipe = Pipe::unreachable();
    let first = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    first.block_on(async { assert!(pipe.client().now_or_never().is_none()) });
    drop(first);
    let second = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let err = match second.block_on(pipe.client()) {
        Ok(_) => panic!("the unreachable DSN never dials"),
        Err(err) => err,
    };
    assert!(
        matches!(&err, Error::Dial(e) if !matches!(**e, DialError::Task(_))),
        "{err}"
    );
    assert_eq!(pipe.counters().dials.load(Ordering::Relaxed), 1);
}
