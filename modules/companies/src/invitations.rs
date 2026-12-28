//! The invitations of a company: a manager makes, lists and withdraws them.
//!
//! Nothing here asks `accounts` about the address, so no answer tells whether it has an account. When the address had
//! its mails of the day the manager gets the usual answer too, and the quotas of the company and the installation count
//! that invitation like any other. No address and no token is logged.

use std::sync::OnceLock;

use base64::Engine as _;
use bus::AnyTx;
use companiesapi::{
    CompanyInvitations, CompanyRole, Invitation, MailLanguage, OrderLimit, INVITATIONS_OFF, INVITATION_MAILS_SPENT,
    MAX_INVITED_EMAIL_BYTES, MAX_PEOPLE_PER_COMPANY, MAX_PERSON_NAME_BYTES, NO_INVITATION,
};
use mailevents::SendRequested;
use opsapi::Error;
use prometheus::IntCounter;
use rand::RngCore as _;
use sha2::{Digest as _, Sha256};

use crate::invite_mail::{invitation_mail, SHOP_BASE_URL_ENV};
use crate::manager::{check_limit, role_text};
use crate::operator::required;
use crate::people::{no_company, role};
use crate::reads::LimitRow;
use crate::service::{internal, uuid_key, Service};

pub(crate) const INVITATION_DAYS: i32 = 7;
/// How many invitations one company makes in a day.
pub(crate) const COMPANY_MAILS_PER_DAY: i32 = 20;
/// How many invitations one address is mailed in a day, from every company together.
pub(crate) const ADDRESS_MAILS_PER_DAY: i32 = 3;

const OPEN_SQL: &str = "\
SELECT i.id, i.name, i.email, i.role, i.limit_amount, i.limit_currency, i.invited_by, \
       to_char(i.invited_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS invited_at, \
       to_char(i.expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS expires_at \
  FROM companies.open_invitations() i \
 WHERE i.company_id = $1 AND (SELECT companies.manages($1, $2)) \
 ORDER BY i.invited_at, i.id";

const INVITE_SQL: &str = "\
SELECT outcome, company_name, invitation_id, \
       to_char(made_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS invited_at, \
       to_char(runs_out_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS expires_at \
  FROM companies.invite($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)";

const COUNT_SQL: &str = "\
SELECT companies.count_mail('installation', $1, interval '1 hour'), asyncevents.has_subscriber($2, $3)";

#[derive(sqlx::FromRow)]
struct InvitationRow {
    id: String,
    name: String,
    email: String,
    role: String,
    #[sqlx(flatten)]
    limit: LimitRow,
    invited_by: String,
    invited_at: String,
    expires_at: String,
}

#[derive(sqlx::FromRow)]
struct InvitedRow {
    outcome: String,
    company_name: Option<String>,
    invitation_id: Option<String>,
    invited_at: Option<String>,
    expires_at: Option<String>,
}

/// Who is invited, as the manager typed it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Asked {
    pub(crate) name: Option<String>,
    pub(crate) email: Option<String>,
    pub(crate) role: Option<CompanyRole>,
    pub(crate) order_limit: Option<OrderLimit>,
    pub(crate) language: Option<MailLanguage>,
}

/// [`Asked`] by the rules, the address as it is stored.
struct Checked {
    name: String,
    email: String,
    role: CompanyRole,
    limit: Option<OrderLimit>,
}

fn check(asked: Asked) -> Result<Checked, Error> {
    let name = required("name", &asked.name.unwrap_or_default(), MAX_PERSON_NAME_BYTES)?;
    let email = required("email", &asked.email.unwrap_or_default(), MAX_INVITED_EMAIL_BYTES)?;
    let email = emailaddress::normalize(&email);
    if !emailaddress::is_email(&email) {
        return Err(Error::invalid("email must be one email address"));
    }
    let role = asked.role.ok_or_else(|| Error::invalid("role is required"))?;
    if let Some(limit) = &asked.order_limit {
        if role != CompanyRole::Buyer {
            return Err(Error::invalid("order_limit is only for a buyer"));
        }
        check_limit(limit)?;
    }
    Ok(Checked {
        name,
        email,
        role,
        limit: asked.order_limit,
    })
}

pub(crate) fn no_invitation() -> Error {
    Error::not_found(format!("{NO_INVITATION}: the company has no such open invitation"))
}

/// The length of [`new_token`].
pub(crate) const TOKEN_BYTES: usize = 43;

fn new_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// The stored form of a token.
pub(crate) fn token_digest(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

pub(crate) fn counter(cell: &'static OnceLock<IntCounter>, name: &str, help: &str) -> &'static IntCounter {
    cell.get_or_init(|| {
        let c = IntCounter::new(name, help).expect("valid companies mail counter");
        let _ = metrics::register(Box::new(c.clone()));
        c
    })
}

fn withheld_mails() -> &'static IntCounter {
    static C: OnceLock<IntCounter> = OnceLock::new();
    counter(
        &C,
        "companies_invitation_mail_withheld_total",
        "Invitations not mailed because their address had its mails of the day.",
    )
}

fn limited_mails() -> &'static IntCounter {
    static C: OnceLock<IntCounter> = OnceLock::new();
    counter(
        &C,
        "companies_invitation_mail_limited_total",
        "Invitations refused because the hourly limit of the installation was used up.",
    )
}

