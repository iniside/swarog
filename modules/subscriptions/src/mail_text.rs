//! The texts of the mails about subscriptions, plain and in the reader's language. `mail` refuses a malformed command with
//! only a metric, so everything here keeps to the limits of [`mailevents`]. Names and titles come from an operator or the
//! ERP: each goes through [`clean`]. No mail names the person, their address or their card.

use mailtext::{clean, money};
use serde::Deserialize;
use storeapi::{LocalText, MAX_DELIVERY_NAME_BYTES};
use subscriptionsapi::{EMAIL_NOT_VERIFIED, METHOD_UNUSABLE, NOT_OFFERED, NO_ADDRESS, NO_DELIVERY, TOTAL_TOO_SMALL};
use url::Url;

use crate::periods::{NOT_CHARGEABLE, OUT_OF_STOCK};
use crate::starting::DAYS_AHEAD;

pub(crate) const COMING: &str = "coming";
/// The kinds this process can write.
pub(crate) const KINDS: [&str; 10] = [
    "started",
    COMING,
    "skipped",
    "charge_failed",
    "customer_needed",
    "cannot_deliver",
    "card_unusable",
    "not_delivered",
    "paused",
    "ended",
];

// The mails promise three days.
const _: () = assert!(DAYS_AHEAD == 3);

/// Leaves room in a subject for the words beside it.
const MAX_SUBJECT_TITLE_BYTES: usize = 120;
const MAX_TITLE_BYTES: usize = 500;

/// What `subscriptions.write_out_mail` answers. A day is written as `2027-01-31`.
#[derive(Deserialize)]
pub(crate) struct Written {
    quantity: i64,
    rhythm_months: i64,
    delivery_method: String,
    /// The day of a delivery whose charge stands.
    charging_day: Option<String>,
    #[serde(flatten)]
    news: News,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum News {
    Started {
        total: i64,
        currency: String,
        next_day: Option<String>,
    },
    Coming {
        day: String,
        total: i64,
        currency: String,
    },
    Skipped {
        day: String,
        next_day: Option<String>,
    },
    ChargeFailed {
        day: String,
        total: i64,
        currency: String,
        outcome: String,
        next_day: String,
    },
    CustomerNeeded {
        day: String,
        total: i64,
        currency: String,
        order_id: String,
    },
    CannotDeliver {
        day: String,
        obstacle: String,
    },
    CardUnusable {
        next_day: Option<String>,
    },
    NotDelivered {
        day: String,
        obstacle: String,
        next_day: Option<String>,
    },
    Paused {
        reason: Option<String>,
        day: Option<String>,
        obstacle: Option<String>,
    },
    Ended {
        take_up_day: Option<String>,
    },
}

/// What `store` calls the things of a mail.
pub(crate) struct Names {
    /// `None` for a product it does not know any more.
    pub(crate) product: Option<String>,
    /// The delivery methods by key.
    pub(crate) deliveries: Vec<(String, LocalText)>,
}

/// A subject and a plain-text body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Mail {
    pub(crate) subject: String,
    pub(crate) body: String,
}

const MONTHS_PL: [&str; 12] = [
    "stycznia",
    "lutego",
    "marca",
    "kwietnia",
    "maja",
    "czerwca",
    "lipca",
    "sierpnia",
    "września",
    "października",
    "listopada",
    "grudnia",
];
const MONTHS_EN: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// `2027-01-31` as `31 stycznia 2027` or `31 January 2027`.
pub(crate) fn written_day(day: &str, polish: bool) -> String {
    let mut parts = day.splitn(3, '-').map(|part| part.parse::<usize>().ok());
    let (Some(Some(year)), Some(Some(month)), Some(Some(day_of_month))) = (parts.next(), parts.next(), parts.next())
    else {
        return day.to_owned();
    };
    let months = if polish { &MONTHS_PL } else { &MONTHS_EN };
    match months.get(month.wrapping_sub(1)) {
        Some(month) => format!("{day_of_month} {month} {year}"),
        None => day.to_owned(),
    }
}

fn rhythm(months: i64, polish: bool) -> String {
    match (months, polish) {
        (1, true) => "co miesiąc".to_owned(),
        (2..=4, true) => format!("co {months} miesiące"),
        (_, true) => format!("co {months} miesięcy"),
        (1, false) => "every month".to_owned(),
        (_, false) => format!("every {months} months"),
    }
}

