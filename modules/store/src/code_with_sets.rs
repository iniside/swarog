//! What a promo code does to a cart that has a product set: one setting of the shop, its table and the one
//! statement that saves it. [`crate::product_sets`] reads it with the sets.

use opsapi::Error;

use crate::service::{internal, Service};

/// Without its row the setting is [`CodeWithSets::Both`]. The word has no `CHECK`, so a version that knows
/// one more needs no change of the table; `store.save_code_with_sets` checks it.
pub(crate) const CODE_WITH_SETS_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.code_with_sets (
	one_row    boolean     CONSTRAINT code_with_sets_pkey PRIMARY KEY DEFAULT true CHECK (one_row),
	word       text        NOT NULL,
	revision   bigint      NOT NULL DEFAULT 1,
	updated_by text        NOT NULL,
	updated_at timestamptz NOT NULL DEFAULT now()
);
"#;

/// `p_expected` is 0 while the setting has no row.
pub(crate) const CODE_WITH_SETS_FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION store.save_code_with_sets(p_expected bigint, p_word text, p_by text)
RETURNS TABLE (outcome text, current_revision bigint)
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_revision bigint;
BEGIN
	IF p_word IS NULL OR p_word NOT IN ('both', 'one_of_them', 'dearest_piece', 'cheapest_piece') THEN
		RETURN QUERY SELECT 'word'::text, 0::bigint;
		RETURN;
	END IF;
	IF p_expected = 0 THEN
		INSERT INTO store.code_with_sets AS s (word, updated_by) VALUES (p_word, p_by)
		ON CONFLICT ON CONSTRAINT code_with_sets_pkey DO NOTHING
		RETURNING s.revision INTO v_revision;
	ELSE
		UPDATE store.code_with_sets s
		   SET word = p_word, revision = s.revision + 1, updated_by = p_by, updated_at = now()
		 WHERE s.revision = p_expected
		RETURNING s.revision INTO v_revision;
	END IF;
	IF v_revision IS NOT NULL THEN
		RETURN QUERY SELECT 'saved'::text, v_revision;
		RETURN;
	END IF;
	RETURN QUERY SELECT 'stale'::text, COALESCE((SELECT s.revision FROM store.code_with_sets s), 0);
END
$fn$;
"#;

const SAVE_SQL: &str = "SELECT outcome, current_revision FROM store.save_code_with_sets($1, $2, $3)";

/// What a code does to a cart with a set. Without a set it lowers everything it covers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CodeWithSets {
    /// The code's percentage is taken from the price in the set.
    #[default]
    Both,
    /// The sets alone or the code alone, whichever costs less.
    OneOfThem,
    /// The code lowers one covered piece, that of the highest list price.
    DearestPiece,
    /// The code lowers one covered piece, that of the lowest list price.
    CheapestPiece,
}

impl CodeWithSets {
    /// The setting for what is stored. A word of a newer version is an error, never a fallback.
    pub(crate) fn of_stored(word: Option<&str>) -> Result<CodeWithSets, Error> {
        Ok(match word {
            None => CodeWithSets::default(),
            Some("both") => CodeWithSets::Both,
            Some("one_of_them") => CodeWithSets::OneOfThem,
            Some("dearest_piece") => CodeWithSets::DearestPiece,
            Some("cheapest_piece") => CodeWithSets::CheapestPiece,
            Some(other) => return Err(internal(format!("unknown setting of a code with sets {other:?}"))),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingSaved {
    /// At this revision.
    Saved(u64),
    /// Another save came first and left the setting at this revision, 0 when it has no row.
    Stale(u64),
}

impl Service {
    /// Saves the setting if it is still at the revision `expected`, 0 for one never saved.
    pub(crate) async fn save_code_with_sets(
        &self,
        expected: u64,
        word: &str,
        operator: &str,
    ) -> Result<SettingSaved, Error> {
        let expected = i64::try_from(expected).map_err(|_| Error::invalid("the revision is out of range"))?;
        let (outcome, revision): (String, i64) = sqlx::query_as(SAVE_SQL)
            .bind(expected)
            .bind(word)
            .bind(operator)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        let revision = revision.max(0) as u64;
        match outcome.as_str() {
            "saved" => Ok(SettingSaved::Saved(revision)),
            "stale" => Ok(SettingSaved::Stale(revision)),
            _ => Err(Error::invalid("no such setting of a code with sets")),
        }
    }
}

#[cfg(test)]
#[path = "code_with_sets_tests.rs"]
pub(crate) mod tests;
