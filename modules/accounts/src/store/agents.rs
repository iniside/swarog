//! Agent accounts (`accounts.agents`) and suspensions (`accounts.suspensions`).

use super::{is_canonical_uuid, render_handle, rfc3339, Store, StoreError, User};
use sqlx::PgConnection;
use std::collections::HashMap;

/// The `suspended_by` of a suspension a parent placed on its agent.
pub(crate) const SUSPENDED_BY_PARENT: &str = "parent";

/// The `suspended_by` prefix of an operator's suspension: `operator:<login>`.
pub(crate) const SUSPENDED_BY_OPERATOR: &str = "operator:";

/// Who wrote a `suspensions` row: the one decoder of the stored `suspended_by`
/// (`operator:<login>` or [`SUSPENDED_BY_PARENT`]). It fails closed: only an exact
/// [`SUSPENDED_BY_PARENT`] is the parent's, which the parent may lift; any other value is
/// an operator's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Suspender {
    /// The operator's login, `None` when the value names none (a bare prefix or an unknown value).
    Operator(Option<String>),
    Parent,
}

impl Suspender {
    pub fn of(suspended_by: &str) -> Self {
        if suspended_by == SUSPENDED_BY_PARENT {
            return Suspender::Parent;
        }
        let login = suspended_by
            .strip_prefix(SUSPENDED_BY_OPERATOR)
            .filter(|login| !login.is_empty());
        Suspender::Operator(login.map(str::to_string))
    }
}

#[cfg(test)]
#[path = "agents_tests.rs"]
mod suspender_tests;

/// The outcome of [`Store::insert_agent_user_tx`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AgentInsert {
    Created(User),
    /// The parent already owns [`accountsapi::MAX_AGENTS_PER_PARENT`] agents.
    CapReached,
    /// No user row for the parent.
    NoParent,
    /// The parent is itself an agent: agents own no agents.
    ParentIsAgent,
}

/// One agent of a parent, as [`Store::agents_of_tx`] lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentRow {
    pub id: String,
    pub display_name: String,
    pub handle: String,
    pub created_at: String,
}

/// What the admin portal shows of one account beyond its `users` row: whether it is an agent,
/// whose, and who suspended it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct AccountState {
    /// The owner's `(id, handle)` when the account is an agent.
    pub parent: Option<(String, String)>,
    /// The `suspended_by` of the account's own suspension.
    pub own_suspension: Option<String>,
    /// The `suspended_by` of its parent's suspension (an agent only).
    pub parent_suspension: Option<String>,
    /// [`suspended_sql`] evaluated for the account: the one rule, read in the same statement.
    pub is_suspended: bool,
}

impl AccountState {
    pub fn is_agent(&self) -> bool {
        self.parent.is_some()
    }

    /// Suspended by its own row or its parent's: the predicate of [`Store::suspended_tx`].
    pub fn suspended(&self) -> bool {
        self.is_suspended
    }
}

/// The one suspension rule as a SQL boolean over a uuid expression: the account has a
/// `suspensions` row, or its parent has one. `id_expr` must be a trusted literal.
/// [`Store::suspended_tx`], the users page's status filter and
/// [`Store::account_states`] all build on it.
pub(crate) fn suspended_sql(id_expr: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM accounts.suspensions s \
          WHERE s.user_id = {id_expr} \
             OR s.user_id = (SELECT parent_id FROM accounts.agents WHERE agent_id = {id_expr}))"
    )
}

/// One `account_states` row: id, parent id, parent display name and discriminator, the
/// account's own and its parent's `suspended_by`, and the suspended predicate.
type AccountStateRow = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    bool,
);

