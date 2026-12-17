//! The grant writes on a resource. Each takes the resource's advisory lock first, so a write
//! given `keep` counts the users holding that action before and after its own write with no
//! other grant write on the resource in between.

use authzapi::LAST_HOLDER;

use super::*;

impl Service {
    /// `grant` with `role`, or `grant_creator` with `None`: the kind's creator role. `held`
    /// is what the write checks the principal's current role on the resource against; `keep`
    /// the action it must leave a user holding there.
    pub(super) async fn grant_role(
        &self,
        kind: String,
        resource: String,
        principal: Principal,
        role: Option<String>,
        held: Held,
        keep: Option<String>,
    ) -> Result<(), Error> {
        check_name("kind", &kind)?;
        check_resource(&resource)?;
        let (principal_kind, principal_id) = write_principal(&principal)?;
        if let Some(role) = &role {
            check_name("role", role)?;
        }
        if let Held::Role(expected) = &held {
            check_name("expected", expected)?;
        }
        if let Some(action) = &keep {
            check_name("keep", action)?;
        }
        self.require_principal(principal_kind, &principal_id).await?;

        let mut tx = self.begin().await?;
        self.store
            .lock_tx(&mut tx, resource_lock_key(&kind, &resource))
            .await
            .map_err(internal)?;
        let principal_lock = principal_lock_key(principal_kind, &principal_id);
        self.store.lock_tx(&mut tx, principal_lock).await.map_err(internal)?;
        let k = self.kind_in(&mut tx, &kind, Lock::None).await?;
        let role = role.unwrap_or(k.creator_role);
        self.hold_role(&mut tx, &kind, &role).await?;
        if self
            .store
            .is_dropped_tx(&mut tx, &kind, &resource)
            .await
            .map_err(internal)?
        {
            return Err(Error::conflict(RESOURCE_DROPPED));
        }
        self.refuse_purged(&mut tx, principal_kind, &principal_id).await?;
        let keep = keep.as_deref();
        let before = self.keepers(&mut tx, &kind, &resource, keep).await?;
        let stored = stored_kind(principal_kind);
        let wrote = match &held {
            Held::Any => {
                self.store
                    .upsert_grant_tx(&mut tx, &kind, &resource, stored, &principal_id, &role)
                    .await
                    .map_err(internal)?;
                true
            }
            Held::Nothing => self
                .store
                .insert_grant_absent_tx(&mut tx, &kind, &resource, stored, &principal_id, &role)
                .await
                .map_err(internal)?,
            Held::Role(expected) => self
                .store
                .change_grant_tx(&mut tx, &kind, &resource, stored, &principal_id, expected, &role)
                .await
                .map_err(internal)?,
        };
        if !wrote {
            let code = if matches!(held, Held::Nothing) {
                ALREADY_GRANTED
            } else {
                GRANT_CHANGED
            };
            return Err(Error::conflict(code));
        }
        self.refuse_last_holder(&mut tx, &kind, &resource, keep, before).await?;
        tx.commit().await.map_err(internal)
    }

    /// [`AuthzWrite::revoke_checked`]: the grant goes only while its role is `shown`. It differs
    /// from the admin page's [`Self::revoke_shown`] in its answers and in `keep`: a malformed
    /// `shown` is Invalid and a refusal is [`GRANT_CHANGED`], where the page answers
    /// [`ROW_CHANGED`] for both.
    pub(crate) async fn revoke_checked_role(
        &self,
        kind: &str,
        resource: &str,
        principal: &Principal,
        shown: &str,
        keep: Option<&str>,
    ) -> Result<(), Error> {
        check_name("shown", shown)?;
        if let Some(action) = keep {
            check_name("keep", action)?;
        }
        if self.delete_grant(kind, resource, principal, Some(shown), keep).await? {
            Ok(())
        } else {
            Err(Error::conflict(GRANT_CHANGED))
        }
    }

    /// As [`AuthzWrite::revoke`], but only while the grant's role is `shown`; one that no
    /// longer is, or none, or a malformed `shown`, answers Conflict [`ROW_CHANGED`] and keeps
    /// its role (the wire's [`Self::revoke_checked_role`] answers in its own codes).
    pub(crate) async fn revoke_shown(
        &self,
        kind: &str,
        resource: &str,
        principal: &Principal,
        shown: &str,
    ) -> Result<(), Error> {
        if self.delete_grant(kind, resource, principal, Some(shown), None).await? {
            Ok(())
        } else {
            Err(Error::conflict(ROW_CHANGED))
        }
    }

    /// Deletes the grant, with `shown` only while its role is `shown`, refused by `keep` as
    /// [`Self::grant_role`] is; whether a row went. The caller checked `keep`.
    pub(super) async fn delete_grant(
        &self,
        kind: &str,
        resource: &str,
        principal: &Principal,
        shown: Option<&str>,
        keep: Option<&str>,
    ) -> Result<bool, Error> {
        check_name("kind", kind)?;
        check_resource(resource)?;
        let (principal_kind, principal_id) = write_principal(principal)?;
        let mut tx = self.begin().await?;
        self.store
            .lock_tx(&mut tx, resource_lock_key(kind, resource))
            .await
            .map_err(internal)?;
        self.kind_in(&mut tx, kind, Lock::None).await?;
        let before = self.keepers(&mut tx, kind, resource, keep).await?;
        let stored = stored_kind(principal_kind);
        let went = self
            .store
            .delete_grant_tx(&mut tx, kind, resource, stored, &principal_id, shown)
            .await
            .map_err(internal)?;
        if went {
            self.refuse_last_holder(&mut tx, kind, resource, keep, before).await?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(went)
    }

    /// The users holding `keep` on the resource, or 0 without `keep`.
    async fn keepers(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        resource: &str,
        keep: Option<&str>,
    ) -> Result<i64, Error> {
        match keep {
            Some(action) => self
                .store
                .keepers_tx(conn, kind, resource, action)
                .await
                .map_err(internal),
            None => Ok(0),
        }
    }

    /// Conflict [`LAST_HOLDER`] when the write just made left no user holding `keep` on the
    /// resource while `before` did; the caller then drops its transaction, writing nothing.
    async fn refuse_last_holder(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        resource: &str,
        keep: Option<&str>,
        before: i64,
    ) -> Result<(), Error> {
        if before > 0 && self.keepers(conn, kind, resource, keep).await? == 0 {
            return Err(Error::conflict(LAST_HOLDER));
        }
        Ok(())
    }
}
