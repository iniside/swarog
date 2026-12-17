//! The repository registry: register, unregister, rename and list, each checked with authz.
//!
//! A repository id is Lore's 16-byte id; its authz resource is the id as 32 lowercase hex
//! characters. Only the caller whose insert created the row is granted the creator role, and no
//! lorehub-side lock is held across an authz call. A row is marked granted once that grant is made,
//! and register answers Ok only for a granted row. Every authz error passes through unchanged, so
//! an unreachable authz answers Unavailable: nothing is allowed without an authz answer.
//!
//! A caller is a user or a service client, each authorized by authz as itself. The row keeps
//! its inserting caller as [`registrant`], so a user and a client are never the same caller.
//! One exception: the bridge client (`LOREHUB_BRIDGE_CLIENT_ID`) calling with a matching intent in
//! `lorehub.repository_intents` acts as that intent's user, who is checked, granted and named as
//! the actor; an intent grants nothing by itself. The bridge client never deletes as itself: its
//! unregister without a live delete intent is Forbidden.
//!
//! Marking a row granted, renaming a granted row and deleting a granted row each emit
//! `lorehub.repository_changed` (`registered`/`renamed`/`unregistered`) and write its `lorehub.events`
//! row (`event_log.rs`) in the same transaction, so the event is durable iff the change is. A
//! repeat that finds the row granted, a rename to the stored name, a failed grant and the removal
//! of a pending row emit nothing: only a granted row was ever announced.

use std::fmt::Display;
use std::sync::Arc;

use authzapi::{Actions, AuthzQuery, AuthzWrite, Principal, PrincipalKind, Resources, MAX_CURSOR_BYTES};
use bus::Bus;
use lorehubevents::{RepositoryChanged, CHANGE_REGISTERED, CHANGE_RENAMED, CHANGE_UNREGISTERED, REPOSITORY_CHANGED};
use opsapi::{Error, Status};
use sqlx::PgPool;

use crate::catalog::{ACTIONS, KIND};
use crate::event_log::{record, Row};
use crate::store::{Marked, Registration, Renamed, RepositoryId, Store, CREATE_INTENT, DELETE_INTENT};
use lorehubapi::OWNER_ACTION;

/// The global action that allows registering a repository. Swarog's own: never listed to Lore.
pub(crate) const CREATE_REPO: &str = "create-repo";
/// The action that allows protecting or unprotecting a repository's branch.
pub(crate) const SET_PROTECTED: &str = "set-protected";
/// The action a repository is listed for.
pub(crate) const READ: &str = lorehubapi::READ_ACTION;
/// Bytes of a repository name.
pub(crate) const MAX_NAME_BYTES: usize = lorehubapi::MAX_NAME_BYTES;
/// The largest page `list` answers; a larger `limit` is clamped to it, 0 is Invalid.
pub(crate) const MAX_PAGE_LIMIT: u32 = 100;
/// Inserts `register` tries when the row its insert lost to is gone before it is read.
const INSERT_ATTEMPTS: usize = 3;

/// The tag of a cursor paging every repository (the caller's global role holds `read`).
const ALL_TAG: &str = "a:";
/// The tag of a cursor paging the repositories authz lists for the caller.
const ONLY_TAG: &str = "o:";

/// Reasons a user op answers, part of the lorehub contract.
pub(crate) use lorehubapi::reasons::{
    MALFORMED_CURSOR, MALFORMED_ID, MALFORMED_NAME, MAY_NOT_REGISTER, MAY_NOT_UNREGISTER, UNKNOWN_REPOSITORY,
    ZERO_LIMIT,
};
/// Forbidden: the caller lacks [`OWNER_ACTION`] on the repository it went to rename.
pub(crate) const MAY_NOT_RENAME: &str = "lorehub: may not rename the repository";
/// Conflict: the id is registered under another name.
pub(crate) const REGISTERED_ELSEWHERE: &str = "lorehub: repository id registered under another name";
/// Unavailable: the id's row changed under the call: it was unregistered between the insert and
/// the read each time, or was gone when the call went to mark it granted.
pub(crate) const REGISTER_RACED: &str = "lorehub: repository id changed during register";
/// Unavailable: the id is registered but its creator grant is not settled yet.
pub(crate) const REGISTRATION_PENDING: &str = "lorehub: repository registration pending";
/// Unavailable: the pending row a global owner went to remove was granted or gone by then.
pub(crate) const UNREGISTER_RACED: &str = "lorehub: repository id changed during unregister";

