//! The later mails about a return, for what can happen more than once: it is closed, a refund the customer was told of
//! has failed, and that refund was made after all. A job is told apart by the "turn" of what it tells about.

use async_trait::async_trait;
use opsapi::Error;
use sqlx::PgConnection;
use storeapi::Order;
use url::Url;

use crate::mail_job::{claim_sql, record_sql, Composed, Lease, MailJob, Outcome, PgQuery};
use crate::return_mail::refund_facts;
use crate::return_mail_text::{return_mail, News};
use crate::service::{internal, Service};

pub(crate) const RETURN_NOTICE_DDL: &str = r#"
-- 'closed' has press 0 and as its turn the number of the change in shipping.return_changes. 'refund_failed' and
-- 'refunded' name the press of the refund and as their turn its generation, which store's every new word raises. A new
-- kind needs no change here, so the table lists none.
CREATE TABLE IF NOT EXISTS shipping.return_notice_jobs (
	return_id       text        NOT NULL REFERENCES shipping.returns (id),
	kind            text        NOT NULL CHECK (octet_length(kind) BETWEEN 1 AND 32),
	press           integer     NOT NULL CHECK (press >= 0),
	turn            integer     NOT NULL,
	state           text        NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'sent', 'closed')),
	attempts        integer     NOT NULL DEFAULT 0,
	generation      integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL DEFAULT now(),
	last_error      text,
	created_at      timestamptz NOT NULL DEFAULT now(),
	updated_at      timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT return_notice_jobs_pkey PRIMARY KEY (return_id, kind, press, turn)
);
"#;

const QUEUE_CLOSED_SQL: &str = "\
INSERT INTO shipping.return_notice_jobs (return_id, kind, press, turn) \
SELECT r.id, 'closed', 0, r.changes FROM shipping.returns r \
 WHERE r.id = $1 AND r.state = 'closed' \
   AND NOT EXISTS (SELECT 1 FROM shipping.purged_users u WHERE u.user_id = r.user_id) \
ON CONFLICT (return_id, kind, press, turn) DO NOTHING";

/// No row once the return has changed after the closing with the number $2.
const CLOSED_SQL: &str = "\
SELECT e.email, l.language, t.text \
  FROM shipping.returns r \
  LEFT JOIN shipping.order_emails e ON e.order_id = r.order_id \
  LEFT JOIN shipping.order_languages l ON l.order_id = r.order_id \
  LEFT JOIN shipping.return_texts t ON t.return_id = r.id AND t.seq = r.changes \
 WHERE r.id = $1 AND r.state = 'closed' AND r.changes = $2";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NoticeKind {
    Closed,
    RefundFailed,
    /// Made after a mail said that it failed.
    Refunded,
}

impl NoticeKind {
    fn parse(text: &str) -> Result<NoticeKind, Error> {
        match text {
            "closed" => Ok(NoticeKind::Closed),
            "refund_failed" => Ok(NoticeKind::RefundFailed),
            "refunded" => Ok(NoticeKind::Refunded),
            other => Err(internal(format!("unknown return notice {other:?}"))),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, sqlx::FromRow)]
pub(crate) struct ClaimedNotice {
    pub(crate) return_id: String,
    kind: String,
    press: i32,
    turn: i32,
    order_id: String,
    user_id: String,
    attempts: i32,
    generation: i32,
}

#[async_trait]
impl MailJob for ClaimedNotice {
    const CLAIM_SQL: &'static str = claim_sql!(
        "shipping.return_notice_jobs",
        "return_id, kind, press, turn",
        "FROM due JOIN shipping.returns r ON r.id = due.return_id \
          WHERE j.return_id = due.return_id AND j.kind = due.kind AND j.press = due.press AND j.turn = due.turn",
        "j.return_id, j.kind, j.press, j.turn, r.order_id, r.user_id, j.attempts, j.generation"
    );
    const RECORD_SQL: &'static str = record_sql!(
        "shipping.return_notice_jobs",
        "return_id = $5 AND kind = $6 AND press = $7 AND turn = $8"
    );

    fn lease(&self) -> Lease<'_> {
        Lease {
            order_id: &self.order_id,
            user_id: &self.user_id,
            attempts: self.attempts,
            generation: self.generation,
        }
    }

    fn bind_key(&self, query: PgQuery) -> PgQuery {
        query
            .bind(&self.return_id)
            .bind(&self.kind)
            .bind(self.press)
            .bind(self.turn)
    }

    fn label(&self) -> String {
        format!("return-{}", self.kind.replace('_', "-"))
    }

    fn idempotency_key(&self) -> String {
        format!(
            "shipping-{}-{}-{}-{}",
            self.label(),
            self.return_id,
            self.press,
            self.turn
        )
    }

    /// The customer who got the whole payment back misses nothing of a refund that failed.
    fn withheld(&self, order: &Order) -> Result<Option<Outcome>, Error> {
        let returned = order.refunded_at.is_some() || order.charged_back_at.is_some();
        let failed = NoticeKind::parse(&self.kind)? == NoticeKind::RefundFailed;
        Ok((failed && returned).then_some(Outcome::Closed("the payment was returned")))
    }

    async fn compose(&self, conn: &mut PgConnection, shop: &Url, order: &Order) -> Result<Composed, Error> {
        let kind = NoticeKind::parse(&self.kind)?;
        let (email, mail) = if kind == NoticeKind::Closed {
            let row: Option<(Option<String>, Option<String>, Option<String>)> = sqlx::query_as(CLOSED_SQL)
                .bind(&self.return_id)
                .bind(self.turn)
                .fetch_optional(conn)
                .await
                .map_err(internal)?;
            let Some((email, language, text)) = row else {
                return Ok(Composed::Held(Outcome::Closed("the return has moved on")));
            };
            let news = News::Closed { text: text.as_deref() };
            (email, return_mail(&news, shop, language.as_deref(), order))
        } else {
            let facts = refund_facts(conn, &self.return_id, self.press).await?;
            if facts.refund_turn != Some(self.turn) {
                return Ok(Composed::Held(Outcome::Closed("the refund has moved on")));
            }
            let news = match kind {
                NoticeKind::RefundFailed => facts.refund_failed(),
                _ => facts.refunded(),
            };
            let mail = return_mail(&news, shop, facts.language.as_deref(), order);
            (facts.email, mail)
        };
        Ok(match email {
            Some(to) => Composed::Mail { to, mail },
            None => Composed::Held(Outcome::Waits("the order has no email")),
        })
    }
}

impl Service {
    /// Queues the mail about the closing just made, one per closing; the caller holds the user's lock.
    pub(crate) async fn queue_closed_mail(&self, conn: &mut PgConnection, return_id: &str) -> Result<(), sqlx::Error> {
        if self.order_mail.get().is_none() {
            return Ok(());
        }
        sqlx::query(QUEUE_CLOSED_SQL).bind(return_id).execute(conn).await?;
        Ok(())
    }
}
