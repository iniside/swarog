//! The SQL layer. Transactional steps take the caller's `&mut PgConnection`, so the service
//! composes a lock, its checks and the write into one transaction; the rules live in
//! `service.rs`.

use std::time::Duration;

use authzapi::ResourceServer;
use sqlx::{PgConnection, PgPool};

/// FNV-1a over `namespace` and `parts`, as a Postgres advisory-lock key.
fn lock_key(namespace: &[u8], parts: &[&[u8]]) -> i64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut h = OFFSET_BASIS;
    for b in namespace.iter().chain(parts.iter().flat_map(|p| p.iter())) {
        h ^= *b as u64;
        h = h.wrapping_mul(PRIME);
    }
    h as i64
}

/// The per-player lock key over the canonical player id.
pub(crate) fn player_lock_key(player_id: &str) -> i64 {
    lock_key(b"authz.player/", &[player_id.as_bytes()])
}

/// The per-client lock key over the client id, in a key space apart from the players'.
pub(crate) fn client_lock_key(client_id: &str) -> i64 {
    lock_key(b"authz.client/", &[client_id.as_bytes()])
}

/// The per-resource lock key. A kind name holds no `/`, so the kind and the resource are
/// never ambiguous.
pub(crate) fn resource_lock_key(kind: &str, resource: &str) -> i64 {
    lock_key(b"authz.resource/", &[kind.as_bytes(), b"/", resource.as_bytes()])
}

/// The one lock every resource server declaration takes.
pub(crate) fn resource_servers_lock_key() -> i64 {
    lock_key(b"authz.resource_servers", &[])
}

/// The row lock a transactional read takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lock {
    None,
    KeyShare,
    Share,
    Update,
}

impl Lock {
    fn clause(self) -> &'static str {
        match self {
            Lock::None => "",
            Lock::KeyShare => " FOR KEY SHARE",
            Lock::Share => " FOR SHARE",
            Lock::Update => " FOR UPDATE",
        }
    }
}

/// A `kinds` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KindRow {
    pub(crate) owner: String,
    pub(crate) actions: Vec<String>,
    pub(crate) creator_role: String,
    pub(crate) revision: i64,
}

/// A `roles` row's edit state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RoleRow {
    pub(crate) full_catalog: bool,
    pub(crate) revision: i64,
}

/// A declared kind as the operator page lists it: its row and how many roles it has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KindEntry {
    pub(crate) kind: String,
    pub(crate) row: KindRow,
    pub(crate) roles: i64,
}

/// A role as the operator page shows it. `holders` counts every grant and global role row
/// naming it, a deleted player's not yet swept included, as `role_held_tx` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RoleEntry {
    pub(crate) name: String,
    pub(crate) actions: Vec<String>,
    pub(crate) full_catalog: bool,
    pub(crate) revision: i64,
    pub(crate) holders: i64,
}

/// A role a principal holds and the actions it answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeldRole {
    pub(crate) role: String,
    pub(crate) actions: Vec<String>,
}

type KindTuple = (String, Vec<String>, String, i64);

/// A `resource_servers` row: the kind and its declared server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResourceServerRow {
    pub(crate) kind: String,
    pub(crate) server: ResourceServer,
}

type ResourceServerTuple = (String, String, String, String, String, String, Vec<String>, Vec<String>);

type HeldTuple = (Vec<String>, Option<String>, Option<Vec<String>>, Option<String>, Option<Vec<String>>);

fn held(role: Option<String>, actions: Option<Vec<String>>) -> Option<HeldRole> {
    role.map(|role| HeldRole { role, actions: actions.unwrap_or_default() })
}

fn kind_row((owner, actions, creator_role, revision): KindTuple) -> KindRow {
    KindRow { owner, actions, creator_role, revision }
}

/// A role's actions as an answer, over a role row `r` and its kind row `k`: the whole current
/// catalog for a `full_catalog` role, else the role's stored actions the catalog still lists,
/// in catalog order. A redeclare that drops an action drops it from every answer at once.
const ROLE_ANSWER: &str = "CASE WHEN r.full_catalog THEN k.actions ELSE ARRAY(\
    SELECT u.a FROM unnest(k.actions) WITH ORDINALITY AS u(a, n) WHERE u.a = ANY(r.actions) ORDER BY u.n) END";