/// One listed repository and the actions the caller holds on it, in catalog order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Listed {
    pub(crate) id: RepositoryId,
    pub(crate) permissions: Vec<String>,
}

/// One page of `list`; `next` is the cursor of the following page, `None` on the last one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Page {
    pub(crate) repositories: Vec<Listed>,
    pub(crate) next: Option<String>,
}

enum Cursor {
    All(RepositoryId),
    Only(String),
}

pub(crate) struct Service {
    store: Store,
    bus: Arc<Bus>,
    write: Arc<dyn AuthzWrite>,
    query: Arc<dyn AuthzQuery>,
    /// The bridge's client id, the one caller whose intents are honoured.
    bridge_client: Option<String>,
}

impl Service {
    pub(crate) fn new(pool: PgPool, bus: Arc<Bus>, write: Arc<dyn AuthzWrite>, query: Arc<dyn AuthzQuery>) -> Service {
        Service {
            store: Store::new(pool),
            bus,
            write,
            query,
            bridge_client: None,
        }
    }

    pub(crate) fn with_bridge_client(mut self, client_id: Option<String>) -> Service {
        self.bridge_client = client_id;
        self
    }

    fn is_bridge(&self, caller: &Principal) -> bool {
        caller.kind == PrincipalKind::Client && self.bridge_client.as_deref() == Some(caller.id.as_str())
    }

    /// The user of the create intent [`Store::create_intent`] finds for `id` under `name` when
    /// `caller` is the bridge client, else `caller`.
    async fn acting_creator(&self, caller: Principal, id: &RepositoryId, name: &str) -> Result<Principal, Error> {
        if !self.is_bridge(&caller) {
            return Ok(caller);
        }
        Ok(match self.store.create_intent(id, name).await.map_err(internal)? {
            Some(user) => Principal {
                kind: PrincipalKind::User,
                id: user,
            },
            None => caller,
        })
    }

    /// The user of the live delete intent for `id` when `caller` is the bridge client, else
    /// `caller`. The bridge client without one is Forbidden [`MAY_NOT_UNREGISTER`]: its global
    /// role holds `owner`, so acting as itself would delete for a user whose intent expired.
    async fn acting_deleter(&self, caller: Principal, id: &RepositoryId) -> Result<Principal, Error> {
        if !self.is_bridge(&caller) {
            return Ok(caller);
        }
        match self.store.delete_intent(id).await.map_err(internal)? {
            Some(user) => Ok(Principal {
                kind: PrincipalKind::User,
                id: user,
            }),
            None => Err(Error::forbidden(MAY_NOT_UNREGISTER)),
        }
    }

    /// Registers `id` under `name` for `caller`, whose global role must hold [`CREATE_REPO`],
    /// grants `caller` the creator role on it and marks the row granted. A failed grant deletes
    /// the row while it is not granted and answers the grant's error (Conflict
    /// `RESOURCE_DROPPED` for the id of an unregistered repository: an id is never reused).
    /// Another name is Conflict [`REGISTERED_ELSEWHERE`]. A repeat under the same name is Ok
    /// once the row is granted; before that the inserting caller's repeat grants again (which
    /// repairs a register that stopped before marking; a failed grant other than Unavailable
    /// deletes the row as above) and another caller's is Unavailable [`REGISTRATION_PENDING`].
    /// The bridge client with a create intent for `id` under `name` is that intent's user in
    /// all of this; the intent goes when the row is marked granted (an undone insert keeps it, so
    /// a repeat within its expiry still registers as the user) or with the prune once expired.
    pub(crate) async fn register(&self, caller: Principal, id: Vec<u8>, name: String) -> Result<(), Error> {
        let id = repository_id(&id)?;
        check_name(&name)?;
        let caller = self.acting_creator(caller, &id, &name).await?;
        let held = self.query.actions(caller.clone(), KIND.into(), None).await?;
        if !held.global.iter().any(|action| action == CREATE_REPO) {
            return Err(Error::forbidden(MAY_NOT_REGISTER));
        }
        // Spawned so a caller that goes away after the insert cannot strand the row without
        // its grant: the insert, the grant and its undo run to the end.
        let (store, bus, write) = (self.store.clone(), self.bus.clone(), self.write.clone());
        tokio::spawn(async move { insert_and_grant(&store, &bus, &*write, caller, id, name).await })
            .await
            .map_err(internal)?
    }

