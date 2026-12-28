//! The mail of an invitation, plain and in the language the manager uses, and the settings that turn invitations on.
//!
//! It carries nothing the manager typed. `mail` refuses a malformed command with only a metric, so everything here
//! keeps to the limits of [`mailevents`]; the name of the company comes from the operator.

use companiesapi::{CompanyRole, MailLanguage};
use mailtext::clean;
use url::Url;

use crate::invitations::INVITATION_DAYS;

pub(crate) const SHOP_BASE_URL_ENV: &str = "COMPANIES_SHOP_BASE_URL";
const MAILS_PER_HOUR_ENV: &str = "COMPANIES_INVITATION_MAILS_PER_HOUR";

pub(crate) const DEFAULT_MAILS_PER_HOUR: i32 = 100;

/// Leaves room in a subject for the words beside it.
pub(crate) const MAX_SUBJECT_NAME_BYTES: usize = 140;
pub(crate) const MAX_NAME_BYTES: usize = 500;

/// The shop the invitations link to, without which none is made, and how many of them the whole installation mails in
/// an hour.
#[derive(Clone, Debug)]
pub(crate) struct Inviting {
    pub(crate) shop: Option<Url>,
    pub(crate) per_hour: i32,
}

impl Default for Inviting {
    fn default() -> Inviting {
        Inviting {
            shop: None,
            per_hour: DEFAULT_MAILS_PER_HOUR,
        }
    }
}

impl Inviting {
    pub(crate) fn from_env() -> anyhow::Result<Inviting> {
        let per_hour = mails_per_hour(MAILS_PER_HOUR_ENV)?;
        let shop = shopaddress::from_env(SHOP_BASE_URL_ENV).map_err(anyhow::Error::msg)?;
        Ok(Inviting { shop, per_hour })
    }
}

/// The hourly limit of the installation in the variable `key`.
pub(crate) fn mails_per_hour(key: &str) -> anyhow::Result<i32> {
    match std::env::var(key) {
        Ok(raw) => parse_mails_per_hour(key, &raw),
        Err(std::env::VarError::NotPresent) => Ok(DEFAULT_MAILS_PER_HOUR),
        Err(std::env::VarError::NotUnicode(_)) => anyhow::bail!("invalid {key}: not UTF-8"),
    }
}

fn parse_mails_per_hour(key: &str, raw: &str) -> anyhow::Result<i32> {
    match raw.trim() {
        "" => Ok(DEFAULT_MAILS_PER_HOUR),
        raw => raw
            .parse()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| anyhow::anyhow!("invalid {key} {raw:?}: must be a whole number from 1 to {}", i32::MAX)),
    }
}

/// A subject and a plain-text body.
#[derive(Debug)]
pub(crate) struct Mail {
    pub(crate) subject: String,
    pub(crate) body: String,
}

fn role_name(role: CompanyRole, language: MailLanguage) -> &'static str {
    match (language, role) {
        (MailLanguage::Pl, CompanyRole::Manager) => "kierownik",
        (MailLanguage::Pl, CompanyRole::Buyer) => "kupujący",
        (MailLanguage::Pl, CompanyRole::Accountant) => "księgowość",
        (MailLanguage::En, CompanyRole::Manager) => "manager",
        (MailLanguage::En, CompanyRole::Buyer) => "buyer",
        (MailLanguage::En, CompanyRole::Accountant) => "accountant",
    }
}

/// The mail that invites its reader to `company` as `role`. The reader may be a stranger, so it claims no account.
pub(crate) fn invitation_mail(
    shop: &Url,
    language: MailLanguage,
    company: &str,
    role: CompanyRole,
    token: &str,
) -> Mail {
    let link = shopaddress::page(shop, &format!("invitation?token={token}"));
    let host = shop.host_str().unwrap_or_default();
    let name = clean(company, MAX_NAME_BYTES);
    let short = clean(company, MAX_SUBJECT_NAME_BYTES);
    let role = role_name(role, language);
    let (subject, body) = match language {
        MailLanguage::Pl => (
            format!("Zaproszenie do firmy: {short}"),
            format!(
                "Zapraszamy Cię do firmy w sklepie {host}:\n{name}\n\n\
                 Twoja rola: {role}.\n\n\
                 Otwórz zaproszenie tutaj:\n{link}\n\n\
                 Żeby je przyjąć, zaloguj się na konto z tym adresem e-mail. Jeśli nie masz konta, załóż je na ten \
                 adres i potwierdź go linkiem z osobnej wiadomości, a potem otwórz zaproszenie jeszcze raz.\n\n\
                 Link działa przez {INVITATION_DAYS} dni i tylko raz. Nowsza wiadomość unieważnia ten link.\n\n\
                 Jeśli nie znasz tej firmy, zignoruj tę wiadomość.\n"
            ),
        ),
        MailLanguage::En => (
            format!("Invitation to the company: {short}"),
            format!(
                "You are invited to a company at {host}:\n{name}\n\n\
                 Your role: {role}.\n\n\
                 Open the invitation here:\n{link}\n\n\
                 To accept it, sign in to an account with this email address. If you have no account, create one with \
                 this address and confirm it with the link from a separate message, then open the invitation again.\n\n\
                 The link works for {INVITATION_DAYS} days and only once. A newer message replaces it.\n\n\
                 If you do not know this company, ignore this message.\n"
            ),
        ),
    };
    Mail { subject, body }
}

#[cfg(test)]
#[path = "invite_mail_tests.rs"]
mod tests;
