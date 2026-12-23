//! The author's writes: a new version of their review, and deleting it.

use opinionsapi::{
    ReviewDraft, ReviewVersion, SentState, SentVersion, MAX_REVIEW_CHANGES_PER_DAY, MAX_REVIEW_SIGNATURE_BYTES,
    MAX_REVIEW_TEXT_BYTES, MAX_REVIEW_TEXT_CHARS, REVIEW_LANGUAGES,
};
use opsapi::{Error, Identity};

use crate::links::has_link;
use crate::service::{caller, internal, product_key, Service};

const SAVE_SQL: &str = "\
SELECT o_outcome, o_version, to_char(o_sent_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') \
  FROM opinions.save_review($1, $2, $3, $4, $5, $6, $7)";

type SavedRow = (String, Option<i64>, Option<String>);

struct Checked {
    stars: i16,
    text: String,
    signature: String,
    language: String,
}

/// The same for a product nobody has, one the user did not receive and one that was refunded.
fn not_received() -> Error {
    Error::forbidden("only a product that was delivered to you and not refunded can be reviewed")
}

/// Whether the U+200D between the two texts makes one emoji of what is around it.
fn joins_emoji(before: &str, after: &str) -> bool {
    let emoji = |c: Option<char>| matches!(c, Some('\u{2190}'..='\u{2bff}' | '\u{1f000}'..='\u{1faff}'));
    emoji(before.trim_end_matches('\u{fe0f}').chars().next_back()) && emoji(after.chars().next())
}

/// Refuses what a reader cannot see; `breaks` allows line breaks and tabs.
pub(crate) fn visible(field: &str, value: &str, breaks: bool) -> Result<(), Error> {
    let refused = |(at, c): (usize, char)| match c {
        '\n' | '\t' => !breaks,
        '\u{200d}' => !joins_emoji(&value[..at], &value[at + c.len_utf8()..]),
        c => c.is_control() || invisiblechars::is_invisible(c),
    };
    if value.char_indices().any(refused) {
        return Err(Error::invalid(format!(
            "{field} must not contain control or invisible characters"
        )));
    }
    Ok(())
}

fn plain(field: &str, value: &str, breaks: bool) -> Result<(), Error> {
    visible(field, value, breaks)?;
    if has_link(value) {
        return Err(Error::invalid(format!(
            "{field} must not contain a link, a web address or an email address"
        )));
    }
    Ok(())
}

pub(crate) fn at_most(field: &str, value: &str, cap: usize) -> Result<(), Error> {
    if value.len() > cap {
        return Err(Error::invalid(format!("{field} must be at most {cap} bytes")));
    }
    Ok(())
}

fn check(draft: ReviewDraft) -> Result<Checked, Error> {
    let stars = match i16::try_from(draft.stars) {
        Ok(stars @ 1..=5) => stars,
        _ => return Err(Error::invalid("stars must be 1 to 5")),
    };
    if !REVIEW_LANGUAGES.contains(&draft.language.as_str()) {
        return Err(Error::invalid(format!("language must be one of {REVIEW_LANGUAGES:?}")));
    }
    let text = draft.text.replace("\r\n", "\n").trim().to_owned();
    at_most("text", &text, MAX_REVIEW_TEXT_BYTES)?;
    if text.chars().count() > MAX_REVIEW_TEXT_CHARS {
        return Err(Error::invalid(format!(
            "text must be at most {MAX_REVIEW_TEXT_CHARS} characters"
        )));
    }
    plain("text", &text, true)?;
    let signature = draft.signature.trim().to_owned();
    if signature.is_empty() {
        return Err(Error::invalid("signature is required"));
    }
    at_most("signature", &signature, MAX_REVIEW_SIGNATURE_BYTES)?;
    plain("signature", &signature, false)?;
    Ok(Checked {
        stars,
        text,
        signature,
        language: draft.language,
    })
}

impl Service {
    /// Asks `store` whether the user received the product. Every error, `NotFound` from a `store` that
    /// does not know the method included, is one to try again.
    pub(crate) async fn received(&self, user: &str, product_id: &str) -> Result<bool, Error> {
        let answer = self
            .orders()?
            .received_products(user.to_owned(), vec![product_id.to_owned()])
            .await?;
        match answer.as_slice() {
            [one] if one.product_id == product_id => Ok(one.received),
            _ => Err(Error::unavailable("the answer of store is not about the product")),
        }
    }

    pub(crate) async fn write_review(
        &self,
        identity: &Identity,
        product_id: String,
        draft: ReviewDraft,
    ) -> Result<SentVersion, Error> {
        let user = caller(identity, "write a review")?;
        let review = check(draft)?;
        let product_id = product_key(&product_id).ok_or_else(not_received)?;
        let received = self.received(user, &product_id).await.map_err(|e| {
            tracing::warn!(error = %e, "opinions: store did not tell whether the product was received");
            Error::unavailable("the purchase could not be checked, try again in a moment")
        })?;
        if !received {
            return Err(not_received());
        }
        let row: SavedRow = sqlx::query_as(SAVE_SQL)
            .bind(user)
            .bind(&product_id)
            .bind(review.stars)
            .bind(&review.text)
            .bind(&review.signature)
            .bind(&review.language)
            .bind(MAX_REVIEW_CHANGES_PER_DAY)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        match row {
            (outcome, Some(version), Some(sent_at)) if outcome == "saved" => Ok(SentVersion {
                state: SentState::Waiting,
                reason: None,
                content: ReviewVersion {
                    version,
                    stars: review.stars.into(),
                    text: review.text,
                    signature: review.signature,
                    language: review.language,
                    sent_at,
                },
            }),
            (outcome, ..) if outcome == "purged" => Err(not_received()),
            (outcome, ..) if outcome == "limit" => Err(Error::conflict(format!(
                "at most {MAX_REVIEW_CHANGES_PER_DAY} reviews can be sent or changed in a day, try again tomorrow"
            ))),
            other => Err(internal(format!("unknown answer {other:?} of save_review"))),
        }
    }

    pub(crate) async fn remove_review(&self, identity: &Identity, product_id: String) -> Result<(), Error> {
        let user = caller(identity, "delete a review")?;
        let Some(product_id) = product_key(&product_id) else {
            return Ok(());
        };
        sqlx::query("SELECT opinions.delete_review($1, $2)")
            .bind(user)
            .bind(&product_id)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "write_tests.rs"]
mod tests;