    /// Unregisters `id`; the caller must hold [`OWNER_ACTION`] on it, globally or on the repository.
    /// The row goes first, then authz drops the resource. An unregistered id only drops it, for a
    /// caller holding [`OWNER_ACTION`] globally or on the resource, which finishes an unregister
    /// that stopped between the two (the creator keeps its grant until the drop lands). For any
    /// other caller an unregistered id nobody holds a role on is unknown and Ok, as Lore's
    /// registry contract answers it; one somebody holds a role on is Forbidden, so a stopped
    /// unregister is never finished by a caller who may not delete the repository. A row
    /// whose creator grant is not settled is Unavailable [`REGISTRATION_PENDING`], except for a
    /// caller holding [`OWNER_ACTION`] globally: it deletes the row while it is still not
    /// granted, then drops the resource, which removes a pending row nobody repairs (an in-flight
    /// grant of it then fails or misses its mark). A row granted or gone meanwhile is Unavailable
    /// [`UNREGISTER_RACED`] and drops nothing. The bridge client with a live delete intent for `id`
    /// is that intent's user in all of this, so the user's own [`OWNER_ACTION`] is checked; the
    /// intent goes with the granted row. The bridge client without a live delete intent for `id`
    /// is Forbidden [`MAY_NOT_UNREGISTER`] before anything is read.
    pub(crate) async fn unregister(&self, caller: Principal, id: Vec<u8>) -> Result<(), Error> {
        let id = repository_id(&id)?;
        let caller = self.acting_deleter(caller, &id).await?;
        let resource = to_hex(&id);
        let Some(registration) = self.store.registration(&id).await.map_err(internal)? else {
            let held = self.query.actions(caller, KIND.into(), Some(resource.clone())).await?;
            if holds(&held, OWNER_ACTION) {
                return self.write.drop_resource(KIND.into(), resource).await;
            }
            let holders = self.query.holders(KIND.into(), resource, None, 1).await?;
            if holders.holders.is_empty() {
                return Ok(());
            }
            return Err(Error::forbidden(MAY_NOT_UNREGISTER));
        };
        if !registration.granted {
            let held = self.query.actions(caller, KIND.into(), None).await?;
            if !held.global.iter().any(|action| action == OWNER_ACTION) {
                return Err(Error::unavailable(REGISTRATION_PENDING));
            }
            // Spawned so a caller that goes away after the delete cannot leave the grants behind.
            let (store, write) = (self.store.clone(), self.write.clone());
            return tokio::spawn(async move {
                if !store.delete_unsettled(&id).await.map_err(internal)? {
                    return Err(Error::unavailable(UNREGISTER_RACED));
                }
                write.drop_resource(KIND.into(), resource).await
            })
            .await
            .map_err(internal)?;
        }
        let by = registrant(&caller);
        let held = self.query.actions(caller, KIND.into(), Some(resource.clone())).await?;
        if !holds(&held, OWNER_ACTION) {
            return Err(Error::forbidden(MAY_NOT_UNREGISTER));
        }
        // Spawned so a caller that goes away after the delete cannot leave the grants behind.
        let (store, bus, write) = (self.store.clone(), self.bus.clone(), self.write.clone());
        tokio::spawn(async move {
            delete_granted(&store, &bus, &id, by).await?;
            write.drop_resource(KIND.into(), resource).await
        })
        .await
        .map_err(internal)?
    }

    /// Renames `id` to `name`; the caller must hold [`OWNER_ACTION`] on it, globally or on the
    /// repository, and that is checked before anything else, so a caller without it learns
    /// nothing, whatever the name. Then `name` passes the checks of `register`; an unregistered id
    /// is NotFound [`UNKNOWN_REPOSITORY`] and a row whose creator grant is not settled is
    /// Unavailable [`REGISTRATION_PENDING`]. The stored name is Ok and writes nothing. Names are not
    /// unique here (Lore owns name uniqueness), so a rename never conflicts. The new name and its
    /// `renamed` event commit in one transaction while the row is still granted; a row deleted or
    /// ungranted since the read is NotFound and emits nothing.
    pub(crate) async fn rename(&self, caller: Principal, id: Vec<u8>, name: String) -> Result<(), Error> {
        let id = repository_id(&id)?;
        let by = registrant(&caller);
        let held = self.query.actions(caller, KIND.into(), Some(to_hex(&id))).await?;
        if !holds(&held, OWNER_ACTION) {
            return Err(Error::forbidden(MAY_NOT_RENAME));
        }
        check_name(&name)?;
        let Some(registration) = self.store.registration(&id).await.map_err(internal)? else {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        };
        if !registration.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        if registration.name == name {
            return Ok(());
        }
        rename_granted(&self.store, &self.bus, &id, name, by).await
    }

