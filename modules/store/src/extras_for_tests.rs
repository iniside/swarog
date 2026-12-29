use super::text_fits;

#[test]
fn a_text_is_one_short_line_of_letters_digits_spaces_and_simple_punctuation() {
    let decomposed = "Z\u{307}o\u{301}ł";
    for text in [
        "Dla Łucji, 24.12.2026",
        "„Ż” – O'Neil & Co. (1+1)",
        "Привіт",
        "  żółw7 ",
        decomposed,
    ] {
        assert!(text_fits(Some(text), Some(40)), "{text:?}");
    }
    assert!(text_fits(Some(decomposed), Some(3)), "an accent counts with its letter");
    assert!(text_fits(Some(" abc "), Some(3)) && !text_fits(Some("abcd"), Some(3)));
    for wrong in [
        "a\nb",
        "a\tb",
        "a\u{200b}b",
        "\u{3164}",
        "I ♥ U",
        "🙂",
        "🅰",
        "Ⓜ",
        "<b>",
        "a\u{a0}b",
        "½",
    ] {
        assert!(!text_fits(Some(wrong), Some(40)), "{wrong:?}");
    }
    for blank in [None, Some(""), Some("  ")] {
        assert!(text_fits(blank, Some(40)) && text_fits(blank, None), "{blank:?}");
    }
    assert!(!text_fits(Some("a"), None), "the extra takes no text");
}
