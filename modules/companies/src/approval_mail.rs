//! The text of a mail about a request for approval, plain and in the reader's language. It names the company, says what
//! happened and links to the page of the request; it tells no product, amount, note, comment or person. The request may
//! have moved on since, so it sends the reader to see how it stands. `mail` refuses a malformed command with only a
//! metric, so everything here keeps to the limits of [`mailevents`].

use mailtext::clean;
use storeevents::CompanyApprovalState;
use url::Url;

use crate::invite_mail::{Mail, MAX_NAME_BYTES, MAX_SUBJECT_NAME_BYTES};

/// What a mail says of one state of a request, before the name of the company.
struct News {
    subject: &'static str,
    what: &'static str,
    more: &'static str,
}

fn news(state: CompanyApprovalState, polish: bool) -> News {
    let (subject, what, more) = match (state, polish) {
        (CompanyApprovalState::Waiting, true) => (
            "Prośba o zgodę na zamówienie",
            "Kupujący prosi o zgodę na zamówienie dla firmy",
            "Dostajesz tę wiadomość, bo jesteś kierownikiem w tej firmie.",
        ),
        (CompanyApprovalState::Waiting, false) => (
            "An order needs approval",
            "A buyer asks for approval of an order for the company",
            "You get this message because you are a manager of this company.",
        ),
        (CompanyApprovalState::Approved, true) => (
            "Zgoda na zamówienie",
            "Kierownik zgodził się na Twoje zamówienie dla firmy",
            "Zgoda nie składa zamówienia. Złożysz je i opłacisz ze strony prośby, dopóki zgoda jest ważna.",
        ),
        (CompanyApprovalState::Approved, false) => (
            "Your order is approved",
            "A manager approved your order for the company",
            "The approval does not place the order. Place it and pay from the page of the request while the approval is \
             valid.",
        ),
        (CompanyApprovalState::Rejected, true) => (
            "Brak zgody na zamówienie",
            "Kierownik nie zgodził się na Twoje zamówienie dla firmy",
            "Odpowiedź kierownika jest na stronie prośby.",
        ),
        (CompanyApprovalState::Rejected, false) => (
            "Your order is not approved",
            "A manager did not approve your order for the company",
            "The manager's answer is on the page of the request.",
        ),
        (CompanyApprovalState::ChangesWanted, true) => (
            "Zamówienie wymaga zmian",
            "Kierownik prosi o zmiany w Twoim zamówieniu dla firmy",
            "Na stronie prośby zobaczysz, co zmienić, i wyślesz ją jeszcze raz.",
        ),
        (CompanyApprovalState::ChangesWanted, false) => (
            "Your order needs changes",
            "A manager asks for changes to your order for the company",
            "The page of the request says what to change and lets you send it again.",
        ),
    };
    News { subject, what, more }
}

/// The mail about the request `approval_id` of the company `company_id`, named `company`, which came to `state`: to a
/// manager when it waits, else to the buyer. English unless `language` is `pl`.
pub(crate) fn approval_mail(
    shop: &Url,
    language: &str,
    company: &str,
    company_id: &str,
    approval_id: &str,
    state: CompanyApprovalState,
) -> Mail {
    let polish = language == "pl";
    let News { subject, what, more } = news(state, polish);
    let link = shopaddress::page(shop, &format!("account/company/{company_id}/requests/{approval_id}"));
    let host = shop.host_str().unwrap_or_default();
    let name = clean(company, MAX_NAME_BYTES);
    let short = clean(company, MAX_SUBJECT_NAME_BYTES);
    let body = if polish {
        format!(
            "{what} w sklepie {host}:\n{name}\n\n{more}\n\n\
             Od wysłania tej wiadomości mogło się coś zmienić. Zobacz, jak jest teraz:\n{link}\n\n\
             Strona jest dostępna po zalogowaniu na Twoje konto.\n"
        )
    } else {
        format!(
            "{what} at {host}:\n{name}\n\n{more}\n\n\
             Things may have changed since this message was sent. See how it stands now:\n{link}\n\n\
             Sign in to your account to open the page.\n"
        )
    };
    Mail {
        subject: format!("{subject}: {short}"),
        body,
    }
}

#[cfg(test)]
#[path = "approval_mail_tests.rs"]
mod tests;
