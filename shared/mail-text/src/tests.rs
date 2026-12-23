use crate::{clean, money};

#[test]
fn an_amount_has_the_minor_units_of_its_currency() {
    for (minor, currency, polish, text) in [
        (5, "PLN", true, "0,05 PLN"),
        (123_456, "EUR", false, "1234.56 EUR"),
        (500, "JPY", true, "500 JPY"),
        (1_234, "KWD", false, "1.234 KWD"),
        (-150, "PLN", false, "-1.50 PLN"),
    ] {
        assert_eq!(money(minor, currency, polish), text);
    }
}

#[test]
fn a_text_is_one_line_with_nothing_hidden_and_keeps_to_its_cap() {
    assert_eq!(clean(" a\r\nb\u{2028}c\u{200b}d\u{202e}\te\0 ", 200), "a b cd e");
    assert_eq!(clean("żżżż", 7), "żż…");
}
