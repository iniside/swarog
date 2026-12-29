//! The text a person agrees to when a subscription starts. A changed text gets a new version.

use opsapi::Error;
use subscriptionsapi::StartConsent;

const VERSION: &str = "2026-12-29";

const PL: &str = "Zamawiam powtarzane dostawy wybranego produktu w rytmie, który wybieram, pierwszą od razu. Za każdą \
dostawę sklep pobiera opłatę z wybranej karty bez mojego udziału, najwyżej raz w okresie. Kwotę pierwszej dostawy widzę \
przed zamówieniem. O dniu i kwocie każdej następnej dowiem się mailem co najmniej trzy dni przed pobraniem opłaty i do \
tego czasu mogę ją pominąć; więcej, niż podano w ostatniej wiadomości, sklep nie pobierze. Subskrypcję mogę w każdej \
chwili zmienić, wstrzymać albo zakończyć na swoim koncie, bez podawania powodu.";

const EN: &str = "I order repeated deliveries of the chosen product in the rhythm I choose, the first one at once. For \
each delivery the shop charges the chosen card without me taking part, at most once in a period. I see the amount of the \
first delivery before I order. I am told the day and the amount of every later one by email at least three days before \
the charge, and can skip it until then; the shop never charges more than the last message said. I can change, pause or \
end the subscription in my account at any time, without giving a reason.";

pub(crate) fn current(language: &str) -> Result<StartConsent, Error> {
    let text = match language {
        "pl" => PL,
        "en" => EN,
        _ => return Err(Error::invalid("the language is pl or en")),
    };
    Ok(StartConsent {
        version: VERSION.to_owned(),
        language: language.to_owned(),
        text: text.to_owned(),
    })
}
