use std::collections::BTreeMap;

use authzapi::{Grant, GrantsPage, RoleDecl, RoleInfo, MAX_ROLE_DECLS};

use super::*;

#[async_trait]
impl AuthzCatalog for Service {
    async fn declare_kind(&self, kind: String, owner: String, actions: Vec<String>) -> Result<(), Error> {
        check_name("kind", &kind)?;
        check_name("owner", &owner)?;
        let actions = action_set(actions)?;

        // The boot-time redeclaration: an unchanged set writes nothing. The set is stored sorted.
        if let Some(row) = self.store.kind(&kind).await.map_err(internal)? {
            if row.owner != owner {
                return Err(Error::conflict(KIND_OWNED_ELSEWHERE));
            }
            if row.actions == actions {
                return Ok(());
            }
        }

        // Two rounds: a first declaration that loses the insert race reads the winner's row.
        for _ in 0..2 {
            let mut tx = self.begin().await?;
            let Some(row) = self
                .store
                .kind_tx(&mut tx, &kind, Lock::Update)
                .await
                .map_err(internal)?
            else {
                if !self
                    .store
                    .insert_kind_tx(&mut tx, &kind, &owner, &actions, CREATOR_ROLE)
                    .await
                    .map_err(internal)?
                {
                    continue;
                }
                // Every role insert checks its kind first, so an undeclared kind has no roles.
                if self
                    .store
                    .insert_role_tx(&mut tx, &kind, CREATOR_ROLE, &[], true)
                    .await
                    .map_err(internal)?
                    .is_none()
                {
                    return Err(Error::internal("authz: creator role exists for an undeclared kind"));
                }
                return tx.commit().await.map_err(internal);
            };
            if row.owner != owner {
                return Err(Error::conflict(KIND_OWNED_ELSEWHERE));
            }
            if row.actions != actions {
                self.store
                    .set_kind_actions_tx(&mut tx, &kind, &actions)
                    .await
                    .map_err(internal)?;
            }
            return tx.commit().await.map_err(internal);
        }
        Err(Error::internal("authz: declare_kind found no row after a lost insert"))
    }

    async fn declare_roles(&self, kind: String, owner: String, roles: Vec<RoleDecl>) -> Result<(), Error> {
        check_name("kind", &kind)?;
        check_name("owner", &owner)?;
        if roles.len() > MAX_ROLE_DECLS {
            return Err(Error::invalid(format!("roles: at most {MAX_ROLE_DECLS}")));
        }
        // Keyed by name, so every declaration inserts, and takes row locks, in one order.
        let mut decls = BTreeMap::new();
        for role in roles {
            check_name("role", &role.name)?;
            if decls.contains_key(&role.name) {
                return Err(Error::invalid("roles: repeated role"));
            }
            let actions = action_set(role.actions)?;
            decls.insert(role.name, actions);
        }

        let mut tx = self.begin().await?;
        let row = self.kind_in(&mut tx, &kind, Lock::Share).await?;
        if row.owner != owner {
            return Err(Error::conflict(KIND_OWNED_ELSEWHERE));
        }
        for actions in decls.values() {
            check_in_catalog(&row, actions)?;
        }
        for (name, actions) in &decls {
            self.store
                .insert_role_tx(&mut tx, &kind, name, actions, false)
                .await
                .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)
    }

