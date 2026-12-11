//! The item ops (`trackerapi::Items`). Every handle a write names resolves, and its user's role on
//! the project is checked, before the write's one statement (`tracker.create_item`), which locks the
//! users, checks their tombstones, locks the project row and checks the vocabulary and the area.

#![allow(clippy::too_many_arguments)]

use std::collections::HashMap;

use async_trait::async_trait;
use authzapi::{Principal, PrincipalKind};
use opsapi::{Error, Identity};
use trackerapi::{
    check_key, Item, Items, AUTHZ_KIND, MAX_BODY_BYTES, MAX_FLAGS, MAX_HANDLE_BYTES, MAX_MODEL_BYTES, MAX_TITLE_BYTES,
    STATE_OPEN, WRITE,
};

use crate::item_store::{self, Created, ItemRow, NewItem, Refusal};
use crate::members::UNKNOWN_USER_NAME;
use crate::service::{
    authz, holds, internal, is_uuid, project_actions, user, Projects, REGISTRATION_PENDING, UNKNOWN_PROJECT, USER_PURGED,
};

pub(crate) const UNKNOWN_ITEM: &str = "tracker: unknown item";
pub(crate) const MAY_NOT_WRITE: &str = "tracker: this needs write on the project";
pub(crate) const REPEATED_FLAG: &str = "flags: a flag is repeated";
pub(crate) const MALFORMED_AREA: &str = "area: not an area id";

/// The arguments of [`Items::create_item`] after the identity.
pub(crate) struct CreateItem {
    pub(crate) project: String,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) item_type: String,
    pub(crate) priority: String,
    pub(crate) flags: Vec<String>,
    pub(crate) area: String,
    pub(crate) owner: String,
    pub(crate) delegate: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

/// Every cap of a create, checked before its first pool, authz or directory call.
fn check_create(new: &CreateItem) -> Result<(), Error> {
    if new.title.is_empty() || new.title.len() > MAX_TITLE_BYTES {
        return Err(Error::invalid(format!("title: 1 to {MAX_TITLE_BYTES} bytes")));
    }
    if new.body.len() > MAX_BODY_BYTES {
        return Err(Error::invalid(format!("body: at most {MAX_BODY_BYTES} bytes")));
    }
    if new.flags.len() > MAX_FLAGS {
        return Err(Error::invalid(format!("flags: at most {MAX_FLAGS}")));
    }
    if new.flags.iter().enumerate().any(|(i, flag)| new.flags[..i].contains(flag)) {
        return Err(Error::invalid(REPEATED_FLAG));
    }
    if new.model.len() > MAX_MODEL_BYTES {
        return Err(Error::invalid(format!("model: at most {MAX_MODEL_BYTES} bytes")));
    }
    for (field, handle) in [("owner", &new.owner), ("delegate", &new.delegate), ("on_behalf_of", &new.on_behalf_of)] {
        if handle.len() > MAX_HANDLE_BYTES {
            return Err(Error::invalid(format!("{field}: at most {MAX_HANDLE_BYTES} bytes")));
        }
    }
    if !new.area.is_empty() && !is_uuid(&new.area) {
        return Err(Error::invalid(MALFORMED_AREA));
    }
    Ok(())
}

/// `KEY-n` as the project key and `n`; `None` for anything else.
fn parse_key(key: &str) -> Option<(&str, i64)> {
    let (project, n) = key.rsplit_once('-')?;
    check_key(project).ok()?;
    if n.is_empty() || n.starts_with('0') || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    n.parse().ok().filter(|n| *n > 0).map(|n| (project, n))
}

/// The refusal of a live-row check: `what` names the field, `live` the rows it may name.
fn refused(what: Refusal, live: &str) -> Error {
    let live = if live.is_empty() { "none" } else { live };
    Error::invalid(match what {
        Refusal::Type => format!("item_type: not one of {live}"),
        Refusal::Priority => format!("priority: not one of {live}"),
        Refusal::Flags => format!("flags: each one of {live}"),
        Refusal::AreaArchived => format!("area: archived; one of {live}"),
        Refusal::Area => format!("area: not one of {live}"),
    })
}

/// A user a write names, resolved: its id and handle.
#[derive(Clone)]
struct Named {
    id: String,
    handle: String,
}

fn shown(handles: &HashMap<String, String>, id: &Option<String>) -> String {
    match id {
        Some(id) => handles.get(id).cloned().unwrap_or_else(|| UNKNOWN_USER_NAME.to_string()),
        None => String::new(),
    }
}

impl Projects {
    /// The user whose handle is `handle`, holding a role on `project`; `None` for an empty handle.
    async fn named_member(&self, field: &str, project: &str, handle: String) -> Result<Option<Named>, Error> {
        if handle.is_empty() {
            return Ok(None);
        }
        let Some(found) = self.users.find_by_handle(handle).await? else {
            return Err(Error::invalid(format!("{field}: no user has the handle")));
        };
        let principal = Principal { kind: PrincipalKind::User, id: found.user_id.clone() };
        let held = self.query.actions(principal, AUTHZ_KIND.into(), Some(project.to_string())).await.map_err(authz)?;
        // A global role on the kind is no role on the project.
        if !held.resource.iter().any(|action| project_actions(&held).contains(action)) {
            return Err(Error::invalid(format!("{field}: holds no role on the project")));
        }
        Ok(Some(Named { id: found.user_id, handle: found.handle }))
    }