fn unread_mails() -> &'static IntCounter {
    static C: OnceLock<IntCounter> = OnceLock::new();
    counter(
        &C,
        "companies_invitation_mail_unread_total",
        "Invitations mailed while no module consumes mail.send_requested.",
    )
}

impl Service {
    pub(crate) async fn read_invitations(&self, by: &str, company_id: &str) -> Result<CompanyInvitations, Error> {
        let company = uuid_key(company_id).ok_or_else(no_company)?;
        let rows: Vec<InvitationRow> = sqlx::query_as(OPEN_SQL)
            .bind(&company)
            .bind(by)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        // No row is also the answer to somebody who is no manager.
        if rows.is_empty() && self.find_role(by, &company).await? != Some(CompanyRole::Manager) {
            return Err(self.refusal("not manager", &company, Some(by)).await);
        }
        let items = rows.into_iter().map(|row| {
            Ok(Invitation {
                role: role(&row.role)?,
                id: row.id,
                name: row.name,
                email: row.email,
                order_limit: row.limit.limit(),
                invited_by: row.invited_by,
                invited_at: row.invited_at,
                expires_at: row.expires_at,
            })
        });
        Ok(CompanyInvitations {
            items: items.collect::<Result<_, Error>>()?,
            can_invite: self.inviting.shop.is_some(),
        })
    }

    pub(crate) async fn invite(&self, by: &str, company_id: &str, asked: Asked) -> Result<Invitation, Error> {
        let language = asked.language.unwrap_or_default();
        let person = check(asked)?;
        let company = uuid_key(company_id).ok_or_else(no_company)?;
        let shop = self.inviting.shop.as_ref().ok_or_else(|| {
            Error::conflict(format!(
                "{INVITATIONS_OFF}: this installation does not know the address of its shop"
            ))
        })?;
        let token = new_token();
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let made: InvitedRow = sqlx::query_as(INVITE_SQL)
            .bind(&company)
            .bind(by)
            .bind(&person.email)
            .bind(&person.name)
            .bind(role_text(person.role))
            .bind(person.limit.as_ref().map(|limit| limit.amount))
            .bind(person.limit.as_ref().map(|limit| limit.currency.as_str()))
            .bind(token_digest(&token))
            .bind(INVITATION_DAYS)
            .bind(MAX_PEOPLE_PER_COMPANY)
            .bind(COMPANY_MAILS_PER_DAY)
            .bind(ADDRESS_MAILS_PER_DAY)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        let (Some(company_name), Some(id), Some(invited_at), Some(expires_at)) =
            (made.company_name, made.invitation_id, made.invited_at, made.expires_at)
        else {
            tx.rollback().await.map_err(internal)?;
            return Err(self.refusal(&made.outcome, &company, Some(by)).await);
        };
        let mailed = made.outcome == "invited";
        if mailed {
            let mail = invitation_mail(shop, language, &company_name, person.role, &token);
            let command = SendRequested {
                idempotency_key: format!("companies-invitation-{}", new_token()),
                to: person.email.clone(),
                subject: mail.subject,
                body: mail.body,
                kind: "company-invitation".into(),
            };
            self.bus()?
                .emit_tx(AnyTx::new(&mut *tx), &mailevents::SEND_REQUESTED, &command)
                .await
                .map_err(internal)?;
        }
        // Every invitation takes this row, so it is locked when only the commit is left.
        let contract = mailevents::SEND_REQUESTED.contract();
        let (counted, mail_is_read): (bool, bool) = sqlx::query_as(COUNT_SQL)
            .bind(self.inviting.per_hour)
            .bind(contract.topic)
            .bind(contract.version as i32)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        if !counted {
            tx.rollback().await.map_err(internal)?;
            limited_mails().inc();
            tracing::warn!(
                per_hour = self.inviting.per_hour,
                "companies: this installation's hourly limit of invitations is used up"
            );
            return Err(Error::conflict(format!(
                "{INVITATION_MAILS_SPENT}: this installation sends no more invitations in this hour"
            )));
        }
        tx.commit().await.map_err(internal)?;
        if !mailed {
            withheld_mails().inc();
        } else if !mail_is_read {
            unread_mails().inc();
            tracing::error!(
                "{SHOP_BASE_URL_ENV} is set but no module consumes mail.send_requested, so invitations are never \
                 sent: add the mail module (mail-svc in a split) or unset {SHOP_BASE_URL_ENV}"
            );
        }
        Ok(Invitation {
            id,
            name: person.name,
            email: person.email,
            role: person.role,
            order_limit: person.limit,
            invited_by: by.to_owned(),
            invited_at,
            expires_at,
        })
    }

    pub(crate) async fn withdraw(&self, by: &str, company_id: &str, invitation_id: &str) -> Result<(), Error> {
        let company = uuid_key(company_id).ok_or_else(no_company)?;
        let invitation = uuid_key(invitation_id).ok_or_else(no_invitation)?;
        let outcome: String = sqlx::query_scalar("SELECT companies.withdraw_invitation($1, $2, $3)")
            .bind(&company)
            .bind(invitation)
            .bind(by)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        match outcome.as_str() {
            "withdrawn" => Ok(()),
            refused => Err(self.refusal(refused, &company, Some(by)).await),
        }
    }
}

#[cfg(test)]
#[path = "invitations_tests.rs"]
mod tests;