    async fn declare_resource_server(&self, kind: String, owner: String, server: ResourceServer) -> Result<(), Error> {
        check_name("kind", &kind)?;
        check_name("owner", &owner)?;
        server.validate()?;

        let mut tx = self.begin().await?;
        self.store
            .lock_wait_tx(&mut tx, resource_servers_lock_key(), self.lock_wait)
            .await
            .map_err(busy_or_internal)?;
        let row = self
            .store
            .kind_tx(&mut tx, &kind, Lock::None)
            .await
            .map_err(busy_or_internal)?
            .ok_or_else(unknown_kind)?;
        if row.owner != owner {
            return Err(Error::conflict(KIND_OWNED_ELSEWHERE));
        }
        check_in_catalog(&row, &server.actions)?;
        let audience = canonical_audience(&server.audience);
        for other in self.store.resource_servers(&mut tx).await.map_err(busy_or_internal)? {
            if other.kind == kind {
                continue;
            }
            if canonical_audience(&other.server.audience) == audience {
                return Err(Error::conflict(AUDIENCE_TAKEN));
            }
            if resource_templates_overlap(&other.server.resource_template, &server.resource_template)? {
                return Err(Error::conflict(RESOURCE_TEMPLATE_OVERLAPS));
            }
        }
        self.store
            .upsert_resource_server_tx(&mut tx, &kind, &server)
            .await
            .map_err(busy_or_internal)?;
        tx.commit().await.map_err(internal)
    }
}

#[async_trait]
impl AuthzWrite for Service {
    async fn grant(&self, kind: String, resource: String, principal: Principal, role: String) -> Result<(), Error> {
        self.grant_role(kind, resource, principal, Some(role), Held::Any, None)
            .await
    }

    async fn revoke(&self, kind: String, resource: String, principal: Principal) -> Result<(), Error> {
        self.delete_grant(&kind, &resource, &principal, None, None)
            .await
            .map(drop)
    }

    async fn grant_checked(
        &self,
        kind: String,
        resource: String,
        principal: Principal,
        expected: Option<String>,
        role: String,
        keep: Option<String>,
    ) -> Result<(), Error> {
        let held = expected.map_or(Held::Nothing, Held::Role);
        self.grant_role(kind, resource, principal, Some(role), held, keep).await
    }

    async fn revoke_checked(
        &self,
        kind: String,
        resource: String,
        principal: Principal,
        shown: String,
        keep: Option<String>,
    ) -> Result<(), Error> {
        self.revoke_checked_role(&kind, &resource, &principal, &shown, keep.as_deref())
            .await
    }

    async fn grant_global_checked(
        &self,
        kind: String,
        principal: Principal,
        expected: Option<String>,
        role: String,
    ) -> Result<(), Error> {
        self.grant_global_checked_role(&kind, &principal, expected, &role).await
    }

    async fn revoke_global_checked(&self, kind: String, principal: Principal, shown: String) -> Result<(), Error> {
        self.revoke_global_checked_role(&kind, &principal, &shown).await
    }

    async fn grant_creator(&self, kind: String, resource: String, principal: Principal) -> Result<(), Error> {
        self.grant_role(kind, resource, principal, None, Held::Any, None).await
    }

    async fn drop_resource(&self, kind: String, resource: String) -> Result<(), Error> {
        check_name("kind", &kind)?;
        check_resource(&resource)?;
        let mut tx = self.begin().await?;
        self.store
            .lock_tx(&mut tx, resource_lock_key(&kind, &resource))
            .await
            .map_err(internal)?;
        self.kind_in(&mut tx, &kind, Lock::None).await?;
        self.store
            .drop_resource_tx(&mut tx, &kind, &resource)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)
    }
}

/// Every query validates its whole input before its first statement. Holder answers leave out
/// a user authz has recorded as deleted; every action list is filtered by the kind's current
/// catalog in SQL (`store::ROLE_ANSWER`).
#[async_trait]
impl AuthzQuery for Service {
    async fn roles(&self, kind: String) -> Result<Vec<RoleInfo>, Error> {
        let roles = self.roles_of_kind(&kind).await?;
        Ok(roles
            .into_iter()
            .map(|r| RoleInfo {
                name: r.name,
                actions: r.actions,
            })
            .collect())
    }

    async fn actions(&self, principal: Principal, kind: String, resource: Option<String>) -> Result<Actions, Error> {
        let (_, global, on_resource) = self.answer(&principal, &kind, resource.as_deref()).await?;
        let actions = |held: Option<HeldRole>| held.map(|h| h.actions).unwrap_or_default();
        Ok(Actions {
            global: actions(global),
            resource: actions(on_resource),
        })
    }

