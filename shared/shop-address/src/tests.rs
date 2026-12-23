use crate::{from_env, page, parse};

#[test]
fn it_is_an_absolute_web_address_or_nothing() {
    for off in ["", "   "] {
        assert_eq!(parse("SHOP", off).unwrap(), None);
    }
    for good in [
        "https://shop.example/kovan/",
        "http://localhost:8080/kovan/",
        " https://shop.example ",
    ] {
        assert!(parse("SHOP", good).unwrap().is_some(), "{good}");
    }
    let too_long = format!("https://shop.example/{}", "a".repeat(1024));
    for bad in [
        "shop.example",
        "/kovan/",
        "ftp://shop.example/",
        "mailto:jan@shop.example",
        "https://",
        "https://jan:secret@shop.example/",
        "https://shop.example/?a=1",
        "https://shop.example/#/orders",
        &too_long,
    ] {
        let e = parse("SHOP", bad).unwrap_err();
        assert!(e.starts_with("invalid SHOP: ") && !e.contains("secret"), "{bad}: {e}");
    }
}

#[test]
fn the_link_keeps_the_path_of_the_shop() {
    for (base, link) in [
        ("https://shop.example", "https://shop.example/#/orders/o-1"),
        ("https://shop.example/kovan", "https://shop.example/kovan/#/orders/o-1"),
        ("https://shop.example/kovan/", "https://shop.example/kovan/#/orders/o-1"),
        (
            "http://localhost:8080/a%20b/c",
            "http://localhost:8080/a%20b/c/#/orders/o-1",
        ),
    ] {
        assert_eq!(page(&base.parse().unwrap(), "orders/o-1"), link, "{base}");
    }
}

#[test]
fn an_unset_setting_is_no_address() {
    assert_eq!(from_env("SHOPADDRESS_TEST_NEVER_SET").unwrap(), None);
}
