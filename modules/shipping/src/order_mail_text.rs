//! The texts of the order mails, plain and in the language of the order. `mail` refuses a malformed command with
//! only a metric, so everything here keeps to the limits of [`mailevents`]. Titles, names and numbers come from
//! operators and the ERP: each goes through [`clean`].

use storeapi::{Order, OrderLine, MAX_CART_LINES, MAX_DELIVERY_NAME_BYTES, MAX_TITLE_BYTES};
use url::Url;

use crate::order_mail::MailKind;

/// Byte cap on an order number, an order id, a tracking number and a currency in a mail.
const MAX_CODE_BYTES: usize = 128;

/// A subject and a plain-text body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Mail {
    pub(crate) subject: String,
    pub(crate) body: String,
}

/// `text` on one line, with no character a reader cannot see, cut to `cap` bytes.
pub(crate) fn clean(text: &str, cap: usize) -> String {
    let seen: String = text
        .chars()
        .filter_map(|c| match c {
            c if c.is_control() || c.is_whitespace() => Some(' '),
            c if invisiblechars::is_invisible(c) => None,
            c => Some(c),
        })
        .collect();
    let line = seen.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.len() <= cap {
        return line;
    }
    let mut end = cap.saturating_sub('…'.len_utf8());
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", line[..end].trim_end())
}

fn code(text: &str) -> String {
    clean(text, MAX_CODE_BYTES)
}

/// The page of the order in the shop at `shop`, whose path may lack the trailing slash.
pub(crate) fn order_link(shop: &Url, order_id: &str) -> String {
    let mut link = shop.clone();
    if !link.path().ends_with('/') {
        link.set_path(&format!("{}/", shop.path()));
    }
    link.set_fragment(Some(&format!("/orders/{order_id}")));
    link.to_string()
}

/// How a mail names the order.
pub(crate) fn order_name(order: &Order) -> String {
    code(order.number.as_deref().unwrap_or(&order.id))
}

/// The end of every mail: where the order is, for a reader who may not be its buyer.
pub(crate) fn order_page(shop: &Url, order_id: &str, polish: bool) -> String {
    let link = order_link(shop, order_id);
    if polish {
        format!(
            "Stronę zamówienia otworzysz tutaj:\n{link}\n\n\
             Jeśli zamówienie złożono bez konta, strona otworzy się tylko w przeglądarce, w której je złożono.\n\n\
             Jeśli to nie Twoje zamówienie, zignoruj tę wiadomość.\n"
        )
    } else {
        format!(
            "Open the page of the order here:\n{link}\n\n\
             If the order was made without an account, the page opens only in the browser that ordered.\n\n\
             If this is not your order, ignore this message.\n"
        )
    }
}

/// How many digits of an amount follow the decimal mark: the ISO 4217 minor units the shop's pages use
/// (`UILayout/shop/src/lib/money.ts`).
pub(crate) fn minor_digits(currency: &str) -> u32 {
    match currency {
        "BIF" | "CLP" | "DJF" | "GNF" | "ISK" | "JPY" | "KMF" | "KRW" | "PYG" | "RWF" | "UGX" | "UYI" | "VND"
        | "VUV" | "XAF" | "XOF" | "XPF" => 0,
        "BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => 3,
        "CLF" | "UYW" => 4,
        _ => 2,
    }
}

/// An amount in minor units of `currency`, with a decimal comma in Polish.
pub(crate) fn money(minor: i128, currency: &str, polish: bool) -> String {
    let digits = minor_digits(currency);
    let unit = 10u128.pow(digits);
    let sign = if minor < 0 { "-" } else { "" };
    let abs = minor.unsigned_abs();
    let currency = code(currency);
    if digits == 0 {
        return format!("{sign}{abs} {currency}");
    }
    let mark = if polish { ',' } else { '.' };
    let width = digits as usize;
    format!("{sign}{}{mark}{:0width$} {currency}", abs / unit, abs % unit)
}

