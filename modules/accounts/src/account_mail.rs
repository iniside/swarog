//! The mails accounts writes, as commands for the `mail` module. It refuses a malformed command with only a
//! metric, so everything here must keep to the limits of [`mailevents`].

use std::sync::OnceLock;

use bus::AnyTx;
use mailevents::SendRequested;
use opsapi::Error;
use prometheus::IntCounter;
use url::Url;

use crate::service_customer::is_email;
use crate::store::one_time::{Admitted, Purpose};
use crate::{internal, store, Service};

/// A subject and a plain-text body in the reader's language.
pub(crate) struct Mail {
    pub(crate) kind: &'static str,
    pub(crate) subject: String,
    pub(crate) body: String,
}

/// The page of the shop that spends `token`: a hash route, so the token is in the fragment and reaches no
/// server log and no referrer.
pub(crate) fn shop_link(shop: &Url, page: &str, token: &str) -> String {
    let mut link = shop.clone();
    link.set_fragment(Some(&format!("/{page}?token={token}")));
    link.to_string()
}

/// English unless `language` is `pl`: a profile that never set one reads the shop's default language.
pub(crate) fn reset_mail(shop: &Url, language: &str, token: &str) -> Mail {
    let link = shop_link(shop, "reset", token);
    let host = shop.host_str().unwrap_or_default();
    let minutes = Purpose::PasswordReset.ttl_minutes();
    let (subject, body) = match language {
        "pl" => (
            "Nowe hasło do sklepu",
            format!(
                "Dostaliśmy prośbę o nowe hasło do konta w sklepie {host} dla tego adresu e-mail.\n\n\
                 Ustaw nowe hasło tutaj:\n{link}\n\n\
                 Link działa przez {minutes} minut i tylko raz. Nowsza wiadomość unieważnia ten link.\n\n\
                 Jeśli to nie Twoja prośba, zignoruj tę wiadomość: hasło się nie zmieniło.\n"
            ),
        ),
        _ => (
            "Reset your shop password",
            format!(
                "We were asked for a new password for the account at {host} with this email address.\n\n\
                 Set a new password here:\n{link}\n\n\
                 The link works for {minutes} minutes and only once. A newer message replaces it.\n\n\
                 If you did not ask for this, ignore this message: your password has not changed.\n"
            ),
        ),
    };
    Mail {
        kind: "password-reset",
        subject: subject.to_string(),
        body,
    }
}

/// Its reader may be a stranger whose address a customer mistyped, so it claims no account. English unless
/// `language` is `pl`.
pub(crate) fn verification_mail(shop: &Url, language: &str, token: &str) -> Mail {
    let link = shop_link(shop, "verify", token);
    let host = shop.host_str().unwrap_or_default();
    let hours = Purpose::EmailVerification.ttl_minutes() / 60;
    let (subject, body) = match language {
        "pl" => (
            "Potwierdź adres e-mail",
            format!(
                "Ktoś podał ten adres e-mail w sklepie {host}. Jeśli to Ty, potwierdź go tutaj:\n{link}\n\n\
                 Link działa przez {hours} godziny i tylko raz. Nowsza wiadomość albo zmiana hasła lub adresu \
                 unieważnia ten link; w profilu możesz poprosić o nowy.\n\n\
                 Jeśli to nie Ty, zignoruj tę wiadomość: bez tego linku adres nie zostanie potwierdzony.\n"
            ),
        ),
        _ => (
            "Confirm your email address",
            format!(
                "Someone gave this email address at {host}. If it was you, confirm it here:\n{link}\n\n\
                 The link works for {hours} hours and only once. A newer message, or a change of the password or \
                 the address, ends it; you can ask for a new one in your profile.\n\n\
                 If it was not you, ignore this message: without the link the address is not confirmed.\n"
            ),
        ),
    };
    Mail {
        kind: "email-verification",
        subject: subject.to_string(),
        body,
    }
}

/// Whether `mail` takes `email`, already normalised, as a recipient: [`is_email`] and the length limits and
/// characters of RFC 5321 and 5322.
pub(crate) fn mailable(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    is_email(email)
        && email.len() <= mailevents::MAX_ADDRESS_BYTES
        && local.len() <= 64
        && local
            .chars()
            .all(|c| c.is_alphanumeric() || ".!#$%&'*+-/=?^_`{|}~".contains(c))
        && domain.len() <= 253
        && domain.split('.').all(|label| label.len() <= 63)
        && (domain.is_ascii() || maps_to_host_name(domain))
}

/// Whether an internationalised `domain` maps to an ASCII host name: some characters map to a space, a comma
/// or the digits of an IP address, which `mail` refuses.
fn maps_to_host_name(domain: &str) -> bool {
    let Ok(url::Host::Domain(ascii)) = url::Host::parse(domain) else {
        return false;
    };
    ascii.split('.').all(|label| label.len() <= 63)
        && ascii.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
}

/// Mails written while no module subscribes to the command: nothing will send them.
pub(crate) fn unread_mails() -> &'static IntCounter {
    static C: OnceLock<IntCounter> = OnceLock::new();
    C.get_or_init(|| {
        let c = IntCounter::new(
            "accounts_mail_unread_total",
            "Requests for an account mail made while no module consumes mail.send_requested.",
        )
        .expect("valid accounts mail counter");
        let _ = metrics::register(Box::new(c.clone()));
        c
    })
}

/// Verification mails not sent because of the deployment's own limit.
pub(crate) fn limited_verification_mails() -> &'static IntCounter {
    static C: OnceLock<IntCounter> = OnceLock::new();
    C.get_or_init(|| {
        let c = IntCounter::new(
            "accounts_verification_mail_limited_total",
            "Verification mails not sent because the deployment's hourly limit was used up.",
        )
        .expect("valid accounts mail counter");
        let _ = metrics::register(Box::new(c.clone()));
        c
    })
}

impl Admitted {
    /// Tells the operator when the shop's settings are on in a deployment without the `mail` module.
    pub(crate) fn report_if_unread(&self) {
        if self.mail_is_read {
            return;
        }
        unread_mails().inc();
        tracing::error!(
            "ACCOUNTS_SHOP_* is set but no module consumes mail.send_requested, so password reset and \
             verification mails are never sent: add the mail module (mail-svc in a split) or unset ACCOUNTS_SHOP_*"
        );
    }
}

impl Service {
    /// Appends the command to send `mail` to `to`, a [`mailable`] address, on the caller's transaction.
    pub(crate) async fn send_mail_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        to: &str,
        mail: Mail,
    ) -> Result<(), Error> {
        let command = SendRequested {
            idempotency_key: format!("accounts-{}-{}", mail.kind, store::new_token()),
            to: to.to_string(),
            subject: mail.subject,
            body: mail.body,
            kind: mail.kind.to_string(),
        };
        self.bus
            .emit_tx(AnyTx::new(&mut **tx), &mailevents::SEND_REQUESTED, &command)
            .await
            .map_err(internal)
    }
}
