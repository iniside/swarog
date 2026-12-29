//! The texts of the order mails, plain and in the language of the order. `mail` refuses a malformed command with
//! only a metric, so everything here keeps to the limits of [`mailevents`]. Titles, names and numbers come from
//! operators and the ERP: each goes through [`clean`].

use storeapi::{Order, OrderLine, MAX_CART_LINES, MAX_DELIVERY_NAME_BYTES, MAX_TITLE_BYTES};
use url::Url;

pub(crate) use mailtext::{clean, minor_digits, money};

use crate::order_mail::MailKind;
use crate::order_mail_extras::ExtraRows;

/// Byte cap on an order number, an order id and a tracking number in a mail.
const MAX_CODE_BYTES: usize = 128;
/// Byte cap on a product set's name in a mail.
const MAX_SET_NAME_BYTES: usize = 80;

/// A subject and a plain-text body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Mail {
    pub(crate) subject: String,
    pub(crate) body: String,
}

fn code(text: &str) -> String {
    clean(text, MAX_CODE_BYTES)
}

/// How a mail names the order.
pub(crate) fn order_name(order: &Order) -> String {
    code(order.number.as_deref().unwrap_or(&order.id))
}

/// The end of every mail: where the order is, for a reader who may not be its buyer.
pub(crate) fn order_page(shop: &Url, order_id: &str, polish: bool) -> String {
    let link = shopaddress::page(shop, &format!("orders/{order_id}"));
    if polish {
        format!(
            "Stronę zamówienia otworzysz tutaj:\n{link}\n\n\
             Jeśli zamówienie złożono bez konta, strona otworzy się tylko w przeglądarce, w której je złożono, \
             dopóki nikt się tam nie wyloguje ani nie zaloguje na inne konto. Jeśli podczas tej wizyty założono konto, \
             strona otworzy się po zalogowaniu się na nie.\n\n\
             Jeśli to nie Twoje zamówienie, zignoruj tę wiadomość.\n"
        )
    } else {
        format!(
            "Open the page of the order here:\n{link}\n\n\
             If the order was made without an account, the page opens only in the browser that ordered, \
             until someone there signs out or signs in to another account. If an account was created during that visit, \
             the page opens after signing in to it.\n\n\
             If this is not your order, ignore this message.\n"
        )
    }
}

/// A row of the order's lines as the mail writes it.
struct Row<'a> {
    line: &'a OrderLine,
    quantity: i64,
    price: i64,
}

/// The price of a piece before any product set and code.
fn shop_price(line: &OrderLine) -> i64 {
    line.price_before_set.or(line.list_price).unwrap_or(line.unit_price)
}

/// Whether the order can be written at the prices before its sets and code, with rows for what they took off:
/// every line of an order with a code tells its list price, and the rows add up to what was paid.
fn itemised(order: &Order) -> bool {
    // `None` past `i128`: such an order is not itemised.
    let pieces = |price: fn(&OrderLine) -> i64| {
        order.lines.iter().try_fold(0_i128, |sum, l| {
            sum.checked_add(i128::from(l.quantity) * i128::from(price(l)))
        })
    };
    let off: i128 = order
        .sets
        .iter()
        .map(|s| s.taken_off)
        .chain(order.code.as_ref().map(|c| c.taken_off))
        .map(i128::from)
        .sum();
    (order.code.is_none() || order.lines.iter().all(|l| l.list_price.is_some()))
        && pieces(shop_price).and_then(|sum| sum.checked_sub(off)) == pieces(|l| l.unit_price)
}

