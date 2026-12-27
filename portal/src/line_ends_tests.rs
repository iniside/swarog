use super::*;

/// `text` shown and typed back as a browser sends it.
fn saved(text: &str, change: impl Fn(String) -> String) -> String {
    let original = Original::of(text).unwrap();
    original.with(&change(original.shown()).replace('\n', "\r\n")).unwrap()
}

#[test]
fn a_text_nobody_typed_in_comes_back_byte_for_byte() {
    let texts = [
        "",
        "\n",
        "\r\n",
        "a",
        "a\n",
        "a\r\n",
        "a\nb",
        "a\r\nb",
        "\n\na\n\n",
        "a\r\nb\nc\r\n\nd",
        "\r\n\n\r\n\n",
        "\u{feff}",
        "\u{feff}a\r\nb\n",
        "\u{feff}\u{feff}a\n",
        "a\u{feff}\u{2028}\u{85}\u{b}\u{c}\u{1}b\n",
    ];
    for text in texts {
        assert_eq!(saved(text, |shown| shown), text, "{text:?}");
    }
}

#[test]
fn a_carriage_return_alone_is_refused() {
    for text in ["a\rb", "a\r", "\r", "a\r\r\n", "a\n\rb\n", "\u{feff}\r"] {
        assert_eq!(Original::of(text), Err(LoneCarriageReturn), "{text:?}");
    }
}

#[test]
fn changed_and_new_lines_take_the_end_of_their_neighbours() {
    let cases = [
        // One kind of end.
        ("a\r\nb\r\n", "a", "a\nx", "a\r\nx\r\nb\r\n"),
        ("a\nb\n", "b", "x\ny", "a\nx\ny\n"),
        // Mixed: the line before, else the next one that stayed.
        ("a\r\nb\nc\r\n", "b", "x", "a\r\nx\r\nc\r\n"),
        ("a\r\nb\nc\r\n", "b", "b\nx", "a\r\nb\nx\nc\r\n"),
        ("a\nb\r\nc\n", "a", "x\ny", "x\r\ny\r\nb\r\nc\n"),
        // A line removed leaves the others alone.
        ("a\r\nb\nc\r\nd\n", "b\n", "", "a\r\nc\r\nd\n"),
        // The final line end is as typed.
        ("a\r\nb", "b", "b\n", "a\r\nb\r\n"),
        ("a\r\nb\r\n", "b\n", "b", "a\r\nb"),
        ("a\r\nb\nc", "c", "c\nd", "a\r\nb\nc\nd"),
        ("a", "a", "a\nb\n", "a\nb\n"),
        ("\u{feff}a\r\n", "a", "b", "\u{feff}b\r\n"),
        ("\u{feff}a\r\nb\n", "a\nb\n", "", "\u{feff}"),
    ];
    for (text, old, new, expected) in cases {
        assert_eq!(
            saved(text, |shown| shown.replacen(old, new, 1)),
            expected,
            "{text:?} {old:?} {new:?}"
        );
    }
}

#[test]
fn an_edit_at_both_ends_of_a_long_mixed_file_leaves_what_is_between() {
    let line = |at: usize| format!("{}{}", at % 7, if at.is_multiple_of(3) { "\r\n" } else { "\n" });
    let middle: String = (0..50_000).map(line).collect();
    let text = format!("first\r\n{middle}last\n");
    let changed = saved(&text, |shown| {
        shown.replace("first", "0\nfirst").replace("last", "last\n0")
    });
    assert_eq!(changed, format!("0\r\nfirst\r\n{middle}last\n0\n"));
}

#[test]
fn a_mixed_file_whose_lines_all_moved_is_refused_and_one_written_anew_is_not() {
    let line = |at: usize| format!("{at}{}", if at.is_multiple_of(2) { "\r\n" } else { "\n" });
    let text: String = (0..3000).map(line).collect();
    let original = Original::of(&text).unwrap();
    let turned: Vec<String> = original.shown().lines().rev().map(str::to_string).collect();
    assert_eq!(original.with(&turned.join("\n")), Err(TooMuchMoved));
    let anew = original.shown().replace('\n', "x\n");
    assert_eq!(original.with(&anew).unwrap(), anew.replace('\n', "\r\n"));
}

/// The length of the longest common subsequence, by the table.
fn longest(a: &[Line<'_>], b: &[Line<'_>]) -> usize {
    let mut row = vec![0; b.len() + 1];
    for x in a {
        let mut corner = 0;
        for (at, y) in b.iter().enumerate() {
            let above = row[at + 1];
            row[at + 1] = if x.0 == y.0 { corner + 1 } else { above.max(row[at]) };
            corner = above;
        }
    }
    row[b.len()]
}

#[test]
fn as_many_lines_stay_as_can() {
    let mut seed = 7u64;
    let mut next = |below: u64| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % below
    };
    for _ in 0..3000 {
        let mut text = |lines: u64| -> String {
            (0..lines)
                .map(|_| {
                    format!(
                        "{}{}",
                        ["", "a", "b", "c"][next(4) as usize],
                        ["\n", "\r\n"][next(2) as usize]
                    )
                })
                .collect()
        };
        let (old, new) = (text(9), text(8));
        let (old_lines, new_lines) = (split(&old), split(&new));
        let pairs = stayed(&old_lines, &new_lines).unwrap();
        assert!(
            pairs.iter().all(|&(a, b)| old_lines[a].0 == new_lines[b].0),
            "{old:?} {new:?}"
        );
        assert!(
            pairs.windows(2).all(|p| p[0].0 < p[1].0 && p[0].1 < p[1].1),
            "{old:?} {new:?}"
        );
        assert_eq!(pairs.len(), longest(&old_lines, &new_lines), "{old:?} {new:?}");
        let original = Original::of(&old).unwrap();
        let typed = Original::of(&new).unwrap().shown();
        let saved = original.with(&typed).unwrap();
        assert_eq!(Original::of(&saved).unwrap().shown(), typed, "{old:?} {new:?}");
    }
}
