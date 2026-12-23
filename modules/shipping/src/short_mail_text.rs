//! The text of the mail that an order is short of stock. Which product is short is not known, so it names none. The page
//! of an older shop has no buttons for the choices, so the text does not promise them.

use storeapi::Order;
use url::Url;

use crate::order_mail_text::{order_name, order_page, Mail};

/// English unless `language` is `pl`.
pub(crate) fn short_mail(shop: &Url, language: Option<&str>, order: &Order) -> Mail {
    let polish = language == Some("pl");
    let number = order_name(order);
    let host = shop.host_str().unwrap_or_default();
    let (subject, news) = if polish {
        (
            format!("Zamówienie {number}: możliwe opóźnienie"),
            format!(
                "Zamówienie {number} ze sklepu {host} może się opóźnić, bo brakuje produktu.\n\n\
                 Możesz:\n\
                 - poczekać, aż będziemy mogli wysłać zamówienie, albo\n\
                 - zrezygnować z całego zamówienia i dostać z powrotem całą zapłaconą kwotę.\n\n\
                 Jeśli strona zamówienia pokazuje ten wybór, wybierz tam. Czekanie możesz zmienić na zwrot pieniędzy, \
                 dopóki zamówienie nie zostanie wysłane. Zwrotu pieniędzy nie da się cofnąć.\n"
            ),
        )
    } else {
        (
            format!("Order {number}: possible delay"),
            format!(
                "Order {number} from {host} may be delayed because a product is short.\n\n\
                 You can:\n\
                 - wait until we can send the order, or\n\
                 - give up the whole order and get back all the money you paid.\n\n\
                 If the page of the order shows this choice, make it there. You can change waiting to the money back \
                 until the order is sent. The money back cannot be undone.\n"
            ),
        )
    };
    Mail {
        subject,
        body: format!("{news}\n{}", order_page(shop, &order.id, polish)),
    }
}

#[cfg(test)]
#[path = "short_mail_text_tests.rs"]
mod tests;
