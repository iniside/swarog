use opscatalog::OPERATIONS;

use super::*;
use crate::fronts::{fill_path, route};

#[test]
fn the_weights_sum_to_the_read_and_write_totals() {
    let reads: u32 = MIX
        .iter()
        .filter(|entry| !entry.action.is_write())
        .map(|entry| entry.weight)
        .sum();
    let writes: u32 = MIX
        .iter()
        .filter(|entry| entry.action.is_write())
        .map(|entry| entry.weight)
        .sum();
    assert_eq!((reads, writes), (READ_WEIGHT, WRITE_WEIGHT));
    assert_eq!(total_weight(), READ_WEIGHT + WRITE_WEIGHT);
}

#[test]
fn pick_lands_on_each_entry_exactly_its_weight_times() {
    let mut landed = vec![0u32; MIX.len()];
    for roll in 0..u64::from(total_weight()) * 3 {
        let action = pick(roll);
        let index = MIX
            .iter()
            .position(|entry| std::ptr::eq(&entry.action, action))
            .expect("a MIX entry");
        landed[index] += 1;
    }
    let expected: Vec<u32> = MIX.iter().map(|entry| entry.weight * 3).collect();
    assert_eq!(landed, expected);
}

#[test]
fn every_op_is_in_the_catalog_with_the_auth_loadgen_expects() {
    for op in all_ops() {
        let row = OPERATIONS
            .iter()
            .find(|row| row.method == op)
            .unwrap_or_else(|| panic!("{op} is not in opscatalog::OPERATIONS"));
        let expected = if ANONYMOUS_OPS.contains(&op) { "none" } else { "user" };
        assert_eq!(row.auth, expected, "{op}");
    }
    for op in ANONYMOUS_OPS {
        assert!(all_ops().contains(op), "{op} is listed anonymous but never called");
    }
}

#[test]
fn every_read_body_fills_its_route() {
    for entry in MIX {
        if let Action::Read { op, body } = entry.action {
            let row = route(op);
            let mut body = body();
            fill_path(row, &mut body);
            assert_eq!(
                body.is_null(),
                row.verb == "GET",
                "{op}: a GET sends no body, any other verb sends one"
            );
        }
    }
}

#[test]
fn every_write_and_setup_body_fills_its_route() {
    let bodies = [
        ("storage.put", storage_put_body(0, 1)),
        ("notifications.markRead", mark_read_body("n1")),
        ("friends.accept", friend_accept_body("e1")),
        ("friends.request", friend_request_body("Load#1234")),
        ("characters.create", create_character_body(0)),
        ("accounts.createGuest", create_guest_body()),
        ("accounts.refresh", refresh_body("r1")),
        ("party.create", empty_body()),
        ("notifications.list", newest_notification_body()),
        ("party.invite", party_invite_body("Load#1234")),
        ("party.invites", empty_body()),
        ("party.accept", party_accept_body("i1")),
        ("party.get", empty_body()),
    ];
    for (op, mut body) in bodies {
        let path = fill_path(route(op), &mut body);
        assert!(!path.contains('{'), "{op}: {path}");
        assert!(body.is_object(), "{op}");
    }
}

#[test]
fn a_ws_user_records_its_guest_in_a_setup_cell_and_refreshes_over_its_socket() {
    let ws = cells(&[Front::Ws]);
    assert!(ws.contains(&(Front::Ws, WS_SETUP_GUEST)));
    assert!(!ws
        .iter()
        .any(|(front, op)| *front == Front::Http || *op == "accounts.createGuest"));
    assert!(ws.contains(&(Front::Ws, REFRESH_OP)));
    let all = cells(&Front::ALL);
    assert_eq!(all.iter().filter(|(_, op)| *op == "accounts.createGuest").count(), 2);
    assert_eq!(all.len(), 3 * all_ops().len());
}

#[test]
fn the_party_hold_ops_are_in_the_catalog_and_only_in_a_hold_run() {
    for op in PARTY_HOLD_OPS {
        let row = OPERATIONS
            .iter()
            .find(|row| row.method == *op)
            .unwrap_or_else(|| panic!("{op} is not in opscatalog::OPERATIONS"));
        assert_eq!(row.auth, "user", "{op}");
        assert!(!all_ops().contains(op), "{op} is called only with --party-hold-secs");
        assert!(all_ops_for(true).contains(op), "{op}");
    }
    assert_eq!(all_ops_for(false), all_ops());
    assert_eq!(cells_for(&Front::ALL, true).len(), 3 * all_ops_for(true).len());
}
