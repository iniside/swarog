//! The `review.path_owners` statements. The owners of all rules lie in three parallel arrays, so that a purge takes
//! a user out in one update and leaves every pattern at its position.

use reviewapi::{OwnerRule, PathOwners, RuleOwner};
use sqlx::PgConnection;

use crate::owner_gate::Rights;
use crate::store::Store;

/// An owner as stored; the id never leaves the module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Owner {
    pub(crate) user_id: String,
    pub(crate) handle: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StoredRule {
    pub(crate) pattern: String,
    pub(crate) owners: Vec<Owner>,
}

/// The stored list. A rule is named by `revision` and its position in `rules`: only a save changes the patterns,
/// and every save raises the revision.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StoredOwners {
    pub(crate) rules: Vec<StoredRule>,
    pub(crate) revision: i64,
}

/// The list's columns in a query that joins the table, all NULL without a row.
#[derive(Default, sqlx::FromRow)]
pub(crate) struct OwnersRow {
    patterns: Option<Vec<String>>,
    owner_rules: Option<Vec<i64>>,
    owner_ids: Option<Vec<String>>,
    owner_handles: Option<Vec<String>>,
    owners_revision: Option<i64>,
}

impl From<OwnersRow> for StoredOwners {
    fn from(row: OwnersRow) -> Self {
        let mut rules: Vec<StoredRule> = row
            .patterns
            .unwrap_or_default()
            .into_iter()
            .map(|pattern| StoredRule {
                pattern,
                owners: Vec::new(),
            })
            .collect();
        let ids = row.owner_ids.unwrap_or_default();
        let handles = row.owner_handles.unwrap_or_default();
        let owners = ids.into_iter().zip(handles);
        for (position, (user_id, handle)) in row.owner_rules.unwrap_or_default().into_iter().zip(owners) {
            rules[position as usize].owners.push(Owner { user_id, handle });
        }
        StoredOwners {
            rules,
            revision: row.owners_revision.unwrap_or_default(),
        }
    }
}

impl StoredOwners {
    /// The contract's form, with the right to review of each user `rights` names.
    pub(crate) fn answer(&self, rights: &Rights) -> PathOwners {
        let owner = |owner: &Owner| {
            let right = rights.get(&owner.user_id).copied();
            RuleOwner {
                handle: owner.handle.clone(),
                may_review: right.flatten(),
                right_unread: right == Some(None),
            }
        };
        PathOwners {
            rules: self
                .rules
                .iter()
                .map(|rule| OwnerRule {
                    pattern: rule.pattern.clone(),
                    owners: rule.owners.iter().map(owner).collect(),
                })
                .collect(),
            revision: self.revision,
        }
    }
}

impl Store {
    /// Writes the whole list, `owners[i]` being those of `patterns[i]`, as revision `revision + 1` when the stored
    /// revision is `revision` (`0`: no row); `None` when it is not.
    pub(crate) async fn set_path_owners_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        patterns: &[&str],
        owners: &[Vec<Owner>],
        revision: i64,
        updated_by: &str,
    ) -> Result<Option<StoredOwners>, sqlx::Error> {
        let sql = if revision == 0 {
            "INSERT INTO review.path_owners \
                   (repository, patterns, owner_rules, owner_ids, owner_handles, revision, updated_by, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6 + 1, $7, now()) ON CONFLICT (repository) DO NOTHING \
             RETURNING patterns, owner_rules, owner_ids, owner_handles, revision AS owners_revision"
        } else {
            "UPDATE review.path_owners \
             SET patterns = $2, owner_rules = $3, owner_ids = $4, owner_handles = $5, revision = $6 + 1, \
                 updated_by = $7, updated_at = now() \
             WHERE repository = $1 AND revision = $6 \
             RETURNING patterns, owner_rules, owner_ids, owner_handles, revision AS owners_revision"
        };
        let mut positions = Vec::new();
        let (mut ids, mut handles) = (Vec::new(), Vec::new());
        for (position, of_rule) in owners.iter().enumerate() {
            for owner in of_rule {
                positions.push(position as i64);
                ids.push(owner.user_id.as_str());
                handles.push(owner.handle.as_str());
            }
        }
        let row: Option<OwnersRow> = sqlx::query_as(sql)
            .bind(repository)
            .bind(patterns)
            .bind(positions)
            .bind(ids)
            .bind(handles)
            .bind(revision)
            .bind(updated_by)
            .fetch_optional(conn)
            .await?;
        Ok(row.map(StoredOwners::from))
    }

    /// Takes `user_id` out of every rule in `repositories`. The patterns and the revision stay, also for a rule
    /// left without owners. The caller holds those repositories' locks.
    pub(crate) async fn remove_owner_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        repositories: &[String],
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE review.path_owners p SET (owner_rules, owner_ids, owner_handles) = (\
                SELECT coalesce(array_agg(o.rule ORDER BY o.at), '{}'), coalesce(array_agg(o.id ORDER BY o.at), '{}'), \
                       coalesce(array_agg(o.handle ORDER BY o.at), '{}') \
                FROM unnest(p.owner_rules, p.owner_ids, p.owner_handles) WITH ORDINALITY AS o(rule, id, handle, at) \
                WHERE o.id <> $1) \
             WHERE repository = ANY($2) AND $1 = ANY(owner_ids)",
        )
        .bind(user_id)
        .bind(repositories)
        .execute(conn)
        .await?;
        Ok(())
    }
}
