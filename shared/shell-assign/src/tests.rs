use super::{assignment, quoted_list};

#[test]
fn reads_the_value_of_one_assignment_line() {
    let script = "A=1\n  P=\"a.x,b.y\"  \nB=2\n";
    assert_eq!(assignment(script, "P"), Ok("\"a.x,b.y\""));
    assert_eq!(quoted_list(script, "P"), Ok(vec!["a.x", "b.y"]));
}

#[test]
fn an_exported_assignment_counts() {
    assert_eq!(assignment("export P=\"a.x\"\n", "P"), Ok("\"a.x\""));
}

#[test]
fn an_append_is_refused() {
    assert!(assignment("P=\"a\"\nP+=\",b\"\n", "P").is_err());
    assert!(assignment("P+=\"a\"\n", "P").is_err());
}

#[test]
fn two_assignments_or_none_are_refused() {
    assert!(assignment("P=\"a\"\nP=\"b\"\n", "P").is_err());
    assert!(assignment("Q=\"a\"\n", "P").is_err());
}

#[test]
fn another_variable_with_the_same_prefix_is_not_the_name() {
    assert_eq!(assignment("PP=\"a\"\nP=\"b\"\n", "P"), Ok("\"b\""));
}
