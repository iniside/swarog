//! What the operator set: whether points are on, the days they wait and the levels. Nobody but this file writes
//! `loyalty.settings`.

use loyaltyapi::{Level, LevelName};
use serde::de::Error as _;
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};

use crate::earning::ORDER_PAID_SUB;

/// The row of `loyalty.settings` that holds a [`Settings`].
pub(crate) const NAME: &str = "points";

pub(crate) const MAX_DAYS: i64 = 3_650;
pub(crate) const MAX_LEVELS: usize = 10;
pub(crate) const MAX_NAME_CHARS: usize = 40;
pub(crate) const MAX_FROM_POINTS: i64 = 1_000_000_000;
/// 100 points for 1 zł. At this rate the points of the largest amount there can be still fit an `i64`.
pub(crate) const MAX_RATE: i64 = 10_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Settings {
    pub enabled: bool,
    pub days_after_delivery: i64,
    pub levels: Vec<Level>,
}

impl Settings {
    /// What holds until the operator sets something.
    pub(crate) fn start() -> Settings {
        let level = |pl: &str, en: &str, from_points, points_per_100_zl| Level {
            name: LevelName {
                pl: pl.into(),
                en: en.into(),
            },
            from_points,
            points_per_100_zl,
        };
        Settings {
            enabled: false,
            days_after_delivery: 30,
            levels: vec![
                level("Czeladnik", "Apprentice", 0, 100),
                level("Wędrowny kowal", "Journeyman", 1_000, 125),
                level("Mistrz kowalski", "Master smith", 3_000, 150),
            ],
        }
    }

    /// Why these settings make no sense; the computing relies on what it asks.
    pub(crate) fn check(&self) -> Result<(), String> {
        self.check_days()?;
        self.check_levels()
    }

    pub(crate) fn check_days(&self) -> Result<(), String> {
        if !(0..=MAX_DAYS).contains(&self.days_after_delivery) {
            return Err("the days after the delivery are out of range".to_owned());
        }
        Ok(())
    }

    /// A level is named by its place, counted from 1, as the form of the operator lists them.
    pub(crate) fn check_levels(&self) -> Result<(), String> {
        if self.levels.first().is_none_or(|l| l.from_points != 0) {
            return Err("level 1 has to start at 0 points".to_owned());
        }
        if self.levels.len() > MAX_LEVELS {
            return Err(format!("there are more than {MAX_LEVELS} levels"));
        }
        let named = |name: &str| !name.trim().is_empty() && name.chars().count() <= MAX_NAME_CHARS;
        for (at, level) in self.levels.iter().enumerate() {
            let place = at + 1;
            if at > 0 && self.levels[at - 1].from_points >= level.from_points {
                return Err(format!("level {place} does not start above level {at}"));
            }
            if level.from_points > MAX_FROM_POINTS {
                return Err(format!("level {place} starts above {MAX_FROM_POINTS} points"));
            }
            if !(0..=MAX_RATE).contains(&level.points_per_100_zl) {
                return Err(format!(
                    "the rate of level {place} is not from 0 to {MAX_RATE} points for 100 zł"
                ));
            }
            if !named(&level.name.pl) || !named(&level.name.en) {
                return Err(format!(
                    "level {place} needs a name of at most {MAX_NAME_CHARS} characters in both languages"
                ));
            }
        }
        Ok(())
    }

    /// The place in `levels` of a person who earned `year_points` in the last 12 months.
    pub(crate) fn level_at(&self, year_points: i64) -> usize {
        let reached = self.levels.iter().rposition(|l| l.from_points <= year_points);
        reached.unwrap_or(0)
    }

    pub(crate) fn level(&self, year_points: i64) -> &Level {
        &self.levels[self.level_at(year_points)]
    }
}

/// The settings of a stored value, `None` when nothing is stored. Ones that make no sense are an error and never
/// "switched off".
pub(crate) fn parse(stored: Option<&str>) -> Result<Settings, serde_json::Error> {
    let Some(stored) = stored else {
        return Ok(Settings::start());
    };
    let settings: Settings = serde_json::from_str(stored)?;
    settings.check().map_err(serde_json::Error::custom)?;
    Ok(settings)
}

/// The settings that hold now.
pub(crate) async fn load(conn: &mut PgConnection) -> Result<Settings, bus::Error> {
    let stored: Option<String> = sqlx::query_scalar("SELECT value::text FROM loyalty.settings WHERE name = $1")
        .bind(NAME)
        .fetch_optional(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(parse(stored.as_deref())?)
}

/// The settings with what the operator is told about them.
#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct Stored {
    /// `None` when nothing was ever set.
    pub value: Option<String>,
    /// What a change names; 0 when nothing was ever set.
    pub version: i64,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
    /// Whether every payment in the log was read. A payment read after the switching on earns, however old it is.
    pub orders_read: bool,
}

impl Stored {
    /// What can be read of settings that [`parse`] refuses; what cannot is as at the start.
    pub(crate) fn readable(&self) -> Settings {
        let value: serde_json::Value = self
            .value
            .as_deref()
            .and_then(|v| serde_json::from_str(v).ok())
            .unwrap_or_default();
        let start = Settings::start();
        Settings {
            enabled: value["enabled"].as_bool().unwrap_or(start.enabled),
            days_after_delivery: value["days_after_delivery"]
                .as_i64()
                .unwrap_or(start.days_after_delivery),
            levels: serde_json::from_value(value["levels"].clone()).unwrap_or(start.levels),
        }
    }
}

pub(crate) async fn stored(pool: &PgPool) -> sqlx::Result<Stored> {
    sqlx::query_as(
        "SELECT s.value::text AS value, COALESCE(s.version, 0) AS version, s.updated_by, \
                to_char(s.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS updated_at, \
                asyncevents.subscription_caught_up($2) AS orders_read \
           FROM (SELECT 1) one LEFT JOIN loyalty.settings s ON s.name = $1",
    )
    .bind(NAME)
    .bind(ORDER_PAID_SUB.id)
    .fetch_one(pool)
    .await
}

/// Stores checked settings when they are still at `seen_version`, 0 when nothing was set before. `false` when somebody
/// else changed them since; nothing is written then.
pub(crate) async fn save(pool: &PgPool, settings: &Settings, seen_version: i64, by: &str) -> sqlx::Result<bool> {
    let statement = if seen_version == 0 {
        "INSERT INTO loyalty.settings (name, value, updated_by) SELECT $1, $2::jsonb, $3 WHERE $4 = 0::bigint \
         ON CONFLICT (name) DO NOTHING"
    } else {
        "UPDATE loyalty.settings SET value = $2::jsonb, updated_by = $3, version = version + 1, updated_at = now() \
          WHERE name = $1 AND version = $4"
    };
    let value = serde_json::to_string(settings).map_err(|e| sqlx::Error::Encode(e.into()))?;
    let written = sqlx::query(statement)
        .bind(NAME)
        .bind(value)
        .bind(by)
        .bind(seen_version)
        .execute(pool)
        .await?;
    Ok(written.rows_affected() == 1)
}
