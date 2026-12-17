//! The claim lease ops (`trackerapi::Items::{ready, claim, renew, unclaim, my_claims}`). Each checks
//! its caps before any I/O, reads the item (NotFound when unreadable) and what the caller holds,
//! resolves the `claimed_for` handle and looks up the handles the answer shows before its one
//! statement (`claim_schema.rs`), so a landed claim's token is never lost to a later failed call.
//! The two reads answer [`CLAIM_SUMMARY_FIELDS`]; `my_claims`' cursor carries the caller and the
//! project of the last item, as `list_items`' carries its project.

use authzapi::Principal;
use opsapi::Error;
use trackerapi::{
    Claim, Item, ItemPage, ADMIN, CLAIM_SUMMARY_FIELDS, DEFAULT_CLAIM_TTL_SECS, MAX_CLAIM_TOKEN_BYTES,
    MAX_CLAIM_TTL_SECS, MIN_CLAIM_TTL_SECS, WRITE,
};

use crate::claim_store::{self, Target};
use crate::item_list::summary_of;
use crate::item_store::ItemRow;
use crate::item_writes::landed;
use crate::items::{check_handles, check_model, id_of, item_of, MAY_NOT_WRITE};
use crate::link_store::Scope;
use crate::query::{check_cursor_cap, decode_scoped, encode_cursor, page_limit};
use crate::service::{holds, internal, is_uuid, Projects, MALFORMED_CURSOR, REGISTRATION_PENDING};

pub(crate) const NOT_CLAIMABLE: &str = "tracker: only an open or in-progress item may be claimed";
pub(crate) const CLAIMED: &str = "tracker: the item holds an unlapsed claim";
pub(crate) const STALE_TOKEN: &str = "token: not the item's claim token";
pub(crate) const NO_CLAIM: &str = "tracker: the item holds no claim";
pub(crate) const NOT_YOURS: &str = "tracker: releasing without the token needs claimed_for or admin on the project";
pub(crate) const TOKEN_NEEDED: &str = "token: needed";
pub(crate) const FOREIGN_CLAIMS_CURSOR: &str = "cursor: of another caller";

/// `ttl_secs` as the seconds of the lease: 0 is the default, else it must be in bounds.
pub(crate) fn lease_secs(ttl_secs: i64) -> Result<i64, Error> {
    match ttl_secs {
        0 => Ok(DEFAULT_CLAIM_TTL_SECS),
        secs if (MIN_CLAIM_TTL_SECS..=MAX_CLAIM_TTL_SECS).contains(&secs) => Ok(secs),
        _ => Err(Error::invalid(format!(
            "ttl_secs: 0 or {MIN_CLAIM_TTL_SECS} to {MAX_CLAIM_TTL_SECS}"
        ))),
    }
}

/// A lease token: empty, or a canonical lowercase uuid (as `claim` answers it), so SQL compares it as
/// a uuid on `items_claim_token_idx`; any other value is Invalid before any I/O.
pub(crate) fn check_token(field: &str, token: &str) -> Result<(), Error> {
    if token.len() > MAX_CLAIM_TOKEN_BYTES {
        return Err(Error::invalid(format!(
            "{field}: at most {MAX_CLAIM_TOKEN_BYTES} bytes"
        )));
    }
    if !token.is_empty() && !is_uuid(token) {
        return Err(Error::invalid(format!("{field}: a canonical lowercase uuid")));
    }
    Ok(())
}

