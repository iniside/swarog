//! What the operator set.

use returnorigins::ReturnOrigins;
use sqlx::PgPool;

/// A setting as it is stored. `version` is what a change of it names.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Setting {
    pub value: serde_json::Value,
    pub version: i64,
    /// Who changed it last.
    pub updated_by: String,
}

/// The setting `name`; `None` when it was never set.
pub(crate) async fn load_setting(pool: &PgPool, name: &str) -> anyhow::Result<Option<Setting>> {
    let row: Option<(String, i64, String)> =
        sqlx::query_as("SELECT value::text, version, updated_by FROM payments.settings WHERE name = $1")
            .bind(name)
            .fetch_optional(pool)
            .await?;
    let Some((value, version, updated_by)) = row else {
        return Ok(None);
    };
    let value = serde_json::from_str(&value)?;
    Ok(Some(Setting {
        value,
        version,
        updated_by,
    }))
}

/// Sets `name` when it is still at `seen_version`, `None` for one that was never set. `false` when somebody else
/// changed it since; nothing is written then.
pub(crate) async fn save_setting(
    pool: &PgPool,
    name: &str,
    value: &serde_json::Value,
    seen_version: Option<i64>,
    by: &str,
) -> anyhow::Result<bool> {
    let statement = match seen_version {
        None => {
            "INSERT INTO payments.settings (name, value, updated_by) SELECT $1, $2::jsonb, $4 WHERE $3::bigint IS NULL \
             ON CONFLICT (name) DO NOTHING"
        }
        Some(_) => {
            "UPDATE payments.settings SET value = $2::jsonb, version = version + 1, updated_by = $4, \
             updated_at = now() WHERE name = $1 AND version = $3"
        }
    };
    let written = sqlx::query(statement)
        .bind(name)
        .bind(value.to_string())
        .bind(seen_version)
        .bind(by)
        .execute(pool)
        .await?;
    Ok(written.rows_affected() == 1)
}

/// The origins of the setting `value`; none when it is no list of them.
pub(crate) fn return_origins(value: Option<&serde_json::Value>) -> ReturnOrigins {
    let listed = value.and_then(|v| v.as_array()).into_iter().flatten();
    let listed: Vec<&str> = listed.filter_map(|v| v.as_str()).collect();
    ReturnOrigins::parse(&listed.join(",")).unwrap_or_default()
}

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;
