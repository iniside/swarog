use super::{branch_id, name_in, UNKNOWN_BRANCH};

#[test]
fn a_branch_id_is_32_lowercase_hex_and_nothing_else() {
    let id = "00112233445566778899aabbccddeeff";
    assert_eq!(branch_id(id).unwrap().len(), 16);
    for refused in [
        "main",
        "feature/x",
        "",
        "00112233445566778899AABBCCDDEEFF",
        "00112233445566778899aabbccddee",
        &format!("{id}00"),
    ] {
        assert!(branch_id(refused).is_none(), "{refused:?}");
    }
}

#[test]
fn an_id_no_listing_names_shows_the_placeholder_never_the_id() {
    assert_eq!(name_in(None, "00112233445566778899aabbccddeeff"), UNKNOWN_BRANCH);
}
