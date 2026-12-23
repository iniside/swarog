//! The operator's moves of a review.

use opsapi::Error;

use crate::service::{internal, Service};
use crate::write::{at_most, visible};

/// Byte cap on why a version was rejected or a review hidden, trimmed.
pub(crate) const MAX_REASON_BYTES: usize = 2000;
/// Byte cap on the shop's reply, trimmed.
pub(crate) const MAX_REPLY_BYTES: usize = 3000;

const MOVE_SQL: &str = "SELECT opinions.move_review($1, $2, $3, $4, $5)";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReviewMove {
    Accept,
    Reject,
    Hide,
    Show,
    Reply,
    RemoveReply,
}

impl ReviewMove {
    pub(crate) const ALL: [ReviewMove; 6] = [
        ReviewMove::Accept,
        ReviewMove::Reject,
        ReviewMove::Reply,
        ReviewMove::RemoveReply,
        ReviewMove::Show,
        ReviewMove::Hide,
    ];

    fn name(self) -> &'static str {
        match self {
            ReviewMove::Accept => "accept",
            ReviewMove::Reject => "reject",
            ReviewMove::Hide => "hide",
            ReviewMove::Show => "show",
            ReviewMove::Reply => "reply",
            ReviewMove::RemoveReply => "remove-reply",
        }
    }

    /// Whether the move is about the version that waits, and not about the published one.
    pub(crate) fn on_waiting(self) -> bool {
        matches!(self, ReviewMove::Accept | ReviewMove::Reject)
    }

    /// The name and the byte cap of the text the move needs.
    pub(crate) fn text(self) -> Option<(&'static str, usize)> {
        match self {
            ReviewMove::Reject | ReviewMove::Hide => Some(("the reason", MAX_REASON_BYTES)),
            ReviewMove::Reply => Some(("the reply", MAX_REPLY_BYTES)),
            ReviewMove::Accept | ReviewMove::Show | ReviewMove::RemoveReply => None,
        }
    }

    /// The text to store, `None` for a move without one.
    pub(crate) fn checked_text(self, raw: &str) -> Result<Option<String>, Error> {
        let Some((what, cap)) = self.text() else {
            return Ok(None);
        };
        let text = raw.replace("\r\n", "\n").trim().to_owned();
        if text.is_empty() {
            return Err(Error::invalid(format!("{what} is required")));
        }
        at_most(what, &text, cap)?;
        visible(what, &text, true)?;
        Ok(Some(text))
    }
}

/// A review as the operator saw it.
pub(crate) struct SeenReview<'a> {
    pub(crate) id: &'a str,
    /// The operators' moves made before.
    pub(crate) moves: i64,
    pub(crate) version: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Moved {
    Done,
    /// The author was deleted, so nothing is stored and the review goes with them.
    AuthorGone,
}

impl Service {
    /// Makes one move of a review. `text` is what `ReviewMove::checked_text` gave. A review that is not as
    /// the operator saw it is a conflict.
    pub(crate) async fn move_review(
        &self,
        what: ReviewMove,
        seen: &SeenReview<'_>,
        text: Option<&str>,
    ) -> Result<Moved, Error> {
        let outcome: String = sqlx::query_scalar(MOVE_SQL)
            .bind(seen.id)
            .bind(what.name())
            .bind(seen.moves)
            .bind(seen.version)
            .bind(text)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        match outcome.as_str() {
            "moved" => Ok(Moved::Done),
            "purged" => Ok(Moved::AuthorGone),
            "stale" => Err(Error::conflict("the review changed since you opened it")),
            "missing" => Err(Error::not_found("no such review; its author may have deleted it")),
            other => Err(internal(format!("unknown answer to a move of a review {other:?}"))),
        }
    }
}
