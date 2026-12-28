//! The invited side of an invitation: what it is for, and accepting it.
//!
//! The token comes in the body of a request, since a path is logged, and is looked up by its digest. An invitation that
//! lets nobody in is told alike whatever the reason. `accounts` is asked for the caller's email before the database is,
//! so no connection waits for it. No token and no address is logged.

use std::time::Duration;

use accountsapi::UserContact;
use companiesapi::{
    AcceptedInvitation, OfferedInvitation, COMPANY_FULL, EMAIL_NOT_VERIFIED, MAX_COMPANIES_PER_BUYER,
    MAX_PEOPLE_PER_COMPANY, NO_INVITATION, OTHER_EMAIL_INVITED, TOO_MANY_COMPANIES,
};
use opsapi::Error;

use crate::invitations::{token_digest, TOKEN_BYTES};
use crate::people::role;
use crate::service::{internal, uuid_key, Service};

const ACCOUNTS_DEADLINE: Duration = Duration::from_secs(8);

const LOOK_SQL: &str = "\
SELECT c.name, i.role, to_char(i.expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') \
  FROM companies.open_invitations() i JOIN companies.companies c ON c.id = i.company_id \
 WHERE i.token_digest = $1 AND companies.manages(i.company_id, i.invited_by)";

const ACCEPT_SQL: &str = "\
SELECT outcome, in_company, in_name, in_role FROM companies.accept_invitation($1, $2, $3, $4, $5)";

#[derive(sqlx::FromRow)]
struct AcceptedRow {
    outcome: String,
    in_company: Option<String>,
    in_name: Option<String>,
    in_role: Option<String>,
}

fn dead_invitation() -> Error {
    Error::not_found(format!(
        "{NO_INVITATION}: this invitation was used, replaced or withdrawn, or it ran out"
    ))
}

fn no_verified_email() -> Error {
    Error::forbidden(format!(
        "{EMAIL_NOT_VERIFIED}: verify the email address of the account first"
    ))
}

/// The digest of a text that has the shape of a token.
fn digest(token: &str) -> Result<Vec<u8>, Error> {
    let shaped = token.len() == TOKEN_BYTES
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !shaped {
        return Err(dead_invitation());
    }
    Ok(token_digest(token))
}

impl Service {
    pub(crate) async fn look(&self, token: &str) -> Result<OfferedInvitation, Error> {
        let row: Option<(String, String, String)> = sqlx::query_as(LOOK_SQL)
            .bind(digest(token)?)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        let (company_name, offered, expires_at) = row.ok_or_else(dead_invitation)?;
        Ok(OfferedInvitation {
            company_name,
            role: role(&offered)?,
            expires_at,
        })
    }

    pub(crate) async fn accept(&self, user_id: &str, token: &str) -> Result<AcceptedInvitation, Error> {
        let digest = digest(token)?;
        let user = uuid_key(user_id).ok_or_else(|| Error::invalid("the caller's id is no account id"))?;
        let email = self.verified_email(&user).await?;
        let row: AcceptedRow = sqlx::query_as(ACCEPT_SQL)
            .bind(digest)
            .bind(&user)
            .bind(email)
            .bind(MAX_COMPANIES_PER_BUYER)
            .bind(MAX_PEOPLE_PER_COMPANY)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        match (row.outcome.as_str(), row.in_company, row.in_name, row.in_role) {
            (outcome @ ("added" | "there"), Some(company_id), Some(company_name), Some(now)) => {
                Ok(AcceptedInvitation {
                    company_id,
                    company_name,
                    role: role(&now)?,
                    joined: outcome == "added",
                })
            }
            ("no invitation", ..) => Err(dead_invitation()),
            // A deleted account has no email either.
            ("no verified email" | "purged", ..) => Err(no_verified_email()),
            ("another email", ..) => Err(Error::forbidden(format!(
                "{OTHER_EMAIL_INVITED}: the invitation is for another email address than that of the account"
            ))),
            ("account full", ..) => Err(Error::conflict(format!(
                "{TOO_MANY_COMPANIES}: an account is in at most {MAX_COMPANIES_PER_BUYER} companies"
            ))),
            ("company full", ..) => Err(Error::conflict(format!(
                "{COMPANY_FULL}: a company has at most {MAX_PEOPLE_PER_COMPANY} people and open invitations"
            ))),
            (other, ..) => Err(internal(format!("accept_invitation answered {other:?}"))),
        }
    }

    /// The caller's contact email as invitations store one, when they proved it is theirs.
    async fn verified_email(&self, user: &str) -> Result<Option<String>, Error> {
        let asked = tokio::time::timeout(ACCOUNTS_DEADLINE, self.contacts()?.contact_of(user.to_owned())).await;
        let failure = match asked {
            Ok(Ok(UserContact::Address {
                email, verified: true, ..
            })) => return Ok(Some(emailaddress::normalize(&email))),
            Ok(Ok(_)) => return Ok(None),
            // Every error is no answer, NotFound included: a process that does not know the call gives it.
            Ok(Err(e)) => format!("{:?}: {}", e.status, e.msg),
            Err(_) => format!("no answer within {ACCOUNTS_DEADLINE:?}"),
        };
        tracing::warn!(error = %failure, "companies: accounts did not say which email the caller has");
        Err(Error::unavailable(
            "the email address of the account cannot be checked now; try again",
        ))
    }
}
