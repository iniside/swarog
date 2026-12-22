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
        "o'brien+kovan!#$%&*-/=?^_`{|}~@x-y.io",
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
        "a@@x.io",
        "a@b@x.io",
        "a b@x.io",
        "a\n@x.io",
        "a@x..io",
        ".a@x.io",
        "a@-x.io",
        "a@x-.io",
        "a@x.io,b@x.io",
        "<a@x.io>",
        "a\u{200d}@x.io",
        "a@x\u{202e}.io",
    ] {
        assert!(!is_email(bad), "{bad:?}");
    }
}

#[test]
fn an_address_no_mail_can_go_to_is_refused() {
    for bad in ["€@x.io", "\"a b\"@x.io", "a@[10.0.0.1]", "a@xͺy.io", "a@１.２.３.４"] {
        assert!(!is_email(bad), "{bad:?}");
    }
}

#[test]
fn each_length_limit_holds_at_its_edge() {
    let (local, label) = ("l".repeat(64), "d".repeat(63));
    let domain = format!("{label}.{label}.{label}.{}", "d".repeat(61));
    let longest = format!("{local}@{domain}");
    assert_eq!(longest.len(), 318);
    assert!(is_email(&longest));
    for bad in [
        format!("l{local}@x.io"),
        format!("a@d{label}.io"),
        format!("a@{domain}d"),
    ] {
        assert!(!is_email(&bad), "{bad}");
    }
}

/// `é.` is 3 bytes and maps to the 8 of `xn--9ca.`.
#[test]
fn the_length_of_an_internationalised_domain_is_that_of_the_name_it_maps_to() {
    let domain = |labels: usize| format!("a@{}io", "é.".repeat(labels));
    assert!(is_email(&domain(31)));
    assert!(!is_email(&domain(32)));
}
