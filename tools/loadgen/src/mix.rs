//! The op mix: a static weighted table every user loops over, and the body each op sends. Each
//! body carries the op's rpc arguments as its `#[http]` method in `api/<module>/api` names them.

use serde_json::{json, Value};

use crate::fronts::Front;

pub const READ_WEIGHT: u32 = 70;
pub const WRITE_WEIGHT: u32 = 30;

pub const STORAGE_COLLECTION: &str = "loadgen";
pub const STORAGE_KEY: &str = "save";
const PAGE_LIMIT: i64 = 20;

#[derive(Clone, Copy, Debug)]
pub enum Action {
    Read {
        op: &'static str,
        body: fn() -> Value,
    },
    /// Overwrites the user's one storage object at the version its last write returned.
    StoragePut,
    /// `party.create`, then `party.heartbeat` and `party.leave`; a plain `party.get` in a
    /// `--party-hold-secs` run, whose party calls come from the user's party tick instead.
    PartyCycle,
    /// `notifications.list` for the newest row, then `notifications.markRead` on it when there is one.
    MarkNewestRead,
}

impl Action {
    pub fn is_write(&self) -> bool {
        !matches!(self, Action::Read { .. })
    }

    pub fn ops(&self) -> &[&'static str] {
        match self {
            Action::Read { op, .. } => std::slice::from_ref(op),
            Action::StoragePut => &["storage.put"],
            Action::PartyCycle => &["party.create", "party.heartbeat", "party.leave"],
            Action::MarkNewestRead => &["notifications.list", "notifications.markRead"],
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub action: Action,
    pub weight: u32,
}

const fn read(op: &'static str, body: fn() -> Value, weight: u32) -> Entry {
    Entry {
        action: Action::Read { op, body },
        weight,
    }
}

pub static MIX: &[Entry] = &[
    read("accounts.me", no_body, 6),
    read("characters.list", no_body, 6),
    read("inventory.listMine", no_body, 6),
    read("wallet.myBalances", no_body, 6),
    read("storage.get", storage_get_body, 7),
    read("storage.list", storage_list_body, 6),
    read("leaderboard.topScores", no_body, 7),
    read("notifications.list", page_body, 6),
    read("friends.list", page_body, 7),
    read("friends.pending", page_body, 6),
    read("party.get", empty_body, 7),
    Entry {
        action: Action::StoragePut,
        weight: 12,
    },
    Entry {
        action: Action::PartyCycle,
        weight: 9,
    },
    Entry {
        action: Action::MarkNewestRead,
        weight: 9,
    },
];

/// The ops a user calls once before its loop: the guest, its character, the storage object the
/// loop overwrites, and the friends pairing.
pub const SETUP_OPS: &[&str] = &[
    "accounts.createGuest",
    "characters.create",
    "storage.put",
    "accounts.me",
    "friends.request",
    "friends.accept",
];

/// The ops whose catalog row is `auth = "none"`; every other op loadgen calls is `auth = "user"`.
pub const ANONYMOUS_OPS: &[&str] = &["accounts.createGuest", "accounts.refresh", "leaderboard.topScores"];

/// The op that rotates a user's session at 80% of its access token's lifetime.
pub const REFRESH_OP: &str = "accounts.refresh";

/// The stats cell of a WS user's `accounts.createGuest`. It goes over HTTP but is the WS user's
/// setup, so it is kept out of the HTTP front's `accounts.createGuest` cell.
pub const WS_SETUP_GUEST: &str = "setup.createGuest";

pub fn total_weight() -> u32 {
    MIX.iter().map(|entry| entry.weight).sum()
}

/// The entry `roll` lands on, each entry owning `weight` consecutive values of the total.
pub fn pick(roll: u64) -> &'static Action {
    let mut left = roll % u64::from(total_weight());
    for entry in MIX {
        let weight = u64::from(entry.weight);
        if left < weight {
            return &entry.action;
        }
        left -= weight;
    }
    unreachable!("roll is reduced modulo the total weight")
}

/// The ops only a `--party-hold-secs` run calls: the requester's invite and the accepter's join.
pub const PARTY_HOLD_OPS: &[&str] = &["party.invite", "party.invites", "party.accept"];

/// Every op loadgen can call without `--party-hold-secs`, once each.
pub fn all_ops() -> Vec<&'static str> {
    all_ops_for(false)
}

/// Every op loadgen can call, once each; `party_hold` adds [`PARTY_HOLD_OPS`].
pub fn all_ops_for(party_hold: bool) -> Vec<&'static str> {
    let mut ops: Vec<&'static str> = SETUP_OPS.to_vec();
    ops.push(REFRESH_OP);
    for entry in MIX {
        for op in entry.action.ops() {
            if !ops.contains(op) {
                ops.push(op);
            }
        }
    }
    if party_hold {
        ops.extend_from_slice(PARTY_HOLD_OPS);
    }
    ops
}

pub fn no_body() -> Value {
    Value::Null
}

pub fn empty_body() -> Value {
    json!({})
}

pub fn page_body() -> Value {
    json!({"cursor": "", "limit": PAGE_LIMIT})
}

pub fn storage_get_body() -> Value {
    json!({"collection": STORAGE_COLLECTION, "key": STORAGE_KEY, "owner_id": ""})
}

pub fn storage_list_body() -> Value {
    json!({"collection": STORAGE_COLLECTION, "cursor": "", "limit": PAGE_LIMIT})
}

pub fn storage_put_body(expected_version: i64, write: u64) -> Value {
    json!({
        "collection": STORAGE_COLLECTION,
        "key": STORAGE_KEY,
        "value": json!({"write": write}).to_string(),
        "expected_version": expected_version,
        "acl": "",
    })
}

pub fn newest_notification_body() -> Value {
    json!({"cursor": "", "limit": 1})
}

pub fn mark_read_body(notification_id: &str) -> Value {
    json!({"notification_id": notification_id})
}

pub fn create_guest_body() -> Value {
    json!({"clientId": accountsapi::DEV_GAME_CLIENT_ID})
}

pub fn refresh_body(refresh_token: &str) -> Value {
    json!({"refresh_token": refresh_token})
}

/// Every (front, op) a run over `used` can call. A WS user creates its guest over HTTP (the socket
/// admits only a bearer, and the guest call is what mints one), recorded under [`WS_SETUP_GUEST`].
pub fn cells(used: &[Front]) -> Vec<(Front, &'static str)> {
    cells_for(used, false)
}

/// [`cells`], with the [`PARTY_HOLD_OPS`] when `party_hold`.
pub fn cells_for(used: &[Front], party_hold: bool) -> Vec<(Front, &'static str)> {
    let mut cells = Vec::new();
    for front in used {
        for op in all_ops_for(party_hold) {
            if *front != Front::Ws || op != "accounts.createGuest" {
                cells.push((*front, op));
            }
        }
        if *front == Front::Ws {
            cells.push((Front::Ws, WS_SETUP_GUEST));
        }
    }
    cells
}

pub fn create_character_body(user: usize) -> Value {
    json!({"name": format!("Load {user}"), "class": "warrior"})
}

pub fn friend_request_body(target_handle: &str) -> Value {
    json!({"target_handle": target_handle})
}

pub fn friend_accept_body(edge_id: &str) -> Value {
    json!({"edge_id": edge_id})
}

pub fn party_invite_body(target_handle: &str) -> Value {
    json!({"target_handle": target_handle})
}

pub fn party_accept_body(invite_id: &str) -> Value {
    json!({"invite_id": invite_id})
}

#[cfg(test)]
#[path = "mix_tests.rs"]
mod tests;
