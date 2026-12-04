# Swarog patch to sqlx-core 0.9.1

This directory is the published `sqlx-core` 0.9.1 crate (crates.io), copied byte for
byte, with one change. The root `Cargo.toml` wires it in through `[patch.crates-io]`
and keeps it out of the workspace members (`exclude`), so it is not linted or tested as
our code. `weles` shares the root `Cargo.lock` and resolves the patched crate too.

## The change

`src/pool/connection.rs`, `Floating<Live>::return_to_pool`: the release check calls
`self.raw.flush().await` instead of `self.raw.ping().await`. Error handling is
unchanged: an error logs, `close_hard`s the connection and returns `false`. The line
carries a `SWAROG PATCH` comment.

## Why

Upstream pings every connection on release: a Sync message and a wait for its
ReadyForQuery, one network round trip per pool checkout. In the load run
`run/loadgen/20261203-223441` (4000 players, server on 1 CPU) that release ping was
878 of 5586 server CPU samples, 15.7% of the server's CPU.

## What flush keeps and what it gives up

For Postgres, `flush` is `PgConnection::wait_until_ready`
(`sqlx-postgres-0.9.1/src/connection/mod.rs:94`): it writes any queued messages and reads
until every pending ReadyForQuery has arrived. So a connection whose transaction was
dropped (`Transaction::drop` queues the ROLLBACK) or whose stream was dropped mid-rowset
is cleaned up before the next borrower gets it, and when that fails the connection is
closed, as with the ping.

Given up: the liveness probe of a connection released clean and idle. A connection that
died while idle is no longer detected at release; its next query fails once.

## Bumping sqlx

On a sqlx upgrade, replace this directory with the new published `sqlx-core` crate
(from the registry source or the `.crate` file, unmodified), re-apply the one-line
change above with its comment, keep this file, and check that `flush` still does what
this file says for Postgres.