    async fn resources_for(
        &self,
        principal: Principal,
        kind: String,
        action: String,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<Resources, Error> {
        let (principal_kind, principal_id) = query_principal(&principal)?;
        check_name("kind", &kind)?;
        check_name("action", &action)?;
        let after = cursor.as_deref().map(decode_resources_cursor).transpose()?;
        let limit = page_limit(limit)?;
        let (in_catalog, global) = self
            .store
            .action_scope(&kind, &action, principal_kind, &principal_id)
            .await
            .map_err(internal)?
            .ok_or_else(unknown_kind)?;
        if !in_catalog {
            return Err(Error::invalid(UNKNOWN_ACTION));
        }
        if global {
            return Ok(Resources::All);
        }
        let mut resources = self
            .store
            .resources_page(
                &kind,
                &action,
                principal_kind,
                &principal_id,
                after.as_deref(),
                limit as i64 + 1,
            )
            .await
            .map_err(internal)?;
        let next = cut_page(&mut resources, limit).map(|r| encode_cursor(RESOURCES_CURSOR, &[r.as_str()]));
        Ok(Resources::Only { resources, next })
    }

    async fn holders(
        &self,
        kind: String,
        resource: String,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<HoldersPage, Error> {
        check_name("kind", &kind)?;
        check_resource(&resource)?;
        let after = cursor.as_deref().map(decode_holders_cursor).transpose()?;
        let limit = page_limit(limit)?;
        self.kind_now(&kind).await?;
        let mut rows = self
            .store
            .holders_page(
                &kind,
                &resource,
                after.as_ref().map(|(k, id)| (k.as_str(), id.as_str())),
                limit as i64 + 1,
            )
            .await
            .map_err(internal)?;
        let next =
            cut_page(&mut rows, limit).map(|(k, id, _)| encode_cursor(HOLDERS_CURSOR, &[k.as_str(), id.as_str()]));
        let holders = rows
            .into_iter()
            .map(|(k, id, role)| {
                Ok(Holder {
                    principal: principal_of(&k, id)?,
                    role,
                    global: false,
                })
            })
            .collect::<Result<_, Error>>()?;
        Ok(HoldersPage { holders, next })
    }

    async fn holders_of_kind(&self, kind: String, cursor: Option<String>, limit: u32) -> Result<HoldersPage, Error> {
        check_name("kind", &kind)?;
        let after = cursor.as_deref().map(decode_holders_of_kind_cursor).transpose()?;
        let limit = page_limit(limit)?;
        self.kind_now(&kind).await?;
        let mut rows = self
            .store
            .holders_of_kind_page(
                &kind,
                after
                    .as_ref()
                    .map(|(k, id, g, role)| (k.as_str(), id.as_str(), *g, role.as_str())),
                limit as i64 + 1,
            )
            .await
            .map_err(internal)?;
        let next = cut_page(&mut rows, limit).map(|(k, id, global, role)| {
            encode_cursor(
                HOLDERS_OF_KIND_CURSOR,
                &[k.as_str(), if *global { "g" } else { "r" }, role.as_str(), id.as_str()],
            )
        });
        let holders = rows
            .into_iter()
            .map(|(k, id, global, role)| {
                Ok(Holder {
                    principal: principal_of(&k, id)?,
                    role,
                    global,
                })
            })
            .collect::<Result<_, Error>>()?;
        Ok(HoldersPage { holders, next })
    }

    async fn grants_of(
        &self,
        principal: Principal,
        kind: String,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<GrantsPage, Error> {
        let (principal_kind, principal_id) = query_principal(&principal)?;
        check_name("kind", &kind)?;
        let after = cursor.as_deref().map(decode_grants_of_cursor).transpose()?;
        let limit = page_limit(limit)?;
        self.kind_now(&kind).await?;
        let mut rows = self
            .store
            .grants_of_page(&kind, principal_kind, &principal_id, after.as_deref(), limit as i64 + 1)
            .await
            .map_err(internal)?;
        let next =
            cut_page(&mut rows, limit).map(|(resource, _)| encode_cursor(GRANTS_OF_CURSOR, &[resource.as_str()]));
        let grants = rows
            .into_iter()
            .map(|(resource, role)| Grant { resource, role })
            .collect();
        Ok(GrantsPage { grants, next })
    }

    async fn global_role(&self, principal: Principal, kind: String) -> Result<Option<String>, Error> {
        let (principal_kind, principal_id) = query_principal(&principal)?;
        check_name("kind", &kind)?;
        self.kind_now(&kind).await?;
        self.store
            .global_role_of(&kind, principal_kind, &principal_id)
            .await
            .map_err(internal)
    }

    async fn resource_access(&self, principal: Principal, resource: String) -> Result<ResourceAccess, Error> {
        let (principal_kind, principal_id) = query_principal(&principal)?;
        if resource.len() > MAX_RESOURCE_URL_BYTES {
            return Ok(ResourceAccess::NotAResource);
        }
        let servers = self.resource_servers().await?;
        let (stored, id) = match matching(&servers, &resource).as_slice() {
            [] => return Ok(ResourceAccess::NotAResource),
            [found] => *found,
            _ => return Err(Error::internal("authz: two resource servers admit one resource")),
        };
        let (catalog, global, on_resource) = self
            .held_on_server(&stored.kind, (principal_kind, &principal_id), Some(id))
            .await?;
        let server = &stored.server;
        let Some(permission) = server_permission(server, catalog, &[global, on_resource]) else {
            return Ok(ResourceAccess::Denied);
        };
        let resource_id = render(&server.resource_id_template, id);
        let grant = ResourceGrant {
            resource_id,
            permission,
        };
        let root_domains = server.root_domains.clone();
        Ok(ResourceAccess::Granted {
            audience: server.audience.clone(),
            root_domains,
            grant,
        })
    }

    async fn audience_access(&self, principal: Principal, audience: String) -> Result<ResourceAccess, Error> {
        let (principal_kind, principal_id) = query_principal(&principal)?;
        if audience.len() > MAX_RESOURCE_AUDIENCE_BYTES {
            return Err(Error::invalid(format!(
                "audience: at most {MAX_RESOURCE_AUDIENCE_BYTES} bytes"
            )));
        }
        let servers = self.resource_servers().await?;
        let wanted = canonical_audience(&audience);
        let found: Vec<&ResourceServerRow> = servers
            .iter()
            .filter(|row| canonical_audience(&row.server.audience) == wanted)
            .collect();
        let stored = match found.as_slice() {
            [] => return Ok(ResourceAccess::NotAResource),
            [found] => *found,
            _ => return Err(Error::internal("authz: two resource servers share one audience")),
        };
        let (catalog, global, _) = self
            .held_on_server(&stored.kind, (principal_kind, &principal_id), None)
            .await?;
        let server = &stored.server;
        let Some(permission) = server_permission(server, catalog, &[global]) else {
            let action = &server.required_action;
            let on_one = server.actions.contains(action)
                && self
                    .store
                    .holds_on_any_resource(&stored.kind, principal_kind, &principal_id, action)
                    .await
                    .map_err(internal)?;
            if !on_one {
                return Ok(ResourceAccess::Denied);
            }
            let root_domains = server.root_domains.clone();
            return Ok(ResourceAccess::Listing {
                audience: server.audience.clone(),
                root_domains,
            });
        };
        let grant = ResourceGrant {
            resource_id: server.resource_wildcard.clone(),
            permission,
        };
        let root_domains = server.root_domains.clone();
        Ok(ResourceAccess::Granted {
            audience: server.audience.clone(),
            root_domains,
            grant,
        })
    }
}
