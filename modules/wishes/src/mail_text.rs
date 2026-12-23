//! The text of an alert mail, plain and in the reader's language. It says what is true of the product when it is
//! written and names no earlier price and no reduction. `mail` refuses a malformed command with only a metric, so
//! everything here keeps to the limits of [`mailevents`]. Names and titles come from an operator or the ERP.

use mailtext::{clean, money};
use storeapi::{FamilyView, LocalText, ProductCheck};
use url::Url;
use wishesapi::AlertKind;

/// The name the product's page shows in the reader's language, with what tells its variant apart. Without one in that
/// language, or without `family`, the title, which names the variant itself.
fn product_name(polish: bool, product: &ProductCheck, family: Option<&FamilyView>) -> String {
    family
        .and_then(|family| page_name(polish, product, family))
        .unwrap_or_else(|| product.title.clone())
}

fn page_name(polish: bool, product: &ProductCheck, family: &FamilyView) -> Option<String> {
    let id = &product.product_id;
    let variant = family
        .variants
        .iter()
        .find(|v| v.product.product.id.eq_ignore_ascii_case(id))?;
    let name = if polish { &family.names.pl } else { &family.names.en }.as_deref()?;
    let values = variant.axes.iter();
    let values: Vec<&str> = values
        .map(|a| label(&a.value_label, polish).unwrap_or(&a.value))
        .collect();
    Some(if !values.is_empty() {
        format!("{name} ({})", values.join(", "))
    } else if family.id.eq_ignore_ascii_case(id) {
        name.to_owned()
    } else {
        // Variants of a group without axes are told apart by their titles only.
        format!("{name} ({})", product.title)
    })
}

/// A variant's label as the page shows it: the reader's language, else the other one.
fn label(text: &LocalText, polish: bool) -> Option<&str> {
    let (first, second) = if polish {
        (&text.pl, &text.en)
    } else {
        (&text.en, &text.pl)
    };
    first.as_deref().or(second.as_deref())
}

/// Leaves room in a subject for the words beside it.
const MAX_SUBJECT_TITLE_BYTES: usize = 140;
const MAX_TITLE_BYTES: usize = 500;

/// A subject and a plain-text body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Mail {
    pub(crate) subject: String,
    pub(crate) body: String,
}

/// The mail of an alert of `kind` about `product` as store has it now, `family` being the one it is sold in. English unless `language` is `pl`.
pub(crate) fn alert_mail(
    kind: AlertKind,
    shop: &Url,
    language: &str,
    product: &ProductCheck,
    family: Option<&FamilyView>,
    stop_token: &str,
) -> Mail {
    let polish = language == "pl";
    let host = shop.host_str().unwrap_or_default();
    let name = product_name(polish, product, family);
    let title = clean(&name, MAX_TITLE_BYTES);
    let short = clean(&name, MAX_SUBJECT_TITLE_BYTES);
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
