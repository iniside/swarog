use super::Code;

#[test]
fn a_code_is_read_back_whatever_its_case_spaces_and_dashes() {
    let code = Code::random();
    let text = code.text();
    let groups: Vec<&str> = text.split('-').collect();
    assert_eq!(groups.len(), 6, "{text}");
    assert!(groups.iter().all(|g| g.len() == 4), "{text}");
    for typed in [
        text.clone(),
        text.to_lowercase(),
        text.replace('-', ""),
        text.replace('-', " "),
        format!("  {}\n", text.replace('-', " \u{2013} ")),
    ] {
        assert_eq!(Code::typed(&typed).as_ref(), Some(&code), "{typed:?}");
    }
    assert_ne!(Code::random(), code);
    assert_eq!(format!("{code:?}"), "Code(..)");
}

#[test]
fn what_cannot_be_a_code_is_none() {
    let text = Code::random().text();
    let short = &text[..text.len() - 1];
    let with = |last: &str| format!("{short}{last}");
    for typed in [
        String::new(),
        short.into(),
        with("22"),
        with("0"),
        with("\0"),
        with("ą"),
    ] {
        assert_eq!(Code::typed(&typed), None, "{typed:?}");
    }
}
