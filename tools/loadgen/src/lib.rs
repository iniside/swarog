//! `loadgen`: the local load generator. `loadgen drive` runs virtual players against one running
//! server over its public player fronts and writes per (front, op) latency histograms and outcome
//! tallies. It talks to the server only through those fronts: no database access.

pub mod drive;
pub mod fronts;
pub mod mix;
pub mod stats;
