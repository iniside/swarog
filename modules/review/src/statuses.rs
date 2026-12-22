//! Build statuses: `report_status`, authorised by a report token, and their reads.

use std::sync::Arc;

use accountsapi::{MAX_OPAQUE_TOKEN_BYTES, REPORT_TOKEN_REFUSED};
use bus::{Delivery, Error as BusError};
use futures::future::BoxFuture;
use opsapi::{Error, Status};
use reviewapi::{
    RevisionStatus, MAX_REPOSITORY_STATUSES, MAX_REQUIRED_CHECKS, MAX_REVISION_STATUSES, MAX_STATUS_CONTEXT_BYTES,
    MAX_STATUS_DESCRIPTION_BYTES, MAX_STATUS_URL_BYTES, STATUS_ERROR, STATUS_FAILURE, STATUS_PENDING, STATUS_SUCCESS,
};
use sqlx::PgConnection;

use crate::checks::{check_lore_id, check_revision, check_text, NO_REPOSITORY, REPOSITORY_FULL, REVISION_FULL};
use crate::internal;
use crate::service::Service;
use crate::service_helpers::Reader;

/// The retention prune, apart from the purge sweep so neither stalls the other.
pub(crate) const STATUS_PRUNE_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "review.status-prune.v1",
    start: bus::StartPosition::Genesis,
};

/// The most statuses one fire prunes.
pub(crate) const STATUSES_PER_FIRE: i64 = 5_000;

pub(crate) struct Report<'a> {
    pub(crate) repository: &'a str,
    pub(crate) revision: &'a str,
    pub(crate) context: &'a str,
    pub(crate) state: &'a str,
    pub(crate) description: &'a str,
    pub(crate) url: &'a str,
}

fn refused() -> Error {
    Error::unauthorized(REPORT_TOKEN_REFUSED)
}

impl Service {
    /// The token names its owner, authz says whether the owner may write now, both before the transaction. The
    /// registration generation is read first, so a report authorised before an unregister lands in no later
    /// registration.
    pub(crate) async fn store_report(&self, token: String, report: Report<'_>) -> Result<(), Error> {
        check_report(&report)?;
        let resource = lorehubapi::repository_resource_id(report.repository).ok_or_else(refused)?;
        if token.len() > MAX_OPAQUE_TOKEN_BYTES {
            return Err(refused());
        }
        let generation = self
            .store
            .registration_generation(&self.store.pool, report.repository)
            .await
            .map_err(internal)?;
        let reporter = self
            .report_tokens()
            .check_report_token(token, resource)
            .await
            .map_err(|e| match e.status {
                Status::Unauthorized => refused(),
                _ => Error::unavailable("accounts cannot check the report token; retry later"),
            })?;
        if !self.may_write(&reporter, report.repository).await? {
            return Err(refused());
        }
        let handle = self.handle_of(&reporter).await?;

        let mut tx = self
            .begin_open(report.repository, &reporter, &[], generation)
            .await
            .map_err(|e| if e.status == Status::NotFound { refused() } else { e })?;
        let known = self.store.status_exists_tx(&mut tx, &report).await.map_err(internal)?;
        if !known {
            self.make_room(&mut tx, &report).await?;
        }
        self.store
            .put_status_tx(&mut tx, &report, &reporter, &handle)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)
    }

    /// Room for one new status under the caps, by dropping the oldest ones not on an open merge request's head.
    /// The caller holds the repository's lock.
    async fn make_room(&self, conn: &mut PgConnection, report: &Report<'_>) -> Result<(), Error> {
        let (on_revision, in_repository) = self
            .store
            .count_statuses_tx(&mut *conn, report.repository, report.revision)
            .await
            .map_err(internal)?;
        if on_revision >= MAX_REVISION_STATUSES as i64 {
            return Err(Error::conflict(REVISION_FULL));
        }
        let over = in_repository + 1 - MAX_REPOSITORY_STATUSES;
        if over > 0 {
            let dropped = self
                .store
                .drop_oldest_statuses_tx(conn, report.repository, over)
                .await
                .map_err(internal)?;
            if dropped < over {
                return Err(Error::conflict(REPOSITORY_FULL));
            }
        }
        Ok(())
    }

    pub(crate) async fn statuses_as(
        &self,
        reader: Reader<'_>,
        repository: &str,
        revision: &str,
    ) -> Result<Vec<RevisionStatus>, Error> {
        check_lore_id("repository", repository)?;
        check_revision(revision)?;
        if !self.reader_may_read(reader, repository).await? {
            return Err(Error::not_found(NO_REPOSITORY));
        }
        self.store.statuses(repository, revision).await.map_err(internal)
    }
}

