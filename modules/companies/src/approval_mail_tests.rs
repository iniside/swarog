use super::*;

const COMPANY: &str = "00000000-0000-4000-8000-00000000000a";
const REQUEST: &str = "00000000-0000-4000-8000-00000000000b";
const STATES: [CompanyApprovalState; 4] = [
    CompanyApprovalState::Waiting,
    CompanyApprovalState::Approved,
    CompanyApprovalState::Rejected,
    CompanyApprovalState::ChangesWanted,
];

fn mail(language: &str, company: &str, state: CompanyApprovalState) -> Mail {
    let shop = "https://shop.example/kovan".parse().unwrap();
    approval_mail(&shop, language, company, COMPANY, REQUEST, state)
}

#[test]
fn each_state_is_told_in_both_languages_with_the_company_and_the_link() {
    let polish = [
        ("Prośba o zgodę na zamówienie", "Kupujący prosi o zgodę"),
        ("Zgoda na zamówienie", "Kierownik zgodził się"),
        ("Brak zgody na zamówienie", "Kierownik nie zgodził się"),
        ("Zamówienie wymaga zmian", "Kierownik prosi o zmiany"),
    ];
    let english = [
        ("An order needs approval", "A buyer asks for approval"),
        ("Your order is approved", "A manager approved your order"),
        ("Your order is not approved", "A manager did not approve"),
        ("Your order needs changes", "A manager asks for changes"),
    ];
    let link = format!("\nhttps://shop.example/kovan/#/account/company/{COMPANY}/requests/{REQUEST}\n");
    for (language, wanted, how_it_stands) in [
        ("pl", polish, "Zobacz, jak jest teraz:"),
        ("en", english, "See how it stands now:"),
        ("", english, "See how it stands now:"),
    ] {
        for (state, (subject, what)) in STATES.into_iter().zip(wanted) {
            let mail = mail(language, "Łódź Tools", state);
            assert_eq!(mail.subject, format!("{subject}: Łódź Tools"));
            assert!(mail.body.starts_with(what), "{}", mail.body);
            for text in ["shop.example:\nŁódź Tools\n", how_it_stands, &link] {
                assert!(mail.body.contains(text), "{text}: {}", mail.body);
            }
        }
    }
}

/// The module that sends the mails refuses a subject with a line break and one over its cap.
#[test]
fn a_name_with_the_characters_of_a_mail_header_stays_on_one_line() {
    let hostile = "Alfa\r\nBcc: all@shop.example\r\n\r\nhttps://bad.example \u{202e}\u{0}";
    for language in ["pl", "en"] {
        for state in STATES {
            let one = mail(language, hostile, state);
            assert!(
                one.subject
                    .ends_with(": Alfa Bcc: all@shop.example https://bad.example"),
                "{}",
                one.subject
            );
            assert!(!one.body.contains('\r') && !one.body.contains("\nBcc"), "{}", one.body);
            for mail in [one, mail(language, &"ż\n".repeat(400), state)] {
                assert!(mail.subject.len() <= mailevents::MAX_SUBJECT_BYTES, "{}", mail.subject);
                assert!(mail.body.len() <= mailevents::MAX_BODY_BYTES);
                assert!(!mail.subject.chars().any(char::is_control), "{}", mail.subject);
            }
        }
    }
}
