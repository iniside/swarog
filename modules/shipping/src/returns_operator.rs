//! The operator's moves of a return.

use opsapi::Error;

use crate::service::{internal, Service};

/// Byte cap on what an operator writes to the customer with a move, trimmed.
pub(crate) const MAX_RETURN_TEXT_BYTES: usize = 2000;

const MOVE_SQL: &str = "SELECT outcome, now_changes, user_gone FROM shipping.move_return($1, $2, $3, $4, $5, $6, $7)";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReturnMove {
    Accept,
    Reject,
    Receive,
    Close,
}

impl ReturnMove {
    pub(crate) const ALL: [ReturnMove; 4] = [
        ReturnMove::Accept,
        ReturnMove::Receive,
        ReturnMove::Reject,
        ReturnMove::Close,
    ];

    pub(crate) fn takes(self, state: &str) -> bool {
        match self {
            ReturnMove::Accept | ReturnMove::Reject => state == "requested",
            ReturnMove::Receive => state == "accepted",
            ReturnMove::Close => matches!(state, "accepted" | "received"),
        }
    }

    pub(crate) fn to(self) -> &'static str {
        match self {
            ReturnMove::Accept => "accepted",
            ReturnMove::Reject => "rejected",
            ReturnMove::Receive => "received",
            ReturnMove::Close => "closed",
        }
    }

    pub(crate) fn needs_text(self) -> bool {
        self != ReturnMove::Receive
    }
}

/// A return as the operator saw it.
pub(crate) struct SeenReturn<'a> {
    pub(crate) id: &'a str,
    pub(crate) state: &'a str,
    pub(crate) changes: i32,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Moved {
    /// `user_gone` means that the user was deleted, so no text was kept.
    Done { user_gone: bool },
    /// The return changed since the operator saw it.
    Stale { changes: i32 },
    /// The whole payment was given back, so the return is stopped.
    Stopped,
}

impl Service {
    /// Makes one move of a return. `text` is what the customer reads, checked by `checked_text`.
    pub(crate) async fn move_return(
        &self,
        what: ReturnMove,
        seen: &SeenReturn<'_>,
        operator: &str,
        text: Option<&str>,
    ) -> Result<Moved, Error> {
        if !what.takes(seen.state) {
            return Err(Error::conflict(format!(
                "a return that is {} cannot become {}",
                seen.state,
                what.to()
            )));
        }
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let (outcome, changes, user_gone): (String, Option<i32>, Option<bool>) = sqlx::query_as(MOVE_SQL)
            .bind(seen.id)
            .bind(seen.changes)
            .bind(seen.state)
            .bind(what.to())
            .bind(operator)
            .bind(what.needs_text())
            .bind(text)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        let moved = match (outcome.as_str(), changes, user_gone) {
            ("moved", _, Some(user_gone)) => Moved::Done { user_gone },
            ("stale", Some(changes), _) => Moved::Stale { changes },
            ("stopped", ..) => Moved::Stopped,
            ("text", ..) => return Err(Error::invalid("this move needs a text for the customer")),
            ("missing", ..) => return Err(Error::not_found("no such return")),
            (other, ..) => return Err(internal(format!("unknown answer to a move of a return {other:?}"))),
        };
        tx.commit().await.map_err(internal)?;
        Ok(moved)
    }
}
