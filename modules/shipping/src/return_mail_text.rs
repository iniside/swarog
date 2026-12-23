//! The texts of the mails about a return, plain and in the language of the order. What the operator wrote keeps its
//! lines; `mail` sends no HTML, so markup in it reaches the reader as typed.

use storeapi::Order;
use url::Url;

use crate::order_mail_text::{clean, money, order_name, order_page, Mail};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum News<'a> {
    Accepted {
        text: Option<&'a str>,
    },
    Rejected {
        text: Option<&'a str>,
    },
    /// `amount` is what store confirmed, `lower` why it is less than the return and its delivery cost.
    Refunded {
        amount: i128,
        currency: &'a str,
        lower: Option<&'a str>,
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
                lower,
            },
            true,
        ) => (
            format!("Zamówienie {number}: pieniądze za zwrot"),
            format!(
                "Zwróciliśmy {} za produkty odesłane z zamówienia {number} ze sklepu {host}.\n",
                money(amount, currency, true)
            ) + &quoted("Kwota jest niższa niż cena produktów z dostawą. Powód:", lower)
                + "\nBank może potrzebować kilku dni, zanim pieniądze będą widoczne na koncie.\n",
        ),
        (
            News::Refunded {
                amount,
                currency,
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
            ) + "\nYour bank may take a few days to show the money on your account.\n",
        ),
    };
    Mail {
        subject,
        body: format!("{told}\n{}", order_page(shop, &order.id, polish)),
    }
}
