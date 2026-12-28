use super::*;

const TOKEN: &str = "0123456789012345678901234567890123456789012";
const LANGUAGES: [MailLanguage; 2] = [MailLanguage::En, MailLanguage::Pl];

fn mail(language: MailLanguage, company: &str, role: CompanyRole) -> Mail {
    let shop = "https://shop.example/kovan".parse().unwrap();
    invitation_mail(&shop, language, company, role, TOKEN)
}

#[test]
fn both_languages_name_the_company_and_the_role_and_say_what_to_do_without_an_account() {
    for (language, role, wanted) in [
        (
            MailLanguage::Pl,
            CompanyRole::Manager,
            [
                "Zaproszenie do firmy: Łódź Tools",
                "Twoja rola: kierownik.",
                "Jeśli nie masz konta, załóż je",
                "7 dni",
            ],
        ),
        (
            MailLanguage::En,
            CompanyRole::Accountant,
            [
                "Invitation to the company: Łódź Tools",
                "Your role: accountant.",
                "If you have no account, create one",
                "7 days",
            ],
        ),
    ] {
        let mail = mail(language, "Łódź Tools", role);
        assert_eq!(mail.subject, wanted[0]);
        for text in &wanted[1..] {
            assert!(mail.body.contains(text), "{text}: {}", mail.body);
        }
        let link = format!("\nhttps://shop.example/kovan/#/invitation?token={TOKEN}\n");
        assert!(mail.body.contains(&link), "{}", mail.body);
        assert!(mail.body.contains("shop.example:\nŁódź Tools\n"), "{}", mail.body);
    }
}

/// The module that sends the mails refuses a subject with a line break and one over its cap.
#[test]
fn a_name_with_the_characters_of_a_mail_header_stays_on_one_line() {
    let hostile = "Alfa\r\nBcc: all@shop.example\r\n\r\nhttps://bad.example \u{202e}\u{0}";
    for language in LANGUAGES {
        let one = mail(language, hostile, CompanyRole::Buyer);
        assert!(
            one.subject.ends_with("Alfa Bcc: all@shop.example https://bad.example"),
            "{}",
            one.subject
        );
        assert!(!one.body.contains('\r') && !one.body.contains("\nBcc"), "{}", one.body);
        let long = mail(language, &"ż\n".repeat(400), CompanyRole::Buyer);
        for mail in [one, long] {
            assert!(
                mail.subject.len() <= mailevents::MAX_SUBJECT_BYTES,
                "{}",
                mail.subject.len()
            );
            assert!(mail.body.len() <= mailevents::MAX_BODY_BYTES);
            assert!(!mail.subject.chars().any(char::is_control), "{}", mail.subject);
        }
    }
}

#[test]
fn the_hourly_limit_is_a_whole_number_from_one() {
    assert_eq!(
        parse_mails_per_hour(MAILS_PER_HOUR_ENV, " ").unwrap(),
        DEFAULT_MAILS_PER_HOUR
    );
    assert_eq!(parse_mails_per_hour(MAILS_PER_HOUR_ENV, " 7 ").unwrap(), 7);
    for bad in ["0", "-1", "ten", "1.5", "99999999999"] {
        let e = parse_mails_per_hour(MAILS_PER_HOUR_ENV, bad).unwrap_err().to_string();
        assert!(e.contains(MAILS_PER_HOUR_ENV), "{bad}: {e}");
    }
}
