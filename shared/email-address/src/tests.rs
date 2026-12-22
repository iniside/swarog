use crate::{is_email, normalize};

#[test]
fn an_address_is_trimmed_and_only_its_ascii_letters_are_lowered() {
    assert_eq!(normalize("  A@X.io\t"), "a@x.io");
    assert_eq!(normalize("Ä@x.io"), "Ä@x.io");
}

#[test]
fn one_bare_address_is_an_email_and_anything_around_it_is_not() {
    for good in [
        "a@x.io",
        "a.b+c@shop.example",
        "o'neil@x-y.io",
        "ż@żółw.pl",
        "a@localhost",
    ] {
        assert!(is_email(good), "{good}");
    }
    for bad in [
        "",
        "a",
        "@x.io",
        "a@",
        "a@b@x.io",
        "a b@x.io",
        "a@x..io",
        "a@-x.io",
        "a@x.io,b@x.io",
        "<a@x.io>",
        "a@x\u{202e}.io",
    ] {
        assert!(!is_email(bad), "{bad:?}");
    }
}