/// Leaves out a holder row `h` of a user or a client authz has recorded as deleted. A user's
/// `principal_id` is the canonical uuid spelling, which is `uuid::text`'s.
const NOT_PURGED: &str = "(NOT EXISTS (SELECT 1 FROM authz.purged_players p \
    WHERE h.principal_kind = 'user' AND p.player_id::text = h.principal_id) \
    AND NOT EXISTS (SELECT 1 FROM authz.purged_clients c \
    WHERE h.principal_kind = 'client' AND c.client_id = h.principal_id))";

pub(crate) struct Store {
    pub(crate) pool: PgPool,
}

impl Store {
    pub(crate) async fn kind(&self, kind: &str) -> Result<Option<KindRow>, sqlx::Error> {
        let row: Option<KindTuple> = sqlx::query_as(
            "SELECT owner, actions, creator_role, revision FROM authz.kinds WHERE kind = $1",
        )
        .bind(kind)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(kind_row))
    }

    /// The kind's row, read under `lock`.
    pub(crate) async fn kind_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        lock: Lock,
    ) -> Result<Option<KindRow>, sqlx::Error> {
        let sql = format!(
            "SELECT owner, actions, creator_role, revision FROM authz.kinds WHERE kind = $1{}",
            lock.clause()
        );
        let row: Option<KindTuple> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(kind)
            .fetch_optional(&mut *conn)
            .await?;
        Ok(row.map(kind_row))
    }

    /// Inserts the kind; `false` when a concurrent first declaration committed it first.
    pub(crate) async fn insert_kind_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        owner: &str,
        actions: &[String],
        creator_role: &str,
    ) -> Result<bool, sqlx::Error> {
        let done = sqlx::query(
            "INSERT INTO authz.kinds (kind, owner, actions, creator_role) VALUES ($1, $2, $3, $4) \
             ON CONFLICT (kind) DO NOTHING",
        )
        .bind(kind)
        .bind(owner)
        .bind(actions)
        .bind(creator_role)
        .execute(&mut *conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    pub(crate) async fn set_kind_actions_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        actions: &[String],
    ) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE authz.kinds SET actions = $2 WHERE kind = $1")
            .bind(kind)
            .bind(actions)
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    /// Compares-and-swaps the creator role on the kind's revision; the new revision, or
    /// `None` when `revision` is stale.
    pub(crate) async fn set_creator_role_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        role: &str,
        revision: i64,
    ) -> Result<Option<i64>, sqlx::Error> {
        sqlx::query_scalar(
            "UPDATE authz.kinds SET creator_role = $2, revision = revision + 1 \
             WHERE kind = $1 AND revision = $3 RETURNING revision",
        )
        .bind(kind)
        .bind(role)
        .bind(revision)
        .fetch_optional(&mut *conn)
        .await
    }

    /// Inserts a role; its revision, or `None` when the kind already has a role of that name.
    pub(crate) async fn insert_role_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        name: &str,
        actions: &[String],
        full_catalog: bool,
    ) -> Result<Option<i64>, sqlx::Error> {
        sqlx::query_scalar(
            "INSERT INTO authz.roles (kind, name, actions, full_catalog) VALUES ($1, $2, $3, $4) \
             ON CONFLICT (kind, name) DO NOTHING RETURNING revision",
        )
        .bind(kind)
        .bind(name)
        .bind(actions)
        .bind(full_catalog)
        .fetch_optional(&mut *conn)
        .await
    }

    /// The role's edit state, read under `lock`.
    pub(crate) async fn role_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        name: &str,
        lock: Lock,
    ) -> Result<Option<RoleRow>, sqlx::Error> {
        let sql = format!(
            "SELECT full_catalog, revision FROM authz.roles WHERE kind = $1 AND name = $2{}",
            lock.clause()
        );
        let row: Option<(bool, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(kind)
            .bind(name)
            .fetch_optional(&mut *conn)
            .await?;
        Ok(row.map(|(full_catalog, revision)| RoleRow { full_catalog, revision }))
    }

    /// Compares-and-swaps the role's actions on its revision; the new revision, or `None`
    /// when `revision` is stale.
    pub(crate) async fn update_role_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        name: &str,
        actions: &[String],
        revision: i64,
    ) -> Result<Option<i64>, sqlx::Error> {
        sqlx::query_scalar(
            "UPDATE authz.roles SET actions = $3, revision = revision + 1 \
             WHERE kind = $1 AND name = $2 AND revision = $4 RETURNING revision",
        )
        .bind(kind)
        .bind(name)
        .bind(actions)
        .bind(revision)
        .fetch_optional(&mut *conn)
        .await
    }

    /// Whether any grant or global role holds the role. The caller holds the role `FOR
    /// UPDATE`, which every grant's `FOR KEY SHARE` on it waits for.
    pub(crate) async fn role_held_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        name: &str,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM authz.grants WHERE kind = $1 AND role = $2) \
             OR EXISTS (SELECT 1 FROM authz.global_roles WHERE kind = $1 AND role = $2)",
        )
        .bind(kind)
        .bind(name)
        .fetch_one(&mut *conn)
        .await
    }

    pub(crate) async fn delete_role_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        name: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM authz.roles WHERE kind = $1 AND name = $2")
            .bind(kind)
            .bind(name)
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    /// As [`Store::lock_tx`], with every lock wait in the rest of the transaction cut off after
    /// `wait` by `lock_timeout`.
    pub(crate) async fn lock_wait_tx(
        &self,
        conn: &mut PgConnection,
        key: i64,
        wait: Duration,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT set_config('lock_timeout', $1, true)")
            .bind(format!("{}ms", wait.as_millis()))
            .execute(&mut *conn)
            .await?;
        self.lock_tx(conn, key).await
    }

    /// Every declared resource server, by kind.
    pub(crate) async fn resource_servers(
        &self,
        conn: &mut PgConnection,
    ) -> Result<Vec<ResourceServerRow>, sqlx::Error> {
        let rows: Vec<ResourceServerTuple> = sqlx::query_as(
            "SELECT kind, audience, resource_template, resource_id_template, resource_wildcard, required_action, \
                    actions, root_domains \
               FROM authz.resource_servers ORDER BY kind",
        )
        .fetch_all(&mut *conn)
        .await?;
        Ok(rows
            .into_iter()
            .map(
                |(
                    kind,
                    audience,
                    resource_template,
                    resource_id_template,
                    resource_wildcard,
                    required_action,
                    actions,
                    root_domains,
                )| {
                    let server = ResourceServer {
                        audience,
                        resource_template,
                        resource_id_template,
                        resource_wildcard,
                        required_action,
                        actions,
                        root_domains,
                    };
                    ResourceServerRow { kind, server }
                },
            )
            .collect())
    }

    /// Inserts or replaces the kind's resource server.
    pub(crate) async fn upsert_resource_server_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        server: &ResourceServer,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO authz.resource_servers \
                    (kind, audience, resource_template, resource_id_template, resource_wildcard, required_action, \
                     actions, root_domains) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
             ON CONFLICT (kind) DO UPDATE SET \
                    audience = EXCLUDED.audience, resource_template = EXCLUDED.resource_template, \
                    resource_id_template = EXCLUDED.resource_id_template, \
                    resource_wildcard = EXCLUDED.resource_wildcard, \
                    required_action = EXCLUDED.required_action, actions = EXCLUDED.actions, \
                    root_domains = EXCLUDED.root_domains, updated_at = now()",
        )
        .bind(kind)
        .bind(&server.audience)
        .bind(&server.resource_template)
        .bind(&server.resource_id_template)
        .bind(&server.resource_wildcard)
        .bind(&server.required_action)
        .bind(&server.actions)
        .bind(&server.root_domains)
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// Taken ON THE TX CONNECTION and released at commit or rollback.
    pub(crate) async fn lock_tx(&self, conn: &mut PgConnection, key: i64) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(key)
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    /// A plain read: the caller holds the resource lock, so a drop either committed before
    /// it or waits for the caller.
    pub(crate) async fn is_dropped_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        resource: &str,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM authz.dropped_resources WHERE kind = $1 AND resource = $2)",
        )
        .bind(kind)
        .bind(resource)
        .fetch_one(&mut *conn)
        .await
    }

    /// A plain read; a writer calls it under the player lock, which the purge sweep takes too.
    pub(crate) async fn is_player_purged_tx(
        &self,
        conn: &mut PgConnection,
        player_id: &str,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM authz.purged_players WHERE player_id = $1::uuid)")
            .bind(player_id)
            .fetch_one(&mut *conn)
            .await
    }

    /// Records the player as deleted. A redelivery changes nothing, `swept_at` included.
    pub(crate) async fn plant_purged_player_tx(
        &self,
        conn: &mut PgConnection,
        player_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("INSERT INTO authz.purged_players (player_id) VALUES ($1::uuid) ON CONFLICT DO NOTHING")
            .bind(player_id)
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    /// Up to `limit` unswept deleted players, lowest id first, row-locked so a concurrent sweep
    /// skips them.
    pub(crate) async fn claim_purged_players_tx(
        &self,
        conn: &mut PgConnection,
        limit: i64,
    ) -> Result<Vec<String>, sqlx::Error> {
        // Qualified: a bare `player_id` names the text output column, which the pending index
        // cannot order.
        sqlx::query_scalar(
            "SELECT player_id::text FROM authz.purged_players \
              WHERE swept_at IS NULL \
              ORDER BY authz.purged_players.player_id \
              LIMIT $1 FOR UPDATE SKIP LOCKED",
        )
        .bind(limit)
        .fetch_all(&mut *conn)
        .await
    }

    /// Deletes the principal's grants and global roles and stamps the player swept.
    pub(crate) async fn sweep_player_tx(
        &self,
        conn: &mut PgConnection,
        principal_kind: &str,
        player_id: &str,
    ) -> Result<(), sqlx::Error> {
        self.delete_principal_rows_tx(&mut *conn, principal_kind, player_id).await?;
        sqlx::query("UPDATE authz.purged_players SET swept_at = now() WHERE player_id = $1::uuid")
            .bind(player_id)
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    /// Deletes the principal's grants and global roles.
    async fn delete_principal_rows_tx(
        &self,
        conn: &mut PgConnection,
        principal_kind: &str,
        principal_id: &str,
    ) -> Result<(), sqlx::Error> {
        for table in ["grants", "global_roles"] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DELETE FROM authz.{table} WHERE principal_kind = $1 AND principal_id = $2"
            )))
            .bind(principal_kind)
            .bind(principal_id)
            .execute(&mut *conn)
            .await?;
        }
        Ok(())
    }

    /// A plain read; a writer calls it under the client lock, which the purge sweep takes too.
    pub(crate) async fn is_client_purged_tx(
        &self,
        conn: &mut PgConnection,
        client_id: &str,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM authz.purged_clients WHERE client_id = $1)")
            .bind(client_id)
            .fetch_one(&mut *conn)
            .await
    }

    /// Records the client as deleted. A redelivery changes nothing, `swept_at` included.
    pub(crate) async fn plant_purged_client_tx(
        &self,
        conn: &mut PgConnection,
        client_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("INSERT INTO authz.purged_clients (client_id) VALUES ($1) ON CONFLICT DO NOTHING")
            .bind(client_id)
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    /// Up to `limit` unswept deleted clients, lowest id bytewise first, row-locked so a
    /// concurrent sweep skips them.
    pub(crate) async fn claim_purged_clients_tx(
        &self,
        conn: &mut PgConnection,
        limit: i64,
    ) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT client_id FROM authz.purged_clients \
              WHERE swept_at IS NULL \
              ORDER BY client_id \
              LIMIT $1 FOR UPDATE SKIP LOCKED",
        )
        .bind(limit)
        .fetch_all(&mut *conn)
        .await
    }

    /// Deletes the principal's grants and global roles and stamps the client swept.
    pub(crate) async fn sweep_client_tx(
        &self,
        conn: &mut PgConnection,
        principal_kind: &str,
        client_id: &str,
    ) -> Result<(), sqlx::Error> {
        self.delete_principal_rows_tx(&mut *conn, principal_kind, client_id).await?;
        sqlx::query("UPDATE authz.purged_clients SET swept_at = now() WHERE client_id = $1")
            .bind(client_id)
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    pub(crate) async fn upsert_grant_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        resource: &str,
        principal_kind: &str,
        principal_id: &str,
        role: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO authz.grants (kind, resource, principal_kind, principal_id, role) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (kind, resource, principal_kind, principal_id) DO UPDATE SET role = EXCLUDED.role",
        )
        .bind(kind)
        .bind(resource)
        .bind(principal_kind)
        .bind(principal_id)
        .bind(role)
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// Inserts the grant only when the principal holds no role on the resource, in the one
    /// statement; whether a row went in.
    pub(crate) async fn insert_grant_absent_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        resource: &str,
        principal_kind: &str,
        principal_id: &str,
        role: &str,
    ) -> Result<bool, sqlx::Error> {
        let done = sqlx::query(
            "INSERT INTO authz.grants (kind, resource, principal_kind, principal_id, role) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (kind, resource, principal_kind, principal_id) DO NOTHING",
        )
        .bind(kind)
        .bind(resource)
        .bind(principal_kind)
        .bind(principal_id)
        .bind(role)
        .execute(&mut *conn)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Sets the grant's role to `role` only while it is `shown`, in the one statement; whether a
    /// row changed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn change_grant_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        resource: &str,
        principal_kind: &str,
        principal_id: &str,
        shown: &str,
        role: &str,
    ) -> Result<bool, sqlx::Error> {
        let done = sqlx::query(
            "UPDATE authz.grants SET role = $6 \
             WHERE kind = $1 AND resource = $2 AND principal_kind = $3 AND principal_id = $4 AND role = $5",
        )
        .bind(kind)
        .bind(resource)
        .bind(principal_kind)
        .bind(principal_id)
        .bind(shown)
        .bind(role)
        .execute(&mut *conn)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Deletes the grant, or with `shown` only while its role is `shown`, in the one
    /// statement; whether a row went.
    pub(crate) async fn delete_grant(
        &self,
        kind: &str,
        resource: &str,
        principal_kind: &str,
        principal_id: &str,
        shown: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        let done = sqlx::query(
            "DELETE FROM authz.grants \
             WHERE kind = $1 AND resource = $2 AND principal_kind = $3 AND principal_id = $4 \
               AND ($5::text IS NULL OR role = $5)",
        )
        .bind(kind)
        .bind(resource)
        .bind(principal_kind)
        .bind(principal_id)
        .bind(shown)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Deletes every grant on the resource and marks it dropped; dropping it again keeps the
    /// first mark. The rows are locked bytewise by principal first, the purge sweep's player
    /// order, so a drop never holds a row the sweep will want while it waits on one it holds.
    pub(crate) async fn drop_resource_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        resource: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "WITH locked AS MATERIALIZED (\
               SELECT principal_kind, principal_id FROM authz.grants \
                WHERE kind = $1 AND resource = $2 \
                ORDER BY principal_kind COLLATE \"C\", principal_id COLLATE \"C\" FOR UPDATE) \
             DELETE FROM authz.grants g USING locked l \
              WHERE g.kind = $1 AND g.resource = $2 \
                AND g.principal_kind = l.principal_kind AND g.principal_id = l.principal_id",
        )
        .bind(kind)
        .bind(resource)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "INSERT INTO authz.dropped_resources (kind, resource) VALUES ($1, $2) \
             ON CONFLICT (kind, resource) DO NOTHING",
        )
        .bind(kind)
        .bind(resource)
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    pub(crate) async fn upsert_global_role_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        principal_kind: &str,
        principal_id: &str,
        role: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO authz.global_roles (kind, principal_kind, principal_id, role) \
             VALUES ($1, $2, $3, $4) \
             ON CONFLICT (kind, principal_kind, principal_id) DO UPDATE SET role = EXCLUDED.role",
        )
        .bind(kind)
        .bind(principal_kind)
        .bind(principal_id)
        .bind(role)
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// Inserts the principal's global role only when it holds none on the kind, in the one
    /// statement; whether a row went in.
    pub(crate) async fn insert_global_role_absent_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        principal_kind: &str,
        principal_id: &str,
        role: &str,
    ) -> Result<bool, sqlx::Error> {
        let done = sqlx::query(
            "INSERT INTO authz.global_roles (kind, principal_kind, principal_id, role) \
             VALUES ($1, $2, $3, $4) \
             ON CONFLICT (kind, principal_kind, principal_id) DO NOTHING",
        )
        .bind(kind)
        .bind(principal_kind)
        .bind(principal_id)
        .bind(role)
        .execute(&mut *conn)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// The principal's global role on the kind; none for a player or client recorded as deleted.
    pub(crate) async fn global_role_of(
        &self,
        kind: &str,
        principal_kind: &str,
        principal_id: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        let sql = format!(
            "SELECT h.role FROM authz.global_roles h \
             WHERE h.kind = $1 AND h.principal_kind = $2 AND h.principal_id = $3 AND {NOT_PURGED}"
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(kind)
            .bind(principal_kind)
            .bind(principal_id)
            .fetch_optional(&self.pool)
            .await
    }

    /// Sets the principal's global role to `role` only while it is `shown`, in the one
    /// statement; whether a row changed.
    pub(crate) async fn change_global_role_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        principal_kind: &str,
        principal_id: &str,
        shown: &str,
        role: &str,
    ) -> Result<bool, sqlx::Error> {
        let done = sqlx::query(
            "UPDATE authz.global_roles SET role = $5 \
             WHERE kind = $1 AND principal_kind = $2 AND principal_id = $3 AND role = $4",
        )
        .bind(kind)
        .bind(principal_kind)
        .bind(principal_id)
        .bind(shown)
        .bind(role)
        .execute(&mut *conn)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Deletes the principal's global role, or with `shown` only while it is `shown`, in the
    /// one statement; whether a row went.
    pub(crate) async fn delete_global_role(
        &self,
        kind: &str,
        principal_kind: &str,
        principal_id: &str,
        shown: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        let done = sqlx::query(
            "DELETE FROM authz.global_roles \
             WHERE kind = $1 AND principal_kind = $2 AND principal_id = $3 \
               AND ($4::text IS NULL OR role = $4)",
        )
        .bind(kind)
        .bind(principal_kind)
        .bind(principal_id)
        .bind(shown)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// The kind's catalog, the principal's global role and its role on `resource` when one is
    /// asked, each with its answer by [`ROLE_ANSWER`]; `None` when the kind is undeclared. One
    /// statement, so the catalog and both roles are read from one snapshot; the primary keys
    /// allow at most one row per lateral join.
    pub(crate) async fn actions(
        &self,
        kind: &str,
        principal_kind: &str,
        principal_id: &str,
        resource: Option<&str>,
    ) -> Result<Option<(Vec<String>, Option<HeldRole>, Option<HeldRole>)>, sqlx::Error> {
        let sql = format!(
            "SELECT k.actions, gr.role, gr.actions, rr.role, rr.actions FROM authz.kinds k \
             LEFT JOIN LATERAL (SELECT g.role, {ROLE_ANSWER} AS actions FROM authz.global_roles g \
              JOIN authz.roles r ON r.kind = g.kind AND r.name = g.role \
              WHERE g.kind = k.kind AND g.principal_kind = $2 AND g.principal_id = $3) gr ON true \
             LEFT JOIN LATERAL (SELECT g.role, {ROLE_ANSWER} AS actions FROM authz.grants g \
              JOIN authz.roles r ON r.kind = g.kind AND r.name = g.role \
              WHERE g.kind = k.kind AND g.resource = $4::text \
              AND g.principal_kind = $2 AND g.principal_id = $3) rr ON true \
             WHERE k.kind = $1"
        );
        let row: Option<HeldTuple> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(kind)
            .bind(principal_kind)
            .bind(principal_id)
            .bind(resource)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|(catalog, g_role, g_actions, r_role, r_actions)| {
            (catalog, held(g_role, g_actions), held(r_role, r_actions))
        }))
    }

    /// Whether the principal's role on at least one resource of the kind answers `action` by
    /// [`ROLE_ANSWER`]; false for a player or client recorded as deleted. The principal's columns
    /// lead `grants_principal_idx`.
    pub(crate) async fn holds_on_any_resource(
        &self,
        kind: &str,
        principal_kind: &str,
        principal_id: &str,
        action: &str,
    ) -> Result<bool, sqlx::Error> {
        let sql = format!(
            "SELECT EXISTS (SELECT 1 FROM authz.grants h \
             JOIN authz.roles r ON r.kind = h.kind AND r.name = h.role \
             JOIN authz.kinds k ON k.kind = h.kind \
             WHERE h.principal_kind = $1 AND h.principal_id = $2 AND h.kind = $3 AND {NOT_PURGED} \
             AND $4::text = ANY({ROLE_ANSWER}))"
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(principal_kind)
            .bind(principal_id)
            .bind(kind)
            .bind(action)
            .fetch_one(&self.pool)
            .await
    }

    /// Whether `action` is in the kind's catalog, and whether the principal's global role holds
    /// it; `None` when the kind is undeclared.
    pub(crate) async fn action_scope(
        &self,
        kind: &str,
        action: &str,
        principal_kind: &str,
        principal_id: &str,
    ) -> Result<Option<(bool, bool)>, sqlx::Error> {
        sqlx::query_as(
            "SELECT $2::text = ANY(k.actions), EXISTS (\
             SELECT 1 FROM authz.global_roles g \
             JOIN authz.roles r ON r.kind = g.kind AND r.name = g.role \
             WHERE g.kind = k.kind AND g.principal_kind = $3 AND g.principal_id = $4 \
             AND $2::text = ANY(k.actions) AND (r.full_catalog OR $2::text = ANY(r.actions))) \
             FROM authz.kinds k WHERE k.kind = $1",
        )
        .bind(kind)
        .bind(action)
        .bind(principal_kind)
        .bind(principal_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Up to `limit` resources after `after` (bytewise) on which the principal's role holds
    /// `action` while the kind's current catalog still lists it.
    pub(crate) async fn resources_page(
        &self,
        kind: &str,
        action: &str,
        principal_kind: &str,
        principal_id: &str,
        after: Option<&str>,
        limit: i64,
    ) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT g.resource FROM authz.grants g \
             JOIN authz.roles r ON r.kind = g.kind AND r.name = g.role \
             JOIN authz.kinds k ON k.kind = g.kind \
             WHERE g.kind = $1 AND g.principal_kind = $3 AND g.principal_id = $4 \
             AND $2::text = ANY(k.actions) AND (r.full_catalog OR $2::text = ANY(r.actions)) \
             AND ($5::text IS NULL OR g.resource COLLATE \"C\" > $5::text) \
             ORDER BY g.resource COLLATE \"C\" LIMIT $6",
        )
        .bind(kind)
        .bind(action)
        .bind(principal_kind)
        .bind(principal_id)
        .bind(after)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    /// Up to `limit` of the principal's grants on the kind as (resource, role), after `after` in
    /// resource order, bytewise; none for a player or client recorded as deleted. The
    /// principal's columns lead `grants_principal_idx`.
    pub(crate) async fn grants_of_page(
        &self,
        kind: &str,
        principal_kind: &str,
        principal_id: &str,
        after: Option<&str>,
        limit: i64,
    ) -> Result<Vec<(String, String)>, sqlx::Error> {
        let sql = format!(
            "SELECT h.resource, h.role FROM authz.grants h \
             WHERE h.principal_kind = $1 AND h.principal_id = $2 AND h.kind = $3 AND {NOT_PURGED} \
             AND ($4::text IS NULL OR h.resource COLLATE \"C\" > $4::text) \
             ORDER BY h.resource COLLATE \"C\" LIMIT $5"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(principal_kind)
            .bind(principal_id)
            .bind(kind)
            .bind(after)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
    }

    /// Up to `limit` grants on the resource as (principal_kind, principal_id, role), after
    /// `after` in (principal_kind, principal_id) order, bytewise, without deleted players.
    pub(crate) async fn holders_page(
        &self,
        kind: &str,
        resource: &str,
        after: Option<(&str, &str)>,
        limit: i64,
    ) -> Result<Vec<(String, String, String)>, sqlx::Error> {
        let sql = format!(
            "SELECT h.principal_kind, h.principal_id, h.role FROM authz.grants h \
             WHERE h.kind = $1 AND h.resource = $2 AND {NOT_PURGED} \
             AND ($3::text IS NULL OR (h.principal_kind COLLATE \"C\", h.principal_id COLLATE \"C\") \
             > ($3::text, $4::text)) \
             ORDER BY h.principal_kind COLLATE \"C\", h.principal_id COLLATE \"C\" LIMIT $5"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(kind)
            .bind(resource)
            .bind(after.map(|a| a.0))
            .bind(after.map(|a| a.1))
            .bind(limit)
            .fetch_all(&self.pool)
            .await
    }

    /// Up to `limit` rows of every role held on the kind as (principal_kind, principal_id,
    /// global, role): the global roles and the distinct (principal, role) pairs of its grants,
    /// after `after` in (principal_kind, principal_id, global rows first, role) order, bytewise,
    /// without deleted players.
    pub(crate) async fn holders_of_kind_page(
        &self,
        kind: &str,
        after: Option<(&str, &str, bool, &str)>,
        limit: i64,
    ) -> Result<Vec<(String, String, bool, String)>, sqlx::Error> {
        let sql = format!(
            "SELECT h.principal_kind, h.principal_id, h.global, h.role FROM (\
             SELECT principal_kind, principal_id, true AS global, role \
             FROM authz.global_roles WHERE kind = $1 \
             UNION \
             SELECT principal_kind, principal_id, false AS global, role \
             FROM authz.grants WHERE kind = $1) h \
             WHERE {NOT_PURGED} \
             AND ($2::text IS NULL OR (h.principal_kind COLLATE \"C\", h.principal_id COLLATE \"C\", \
             NOT h.global, h.role COLLATE \"C\") > ($2::text, $3::text, NOT $4::boolean, $5::text)) \
             ORDER BY h.principal_kind COLLATE \"C\", h.principal_id COLLATE \"C\", NOT h.global, \
             h.role COLLATE \"C\" LIMIT $6"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(kind)
            .bind(after.map(|a| a.0))
            .bind(after.map(|a| a.1))
            .bind(after.map(|a| a.2))
            .bind(after.map(|a| a.3))
            .bind(limit)
            .fetch_all(&self.pool)
            .await
    }

    /// Every declared kind with its role count, by name, bytewise.
    pub(crate) async fn kinds(&self) -> Result<Vec<KindEntry>, sqlx::Error> {
        let rows: Vec<(String, String, Vec<String>, String, i64, i64)> = sqlx::query_as(
            "SELECT k.kind, k.owner, k.actions, k.creator_role, k.revision, \
             (SELECT count(*) FROM authz.roles r WHERE r.kind = k.kind) \
             FROM authz.kinds k ORDER BY k.kind COLLATE \"C\"",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(kind, owner, actions, creator_role, revision, roles)| KindEntry {
                kind,
                row: kind_row((owner, actions, creator_role, revision)),
                roles,
            })
            .collect())
    }

    /// The kind's roles by name, bytewise.
    pub(crate) async fn roles_of_kind(&self, kind: &str) -> Result<Vec<RoleEntry>, sqlx::Error> {
        let sql = format!(
            "SELECT r.name, {ROLE_ANSWER}, r.full_catalog, r.revision, \
             (SELECT count(*) FROM authz.grants h WHERE h.kind = r.kind AND h.role = r.name) \
             + (SELECT count(*) FROM authz.global_roles h WHERE h.kind = r.kind AND h.role = r.name) \
             FROM authz.roles r JOIN authz.kinds k ON k.kind = r.kind \
             WHERE r.kind = $1 ORDER BY r.name COLLATE \"C\""
        );
        let rows: Vec<(String, Vec<String>, bool, i64, i64)> =
            sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(kind).fetch_all(&self.pool).await?;
        Ok(rows
            .into_iter()
            .map(|(name, actions, full_catalog, revision, holders)| RoleEntry {
                name,
                actions,
                full_catalog,
                revision,
                holders,
            })
            .collect())
    }

    /// Up to `limit` global roles of the kind as (principal_kind, principal_id, role), after
    /// `after` in (principal_kind, principal_id) order, bytewise, without deleted players.
    pub(crate) async fn global_holders_page(
        &self,
        kind: &str,
        after: Option<(&str, &str)>,
        limit: i64,
    ) -> Result<Vec<(String, String, String)>, sqlx::Error> {
        let sql = format!(
            "SELECT h.principal_kind, h.principal_id, h.role FROM authz.global_roles h \
             WHERE h.kind = $1 AND {NOT_PURGED} \
             AND ($2::text IS NULL OR (h.principal_kind COLLATE \"C\", h.principal_id COLLATE \"C\") \
             > ($2::text, $3::text)) \
             ORDER BY h.principal_kind COLLATE \"C\", h.principal_id COLLATE \"C\" LIMIT $4"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(kind)
            .bind(after.map(|a| a.0))
            .bind(after.map(|a| a.1))
            .bind(limit)
            .fetch_all(&self.pool)
            .await
    }

    /// Up to `limit` grants of the kind as (resource, principal_kind, principal_id, role), on
    /// `resource` and of `principal` when given, after `after` in (resource, principal_kind,
    /// principal_id) order, bytewise, without deleted players.
    pub(crate) async fn grants_page(
        &self,
        kind: &str,
        resource: Option<&str>,
        principal: Option<(&str, &str)>,
        after: Option<(&str, &str, &str)>,
        limit: i64,
    ) -> Result<Vec<(String, String, String, String)>, sqlx::Error> {
        let sql = format!(
            "SELECT h.resource, h.principal_kind, h.principal_id, h.role FROM authz.grants h \
             WHERE h.kind = $1 AND {NOT_PURGED} \
             AND ($2::text IS NULL OR h.resource = $2::text) \
             AND ($3::text IS NULL OR (h.principal_kind = $3::text AND h.principal_id = $4::text)) \
             AND ($5::text IS NULL OR (h.resource COLLATE \"C\", h.principal_kind COLLATE \"C\", \
             h.principal_id COLLATE \"C\") > ($5::text, $6::text, $7::text)) \
             ORDER BY h.resource COLLATE \"C\", h.principal_kind COLLATE \"C\", h.principal_id COLLATE \"C\" \
             LIMIT $8"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(kind)
            .bind(resource)
            .bind(principal.map(|p| p.0))
            .bind(principal.map(|p| p.1))
            .bind(after.map(|a| a.0))
            .bind(after.map(|a| a.1))
            .bind(after.map(|a| a.2))
            .bind(limit)
            .fetch_all(&self.pool)
            .await
    }
}
