//! The text a person agrees to before a payment method is saved. A changed text gets a new version.

use opsapi::Error;
use paymentsapi::SavingConsent;

const VERSION: &str = "2026-12-29";

const PL: &str = "Zgadzam się na zapisanie mojej karty u operatora płatności i na pobieranie z niej opłat bez mojego \
udziału, wyłącznie za to, co zamówię jako powtarzane, na przykład za subskrypcję. Każde takie zamówienie jest opłacane \
najwyżej raz w okresie, który przy nim wybiorę, nie częściej niż raz w tygodniu. Kwotę widzę przed złożeniem \
zamówienia, a o jej zmianie dowiem się przed pobraniem opłaty. W każdej chwili mogę zakończyć zamówienie albo usunąć \
kartę na swoim koncie: od tej chwili nic więcej nie zostanie z niej pobrane.";

const EN: &str = "I agree that my card is saved at the payment provider and charged without me taking part, only for \
what I order as repeated, such as a subscription. Each such order is charged at most once in the period I choose for \
it, never more often than once a week. I see the amount before I order, and I am told of a change of it before I am \
charged. I can end the order or remove the card in my account at any time: from then on nothing more is charged to it.";

pub(crate) fn current(language: &str) -> Result<SavingConsent, Error> {
    let text = match language {
        "pl" => PL,
        "en" => EN,
        _ => return Err(Error::invalid("the language is pl or en")),
    };
    Ok(SavingConsent {
        version: VERSION.to_owned(),
        language: language.to_owned(),
        text: text.to_owned(),
    })
}
