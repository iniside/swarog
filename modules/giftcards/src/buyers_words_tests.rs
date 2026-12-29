use super::{message, name};

#[test]
fn a_name_is_only_a_name() {
    for good in [
        "Eva",
        "Łucja Żółć-Nowak",
        "J.R.R. Tolkien",
        "Ks. Jan O'Neil",
        "D\u{2019}Arcy K.",
        "Дмитрий",
        "अनिल कुमार",
        "Nguyễn Thị",
        "王小明",
    ] {
        assert_eq!(name(&format!(" {good} ")).as_deref(), Some(good));
    }
    assert_eq!(name("Zoe\u{308}").as_deref(), Some("Zo\u{eb}"));
    assert!(name(&"ż".repeat(60)).is_some());
    for bad in [
        "",
        " . ",
        &"ż".repeat(61),
        "your account is blocked, confirm it at https://evil.example/login",
        "https://evil.example",
        "evil.example",
        "Evil.Com",
        "t.me",
        "www.x",
        "Eva www.evil.example",
        "evil[.]com",
        "evil。com",
        "eva@mail.example",
        "Eva/Ann",
        "Eva: hello",
        "Eva 2",
        "Eva\nBcc",
        "Eva\u{202e}",
        "Eva\u{3164}Ann",
        "Eva\u{2028}Ann",
    ] {
        assert_eq!(name(bad), None, "{bad:?}");
    }
}

#[test]
fn a_message_has_no_link_and_no_wide_gap() {
    let typed = " Hi,  Eva!\r\n\r\n \t\r\n\nAll the best.\nAnn & 2 cats ❤\u{fe0f}\n\n";
    assert_eq!(
        message(typed).as_deref(),
        Some("Hi, Eva!\n\nAll the best.\nAnn & 2 cats ❤\u{fe0f}")
    );
    assert_eq!(message(" \n ").as_deref(), Some(""));
    assert_eq!(message("a\u{2028}b").as_deref(), Some("a b"));
    assert!(message(&"ż".repeat(200)).is_some());
    for bad in [
        &"ż".repeat(201),
        "Hi\n\nTo use the card, enter its code at https://evil.example",
        "see evil.com",
        "see EVIL.PL/x",
        "see www.evil",
        "see evil[.]com",
        "see evil(.)com",
        "see evil。com",
        "see ev\u{fe0f}il.соm",
        "write to eva@mail.example",
        "a\u{202e}b",
        "a\u{3164}\u{3164}b",
        "a\u{0}b",
    ] {
        assert_eq!(message(bad), None, "{bad:?}");
    }
}
