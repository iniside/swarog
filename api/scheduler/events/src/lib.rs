//! `schedulerevents` — the published event contract of the "scheduler" domain (port
//! of Go's `api/scheduler/schedulerevents`). Anyone reacting to a schedule elapsing
//! (e.g. `audit`: prune the ledger on `scheduler.fired{name:"audit-prune"}`) imports
//! this; nobody imports the scheduler implementation.
//!
//! Like `charactersevents`/`accountsevents` these ride the **durable** plane
//! (`bus::emit_tx` / `bus::on_tx`), atomic with the `last_fired` bump — so the payload
//! is `Serialize`/`Deserialize` (the transport collapses `T` to JSON at the
//! emit_tx/on_tx boundary). The serde field name (`name`) is the wire contract: the
//! producer (scheduler) and every durable consumer (audit) must agree on it.

use std::sync::LazyLock;

use bus::{define, EventType, HistoryPolicy};
use serde::{Deserialize, Serialize};

/// Fires once per elapsed interval for one named schedule. It carries only the
/// schedule NAME — a closure can't cross a process boundary, so the scheduler runs no
/// job code; the reacting consumer keys off `name` (Go's `Fired`). Evolve additively
/// (constraint #6): add fields / a `FiredV2`, never reshape.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fired {
    pub name: String,
}

/// The `scheduler.fired` topic. Emitted via `bus::emit_tx` inside the tx that also
/// bumps the schedule's `last_fired`, so the event is durable iff the bump is.
///
/// `bus::define` is not `const`, so the descriptor is a `LazyLock` static; callers
/// pass it as `&schedulerevents::FIRED` (auto-deref) and read the topic string with
/// `schedulerevents::FIRED.topic()`.
pub static FIRED: LazyLock<EventType<Fired>> =
    LazyLock::new(|| define("scheduler.fired", 1, HistoryPolicy::MinRetention { days: 7 }));

/// Fully-POPULATED wire sample for the contract-golden fingerprint (Step 5): every
/// field set so serde's actual JSON key (`name`) lands in the golden. A silent
/// `#[serde(rename)]` or a reshaped field then fails the blocking contract-golden stage
/// instead of poisoning retained durable JSON.
#[doc(hidden)]
pub fn golden_samples() -> Vec<(&'static str, u32, serde_json::Value)> {
    vec![(
        "scheduler.fired",
        1,
        serde_json::to_value(Fired {
            name: "audit-prune".to_string(),
        })
        .expect("Fired serializes to json"),
    )]
}

/// Names of schedules the scheduler module SEEDS — not a namespace for names
/// consumers invent. The producer's seed DDL already ships this string
/// (coupling-through-data); the const names that existing fact where both sides can
/// reference one symbol.
pub mod schedule_names {
    pub const AUDIT_PRUNE: &str = "audit-prune";
    /// The daily cadence on which `accounts` prunes its expired TTL rows
    /// (`expires_at <= now()`; the list lives in the accounts prune handler).
    /// The scheduler seeds this schedule (86400s); accounts
    /// reacts to `scheduler.fired{name}` matching it.
    pub const SESSIONS_PRUNE: &str = "accounts-sessions-prune";
    /// The daily cadence on which `notifications` prunes inbox rows past
    /// `NOTIFICATIONS_RETENTION_DAYS`. The scheduler seeds this schedule (86400s);
    /// notifications reacts to `scheduler.fired{name}` matching it.
    pub const NOTIFICATIONS_PRUNE: &str = "notifications-prune";
    /// The daily cadence on which `mail` prunes `sent`/`cancelled` outbox rows past
    /// `MAIL_RETENTION_DAYS`. The scheduler seeds this schedule (86400s); mail reacts to
    /// `scheduler.fired{name}` matching it.
    pub const MAIL_PRUNE: &str = "mail-prune";
    /// The daily cadence on which `groups` prunes stale `invited`/`requested` membership
    /// rows past `GROUPS_RETENTION_DAYS`. The scheduler seeds this schedule (86400s);
    /// groups reacts to `scheduler.fired{name}` matching it.
    pub const GROUPS_PRUNE: &str = "groups-prune";
    /// The daily cadence on which `inventory` drops `inventory.operator_grants` request
    /// ids older than its `OPERATOR_GRANT_RETENTION_DAYS`. The scheduler seeds this schedule
    /// (86400s); inventory reacts to `scheduler.fired{name}` matching it.
    pub const INVENTORY_GRANTS_PRUNE: &str = "inventory-grants-prune";
    /// The daily cadence on which `lorehub` deletes `lorehub.events` rows older than 90 days. The
    /// scheduler seeds this schedule (86400s); lorehub reacts to `scheduler.fired{name}` matching it.
    pub const LOREHUB_EVENTS_PRUNE: &str = "lorehub-events-prune";
    /// The hourly cadence on which `tracker` scans, within a time budget, the projects whose last duplicate scan
    /// is a week old. The scheduler seeds this schedule (3600s); tracker reacts to `scheduler.fired{name}`
    /// matching it.
    pub const TRACKER_DEDUPE: &str = "tracker-dedupe";
    /// The minute cadence on which `store` deletes expired stock reservations. The scheduler
    /// seeds this schedule (60s); store reacts to `scheduler.fired{name}` matching it.
    pub const STORE_RESERVATIONS: &str = "store-reservations";
    /// The five-minute cadence on which `store` queues the status checks of its pending orders and
    /// the auto-refunds that are due. The scheduler seeds this schedule (300s); store reacts to
    /// `scheduler.fired{name}` matching it.
    pub const STORE_RECONCILE: &str = "store-reconcile";
    /// The daily cadence on which `store` matches the open differences of the payouts again and looks for paid orders that
    /// came in no payout. The scheduler seeds this schedule (86400s); store reacts to `scheduler.fired{name}` matching it.
    pub const STORE_PAYOUTS: &str = "store-payouts";
    /// The minute cadence on which `erp` syncs the ERP's products, stock levels and done
    /// pickings into store and shipping. The scheduler seeds this schedule (60s); erp reacts to
    /// `scheduler.fired{name}` matching it.
    pub const ERP_SYNC: &str = "erp-sync";
    /// The cadence on which EVERY module holding `<schema>.purged_users` tombstones
    /// drains them — ONE schedule for all of them, not one per module: the
    /// deletion-latency promise is the MAXIMUM over those modules, so changing the drain
    /// rate is one operator edit of one row. The scheduler seeds it at 300s; each module
    /// sweeps on its OWN subscription, with its own checkpoint and pause behaviour.
    pub const USER_PURGE: &str = "user-purge";
}