/// The name of the delivery method in the reader's language, else in the other one.
fn delivery_name(names: &Names, key: &str, polish: bool) -> Option<String> {
    let (_, name) = names.deliveries.iter().find(|(known, _)| known == key)?;
    let (first, second) = if polish {
        (&name.pl, &name.en)
    } else {
        (&name.en, &name.pl)
    };
    let name = first.as_deref().or(second.as_deref())?;
    Some(clean(name, MAX_DELIVERY_NAME_BYTES))
}

/// Why the money was not taken.
fn failure(outcome: &str, polish: bool) -> &'static str {
    match (outcome, polish) {
        ("declined_no_funds", true) => "na karcie zabrakło środków",
        ("declined_no_funds", false) => "there was not enough money on the card",
        ("declined_expired", true) => "karta straciła ważność",
        ("declined_expired", false) => "the card has expired",
        ("unpaid_by_hand", true) => "zamówienie nie zostało opłacone na czas",
        ("unpaid_by_hand", false) => "the order was not paid in time",
        (_, true) => "bank odmówił płatności",
        (_, false) => "the bank refused the payment",
    }
}

/// What is in the way of a delivery, and what the person can do about it. An obstacle without words of its own gets those
/// of any.
fn hindrance(obstacle: &str, polish: bool) -> (&'static str, &'static str) {
    match (obstacle, polish) {
        (NO_ADDRESS, true) => ("wybrany adres nie jest już dostępny", "Wybierz inny adres"),
        (NO_ADDRESS, false) => ("the chosen address is no longer available", "Choose another address"),
        (METHOD_UNUSABLE, true) => ("z wybranej karty nie można już pobrać opłaty", "Wybierz inną kartę"),
        (METHOD_UNUSABLE, false) => ("the chosen card can no longer be charged", "Choose another card"),
        (NO_DELIVERY, true) => (
            "wybrany sposób dostawy nie jest już dostępny",
            "Wybierz inny sposób dostawy",
        ),
        (NO_DELIVERY, false) => (
            "the chosen way of delivery is no longer available",
            "Choose another way of delivery",
        ),
        (TOTAL_TOO_SMALL, true) => (
            "jej kwota jest mniejsza niż najmniejsza, jaką przyjmuje sklep",
            "Zamów więcej sztuk",
        ),
        (TOTAL_TOO_SMALL, false) => (
            "its total is below the smallest one the shop takes",
            "Order more pieces",
        ),
        (OUT_OF_STOCK, true) => (
            "produktu brakuje teraz w magazynie",
            "Nie musisz nic robić. Subskrypcję możesz zmienić",
        ),
        (OUT_OF_STOCK, false) => (
            "the product is out of stock now",
            "You do not have to do anything. You can change the subscription",
        ),
        (NOT_OFFERED, true) => (
            "produkt nie jest teraz w sprzedaży",
            "Nie musisz nic robić. Subskrypcję możesz zmienić",
        ),
        (NOT_OFFERED, false) => (
            "the product is not on sale now",
            "You do not have to do anything. You can change the subscription",
        ),
        (NOT_CHARGEABLE, true) => (
            "sklep nie może teraz pobierać opłat",
            "Nie musisz nic robić. Subskrypcję możesz zmienić",
        ),
        (NOT_CHARGEABLE, false) => (
            "the shop cannot take payments now",
            "You do not have to do anything. You can change the subscription",
        ),
        // Whoever reads this has verified it since.
        (EMAIL_NOT_VERIFIED, true) => (
            "adres e-mail Twojego konta nie był potwierdzony",
            "Nie musisz nic robić. Subskrypcję możesz zmienić",
        ),
        (EMAIL_NOT_VERIFIED, false) => (
            "the email address of your account was not verified",
            "You do not have to do anything. You can change the subscription",
        ),
        (_, true) => ("coś stoi jej na przeszkodzie", "Sprawdź subskrypcję"),
        (_, false) => ("something is in its way", "Look at the subscription"),
    }
}

