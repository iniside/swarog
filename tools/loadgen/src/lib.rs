//! `loadgen`: the local load generator. `loadgen drive` runs virtual players against one running
//! server over its public player fronts and writes per (front, op) latency histograms and outcome
//! tallies. It talks to the server only through those fronts: no database access. `loadgen run`
//! orchestrates the compose load profile on the host and builds the run report.

pub mod drive;
pub mod exposure;
pub mod fronts;
pub mod host;
pub mod mix;
pub mod native;
pub mod remote;
pub mod report;
pub mod run;
pub mod stats;