fn lines(order: &Order, polish: bool) -> String {
    let amount = |minor: i128| money(minor, &order.currency, polish);
    let line = |l: &OrderLine| {
        let title = clean(&l.title, MAX_TITLE_BYTES);
        let sum = amount(i128::from(l.quantity) * i128::from(l.unit_price));
        let each = amount(i128::from(l.unit_price));
        if polish {
            format!("- {title}, {} szt. po {each}: {sum}\n", l.quantity)
        } else {
            format!("- {title}, {} at {each} each: {sum}\n", l.quantity)
        }
    };
    let mut text: String = order.lines.iter().take(MAX_CART_LINES).map(line).collect();
    let more = order.lines.len().saturating_sub(MAX_CART_LINES);
    if more > 0 {
        text.push_str(&if polish {
            format!("- pozostałe pozycje: {more}\n")
        } else {
            format!("- further lines: {more}\n")
        });
    }
    if let Some(delivery) = &order.delivery {
        let (first, second) = if polish {
            (&delivery.names.pl, &delivery.names.en)
        } else {
            (&delivery.names.en, &delivery.names.pl)
        };
        let name = first.as_deref().or(second.as_deref()).unwrap_or(&delivery.key);
        let name = clean(name, MAX_DELIVERY_NAME_BYTES);
        let label = if polish { "Dostawa" } else { "Delivery" };
        text.push_str(&format!("{label}: {name}, {}\n", amount(i128::from(delivery.price))));
    }
    let label = if polish { "Razem" } else { "Total" };
    text.push_str(&format!("{label}: {}\n", amount(i128::from(order.total))));
    text
}

/// The mail of `kind` about `order`. English unless `language` is `pl`. `tracking` is empty when the parcel has none.
/// Its reader may be a stranger whose address the buyer mistyped, so it names no person and no address.
pub(crate) fn order_mail(kind: MailKind, shop: &Url, language: Option<&str>, order: &Order, tracking: &str) -> Mail {
    let polish = language == Some("pl");
    let number = order_name(order);
    let host = shop.host_str().unwrap_or_default();
    let tracking = code(tracking);
    let total = money(i128::from(order.total), &order.currency, polish);
    let (subject, news) = match (kind, polish) {
        (MailKind::Paid, true) => (
            format!("Zamówienie {number}: mamy Twoją płatność"),
            format!(
                "Otrzymaliśmy płatność za zamówienie {number} w sklepie {host}.\n\n{}",
                lines(order, true)
            ),
        ),
        (MailKind::Paid, false) => (
            format!("Order {number}: payment received"),
            format!(
                "We have received the payment for order {number} at {host}.\n\n{}",
                lines(order, false)
            ),
        ),
        (MailKind::Shipped, true) => (
            format!("Zamówienie {number}: przesyłka wysłana"),
            format!("Zamówienie {number} ze sklepu {host} zostało wysłane.\n")
                + &labelled("Numer przesyłki", &tracking),
        ),
        (MailKind::Shipped, false) => (
            format!("Order {number}: shipped"),
            format!("Order {number} from {host} has been shipped.\n") + &labelled("Tracking number", &tracking),
        ),
        (MailKind::Delivered, true) => (
            format!("Zamówienie {number}: dostarczone"),
            format!("Zamówienie {number} ze sklepu {host} jest oznaczone jako dostarczone.\n"),
        ),
        (MailKind::Delivered, false) => (
            format!("Order {number}: delivered"),
            format!("Order {number} from {host} is marked as delivered.\n"),
        ),
        (MailKind::Refunded, true) => (
            format!("Zamówienie {number}: zwrot pieniędzy"),
            format!(
                "Zwróciliśmy całą kwotę zamówienia {number} ze sklepu {host}: {total}.\n\n\
                 Bank może potrzebować kilku dni, zanim pieniądze będą widoczne na koncie.\n"
            ),
        ),
        (MailKind::Refunded, false) => (
            format!("Order {number}: refunded"),
            format!(
                "We have returned the total of order {number} from {host}: {total}.\n\n\
                 Your bank may take a few days to show the money on your account.\n"
            ),
        ),
    };
    Mail {
        subject,
        body: format!("{news}\n{}", order_page(shop, &order.id, polish)),
    }
}

fn labelled(label: &str, value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    format!("{label}: {value}\n")
}