    /// One page of the repositories on which `caller` holds [`READ`], each with the actions it
    /// holds there (global and on the repository, never [`CREATE_REPO`]). `limit` 0 is
    /// Invalid, over [`MAX_PAGE_LIMIT`] is clamped. A row whose creator grant is not settled is
    /// never listed. A resource authz lists that is not 32 lowercase hex characters, not
    /// registered or not granted is skipped, so a page can be short.
    pub(crate) async fn list(&self, caller: Principal, cursor: Option<String>, limit: u32) -> Result<Page, Error> {
        let (ids, next) = self.readable(&caller, cursor, limit).await?;
        let mut repositories = Vec::with_capacity(ids.len());
        for id in ids {
            let held = self
                .query
                .actions(caller.clone(), KIND.into(), Some(to_hex(&id)))
                .await?;
            repositories.push(Listed {
                id,
                permissions: permissions(&held),
            });
        }
        Ok(Page { repositories, next })
    }

    /// The ids of one page of [`Service::list`] and the next cursor, without asking authz for
    /// the actions held on each.
    pub(crate) async fn readable(
        &self,
        caller: &Principal,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<(Vec<RepositoryId>, Option<String>), Error> {
        if limit == 0 {
            return Err(Error::invalid(ZERO_LIMIT));
        }
        let limit = limit.min(MAX_PAGE_LIMIT);
        let cursor = cursor.as_deref().map(parse_cursor).transpose()?;
        let authz_cursor = match &cursor {
            Some(Cursor::Only(inner)) => Some(inner.clone()),
            _ => None,
        };
        let readable = self
            .query
            .resources_for(caller.clone(), KIND.into(), READ.into(), authz_cursor, limit)
            .await?;
        let (ids, next) = match (readable, cursor) {
            (Resources::All, None) => self.all_page(None, limit).await?,
            (Resources::All, Some(Cursor::All(after))) => self.all_page(Some(&after), limit).await?,
            (Resources::Only { resources, next }, None | Some(Cursor::Only(_))) => {
                let listed: Vec<RepositoryId> = resources.iter().filter_map(|resource| from_hex(resource)).collect();
                let registered = self.store.registered(&listed).await.map_err(internal)?;
                let ids = listed.into_iter().filter(|id| registered.contains(id)).collect();
                (ids, next.map(|inner| format!("{ONLY_TAG}{inner}")))
            }
            _ => return Err(Error::invalid(MALFORMED_CURSOR)),
        };
        Ok((ids, next))
    }

    async fn all_page(
        &self,
        after: Option<&RepositoryId>,
        limit: u32,
    ) -> Result<(Vec<RepositoryId>, Option<String>), Error> {
        let limit = limit as usize;
        let mut ids = self.store.page(after, limit as i64 + 1).await.map_err(internal)?;
        if ids.len() <= limit {
            return Ok((ids, None));
        }
        ids.truncate(limit);
        let next = ids.last().map(|id| format!("{ALL_TAG}{}", to_hex(id)));
        Ok((ids, next))
    }
}

/// Inserts the row and settles its creator grant. When this call inserted it, `caller` is
/// granted and the row marked granted; a failed grant deletes the row unless a repeat has marked
/// it granted meanwhile. When the row was there, see [`Service::register`].
async fn insert_and_grant(
    store: &Store,
    bus: &Bus,
    write: &dyn AuthzWrite,
    caller: Principal,
    id: RepositoryId,
    name: String,
) -> Result<(), Error> {
    let resource = to_hex(&id);
    for _ in 0..INSERT_ATTEMPTS {
        if store.insert(&id, &name, &registrant(&caller)).await.map_err(internal)? {
            if let Err(e) = write.grant_creator(KIND.into(), resource.clone(), caller.clone()).await {
                undo_insert(store, &id, &caller, &resource).await;
                return Err(e);
            }
            return mark_granted(store, bus, &id, &caller).await;
        }
        match store.registration(&id).await.map_err(internal)? {
            Some(Registration { name: registered, .. }) if registered != name => {
                return Err(Error::conflict(REGISTERED_ELSEWHERE));
            }
            Some(Registration { granted: true, .. }) => return Ok(()),
            // The inserting caller again, its grant not marked: the grant is idempotent. An
            // unreachable authz leaves the row for the next repeat; any other error is terminal
            // (Conflict `RESOURCE_DROPPED` once a global owner removed the row), so it goes.
            Some(Registration { registered_by, .. }) if registered_by == registrant(&caller) => {
                if let Err(e) = write.grant_creator(KIND.into(), resource.clone(), caller.clone()).await {
                    if e.status != Status::Unavailable {
                        undo_insert(store, &id, &caller, &resource).await;
                    }
                    return Err(e);
                }
                return mark_granted(store, bus, &id, &caller).await;
            }
            Some(_) => return Err(Error::unavailable(REGISTRATION_PENDING)),
            // Unregistered between the insert and the read: insert again.
            None => continue,
        }
    }
    Err(Error::unavailable(REGISTER_RACED))
}

/// Deletes the row `caller` inserted while it is not granted, after its grant failed. The id's
/// create intent stays, so the bridge's repeat within its expiry registers as the user again;
/// [`mark_granted`] or the prune removes it.
async fn undo_insert(store: &Store, id: &RepositoryId, caller: &Principal, resource: &str) {
    if let Err(undo) = store.delete_pending(id, &registrant(caller)).await {
        tracing::error!(%resource, error = %undo, "lorehub: a repository whose creator grant failed stays registered without an owner");
    }
}

/// Marks the row `caller` inserted granted, after its creator grant, and emits
/// `lorehub.repository_changed` `registered` in the same transaction, which also deletes the id's
/// create intent; a row granted already emits nothing. Unavailable [`REGISTER_RACED`] when the row
/// is gone.
async fn mark_granted(store: &Store, bus: &Bus, id: &RepositoryId, caller: &Principal) -> Result<(), Error> {
    let by = registrant(caller);
    let mut tx = store.pool.begin().await.map_err(internal)?;
    match store.mark_granted(&mut tx, id, &by).await.map_err(internal)? {
        Marked::Now(name) => emit_changed(bus, &mut tx, id, name, CHANGE_REGISTERED, by).await?,
        Marked::Already => {}
        Marked::Gone => return Err(Error::unavailable(REGISTER_RACED)),
    }
    store.drop_intent(&mut *tx, id, CREATE_INTENT).await.map_err(internal)?;
    tx.commit().await.map_err(internal)
}

/// Deletes the granted row of `id` and its delete intent and emits `lorehub.repository_changed`
/// `unregistered` by `by` in the same transaction; a row granted or gone meanwhile deletes and
/// emits nothing.
async fn delete_granted(store: &Store, bus: &Bus, id: &RepositoryId, by: String) -> Result<(), Error> {
    let mut tx = store.pool.begin().await.map_err(internal)?;
    if let Some(name) = store.delete_granted(&mut tx, id).await.map_err(internal)? {
        emit_changed(bus, &mut tx, id, name, CHANGE_UNREGISTERED, by).await?;
        store.drop_intent(&mut *tx, id, DELETE_INTENT).await.map_err(internal)?;
    }
    tx.commit().await.map_err(internal)
}

/// [`rename_on`] in a transaction of its own, committed when it succeeds.
pub(crate) async fn rename_granted(
    store: &Store,
    bus: &Bus,
    id: &RepositoryId,
    name: String,
    by: String,
) -> Result<(), Error> {
    let mut tx = store.pool.begin().await.map_err(internal)?;
    rename_on(store, bus, &mut tx, id, name, by).await?;
    tx.commit().await.map_err(internal)
}

/// Renames the granted row of `id` to `name` on `conn`, deciding on the row version
/// [`Store::rename_granted`] holds locked: a different name is written and emits
/// `lorehub.repository_changed` `renamed` by `by` on `conn`; the same name writes and emits
/// nothing; no granted row to lock is NotFound [`UNKNOWN_REPOSITORY`].
pub(crate) async fn rename_on(
    store: &Store,
    bus: &Bus,
    conn: &mut sqlx::PgConnection,
    id: &RepositoryId,
    name: String,
    by: String,
) -> Result<(), Error> {
    match store.rename_granted(conn, id, &name).await.map_err(internal)? {
        Renamed::Now => emit_changed(bus, conn, id, name, CHANGE_RENAMED, by).await,
        Renamed::Same => Ok(()),
        Renamed::Gone => Err(Error::not_found(UNKNOWN_REPOSITORY)),
    }
}

async fn emit_changed(
    bus: &Bus,
    conn: &mut sqlx::PgConnection,
    id: &RepositoryId,
    name: String,
    change: &str,
    by: String,
) -> Result<(), Error> {
    let changed = RepositoryChanged {
        repository: to_hex(id),
        name,
        change: change.to_string(),
        by,
    };
    let row = Row {
        repository: id,
        branch: None,
        actor: Some(&changed.by),
    };
    record(conn, bus, &REPOSITORY_CHANGED, &changed, row)
        .await
        .map_err(|e| Error::internal(e.to_string()))
}

pub(crate) fn internal(e: impl Display) -> Error {
    Error::internal(format!("lorehub: {e}"))
}

/// How `registered_by` names `caller`: a user by its id, a client by its id after `client:`. A
/// user id is a uuid, so the two never meet, whatever ids accounts gives its clients.
pub(crate) fn registrant(caller: &Principal) -> String {
    match caller.kind {
        PrincipalKind::User => caller.id.clone(),
        PrincipalKind::Client => format!("client:{}", caller.id),
    }
}

fn repository_id(id: &[u8]) -> Result<RepositoryId, Error> {
    id.try_into().map_err(|_| Error::invalid(MALFORMED_ID))
}

/// Refuses a name over [`MAX_NAME_BYTES`] or one Lore's name rule refuses (lore-revision
/// `repository::is_valid_name`): `/`-separated segments, none empty or starting with `.`, holding
/// only ASCII alphanumerics, `-`, `_` and `.`. Every write of `lorehub.repositories.name` passes it, so
/// the portal can print a name unquoted in a shell command.
pub(crate) fn check_name(name: &str) -> Result<(), Error> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.');
    let segments = name
        .split('/')
        .all(|segment| !segment.is_empty() && !segment.starts_with('.'));
    if name.len() > MAX_NAME_BYTES || !name.chars().all(allowed) || !segments {
        return Err(Error::invalid(MALFORMED_NAME));
    }
    Ok(())
}

