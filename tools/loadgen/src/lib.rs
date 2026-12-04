//! `loadgen`: the local load generator. `loadgen drive` runs virtual players against one running
//! server over its public player fronts and writes per (front, op) latency histograms and outcome
//! tallies. It talks to the server only through those fronts: no database access. `loadgen run`
//! runs the server and the generators natively, pinned to disjoint CPUs, against a database it creates through the
//! host `psql`, and builds the run report.

pub mod drive;
pub mod fronts;
pub mod mix;
pub mod native;
pub mod report;
pub mod run;
pub mod stats;
