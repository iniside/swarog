use crate::order_mail_text::Mail;
use crate::order_mail_text_tests::paid_order;
use crate::return_mail_text::{return_mail, News};
use crate::returns_operator::MAX_RETURN_TEXT_BYTES;

const PL_END: &str = "\nStronę zamówienia otworzysz tutaj:\nhttps://shop.example/kovan/#/orders/o-1\n\n\
    Jeśli zamówienie złożono bez konta, strona otworzy się tylko w przeglądarce, w której je złożono, \
    dopóki nikt się tam nie wyloguje ani nie zaloguje na inne konto. Jeśli podczas tej wizyty założono konto, \
    strona otworzy się po zalogowaniu się na nie.\n\n\
    Jeśli to nie Twoje zamówienie, zignoruj tę wiadomość.\n";
const EN_END: &str = "\nOpen the page of the order here:\nhttps://shop.example/kovan/#/orders/o-1\n\n\
    If the order was made without an account, the page opens only in the browser that ordered, \
    until someone there signs out or signs in to another account. If an account was created during that visit, \
    the page opens after signing in to it.\n\n\
    If this is not your order, ignore this message.\n";

fn written(news: News<'_>, language: Option<&str>) -> Mail {
    let shop = "https://shop.example/kovan/".parse().unwrap();
    return_mail(&news, &shop, language, &paid_order("o-1", "u-1"))
}

#[test]
fn each_kind_is_written_in_polish_and_in_english() {
    let refunded = |lower| News::Refunded {
        amount: 12_050,
        currency: "PLN",
        on_card: None,
        lower,
    };
    let failed = |others| News::RefundFailed {
        amount: 12_050,
        currency: "PLN",
        on_card: None,
        others,
    };
    let cases = [
        (
            News::Accepted {
                text: Some("ul. Prosta 1\n00-001 Warszawa"),
            },
            "Zamówienie KV-1024: zwrot zaakceptowany",
            "Zaakceptowaliśmy zwrot produktów z zamówienia KV-1024 ze sklepu shop.example.\n\n\
             Jak i dokąd wysłać paczkę:\nul. Prosta 1\n00-001 Warszawa\n",
            "Order KV-1024: return accepted",
            "We have accepted the return of products from order KV-1024 at shop.example.\n\n\
             How and where to send the parcel:\nul. Prosta 1\n00-001 Warszawa\n",
        ),
        (
            News::Rejected { text: Some("used") },
            "Zamówienie KV-1024: zwrot odrzucony",
            "Odrzuciliśmy zwrot produktów z zamówienia KV-1024 ze sklepu shop.example.\n\nPowód:\nused\n",
            "Order KV-1024: return rejected",
            "We have rejected the return of products from order KV-1024 at shop.example.\n\nReason:\nused\n",
        ),
        (
            refunded(None),
            "Zamówienie KV-1024: pieniądze za zwrot",
            "Zwróciliśmy 120,50 PLN za produkty odesłane z zamówienia KV-1024 ze sklepu shop.example.\n\n\
             Bank może potrzebować kilku dni, zanim pieniądze będą widoczne na koncie.\n",
            "Order KV-1024: refund for your return",
            "We have refunded 120.50 PLN for the products returned from order KV-1024 at shop.example.\n\n\
             Your bank may take a few days to show the money on your account.\n",
        ),
        (
            refunded(Some("worn")),
            "Zamówienie KV-1024: pieniądze za zwrot",
            "Zwróciliśmy 120,50 PLN za produkty odesłane z zamówienia KV-1024 ze sklepu shop.example.\n\n\
             Kwota jest niższa niż cena produktów z dostawą. Powód:\nworn\n\n\
             Bank może potrzebować kilku dni, zanim pieniądze będą widoczne na koncie.\n",
            "Order KV-1024: refund for your return",
            "We have refunded 120.50 PLN for the products returned from order KV-1024 at shop.example.\n\n\
             The amount is lower than the products and the delivery cost. Reason:\nworn\n\n\
             Your bank may take a few days to show the money on your account.\n",
        ),
        (
            News::Closed {
                text: Some("never came"),
            },
            "Zamówienie KV-1024: zwrot zamknięty",
            "Zamknęliśmy zwrot produktów z zamówienia KV-1024 ze sklepu shop.example.\n\nPowód:\nnever came\n",
            "Order KV-1024: return closed",
            "We have closed the return of products from order KV-1024 at shop.example.\n\nReason:\nnever came\n",
        ),
        (
            failed(None),
            "Zamówienie KV-1024: zwrot pieniędzy się nie powiódł",
            "Pisaliśmy, że zwróciliśmy 120,50 PLN za produkty odesłane z zamówienia KV-1024 ze sklepu shop.example. \
             Ten zwrot pieniędzy się nie powiódł i ta kwota nie trafi z niego na Twoje konto.\n\n\
             Ta wiadomość nie dotyczy innych zwrotów pieniędzy za to zamówienie. \
             Jeśli ponownie zwrócimy pieniądze za te produkty, napiszemy o tym.\n",
            "Order KV-1024: refund failed",
            "We wrote that we had refunded 120.50 PLN for the products returned from order KV-1024 at shop.example. \
             That refund has failed, and this amount will not reach your account from it.\n\n\
             This message is not about any other refund for this order. \
             If we refund these products again, we will write to you.\n",
        ),
        (
            failed(Some(6_000)),
            "Zamówienie KV-1024: zwrot pieniędzy się nie powiódł",
            "Pisaliśmy, że zwróciliśmy 120,50 PLN za produkty odesłane z zamówienia KV-1024 ze sklepu shop.example. \
             Ten zwrot pieniędzy się nie powiódł i ta kwota nie trafi z niego na Twoje konto.\n\n\
             Za te same produkty zwróciliśmy też osobno 60,00 PLN i to się nie zmienia.\n\n\
             Ta wiadomość nie dotyczy innych zwrotów pieniędzy za to zamówienie. \
             Jeśli ponownie zwrócimy pieniądze za te produkty, napiszemy o tym.\n",
            "Order KV-1024: refund failed",
            "We wrote that we had refunded 120.50 PLN for the products returned from order KV-1024 at shop.example. \
             That refund has failed, and this amount will not reach your account from it.\n\n\
             We have also refunded 60.00 PLN for the same products separately, and that does not change.\n\n\
             This message is not about any other refund for this order. \
             If we refund these products again, we will write to you.\n",
        ),
    ];
    for (news, pl_subject, pl_body, en_subject, en_body) in cases {
        let pl = written(news, Some("pl"));
        assert_eq!(
            (pl.subject.as_str(), pl.body),
            (pl_subject, format!("{pl_body}{PL_END}"))
        );
        for language in [Some("en"), None] {
            let en = written(news, language);
            assert_eq!(
                (en.subject.as_str(), en.body),
                (en_subject, format!("{en_body}{EN_END}"))
            );
        }
    }
}

