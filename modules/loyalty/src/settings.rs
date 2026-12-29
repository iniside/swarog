//! What the operator set: whether points are on, the days they wait and the levels.

use loyaltyapi::{Level, LevelName};
use serde::de::Error as _;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;

/// The row of `loyalty.settings` that holds a [`Settings`].
pub(crate) const NAME: &str = "points";

const MAX_DAYS: i64 = 3_650;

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
    pub(crate) fn check(&self) -> Result<(), &'static str> {
        if !(0..=MAX_DAYS).contains(&self.days_after_delivery) {
            return Err("the days after the delivery are out of range");
        }
        if self.levels.first().is_none_or(|l| l.from_points != 0) {
            return Err("the first level starts at 0 points");
        }
        if self.levels.windows(2).any(|l| l[0].from_points >= l[1].from_points) {
            return Err("the levels do not rise");
        }
        if self.levels.iter().any(|l| l.points_per_100_zl < 0) {
            return Err("a rate is below zero");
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
