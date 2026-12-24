use super::parse;

#[test]
fn a_number_is_ten_digits_however_it_is_spaced() {
    for text in [
        "5260250274",
        "526-025-02-74",
        "526 025 02 74",
        " 526\u{a0}025-0274\t",
        "5-2-6-0-2-5-0-2-7-4",
    ] {
        assert_eq!(parse(text).as_deref(), Some("5260250274"), "{text:?}");
    }
    assert_eq!(parse("1234563218").as_deref(), Some("1234563218"));
}

#[test]
fn a_wrong_check_digit_is_refused() {
    for last in 0..10 {
        let text = format!("526025027{last}");
        assert_eq!(parse(&text).is_some(), last == 4, "{text}");
    }
    assert_eq!(parse("5260250724"), None, "two digits changed places");
}

/// The sum of these nine digits leaves ten, which no digit can say.
#[test]
fn nine_digits_that_leave_ten_start_no_number() {
    for last in 0..10 {
        let text = format!("000000003{last}");
        assert_eq!(parse(&text), None, "{text}");
    }
}

#[test]
fn any_other_text_is_no_number() {
    for text in [
        "",
        " - ",
        "526025027",
        "52602502740",
        "PL5260250274",
        "0000000000",
        "526.025.02.74",
        "526025027\u{664}",
        "526025027\0",
    ] {
        assert_eq!(parse(text), None, "{text:?}");
    }
}
