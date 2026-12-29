use accountsevents::{providers, UserPromoted};

use crate::projection::promoted_body;

/// `password` is no name of an account a person knows; a provider's is.
#[test]
fn a_registered_guest_is_told_how_to_sign_in() {
    let body = |to_provider: &str| {
        promoted_body(&UserPromoted {
            user_id: "u".into(),
            from_provider: providers::GUEST.into(),
            to_provider: to_provider.into(),
        })
    };
    assert_eq!(
        body(providers::PASSWORD),
        "You can now sign in with your email and password. Everything from your visit as a guest is kept."
    );
    assert!(body(providers::EPIC).contains("a permanent epic account"));
}
