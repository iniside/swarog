//! The texts of the mails about a return, plain and in the language of the order. What the operator wrote keeps its
//! lines; `mail` sends no HTML, so markup in it reaches the reader as typed.

use storeapi::Order;
use url::Url;

use crate::order_mail_text::{clean, money, order_name, order_page, refunded_to, Mail};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum News<'a> {
    Accepted {
        text: Option<&'a str>,
    },
    Rejected {
        text: Option<&'a str>,
    },
    Closed {
        text: Option<&'a str>,
    },
    /// `amount` is what store confirmed, `on_card` the part of it for the gift card, `lower` why it is less than the
    /// return and its delivery cost.
    Refunded {
        amount: i128,
        currency: &'a str,
        on_card: Option<i128>,
        lower: Option<&'a str>,
    },
    /// `amount` was told as refunded, `on_card` is the part of it that stays on the gift card, `others` is what other refunds of the same return gave back.
    RefundFailed {
        amount: i128,
        currency: &'a str,
        on_card: Option<i128>,
        others: Option<i128>,
    },
}

/// A labelled paragraph with the operator's words, each of their lines through [`clean`].
fn quoted(label: &str, text: Option<&str>) -> String {
    let Some(text) = text else {
        return String::new();
    };
    let lines: Vec<String> = text.trim().lines().map(|line| clean(line, line.len())).collect();
    format!("\n{label}\n{}\n", lines.join("\n"))
}

/// The mail with `news` about a return of `order`. English unless `language` is `pl`.
pub(crate) fn return_mail(news: &News<'_>, shop: &Url, language: Option<&str>, order: &Order) -> Mail {
    let polish = language == Some("pl");
    let number = order_name(order);
    let host = shop.host_str().unwrap_or_default();
    let (subject, told) = match (*news, polish) {
        (News::Accepted { text }, true) => (
            format!("Zamówienie {number}: zwrot zaakceptowany"),
            format!("Zaakceptowaliśmy zwrot produktów z zamówienia {number} ze sklepu {host}.\n")
                + &quoted("Jak i dokąd wysłać paczkę:", text),
        ),
        (News::Accepted { text }, false) => (
            format!("Order {number}: return accepted"),
            format!("We have accepted the return of products from order {number} at {host}.\n")
                + &quoted("How and where to send the parcel:", text),
        ),
        (News::Rejected { text }, true) => (
            format!("Zamówienie {number}: zwrot odrzucony"),
            format!("Odrzuciliśmy zwrot produktów z zamówienia {number} ze sklepu {host}.\n") + &quoted("Powód:", text),
        ),
        (News::Rejected { text }, false) => (
            format!("Order {number}: return rejected"),
            format!("We have rejected the return of products from order {number} at {host}.\n")
                + &quoted("Reason:", text),
        ),
        (
            News::Refunded {
                amount,
                currency,
                on_card,
                lower,
            },
            true,
        ) => (
            format!("Zamówienie {number}: pieniądze za zwrot"),
            format!(
                "Zwróciliśmy {} za produkty odesłane z zamówienia {number} ze sklepu {host}.\n",
                money(amount, currency, true)
            ) + &quoted("Kwota jest niższa niż cena produktów z dostawą. Powód:", lower)
                + &refunded_to(amount, on_card, currency, true),
        ),
        (
            News::Refunded {
                amount,
                currency,
                on_card,
                lower,
            },
            false,
        ) => (
            format!("Order {number}: refund for your return"),
            format!(
                "We have refunded {} for the products returned from order {number} at {host}.\n",
                money(amount, currency, false)
            ) + &quoted(
                "The amount is lower than the products and the delivery cost. Reason:",
                lower,
            ) + &refunded_to(amount, on_card, currency, false),
        ),
        (News::Closed { text }, true) => (
            format!("Zamówienie {number}: zwrot zamknięty"),
            format!("Zamknęliśmy zwrot produktów z zamówienia {number} ze sklepu {host}.\n") + &quoted("Powód:", text),
        ),
        (News::Closed { text }, false) => (
            format!("Order {number}: return closed"),
            format!("We have closed the return of products from order {number} at {host}.\n")
                + &quoted("Reason:", text),
        ),
        (
            News::RefundFailed {
                amount,
                currency,
                on_card,
                others,
            },
            true,
        ) => (
            format!("Zamówienie {number}: zwrot pieniędzy się nie powiódł"),
            format!(
                "Pisaliśmy, że zwróciliśmy {} za produkty odesłane z zamówienia {number} ze sklepu {host}. \
                 {}\n",
                money(amount, currency, true),
                on_card.map_or_else(
                    || "Ten zwrot pieniędzy się nie powiódł i ta kwota nie trafi z niego na Twoje konto.".to_owned(),
                    |stays| format!(
                        "Ten zwrot pieniędzy udał się tylko w części: {} zostaje na Twojej karcie podarunkowej, \
                         a {} nie trafi z niego na Twoje konto.",
                        money(stays, currency, true),
                        money(amount - stays, currency, true)
                    )
                )
            ) + &others.map_or_else(String::new, |sum| {
                format!(
                    "\nZa te same produkty zwróciliśmy też osobno {} i to się nie zmienia.\n",
                    money(sum, currency, true)
                )
            }) + "\nTa wiadomość nie dotyczy innych zwrotów pieniędzy za to zamówienie. \
                  Jeśli ponownie zwrócimy pieniądze za te produkty, napiszemy o tym.\n",
        ),
        (
            News::RefundFailed {
                amount,
                currency,
                on_card,
                others,
            },
            false,
        ) => (
            format!("Order {number}: refund failed"),
            format!(
                "We wrote that we had refunded {} for the products returned from order {number} at {host}. \
                 {}\n",
                money(amount, currency, false),
                on_card.map_or_else(
                    || "That refund has failed, and this amount will not reach your account from it.".to_owned(),
                    |stays| format!(
                        "Only a part of that refund was made: {} stays on your gift card, and {} will not reach your \
                         account from it.",
                        money(stays, currency, false),
                        money(amount - stays, currency, false)
                    )
                )
            ) + &others.map_or_else(String::new, |sum| {
                format!(
                    "\nWe have also refunded {} for the same products separately, and that does not change.\n",
                    money(sum, currency, false)
                )
            }) + "\nThis message is not about any other refund for this order. \
                  If we refund these products again, we will write to you.\n",
        ),
    };
    Mail {
        subject,
        body: format!("{told}\n{}", order_page(shop, &order.id, polish)),
    }
}
