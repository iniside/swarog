use super::*;

#[test]
fn only_the_exact_parent_value_is_the_parent() {
    assert_eq!(Suspender::of(SUSPENDED_BY_PARENT), Suspender::Parent);
    assert_eq!(
        Suspender::of("operator:alice"),
        Suspender::Operator(Some("alice".to_string()))
    );
    assert_eq!(
        Suspender::of(SUSPENDED_BY_OPERATOR),
        Suspender::Operator(None),
        "a bare prefix names no login"
    );
    for junk in ["", "junk", "Parent", "parent ", "parents"] {
        assert_eq!(
            Suspender::of(junk),
            Suspender::Operator(None),
            "{junk:?} is not the parent's"
        );
    }
}
