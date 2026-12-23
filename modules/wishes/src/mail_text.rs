//! The text of an alert mail, plain and in the reader's language. It says what is true of the product when it is
//! written and names no earlier price and no reduction. `mail` refuses a malformed command with only a metric, so
//! everything here keeps to the limits of [`mailevents`]. The title comes from an operator or the ERP.

use mailtext::{clean, money};
use storeapi::ProductCheck;
use url::Url;
use wishesapi::AlertKind;

/// Leaves room in a subject for the words beside it.
const MAX_SUBJECT_TITLE_BYTES: usize = 140;
const MAX_TITLE_BYTES: usize = 500;

/// A subject and a plain-text body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Mail {
    pub(crate) subject: String,
    pub(crate) body: String,
}

/// The mail of an alert of `kind` about `product` as store has it now. English unless `language` is `pl`.
pub(crate) fn alert_mail(
    kind: AlertKind,
    shop: &Url,
    language: &str,
    product: &ProductCheck,
    stop_token: &str,
) -> Mail {
    let polish = language == "pl";
    let host = shop.host_str().unwrap_or_default();
    let title = clean(&product.title, MAX_TITLE_BYTES);
    let short = clean(&product.title, MAX_SUBJECT_TITLE_BYTES);
    let price = money(i128::from(product.price), &product.currency, polish);
    let page = shopaddress::page(shop, &format!("product/{}", product.product_id));
    let stop = shopaddress::page(shop, &format!("stop-alerts?token={stop_token}"));
    let (subject, news) = match (kind, polish) {
        (AlertKind::Stock, true) => (
            format!("Znów w sprzedaży: {short}"),
            format!("Produkt, na który czekasz w sklepie {host}, można znów kupić:\n{title}"),
        ),
        (AlertKind::Stock, false) => (
            format!("Available again: {short}"),
            format!("The product you are waiting for at {host} can be bought again:\n{title}"),
        ),
        (AlertKind::Price, true) => (
            format!("Cena, na którą czekasz: {short}"),
            format!("Produkt ze sklepu {host} ma cenę, na którą czekasz:\n{title}"),
        ),
        (AlertKind::Price, false) => (
            format!("The price you are waiting for: {short}"),
            format!("A product at {host} has the price you are waiting for:\n{title}"),
        ),
    };
    let rest = if polish {
        format!(
            "Cena w chwili wysłania tej wiadomości: {price}, do wyczerpania zapasów.\n\n\
             Strona produktu:\n{page}\n\n\
             Wysyłamy tę wiadomość raz, na Twoją prośbę. Pozostałe powiadomienia o produktach wyłączysz tutaj:\n{stop}\n\n\
             Link działa przez 365 dni.\n"
        )
    } else {
        format!(
            "Price when this message was sent: {price}, while stock lasts.\n\n\
             The page of the product:\n{page}\n\n\
             We send this message once, because you asked for it. Stop your other product alerts here:\n{stop}\n\n\
             The link works for 365 days.\n"
        )
    };
    Mail {
        subject,
        body: format!("{news}\n\n{rest}"),
    }
}

#[cfg(test)]
#[path = "mail_text_tests.rs"]
mod tests;