#[test]
fn the_operators_lines_and_markup_stay_as_typed_and_hide_nothing() {
    let text = "Box 7 <b>&amp; co</b>\r\n\r\n\tDoor\u{202e} 2\u{2028}left\u{200b}";
    let mail = written(News::Accepted { text: Some(text) }, None);
    assert!(
        mail.body
            .contains("send the parcel:\nBox 7 <b>&amp; co</b>\n\nDoor 2 left\n\nOpen the page"),
        "{:?}",
        mail.body
    );
}

#[test]
fn a_failed_refund_with_a_share_on_the_card_says_what_stays_there() {
    let shop = "https://shop.example/".parse().unwrap();
    let order = paid_order("o-1", "u-1");
    let news = News::RefundFailed {
        amount: 12_050,
        currency: "PLN",
        on_card: Some(2_000),
        others: None,
    };
    let body = |language| return_mail(&news, &shop, Some(language), &order).body;
    let pl = "Ten zwrot pieniędzy udał się tylko w części: 20,00 PLN zostaje na Twojej karcie podarunkowej, \
              a 100,50 PLN nie trafi z niego na Twoje konto.\n";
    let en = "Only a part of that refund was made: 20.00 PLN stays on your gift card, and 100.50 PLN will not reach \
              your account from it.\n";
    assert!(body("pl").contains(pl), "{}", body("pl"));
    assert!(body("en").contains(en), "{}", body("en"));
}

#[test]
fn a_refund_says_what_goes_to_the_card_and_names_the_bank_only_for_the_rest() {
    let body = |on_card, language| {
        let news = News::Refunded {
            amount: 12_050,
            currency: "PLN",
            on_card,
            lower: None,
        };
        written(news, Some(language)).body
    };
    for (language, split, all, bank) in [
        (
            "pl",
            "Z tej kwoty 20,00 PLN wraca na Twoją kartę podarunkową, a 100,50 PLN na użytą metodę płatności.\n\nBank",
            "Cała ta kwota wraca na Twoją kartę podarunkową.\n",
            "Bank może",
        ),
        (
            "en",
            "Of it, 20.00 PLN goes back to your gift card and 100.50 PLN to the payment method you used.\n\nYour bank",
            "All of it goes back to your gift card.\n",
            "Your bank",
        ),
    ] {
        let part = body(Some(2_000), language);
        assert!(part.contains(split), "{part}");
        let whole = body(Some(12_050), language);
        assert!(whole.contains(all) && !whole.contains(bank), "{whole}");
        assert_eq!(body(Some(0), language), body(None, language));
    }
}

#[test]
fn the_longest_text_keeps_to_the_limits_of_mail() {
    let text = "a\n".repeat(MAX_RETURN_TEXT_BYTES / 2);
    let shop = "https://shop.example/".parse().unwrap();
    let mut order = paid_order("o-1", "u-1");
    order.number = Some("ż".repeat(5_000));
    let kinds = [
        News::Accepted { text: Some(&text) },
        News::Rejected { text: Some(&text) },
        News::Closed { text: Some(&text) },
        News::RefundFailed {
            amount: i128::from(i64::MAX) * 2,
            currency: "PLN",
            on_card: None,
            others: Some(i128::from(i64::MAX)),
        },
        News::Refunded {
            amount: i128::from(i64::MAX) * 2,
            currency: "PLN",
            on_card: Some(i128::from(i64::MAX)),
            lower: Some(&text),
        },
    ];
    for news in &kinds {
        for language in ["pl", "en"] {
            let mail = return_mail(news, &shop, Some(language), &order);
            assert!(mail.subject.len() <= mailevents::MAX_SUBJECT_BYTES);
            assert!(mail.body.len() <= mailevents::MAX_BODY_BYTES);
        }
    }
}