/// The mail that says `written`. English unless `language` is `pl`.
pub(crate) fn subscription_mail(shop: &Url, language: &str, names: &Names, written: &Written) -> Mail {
    let polish = language == "pl";
    let host = shop.host_str().unwrap_or_default();
    let page = shopaddress::page(shop, "account/subscriptions");
    let day = |day: &str| written_day(day, polish);
    let amount = |total: i64, currency: &str| money(i128::from(total), currency, polish);
    let unnamed = if polish {
        "wybrany produkt"
    } else {
        "the chosen product"
    };
    let name = names.product.as_deref().unwrap_or(unnamed);
    let title = clean(name, MAX_TITLE_BYTES);
    let short = clean(name, MAX_SUBJECT_TITLE_BYTES);
    let quantity = written.quantity;
    let next = |next_day: &Option<String>| match (next_day, polish) {
        (Some(next), true) => format!("Następną dostawę planujemy na {}.\n\n", day(next)),
        (Some(next), false) => format!("The next delivery is planned for {}.\n\n", day(next)),
        (None, _) => String::new(),
    };
    let charging = match (&written.charging_day, polish) {
        (Some(charged), true) => format!(
            "Płatność za dostawę z dnia {} jest już w toku. Jeśli się powiedzie, wyślemy ją jak zwykle.\n\n",
            day(charged)
        ),
        (Some(charged), false) => format!(
            "The payment for the delivery of {} is already on its way. If it succeeds, we will send it as usual.\n\n",
            day(charged)
        ),
        (None, _) => String::new(),
    };
    let (subject, body) = match (&written.news, polish) {
        (News::Started { total, currency, next_day }, true) => (
            format!("Subskrypcja rozpoczęta: {short}"),
            format!(
                "Twoja subskrypcja w sklepie {host} jest aktywna:\n- {title}, {quantity} szt., {}\n\n\
                 Pierwszą dostawę zamawiamy od razu, za {} razem z dostawą. {}\
                 Co najmniej trzy dni przed opłatą za każdą następną dostawę napiszemy, kiedy i ile pobierzemy. Jeśli \
                 płatność się nie uda, spróbujemy ponownie, ale nie pobierzemy więcej, niż napisaliśmy.\n\n\
                 Subskrypcję możesz w każdej chwili zmienić, wstrzymać albo zakończyć na swoim koncie:\n{page}\n",
                rhythm(written.rhythm_months, true),
                amount(*total, currency),
                next(next_day).replace("\n\n", " "),
            ),
        ),
        (News::Started { total, currency, next_day }, false) => (
            format!("Subscription started: {short}"),
            format!(
                "Your subscription at {host} is active:\n- {title}, quantity {quantity}, {}\n\n\
                 We order the first delivery at once, for {} with delivery. {}\
                 At least three days before the charge for every later delivery we will write when and how much we will \
                 charge. If the payment fails we will try again, but never charge more than we wrote.\n\n\
                 You can change, pause or end the subscription in your account at any time:\n{page}\n",
                rhythm(written.rhythm_months, false),
                amount(*total, currency),
                next(next_day).replace("\n\n", " "),
            ),
        ),
        (News::Coming { day: on, total, currency }, true) => {
            let total = amount(*total, currency);
            let by = delivery_name(names, &written.delivery_method, true);
            let by = by.map(|name| format!("- Dostawa: {name}\n")).unwrap_or_default();
            (
                format!("Nadchodzi dostawa: {short}"),
                format!(
                    "W dniu {} pobierzemy z Twojej karty {total} i zamówimy dla Ciebie kolejną dostawę w sklepie {host}:\n\
                     - {title}, {quantity} szt.\n{by}- Razem z dostawą: {total}\n\n\
                     Więcej nie pobierzemy. Do tego dnia możesz tę dostawę zmienić albo pominąć, a subskrypcję wstrzymać \
                     albo zakończyć, na swoim koncie:\n{page}\n",
                    day(on)
                ),
            )
        }
        (News::Coming { day: on, total, currency }, false) => {
            let total = amount(*total, currency);
            let by = delivery_name(names, &written.delivery_method, false);
            let by = by.map(|name| format!("- Delivery: {name}\n")).unwrap_or_default();
            (
                format!("Your next delivery: {short}"),
                format!(
                    "On {} we will charge your card {total} and order your next delivery from {host}:\n\
                     - {title}, quantity {quantity}\n{by}- Total with delivery: {total}\n\n\
                     We will not charge more. Until that day you can change or skip this delivery, and pause or end the \
                     subscription, in your account:\n{page}\n",
                    day(on)
                ),
            )
        }
        (News::Skipped { day: on, next_day }, true) => (
            format!("Pomijamy jedną dostawę: {short}"),
            format!(
                "Dostawa z Twojej subskrypcji w sklepie {host} planowana na {} nie odbędzie się, bo poprzednia się \
                 opóźniła:\n- {title}\n\nNic za nią nie pobierzemy.\n\n{}Szczegóły są na Twoim koncie:\n{page}\n",
                day(on),
                next(next_day)
            ),
        ),
        (News::Skipped { day: on, next_day }, false) => (
            format!("We skip one delivery: {short}"),
            format!(
                "The delivery of your subscription at {host} planned for {} will not take place, because the one before \
                 it was late:\n- {title}\n\nWe will not charge anything for it.\n\n{}The details are in your account:\n{page}\n",
                day(on),
                next(next_day)
            ),
        ),
        (News::ChargeFailed { day: on, total, currency, outcome, next_day }, true) => (
            format!("Płatność się nie udała: {short}"),
            format!(
                "Nie udało się opłacić dostawy z Twojej subskrypcji w sklepie {host} planowanej na {}, na kwotę {}: {}.\n\
                 - {title}\n\nNic nie zostało pobrane. Spróbujemy ponownie {}. Jeśli wybierzesz inną kartę, spróbujemy od \
                 razu:\n{page}\n\nPo trzeciej nieudanej próbie wstrzymamy subskrypcję.\n",
                day(on),
                amount(*total, currency),
                failure(outcome, true),
                day(next_day)
            ),
        ),
        (News::ChargeFailed { day: on, total, currency, outcome, next_day }, false) => (
            format!("The payment failed: {short}"),
            format!(
                "The delivery of your subscription at {host} planned for {}, for {}, could not be paid: {}.\n\
                 - {title}\n\nNothing was charged. We will try again on {}. If you choose another card, we will try at \
                 once:\n{page}\n\nAfter the third failed try we will pause the subscription.\n",
                day(on),
                amount(*total, currency),
                failure(outcome, false),
                day(next_day)
            ),
        ),
        (News::CustomerNeeded { day: on, total, currency, order_id }, true) => (
            format!("Opłać dostawę: {short}"),
            format!(
                "Bank chce, aby tę płatność w sklepie {host} zrobić osobiście. Chodzi o dostawę z Twojej subskrypcji \
                 planowaną na {}, na kwotę {}:\n- {title}\n\nZamówienie czeka tutaj, a jego strona pokazuje, do kiedy \
                 można je opłacić:\n{}\n\nZ karty nic nie zostało pobrane. Zamówienie nieopłacone na czas anulujemy.\n",
                day(on),
                amount(*total, currency),
                shopaddress::page(shop, &format!("orders/{order_id}"))
            ),
        ),
        (News::CustomerNeeded { day: on, total, currency, order_id }, false) => (
            format!("Pay for your delivery: {short}"),
            format!(
                "The bank wants you to make this payment at {host} yourself. It is for the delivery of your subscription \
                 planned for {}, for {}:\n- {title}\n\nThe order waits here, and its page shows until when it can be \
                 paid:\n{}\n\nNothing was charged to the card. We will cancel the order if it is not paid in time.\n",
                day(on),
                amount(*total, currency),
                shopaddress::page(shop, &format!("orders/{order_id}"))
            ),
        ),
        (News::CannotDeliver { day: on, obstacle }, true) => {
            let (why, what) = hindrance(obstacle, true);
            (
                format!("Nie możemy przygotować dostawy: {short}"),
                format!(
                    "Nie możemy teraz przygotować dostawy z Twojej subskrypcji w sklepie {host} planowanej na {}: {why}.\n\
                     - {title}\n\nNic nie zostało pobrane, a my próbujemy codziennie. {what} na swoim koncie:\n{page}\n",
                    day(on)
                ),
            )
        }
        (News::CannotDeliver { day: on, obstacle }, false) => {
            let (why, what) = hindrance(obstacle, false);
            (
                format!("We cannot prepare your delivery: {short}"),
                format!(
                    "We cannot prepare the delivery of your subscription at {host} planned for {} now: {why}.\n\
                     - {title}\n\nNothing was charged, and we try every day. {what} in your account:\n{page}\n",
                    day(on)
                ),
            )
        }
        (News::CardUnusable { next_day }, true) => (
            format!("Wybierz inną kartę: {short}"),
            format!(
                "Z karty Twojej subskrypcji w sklepie {host} nie można już pobrać opłaty:\n- {title}\n\n{}Dopóki nie \
                 wybierzesz innej karty, nie zamówimy żadnej dostawy i nic nie pobierzemy. Kartę zmienisz na swoim \
                 koncie:\n{page}\n",
                next(next_day)
            ),
        ),
        (News::CardUnusable { next_day }, false) => (
            format!("Choose another card: {short}"),
            format!(
                "The card of your subscription at {host} can no longer be charged:\n- {title}\n\n{}Until you choose \
                 another card we will order no delivery and charge nothing. Change the card in your account:\n{page}\n",
                next(next_day)
            ),
        ),
        (News::NotDelivered { day: on, obstacle, next_day }, true) => {
            let (why, what) = hindrance(obstacle, true);
            (
                format!("Pominęliśmy dostawę: {short}"),
                format!(
                    "Przez tydzień nie udało nam się przygotować dostawy z Twojej subskrypcji w sklepie {host} planowanej \
                     na {}, więc ją pominęliśmy: {why}.\n- {title}\n\nNic za nią nie pobraliśmy.\n\n{}Jeśli i tej nie uda \
                     się przygotować, wstrzymamy subskrypcję. {what} na swoim koncie:\n{page}\n",
                    day(on),
                    next(next_day)
                ),
            )
        }
        (News::NotDelivered { day: on, obstacle, next_day }, false) => {
            let (why, what) = hindrance(obstacle, false);
            (
                format!("We skipped a delivery: {short}"),
                format!(
                    "For a week we could not prepare the delivery of your subscription at {host} planned for {}, so we \
                     skipped it: {why}.\n- {title}\n\nWe charged nothing for it.\n\n{}If we cannot prepare that one \
                     either, we will pause the subscription. {what} in your account:\n{page}\n",
                    day(on),
                    next(next_day)
                ),
            )
        }
        (News::Paused { reason, day: on, obstacle }, true) => {
            let why = match (reason.as_deref(), on) {
                (Some("charge_failed"), Some(on)) => format!(
                    "Trzy razy nie udało się opłacić dostawy planowanej na {}, więc wstrzymaliśmy Twoją subskrypcję w \
                     sklepie {host}",
                    day(on)
                ),
                (Some("not_delivered"), Some(on)) => format!(
                    "Dwóch dostaw z rzędu nie udało się przygotować, więc wstrzymaliśmy Twoją subskrypcję w sklepie \
                     {host}. Ostatniej, planowanej na {}, przeszkodziło to: {}",
                    day(on),
                    hindrance(obstacle.as_deref().unwrap_or_default(), true).0
                ),
                _ => format!("Twoja subskrypcja w sklepie {host} jest wstrzymana"),
            };
            (
                format!("Subskrypcja wstrzymana: {short}"),
                format!(
                    "{why}:\n- {title}\n\nDopóki jej nie wznowisz, nie zaczniemy pobierać żadnej nowej opłaty.\n\n\
                     {charging}Wznowisz ją na swoim koncie, kiedy zechcesz:\n{page}\n"
                ),
            )
        }
        (News::Paused { reason, day: on, obstacle }, false) => {
            let why = match (reason.as_deref(), on) {
                (Some("charge_failed"), Some(on)) => format!(
                    "The delivery planned for {} could not be paid three times, so we have paused your subscription at \
                     {host}",
                    day(on)
                ),
                (Some("not_delivered"), Some(on)) => format!(
                    "Two deliveries in a row could not be prepared, so we have paused your subscription at {host}. In \
                     the way of the last one, planned for {}, was this: {}",
                    day(on),
                    hindrance(obstacle.as_deref().unwrap_or_default(), false).0
                ),
                _ => format!("Your subscription at {host} is paused"),
            };
            (
                format!("Subscription paused: {short}"),
                format!(
                    "{why}:\n- {title}\n\nUntil you resume it we will start no new charge.\n\n\
                     {charging}Resume it in your account whenever you like:\n{page}\n"
                ),
            )
        }
        (News::Ended { take_up_day }, true) => {
            let again = take_up_day.as_deref().map(|until| {
                format!("Jeśli zmienisz zdanie, do {} wznowisz ją na swoim koncie:\n{page}\n", day(until))
            });
            (
                format!("Subskrypcja zakończona: {short}"),
                format!(
                    "Twoja subskrypcja w sklepie {host} jest zakończona:\n- {title}\n\nNie zaczniemy już pobierać żadnej \
                     nowej opłaty.\n\n{charging}{}",
                    again.unwrap_or_default()
                ),
            )
        }
        (News::Ended { take_up_day }, false) => {
            let again = take_up_day.as_deref().map(|until| {
                format!("If you change your mind, you can resume it in your account until {}:\n{page}\n", day(until))
            });
            (
                format!("Subscription ended: {short}"),
                format!(
                    "Your subscription at {host} has ended:\n- {title}\n\nWe will start no new charge.\n\n{charging}{}",
                    again.unwrap_or_default()
                ),
            )
        }
    };
    Mail { subject, body }
}

#[cfg(test)]
#[path = "mail_text_tests.rs"]
mod tests;