/// The order's lines, delivery and total. An itemised order is written at the prices before its sets and code, with a
/// row for each set that took something off and one for the code; any other at the prices paid. Either way the rows
/// add up. In an order with sets, neighbouring pieces of a product at one written price and with the same extras are one
/// row again.
fn lines(order: &Order, polish: bool) -> String {
    let amount = |minor: i128| money(minor, &order.currency, polish);
    let itemised = itemised(order);
    let mut rows: Vec<Row> = Vec::new();
    for line in &order.lines {
        let price = if itemised { shop_price(line) } else { line.unit_price };
        match rows.last_mut().filter(|r| {
            !order.sets.is_empty()
                && r.price == price
                && r.line.product_id == line.product_id
                && r.line.title == line.title
                && r.line.extras == line.extras
        }) {
            Some(row) => row.quantity = row.quantity.saturating_add(line.quantity),
            None => rows.push(Row {
                line,
                quantity: line.quantity,
                price,
            }),
        }
    }
    let extras = ExtraRows::new(order, polish);
    let row = |r: &Row| {
        let title = clean(&r.line.title, MAX_TITLE_BYTES);
        let sum = amount(i128::from(r.quantity) * i128::from(r.price));
        let each = amount(i128::from(r.price));
        if polish {
            format!("- {title}, {} szt. po {each}: {sum}\n", r.quantity) + &extras.under(r.line, r.quantity)
        } else {
            format!("- {title}, {} at {each} each: {sum}\n", r.quantity) + &extras.under(r.line, r.quantity)
        }
    };
    let mut text: String = rows.iter().take(MAX_CART_LINES).map(row).collect();
    let more = rows.len().saturating_sub(MAX_CART_LINES);
    if more > 0 {
        text.push_str(&if polish {
            format!("- pozostałe pozycje: {more}\n")
        } else {
            format!("- further lines: {more}\n")
        });
    }
    text.push_str(&extras.sum());
    if itemised {
        for set in order.sets.iter().filter(|s| s.taken_off > 0) {
            let label = if polish { "Rabat za zestaw:" } else { "Set discount:" };
            let (first, second) = if polish {
                (&set.name.pl, &set.name.en)
            } else {
                (&set.name.en, &set.name.pl)
            };
            let name = first.as_deref().or(second.as_deref()).unwrap_or(&set.id);
            let name = clean(name, MAX_SET_NAME_BYTES);
            let off = amount(-i128::from(set.taken_off));
            text.push_str(&format!("{label} {name}: {off}\n"));
        }
        if let Some(discount) = &order.code {
            let label = if polish { "Rabat" } else { "Discount" };
            let off = amount(-i128::from(discount.taken_off));
            text.push_str(&format!("{label} {}: {off}\n", code(&discount.code)));
        }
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
    let on_card = order.card.as_ref().and_then(|card| card.amount).map(i128::from);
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
                "Zwróciliśmy całą kwotę zamówienia {number} ze sklepu {host}: {total}.\n{}",
                refunded_to(i128::from(order.total), on_card, &order.currency, true)
            ),
        ),
        (MailKind::Refunded, false) => (
            format!("Order {number}: refunded"),
            format!(
                "We have returned the total of order {number} from {host}: {total}.\n{}",
                refunded_to(i128::from(order.total), on_card, &order.currency, false)
            ),
        ),
    };
    Mail {
        subject,
        body: format!("{news}\n{}", order_page(shop, &order.id, polish)),
    }
}

/// Where a refund of `amount` goes, `on_card` of it to the gift card, and that a bank takes its time.
pub(crate) fn refunded_to(amount: i128, on_card: Option<i128>, currency: &str, polish: bool) -> String {
    let on_card = on_card.unwrap_or(0).clamp(0, amount.max(0));
    if on_card > 0 && on_card == amount {
        return if polish {
            "\nCała ta kwota wraca na Twoją kartę podarunkową.\n".to_owned()
        } else {
            "\nAll of it goes back to your gift card.\n".to_owned()
        };
    }
    let split = if on_card == 0 {
        String::new()
    } else {
        let card = money(on_card, currency, polish);
        let rest = money(amount - on_card, currency, polish);
        if polish {
            format!("\nZ tej kwoty {card} wraca na Twoją kartę podarunkową, a {rest} na użytą metodę płatności.\n")
        } else {
            format!("\nOf it, {card} goes back to your gift card and {rest} to the payment method you used.\n")
        }
    };
    let bank = if polish {
        "Bank może potrzebować kilku dni, zanim pieniądze będą widoczne na koncie."
    } else {
        "Your bank may take a few days to show the money on your account."
    };
    format!("{split}\n{bank}\n")
}

fn labelled(label: &str, value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    format!("{label}: {value}\n")
}
