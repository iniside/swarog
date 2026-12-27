use super::*;

const MAX: u64 = 1000;

fn apply(seen: &str, head: &str, line: u32, lines: &[&str]) -> Result<String, LineError> {
    let lines: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
    replaced(seen, head, line, &lines, MAX)
}

fn applied(seen: &str, head: &str, line: u32, lines: &[&str]) -> String {
    apply(seen, head, line, lines).expect("applied")
}

#[test]
fn one_line_becomes_one_several_or_none() {
    let text = "a\nb\nc\n";
    assert_eq!(applied(text, text, 2, &["B"]), "a\nB\nc\n");
    assert_eq!(applied(text, text, 2, &["B", "", "BB"]), "a\nB\n\nBB\nc\n");
    assert_eq!(applied(text, text, 2, &[]), "a\nc\n");
    assert_eq!(applied(text, text, 2, &[""]), "a\n\nc\n");
    assert_eq!(applied(text, text, 3, &[]), "a\nb\n");
    assert_eq!(applied("a", "a", 1, &[]), "");
}

#[test]
fn a_changed_or_deleted_line_is_refused() {
    let seen = "a\nb\nc\n";
    for head in ["a\nB\nc\n", "a\nc\n", "a\nb \nc\n", "", "x\ny\nz\n"] {
        let answer = apply(seen, head, 2, &["new"]);
        assert!(matches!(answer, Err(LineError::LineChanged)), "{head:?}: {answer:?}");
    }
}

#[test]
fn a_line_is_followed_past_what_was_inserted_and_deleted_above() {
    let seen = "a\nb\nc\n";
    assert_eq!(applied(seen, "0\n1\na\nb\nc\n", 2, &["B"]), "0\n1\na\nB\nc\n");
    assert_eq!(applied(seen, "b\nc\n", 2, &["B"]), "B\nc\n");
}

#[test]
fn an_equal_line_in_the_old_place_is_not_taken_for_it() {
    let seen = "start\nend\nother\nstop\n";
    let head = "first\nend\nstart\nend\nother\nstop\n";
    assert_eq!(
        applied(seen, head, 2, &["END"]),
        "first\nend\nstart\nEND\nother\nstop\n"
    );
}

#[test]
fn a_line_the_file_never_had_is_refused() {
    for (text, line) in [("a\n", 0), ("a\n", 2), ("", 1)] {
        let answer = apply(text, text, line, &["x"]);
        assert!(matches!(answer, Err(LineError::NoLine)), "{text:?} {line}");
    }
}

#[test]
fn new_lines_get_the_end_of_the_replaced_line() {
    let mixed = "a\nb\r\nc\rd\n";
    assert_eq!(applied(mixed, mixed, 1, &["1", "2"]), "1\n2\nb\r\nc\rd\n");
    assert_eq!(applied(mixed, mixed, 2, &["1", "2"]), "a\n1\r\n2\r\nc\rd\n");
    assert_eq!(applied(mixed, mixed, 3, &["1", "2"]), "a\nb\r\n1\r2\rd\n");
    // The same line with another end is still the line, and the head's end counts.
    assert_eq!(applied("a\nb\n", "a\r\nb\r\n", 2, &["1", "2"]), "a\r\n1\r\n2\r\n");
}

#[test]
fn a_file_without_a_final_newline_gets_none() {
    assert_eq!(applied("a\r\nb", "a\r\nb", 2, &["1", "2"]), "a\r\n1\r\n2");
    assert_eq!(applied("a\r\nb", "a\r\nb", 2, &[]), "a");
    assert_eq!(applied("b", "b", 1, &["1", "2"]), "1\n2");
}

#[test]
fn the_byte_order_mark_stays_and_is_no_part_of_the_line() {
    let marked = "\u{feff}a\nb\n";
    assert_eq!(applied(marked, marked, 1, &["A"]), "\u{feff}A\nb\n");
    assert_eq!(applied(marked, marked, 1, &[]), "\u{feff}b\n");
    assert_eq!(applied("a\nb\n", marked, 1, &["A"]), "\u{feff}A\nb\n");
    assert_eq!(applied(marked, "a\nb\n", 1, &["A"]), "A\nb\n");
    assert_eq!(applied("\u{feff}a", "\u{feff}a", 1, &[]), "\u{feff}");
}

#[test]
fn a_result_over_the_limit_is_refused() {
    let long = "x".repeat(MAX as usize);
    assert!(apply("a", "a", 1, &[&long]).is_ok());
    assert!(matches!(apply("a\n", "a\n", 1, &[&long]), Err(LineError::TooLarge)));
}
