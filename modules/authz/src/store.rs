//! The SQL layer. Transactional steps take the caller's `&mut PgConnection`, so the service
//! composes a lock, its checks and the write into one transaction; the rules live in
//! `service.rs`.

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

/// The per-resource lock key. A kind name holds no `/`, so the kind and the resource are
/// never ambiguous.
pub(crate) fn resource_lock_key(kind: &str, resource: &str) -> i64 {
    lock_key(b"authz.resource/", &[kind.as_bytes(), b"/", resource.as_bytes()])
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

type KindTuple = (String, Vec<String>, String, i64);

fn kind_row((owner, actions, creator_role, revision): KindTuple) -> KindRow {
    KindRow { owner, actions, creator_role, revision }
}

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
        let row: Option<KindTuple> = sqlx::query_as(&sql).bind(kind).fetch_optional(&mut *conn).await?;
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
        let row: Option<(bool, i64)> = sqlx::query_as(&sql)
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

    /// A plain read: the caller holds the player lock, which the purge sweep takes too.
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

    pub(crate) async fn delete_grant(
        &self,
        kind: &str,
        resource: &str,
        principal_kind: &str,
        principal_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "DELETE FROM authz.grants \
             WHERE kind = $1 AND resource = $2 AND principal_kind = $3 AND principal_id = $4",
        )
        .bind(kind)
        .bind(resource)
        .bind(principal_kind)
        .bind(principal_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Deletes every grant on the resource and marks it dropped; dropping it again keeps the
    /// first mark.
    pub(crate) async fn drop_resource_tx(
        &self,
        conn: &mut PgConnection,
        kind: &str,
        resource: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM authz.grants WHERE kind = $1 AND resource = $2")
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

    pub(crate) async fn delete_global_role(
        &self,
        kind: &str,
        principal_kind: &str,
        principal_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "DELETE FROM authz.global_roles WHERE kind = $1 AND principal_kind = $2 AND principal_id = $3",
        )
        .bind(kind)
        .bind(principal_kind)
        .bind(principal_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
