use crate::{from_env, parse};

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
fn an_unset_setting_is_no_address() {
    assert_eq!(from_env("SHOPADDRESS_TEST_NEVER_SET").unwrap(), None);
}