impl Projects {
    /// The handles of the users of `rows`, one lookup.
    async fn rows_handles<'a>(
        &self,
        rows: impl Iterator<Item = &'a ItemRow>,
    ) -> Result<std::collections::HashMap<String, String>, Error> {
        let mut ids: Vec<String> = rows
            .flat_map(|item| [&item.owner, &item.delegate, &item.claimed_by, &item.claimed_for])
            .flatten()
            .cloned()
            .collect();
        ids.sort();
        ids.dedup();
        self.handles(ids).await
    }

    pub(crate) async fn item_claim(
        &self,
        caller: Principal,
        key: String,
        claimed_for: String,
        model: String,
        ttl_secs: i64,
    ) -> Result<Claim, Error> {
        check_model(&model)?;
        check_handles(&[("claimed_for", &claimed_for)])?;
        let ttl_secs = lease_secs(ttl_secs)?;
        let (project, held, item) = self.readable_item(&caller, &key).await?;
        if !holds(&held, WRITE) {
            return Err(Error::forbidden(MAY_NOT_WRITE));
        }
        // An agent's claim names it delegate: decided by the caller's parent, never by claimed_for,
        // which a person may set to another member.
        let parent = self.parent_of(&caller).await?;
        let agent = parent.is_some();
        let claimed_for = self.member_for("claimed_for", &project.id, parent, claimed_for).await?;
        let mut ids: Vec<String> = [&item.owner, &item.delegate, &item.created_by, &item.on_behalf_of]
            .into_iter()
            .flatten()
            .cloned()
            .chain([caller.id.clone()])
            .collect();
        ids.sort();
        ids.dedup();
        let mut handles = self.handles(ids).await?;
        if let Some(named) = &claimed_for {
            handles.insert(named.id.clone(), named.handle.clone());
        }
        let claimed_for = id_of(&claimed_for);
        let target = Target {
            item: &item.id,
            key: &item.key,
            project: &project.id,
        };
        let (written, token) =
            claim_store::claim(&self.pipe, &target, &caller.id, &claimed_for, agent, &model, ttl_secs)
                .await
                .map_err(internal)?;
        let row = landed(written, &caller, &[("claimed_for", &*claimed_for)])?;
        tracing::info!(item = %row.key, by = %caller.id, "tracker: item claimed");
        Ok(Claim {
            token,
            item: item_of(row, &handles),
        })
    }

    pub(crate) async fn item_renew(
        &self,
        caller: Principal,
        key: String,
        token: String,
        ttl_secs: i64,
    ) -> Result<Item, Error> {
        check_token("token", &token)?;
        if token.is_empty() {
            return Err(Error::invalid(TOKEN_NEEDED));
        }
        let ttl_secs = lease_secs(ttl_secs)?;
        let (project, held, item) = self.readable_item(&caller, &key).await?;
        if !holds(&held, WRITE) {
            return Err(Error::forbidden(MAY_NOT_WRITE));
        }
        let handles = self.item_handles(&item).await?;
        let target = Target {
            item: &item.id,
            key: &item.key,
            project: &project.id,
        };
        let written = claim_store::renew(&self.pipe, &target, &caller.id, &token, ttl_secs)
            .await
            .map_err(internal)?;
        Ok(item_of(landed(written, &caller, &[])?, &handles))
    }

    pub(crate) async fn item_unclaim(&self, caller: Principal, key: String, token: String) -> Result<Item, Error> {
        check_token("token", &token)?;
        let (project, held, item) = self.readable_item(&caller, &key).await?;
        if !token.is_empty() && !holds(&held, WRITE) {
            return Err(Error::forbidden(MAY_NOT_WRITE));
        }
        let on_behalf_of = self.parent_of(&caller).await?.unwrap_or_default();
        let handles = self.item_handles(&item).await?;
        let target = Target {
            item: &item.id,
            key: &item.key,
            project: &project.id,
        };
        let written = claim_store::release(
            &self.pipe,
            &target,
            &caller.id,
            &on_behalf_of,
            &token,
            holds(&held, ADMIN),
        )
        .await
        .map_err(internal)?;
        let row = landed(written, &caller, &[("on_behalf_of", &*on_behalf_of)])?;
        tracing::info!(item = %row.key, by = %caller.id, "tracker: item claim released");
        Ok(item_of(row, &handles))
    }

    pub(crate) async fn item_ready(&self, caller: Principal, project: String, limit: i64) -> Result<ItemPage, Error> {
        let limit = page_limit(limit)?;
        let (row, _) = self.visible(&caller, &project).await?;
        if !row.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        let rows = claim_store::ready(&self.pipe, &row, limit).await.map_err(internal)?;
        let handles = self.rows_handles(rows.iter()).await?;
        let items = rows
            .into_iter()
            .map(|item| summary_of(item_of(item, &handles), &CLAIM_SUMMARY_FIELDS))
            .collect();
        Ok(ItemPage {
            items,
            next: String::new(),
        })
    }

    pub(crate) async fn item_my_claims(
        &self,
        caller: Principal,
        cursor: String,
        limit: i64,
    ) -> Result<ItemPage, Error> {
        check_cursor_cap(&cursor)?;
        let limit = page_limit(limit)?;
        // Only the cursor's cap is checked before I/O, as at list_items.
        let scope = match self.read_grants(&caller).await? {
            None => Scope {
                all: true,
                readable: Vec::new(),
            },
            Some(readable) => Scope { all: false, readable },
        };
        let (after_project, after_n) = match decode_scoped(&cursor)? {
            None => (uuid_floor(), 0),
            Some((scope, n)) => {
                let (owner, project) = scope.split_once('|').ok_or_else(|| Error::invalid(MALFORMED_CURSOR))?;
                if !is_uuid(project) {
                    return Err(Error::invalid(MALFORMED_CURSOR));
                }
                if owner != caller.id {
                    return Err(Error::invalid(FOREIGN_CLAIMS_CURSOR));
                }
                (project.to_string(), n)
            }
        };
        let mut rows = claim_store::of_user(&self.pipe, &caller.id, &scope, &after_project, after_n, limit + 1)
            .await
            .map_err(internal)?;
        let next = if rows.len() as i64 > limit {
            rows.truncate(limit as usize);
            rows.last()
                .map(|(n, item)| encode_cursor(&format!("{}|{}", caller.id, item.project), *n))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let handles = self.rows_handles(rows.iter().map(|(_, item)| item)).await?;
        let items = rows
            .into_iter()
            .map(|(_, item)| summary_of(item_of(item, &handles), &CLAIM_SUMMARY_FIELDS))
            .collect();
        Ok(ItemPage { items, next })
    }
}

/// The least uuid, below every project id.
fn uuid_floor() -> String {
    "00000000-0000-0000-0000-000000000000".to_string()
}
