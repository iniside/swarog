use super::*;

fn lines(body: &str) -> Vec<String> {
    suggested(body).expect("one suggestion")
}

#[test]
fn the_text_of_the_one_block_is_the_suggestion() {
    assert_eq!(
        lines("Better:\n\n```suggestion\n  let a = 1;\n```\nthanks"),
        ["  let a = 1;"]
    );
    assert_eq!(lines("```suggestion\r\na\r\n\r\nb\r\n```"), ["a", "", "b"]);
    assert_eq!(lines("```suggestion\n\n```"), [""], "a blank line");
    assert!(lines("```suggestion\n```").is_empty(), "the line goes");
    assert_eq!(
        lines("```suggestion\n<b> & *x* \\n\n```"),
        ["<b> & *x* \\n"],
        "nothing is read as Markdown"
    );
}

#[test]
fn fences_are_those_of_markdown() {
    assert_eq!(lines("````suggestion\n```rust\na\n```\n````"), ["```rust", "a", "```"]);
    assert_eq!(lines("~~~suggestion\n```\n~~~"), ["```"]);
    assert_eq!(lines("```suggestion\nnever closed"), ["never closed"]);
    assert_eq!(lines("```rust\nsuggestion\n```\n\n```suggestion\na\n```"), ["a"]);
}

#[test]
fn none_and_several_are_refused_by_name() {
    for body in [
        "text",
        "```\nsuggestion\n```",
        "    ```suggestion\n    a",
        "`suggestion`",
        "```suggestions\na\n```",
    ] {
        assert_eq!(suggested(body), Err(REFUSED_NO_SUGGESTION), "{body:?}");
    }
    let block = "```suggestion\na\n```\n";
    assert_eq!(suggested(&block.repeat(2)), Err(REFUSED_SEVERAL_SUGGESTIONS));
    // Shown inside a longer fence, it is text.
    let shown = format!("````\n{block}````\n{block}");
    assert_eq!(lines(&shown), ["a"]);
}