pub(crate) fn on_fired<'a>(
    svc: Arc<Service>,
    mut delivery: Delivery<'a>,
    e: schedulerevents::Fired,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        if e.name != schedulerevents::schedule_names::USER_PURGE {
            return Ok(());
        }
        let conn = delivery.tx.downcast::<PgConnection>()?;
        svc.store
            .prune_statuses_tx(conn, STATUSES_PER_FIRE)
            .await
            .map(|_| ())
            .map_err(BusError::transport)
    })
}

/// Characters that show nothing or reorder what is around them, so two names could look alike.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

pub(crate) fn check_context(field: &str, context: &str) -> Result<(), Error> {
    check_text(field, context, MAX_STATUS_CONTEXT_BYTES, true)?;
    if context.trim() != context {
        return Err(Error::invalid(format!("{field} must not start or end with a space")));
    }
    if context
        .chars()
        .any(|c| c.is_control() || is_invisible(c) || (c.is_whitespace() && c != ' '))
    {
        return Err(Error::invalid(format!("{field} must be printable")));
    }
    Ok(())
}

pub(crate) fn check_required(contexts: &[String], revision: i64) -> Result<(), Error> {
    if contexts.len() > MAX_REQUIRED_CHECKS {
        return Err(Error::invalid(format!(
            "at most {MAX_REQUIRED_CHECKS} checks can be required"
        )));
    }
    for (i, context) in contexts.iter().enumerate() {
        check_context("context", context)?;
        if contexts[..i].contains(context) {
            return Err(Error::invalid("a check is named twice"));
        }
    }
    if revision < 0 {
        return Err(Error::invalid("revision must not be negative"));
    }
    Ok(())
}

fn check_report(report: &Report<'_>) -> Result<(), Error> {
    check_lore_id("repository", report.repository)?;
    check_revision(report.revision)?;
    check_context("context", report.context)?;
    if ![STATUS_PENDING, STATUS_SUCCESS, STATUS_FAILURE, STATUS_ERROR].contains(&report.state) {
        return Err(Error::invalid("state must be pending, success, failure or error"));
    }
    check_text("description", report.description, MAX_STATUS_DESCRIPTION_BYTES, false)?;
    if report.description.chars().any(|c| c.is_control() || is_invisible(c)) {
        return Err(Error::invalid("description must be printable"));
    }
    check_url(report.url)
}

/// The parts are matched on the text itself: the parser also takes `http:host` and `http:///host` and drops tabs and
/// newlines, so what it accepts is not always what is stored.
fn check_url(url: &str) -> Result<(), Error> {
    check_text("url", url, MAX_STATUS_URL_BYTES, false)?;
    if url.is_empty() {
        return Ok(());
    }
    let host_named = ["https://", "http://"]
        .iter()
        .find_map(|scheme| url.strip_prefix(scheme))
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .is_some_and(|authority| !authority.is_empty() && !authority.contains('@'));
    let plain = !url
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || is_invisible(c) || c == '\\');
    if host_named && plain && url::Url::parse(url).is_ok() {
        Ok(())
    } else {
        Err(Error::invalid(
            "url must be an http or https address with a host and no user name or password",
        ))
    }
}
