use super::*;

/// A stored set reads back as the same set, a set of one included; a single item reads back
/// as that item.
#[test]
fn a_stored_item_set_splits_back_into_the_same_set() {
    let set = |items: &[&str]| items.iter().map(|i| i.to_string()).collect::<Vec<_>>();
    for items in [set(&["l-1", "l-2", "l-3"]), set(&["l-1"])] {
        assert_eq!(
            split_items(stored_item(None, &items)),
            (None, items.clone()),
            "{items:?}"
        );
    }
    assert_eq!(
        split_items(stored_item(Some("l-1"), &[])),
        (Some("l-1".to_string()), Vec::new())
    );
    assert_eq!(split_items(stored_item(None, &[])), (None, Vec::new()));
}
