//! The mail with the code of a card, and a card the operator gives away: to an account, to whoever reads the mail with its code, or as a code the operator is
//! shown once. The mail is requested in the transaction that makes the card, so there is no card whose code nobody has.
//! Neither a code nor an address is logged or put in an answer other than that one.

use bus::{AnyTx, Bus};
use mailevents::SendRequested;
use mailtext::money;
use sqlx::PgPool;
use url::Url;

use crate::code::Code;
use crate::making::{make_card, Making, NewCard, Origin};

pub(crate) const SHOP_BASE_URL_ENV: &str = "GIFTCARDS_SHOP_BASE_URL";
/// The shop's page where a card is added.
const CARDS_PAGE: &str = "account/gift-cards";

/// Whom a card is for.
pub(crate) enum To<'a> {
    Account(&'a str),
    Mail {
        address: &'a str,
        polish: bool,
        shop: &'a Url,
    },
    ShownCode,
}

pub(crate) struct Issue<'a> {
    pub to: To<'a>,
    /// Names the form, so one form makes one card.
    pub request_id: &'a str,
    pub currency: &'a str,
    pub value: i64,
    pub reason: &'a str,
    pub made_by: &'a str,
}

#[derive(Debug)]
pub(crate) enum Issued {
    /// `code` is there only for [`To::ShownCode`].
    Made {
        card_id: String,
        number: String,
        code: Option<Code>,
    },
    /// The form made its card before; its code is not to be had again.
    Repeated {
        number: String,
    },
    /// The form made another card.
    KeyTaken,
    AccountDeleted,
    /// Gift cards are switched off, so the code of a mail would open nothing.
    Off,
    /// No process takes the mails.
    NobodySends,
}

/// Whom a bought card is for, and what the buyer tells them.
pub(crate) struct Bought<'a> {
    pub name: &'a str,
    pub message: &'a str,
}

/// The buyer's message, every line marked as theirs.
fn marked(message: &str) -> String {
    let lines = message
        .lines()
        .map(|line| format!("> {line}").trim_end().to_owned() + "\n");
    lines.collect()
}

/// The subject and the body of the mail with the code of a card worth `value` in its currency. What the buyer wrote comes
/// after all the shop says of the card.
pub(crate) fn card_mail(
    shop: &Url,
    polish: bool,
    value: (i64, &str),
    code: &Code,
    bought: Option<Bought<'_>>,
) -> (String, String) {
    let (value, code) = (money(value.0.into(), value.1, polish), code.text());
    let link = shopaddress::page(shop, CARDS_PAGE);
    let host = shop.host_str().unwrap_or_default();
    let (greeting, message) = bought.map_or_else(Default::default, |Bought { name, message }| {
        let (hello, from, end) = match polish {
            true => (
                "Dzień dobry",
                "Wiadomość od kupującego",
                "Koniec wiadomości od kupującego",
            ),
            false => ("Hello", "Message from the buyer", "End of the message from the buyer"),
        };
        let message = match message {
            "" => String::new(),
            _ => format!("\n{from}:\n{}{end}.\n", marked(message)),
        };
        (format!("{hello}, {name}!\n\n"), message)
    });
    if polish {
        return (
            format!("Karta podarunkowa na {value}"),
            format!(
                "{greeting}Masz kartę podarunkową do sklepu {host} na {value}.\n\nKod karty:\n{code}\n\n\
                 Dodaj ją do swojego konta tutaj:\n{link}\n\n\
                 Jeśli nie masz konta, najpierw je załóż. Potem zapłacisz kartą przy zamówieniu, także w częściach.\n\n\
                 Kod działa raz i dla każdego, kto go zna, więc nikomu go nie podawaj.\n{message}"
            ),
        );
    }
    (
        format!("A gift card worth {value}"),
        format!(
            "{greeting}You have a gift card for {host} worth {value}.\n\nThe code of the card:\n{code}\n\n\
             Add it to your account here:\n{link}\n\n\
             If you have no account, create one first. Then you can pay with the card at the checkout, also in parts.\n\n\
             The code works once and for anybody who knows it, so do not share it.\n{message}"
        ),
    )
}

pub(crate) async fn issue(pool: &PgPool, bus: &Bus, asked: &Issue<'_>) -> anyhow::Result<Issued> {
    let mut tx = pool.begin().await?;
    if let To::Mail { .. } = asked.to {
        let contract = mailevents::SEND_REQUESTED.contract();
        let (on, sent): (bool, bool) =
            sqlx::query_as("SELECT giftcards.switched_on(), asyncevents.has_subscriber($1, $2)")
                .bind(contract.topic)
                .bind(contract.version as i32)
                .fetch_one(&mut *tx)
                .await?;
        match (on, sent) {
            (false, _) => return Ok(Issued::Off),
            (_, false) => return Ok(Issued::NobodySends),
            _ => {}
        }
    }
    let card = NewCard {
        key: &format!("admin/{}", asked.request_id),
        user_id: match asked.to {
            To::Account(user) => Some(user),
            _ => None,
        },
        origin: Origin::Issued,
        currency: asked.currency,
        value: asked.value,
        reason: Some(asked.reason),
        made_by: Some(asked.made_by),
    };
    let (card_id, code, new) = match make_card(&mut tx, &card).await? {
        Making::Made { card_id, code } => (card_id, code, true),
        Making::Repeated { card_id } => (card_id, None, false),
        Making::KeyTaken => return Ok(Issued::KeyTaken),
        Making::Deleted => return Ok(Issued::AccountDeleted),
    };
    let number: String = sqlx::query_scalar("SELECT number FROM giftcards.cards WHERE id = $1")
        .bind(&card_id)
        .fetch_one(&mut *tx)
        .await?;
    if !new {
        return Ok(Issued::Repeated { number });
    }
    let code = match (&asked.to, code) {
        (To::Mail { address, polish, shop }, Some(code)) => {
            let (subject, body) = card_mail(shop, *polish, (asked.value, asked.currency), &code, None);
            let command = SendRequested {
                idempotency_key: format!("giftcards-issued-{card_id}"),
                to: (*address).to_owned(),
                subject,
                body,
                kind: "gift-card".into(),
            };
            bus.emit_tx(AnyTx::new(&mut *tx), &mailevents::SEND_REQUESTED, &command)
                .await
                .map_err(|e| anyhow::anyhow!("the mail with a gift card was not requested: {e}"))?;
            None
        }
        (_, code) => code,
    };
    tx.commit().await?;
    Ok(Issued::Made { card_id, number, code })
}

#[cfg(test)]
#[path = "issuing_tests.rs"]
pub(crate) mod tests;
