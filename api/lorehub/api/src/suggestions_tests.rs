use super::*;

#[test]
fn the_token_and_the_new_lines_are_not_in_the_debug_text() {
    let suggestion = BuildSuggestion {
        repository: "r".into(),
        person: "p".into(),
        token: "the-secret".into(),
        branch: "b".into(),
        head: "h".into(),
        path: "a.txt".into(),
        seen: "s".into(),
        line: 1,
        lines: vec!["a private line".into()],
        message: "m".into(),
    };
    let text = format!("{suggestion:?}");
    assert!(!text.contains("the-secret") && !text.contains("private"), "{text}");
}