impl Store {
    /// The [`AccountState`] of each of `ids` in one read; a malformed or unknown id is left out.
    pub async fn account_states(&self, ids: &[String]) -> Result<HashMap<String, AccountState>, sqlx::Error> {
        let ids: Vec<&str> = ids
            .iter()
            .map(String::as_str)
            .filter(|i| is_canonical_uuid(i))
            .collect();
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows: Vec<AccountStateRow> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT u.id::text, a.parent_id::text, p.display_name, p.discriminator, own.suspended_by, par.suspended_by, \
                        {} \
                   FROM accounts.users u \
                   LEFT JOIN accounts.agents a ON a.agent_id = u.id \
                   LEFT JOIN accounts.users p ON p.id = a.parent_id \
                   LEFT JOIN accounts.suspensions own ON own.user_id = u.id \
                   LEFT JOIN accounts.suspensions par ON par.user_id = a.parent_id \
                  WHERE u.id = ANY($1::uuid[])",
                suspended_sql("u.id")
            )))
            .bind(&ids)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(
                |(id, parent_id, name, discriminator, own_suspension, parent_suspension, is_suspended)| {
                    let parent = parent_id.map(|pid| {
                        let handle = render_handle(
                            name.as_deref().unwrap_or_default(),
                            discriminator.as_deref().unwrap_or_default(),
                        );
                        (pid, handle)
                    });
                    (
                        id,
                        AccountState {
                            parent,
                            own_suspension,
                            parent_suspension,
                            is_suspended,
                        },
                    )
                },
            )
            .collect())
    }

    /// Creates an agent user owned by `parent_id`: a handle claim and a user row, no
    /// identity. Takes the parent's row lock itself (a no-op when the caller already holds
    /// it), so the cap is always counted under that lock.
    pub async fn insert_agent_user_tx(
        &self,
        conn: &mut PgConnection,
        parent_id: &str,
        display_name: &str,
    ) -> Result<AgentInsert, StoreError> {
        if !is_canonical_uuid(parent_id) || !self.lock_user_row_tx(&mut *conn, parent_id).await? {
            return Ok(AgentInsert::NoParent);
        }
        if self.parent_of_tx(&mut *conn, parent_id).await?.is_some() {
            return Ok(AgentInsert::ParentIsAgent);
        }
        let (owned,): (i64,) = sqlx::query_as("SELECT count(*) FROM accounts.agents WHERE parent_id = $1::uuid")
            .bind(parent_id)
            .fetch_one(&mut *conn)
            .await?;
        if owned >= accountsapi::MAX_AGENTS_PER_PARENT as i64 {
            return Ok(AgentInsert::CapReached);
        }
        let id = self.mint_user_row_tx(&mut *conn, display_name).await?;
        sqlx::query("INSERT INTO accounts.agents (agent_id, parent_id) VALUES ($1::uuid, $2::uuid)")
            .bind(&id)
            .bind(parent_id)
            .execute(&mut *conn)
            .await?;
        Ok(AgentInsert::Created(User {
            id,
            display_name: display_name.to_string(),
            profile_name: None,
            show_profile_name: false,
        }))
    }

    /// The agents of `parent_id`, ordered by id (the order their rows are locked in).
    pub async fn agents_of_tx(&self, conn: &mut PgConnection, parent_id: &str) -> Result<Vec<AgentRow>, sqlx::Error> {
        if !is_canonical_uuid(parent_id) {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT u.id::text, u.display_name, u.discriminator, {} \
               FROM accounts.agents a JOIN accounts.users u ON u.id = a.agent_id \
              WHERE a.parent_id = $1::uuid ORDER BY u.id",
            rfc3339("a.created_at"),
        );
        let rows: Vec<(String, String, String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(parent_id)
            .fetch_all(&mut *conn)
            .await?;
        Ok(rows
            .into_iter()
            .map(|(id, display_name, discriminator, created_at)| AgentRow {
                handle: render_handle(&display_name, &discriminator),
                id,
                display_name,
                created_at,
            })
            .collect())
    }

    /// Takes the user rows of `parent_id`'s agents FOR UPDATE, ordered by id, answering their ids.
    pub async fn lock_agents_of_tx(
        &self,
        conn: &mut PgConnection,
        parent_id: &str,
    ) -> Result<Vec<String>, sqlx::Error> {
        if !is_canonical_uuid(parent_id) {
            return Ok(Vec::new());
        }
        sqlx::query_scalar(
            "SELECT u.id::text FROM accounts.agents a JOIN accounts.users u ON u.id = a.agent_id \
              WHERE a.parent_id = $1::uuid ORDER BY u.id FOR UPDATE OF u",
        )
        .bind(parent_id)
        .fetch_all(&mut *conn)
        .await
    }

    /// The parent of `user_id`, or `None` when it is not an agent.
    pub async fn parent_of_tx(&self, conn: &mut PgConnection, user_id: &str) -> Result<Option<String>, sqlx::Error> {
        if !is_canonical_uuid(user_id) {
            return Ok(None);
        }
        sqlx::query_scalar("SELECT parent_id::text FROM accounts.agents WHERE agent_id = $1::uuid")
            .bind(user_id)
            .fetch_optional(&mut *conn)
            .await
    }

    /// Agent id to parent id for the agents among `ids`; other ids are left out.
    pub async fn parents_of(&self, ids: &[String]) -> Result<HashMap<String, String>, sqlx::Error> {
        let ids: Vec<&str> = ids
            .iter()
            .map(String::as_str)
            .filter(|id| is_canonical_uuid(id))
            .collect();
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT agent_id::text, parent_id::text FROM accounts.agents \
              WHERE agent_id = ANY($1::uuid[])",
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().collect())
    }

    /// Suspends `user_id` on behalf of `by` (`operator:<login>` or
    /// [`SUSPENDED_BY_PARENT`]). An existing row is kept, except that an operator takes over
    /// a parent's suspension. Answers whether a row was written.
    pub async fn suspend_tx(&self, conn: &mut PgConnection, user_id: &str, by: &str) -> Result<bool, sqlx::Error> {
        if !is_canonical_uuid(user_id) {
            return Ok(false);
        }
        let res = sqlx::query(
            "INSERT INTO accounts.suspensions (user_id, suspended_by) VALUES ($1::uuid, $2) \
             ON CONFLICT (user_id) DO UPDATE SET suspended_by = EXCLUDED.suspended_by \
              WHERE accounts.suspensions.suspended_by = $3 AND EXCLUDED.suspended_by <> $3",
        )
        .bind(user_id)
        .bind(by)
        .bind(SUSPENDED_BY_PARENT)
        .execute(&mut *conn)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Lifts the suspension of `user_id`; with `only_by`, only one placed by that
    /// suspender. Answers whether a row was deleted.
    pub async fn unsuspend_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        only_by: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        if !is_canonical_uuid(user_id) {
            return Ok(false);
        }
        let res = sqlx::query(
            "DELETE FROM accounts.suspensions \
              WHERE user_id = $1::uuid AND ($2::text IS NULL OR suspended_by = $2)",
        )
        .bind(user_id)
        .bind(only_by)
        .execute(&mut *conn)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Whether `user_id` is suspended (its own suspension or its parent's) and the
    /// `suspended_by` of its own suspension, read in one statement.
    pub async fn suspension_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
    ) -> Result<(bool, Option<String>), sqlx::Error> {
        if !is_canonical_uuid(user_id) {
            return Ok((false, None));
        }
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {}, (SELECT suspended_by FROM accounts.suspensions WHERE user_id = $1::uuid)",
            suspended_sql("$1::uuid")
        )))
        .bind(user_id)
        .fetch_one(&mut *conn)
        .await
    }

    /// Whether `user_id` is suspended: its own suspension or its parent's.
    pub async fn suspended_tx(&self, conn: &mut PgConnection, user_id: &str) -> Result<bool, sqlx::Error> {
        if !is_canonical_uuid(user_id) {
            return Ok(false);
        }
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT {}", suspended_sql("$1::uuid"))))
            .bind(user_id)
            .fetch_one(&mut *conn)
            .await
    }
}