pub(crate) fn holds(held: &Actions, action: &str) -> bool {
    held.global.iter().chain(&held.resource).any(|a| a == action)
}

/// The lorehub actions `held` holds, global and on the resource, in catalog order, without
/// [`CREATE_REPO`].
pub(crate) fn permissions(held: &Actions) -> Vec<String> {
    ACTIONS
        .iter()
        .filter(|action| **action != CREATE_REPO && holds(held, action))
        .map(|action| action.to_string())
        .collect()
}

// The user op's cursor bound is authz's plus the tag, so list never refuses its own next cursor.
const _: () = assert!(lorehubapi::MAX_CURSOR_BYTES == MAX_CURSOR_BYTES + ONLY_TAG.len());

fn parse_cursor(cursor: &str) -> Result<Cursor, Error> {
    if let Some(hex) = cursor.strip_prefix(ALL_TAG) {
        return from_hex(hex)
            .map(Cursor::All)
            .ok_or_else(|| Error::invalid(MALFORMED_CURSOR));
    }
    match cursor.strip_prefix(ONLY_TAG) {
        Some(inner) if !inner.is_empty() && inner.len() <= MAX_CURSOR_BYTES => Ok(Cursor::Only(inner.into())),
        _ => Err(Error::invalid(MALFORMED_CURSOR)),
    }
}

/// `bytes` as lowercase hex; a repository id's is its authz resource, 32 characters.
pub(crate) fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The id a resource names, `None` unless it is 32 lowercase hex characters.
pub(crate) fn from_hex(resource: &str) -> Option<RepositoryId> {
    hex_array(resource)
}

/// The `N` bytes `hex` spells, `None` unless it is `2 * N` lowercase hex characters.
pub(crate) fn hex_array<const N: usize>(hex: &str) -> Option<[u8; N]> {
    let digits = hex.as_bytes();
    if digits.len() != 2 * N || !digits.iter().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let mut bytes = [0u8; N];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(bytes)
}