    pub(crate) async fn item_create(&self, caller: Principal, new: CreateItem) -> Result<Item, Error> {
        check_create(&new)?;
        let (row, held) = self.visible(&caller, &new.project).await?;
        if !row.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        if !holds(&held, WRITE) {
            return Err(Error::forbidden(MAY_NOT_WRITE));
        }
        let on_behalf_of = self.named_member("on_behalf_of", &row.id, new.on_behalf_of).await?;
        let delegate = self.named_member("delegate", &row.id, new.delegate).await?;
        let owner = match self.named_member("owner", &row.id, new.owner).await? {
            Some(owner) => Some(owner),
            None => on_behalf_of.clone(),
        };
        let creator = self.handles(vec![caller.id.clone()]).await?.remove(&caller.id);
        let creator = Named { id: caller.id.clone(), handle: creator.unwrap_or_else(|| UNKNOWN_USER_NAME.to_string()) };
        let owner = owner.unwrap_or_else(|| creator.clone());
        let id_of = |named: &Option<Named>| named.as_ref().map(|n| n.id.clone()).unwrap_or_default();
        let handle_of = |named: &Option<Named>| named.as_ref().map(|n| n.handle.clone()).unwrap_or_default();
        let stored = NewItem {
            project: row.id.clone(),
            title: new.title,
            body: new.body,
            item_type: new.item_type,
            priority: new.priority,
            flags: new.flags,
            area: new.area,
            owner: owner.id.clone(),
            delegate: id_of(&delegate),
            actor: caller.id.clone(),
            on_behalf_of: id_of(&on_behalf_of),
            model: new.model,
        };
        let (id, key, at) = match item_store::create(&self.pipe, &stored).await.map_err(internal)? {
            Created::Item { id, key, at } => (id, key, at),
            Created::Purged(user) if user == caller.id => return Err(Error::forbidden(USER_PURGED)),
            Created::Purged(user) => {
                let field = if user == stored.on_behalf_of {
                    "on_behalf_of"
                } else if user == stored.owner {
                    "owner"
                } else {
                    "delegate"
                };
                return Err(Error::invalid(format!("{field}: the user is deleted")));
            }
            Created::Gone => return Err(Error::not_found(UNKNOWN_PROJECT)),
            Created::Pending => return Err(Error::unavailable(REGISTRATION_PENDING)),
            Created::Refused { what, live } => return Err(refused(what, &live)),
            Created::Unexpected(status) => {
                tracing::error!(status = %status, "tracker: create_item answered an unknown status");
                return Err(Error::internal(format!("tracker: create_item answered {status}")));
            }
        };
        tracing::info!(project = %row.id, by = %caller.id, item = %key, "tracker: item created");
        Ok(Item {
            id,
            key,
            project: stored.project,
            title: stored.title,
            body: stored.body,
            item_type: stored.item_type,
            priority: stored.priority,
            flags: stored.flags,
            area: stored.area,
            state: STATE_OPEN.to_string(),
            owner: owner.handle,
            delegate: handle_of(&delegate),
            version: 1,
            created_by: creator.handle,
            on_behalf_of: handle_of(&on_behalf_of),
            model: stored.model,
            created_at: at.clone(),
            updated_at: at,
        })
    }

    pub(crate) async fn item_get(&self, caller: Principal, key: String) -> Result<Item, Error> {
        let Some((project_key, n)) = parse_key(&key) else {
            return Err(Error::not_found(UNKNOWN_ITEM));
        };
        let Some((project, item)) = item_store::by_key(&self.pipe, project_key, n).await.map_err(internal)? else {
            return Err(Error::not_found(UNKNOWN_ITEM));
        };
        self.readable(&caller, project).await.map_err(|e| match e.status {
            opsapi::Status::NotFound => Error::not_found(UNKNOWN_ITEM),
            _ => e,
        })?;
        let ids = [&item.owner, &item.delegate, &item.created_by, &item.on_behalf_of];
        let mut ids: Vec<String> = ids.into_iter().flatten().cloned().collect();
        ids.sort();
        ids.dedup();
        let handles = self.handles(ids).await?;
        Ok(item_of(item, &handles))
    }
}

fn item_of(row: ItemRow, handles: &HashMap<String, String>) -> Item {
    let created_by = match row.created_by {
        None => UNKNOWN_USER_NAME.to_string(),
        some => shown(handles, &some),
    };
    Item {
        owner: shown(handles, &row.owner),
        delegate: shown(handles, &row.delegate),
        on_behalf_of: match row.on_behalf_of_deleted {
            true => UNKNOWN_USER_NAME.to_string(),
            false => shown(handles, &row.on_behalf_of),
        },
        created_by,
        id: row.id,
        key: row.key,
        project: row.project,
        title: row.title,
        body: row.body,
        item_type: row.item_type,
        priority: row.priority,
        flags: row.flags,
        area: row.area,
        state: row.state,
        version: row.version,
        model: row.model,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

#[async_trait]
impl Items for Projects {
    async fn create_item(
        &self,
        identity: Identity,
        project: String,
        title: String,
        body: String,
        item_type: String,
        priority: String,
        flags: Vec<String>,
        area: String,
        owner: String,
        delegate: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Item, Error> {
        let new = CreateItem { project, title, body, item_type, priority, flags, area, owner, delegate, on_behalf_of, model };
        self.item_create(user(&identity)?, new).await
    }

    async fn get_item(&self, identity: Identity, key: String) -> Result<Item, Error> {
        self.item_get(user(&identity)?, key).await
    }
}
