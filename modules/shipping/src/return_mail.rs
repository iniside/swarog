//! The mails a return has at most one of: accepted, rejected and, per press of the refund, refunded. A job is queued in the transaction of the move it tells
//! about, under the user's lock, so none is stored for a deleted user. Order mail's settings turn these on too.

use async_trait::async_trait;
use opsapi::Error;
use sqlx::PgConnection;
use storeapi::Order;
use url::Url;

use crate::mail_job::{claim_sql, record_sql, Composed, Lease, MailJob, Outcome, PgQuery};
use crate::return_mail_text::{return_mail, News};
use crate::returns_operator::ReturnMove;
use crate::service::{internal, Service};

pub(crate) const RETURN_MAIL_DDL: &str = r#"
-- `press` names the refund of a 'refunded' mail, as in `shipping.return_refunds`, and is 0 in the others.
CREATE TABLE IF NOT EXISTS shipping.return_mail_jobs (
	return_id       text        NOT NULL REFERENCES shipping.returns (id),
	kind            text        NOT NULL CHECK (kind IN ('accepted', 'rejected', 'refunded')),
	press           integer     NOT NULL,
	state           text        NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'sent', 'closed')),
	attempts        integer     NOT NULL DEFAULT 0,
	generation      integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL DEFAULT now(),
	last_error      text,
	created_at      timestamptz NOT NULL DEFAULT now(),
	updated_at      timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT return_mail_jobs_pkey PRIMARY KEY (return_id, kind, press),
	CONSTRAINT return_mail_jobs_press_check CHECK (press >= 0 AND (kind = 'refunded') = (press > 0))
);
"#;

const QUEUE_SQL: &str = "\
INSERT INTO shipping.return_mail_jobs (return_id, kind, press) \
SELECT r.id, $2, 0 FROM shipping.returns r \
 WHERE r.id = $1 AND NOT EXISTS (SELECT 1 FROM shipping.purged_users u WHERE u.user_id = r.user_id) \
ON CONFLICT (return_id, kind, press) DO NOTHING";

/// Made again before its mail went out, a refund renews the job: a worker that saw it failed then holds an old lease and
/// cannot close it. Once that mail is sent, a notice is queued when store's word is not the last one the customer got.
const QUEUE_REFUND_SQL: &str = "\
WITH word AS ( \
  SELECT x.return_id, x.press, x.generation, CASE x.state WHEN 'made' THEN 'refunded' ELSE 'refund_failed' END AS kind \
    FROM shipping.return_refunds x JOIN shipping.returns r ON r.id = x.return_id \
   WHERE x.request_key = $1 AND r.order_id = $2 AND x.state IN ('made', 'failed') \
     AND NOT EXISTS (SELECT 1 FROM shipping.purged_users u WHERE u.user_id = r.user_id) \
), notice AS ( \
  INSERT INTO shipping.return_notice_jobs (return_id, kind, press, turn) \
  SELECT w.return_id, w.kind, w.press, w.generation \
    FROM word w JOIN shipping.return_mail_jobs m \
      ON m.return_id = w.return_id AND m.kind = 'refunded' AND m.press = w.press AND m.state = 'sent' \
   WHERE w.kind <> COALESCE((SELECT n.kind FROM shipping.return_notice_jobs n \
                              WHERE n.return_id = w.return_id AND n.press = w.press AND n.state = 'sent' \
                              ORDER BY n.turn DESC LIMIT 1), 'refunded') \
  ON CONFLICT (return_id, kind, press, turn) DO NOTHING \
) \
INSERT INTO shipping.return_mail_jobs AS j (return_id, kind, press) \
SELECT w.return_id, w.kind, w.press FROM word w WHERE w.kind = 'refunded' \
ON CONFLICT (return_id, kind, press) DO UPDATE \
   SET state = 'pending', generation = j.generation + 1, next_attempt_at = now(), last_error = NULL, \
       created_at = now(), updated_at = now() \
 WHERE j.state <> 'sent'";

/// The text of a press is that of the operator's change to 'refund_asked' with the same number.
const FACTS_SQL: &str = "\
SELECT r.state, r.currency, e.email, l.language, t.text, x.state AS refund, x.generation AS refund_turn, \
       x.lines_amount, x.delivery_amount, \
       s.lines_amount + s.delivery_amount AS on_card, \
       NULLIF(shipping.given_back(r.id) - CASE x.state WHEN 'made' THEN x.lines_amount + x.delivery_amount \
              WHEN 'failed' THEN COALESCE(s.lines_amount + s.delivery_amount, 0) ELSE 0 END, 0) AS other_refunds, \
       COALESCE(x.lines_amount::numeric + x.delivery_amount < r.delivery_price \
                + (SELECT sum(b.quantity::numeric * b.unit_price) FROM shipping.return_lines b \
                    WHERE b.return_id = r.id), false) AS lower \
  FROM shipping.returns r \
  LEFT JOIN shipping.order_emails e ON e.order_id = r.order_id \
  LEFT JOIN shipping.order_languages l ON l.order_id = r.order_id \
  LEFT JOIN shipping.return_refunds x ON x.return_id = r.id AND x.press = $2 \
  LEFT JOIN shipping.return_refund_card_shares s ON s.return_id = x.return_id AND s.press = x.press \
  LEFT JOIN LATERAL ( \
       SELECT w.text FROM shipping.return_changes c \
         LEFT JOIN shipping.return_texts w ON w.return_id = c.return_id AND w.seq = c.seq \
        WHERE c.return_id = r.id AND c.made_by = 'operator' AND c.state = $3 \
        ORDER BY c.seq OFFSET GREATEST($2 - 1, 0) LIMIT 1) t ON true \
 WHERE r.id = $1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReturnMailKind {
    Accepted,
    Rejected,
    Refunded,
}

impl ReturnMailKind {
    pub(crate) fn text(self) -> &'static str {
        match self {
            ReturnMailKind::Accepted => "accepted",
            ReturnMailKind::Rejected => "rejected",
            ReturnMailKind::Refunded => "refunded",
        }
    }

    fn parse(text: &str) -> Result<ReturnMailKind, Error> {
        [
            ReturnMailKind::Accepted,
            ReturnMailKind::Rejected,
            ReturnMailKind::Refunded,
        ]
        .into_iter()
        .find(|kind| kind.text() == text)
        .ok_or_else(|| internal(format!("unknown return mail {text:?}")))
    }

    /// The mail that tells of an operator's move and of which a return has one; a closing has `queue_closed_mail`.
    pub(crate) fn of(what: ReturnMove) -> Option<ReturnMailKind> {
        match what {
            ReturnMove::Accept => Some(ReturnMailKind::Accepted),
            ReturnMove::Reject => Some(ReturnMailKind::Rejected),
            ReturnMove::Receive | ReturnMove::Close => None,
        }
    }

    /// The state an operator's change gave the return, whose text the mail quotes.
    fn told_in(self) -> &'static str {
        match self {
            ReturnMailKind::Accepted => "accepted",
            ReturnMailKind::Rejected => "rejected",
            ReturnMailKind::Refunded => "refund_asked",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, sqlx::FromRow)]
pub(crate) struct ClaimedReturnMail {
    pub(crate) return_id: String,
    pub(crate) kind: String,
    pub(crate) press: i32,
    pub(crate) order_id: String,
    pub(crate) user_id: String,
    pub(crate) attempts: i32,
    pub(crate) generation: i32,
}

#[derive(sqlx::FromRow)]
pub(crate) struct Facts {
    state: String,
    currency: String,
    pub(crate) email: Option<String>,
    pub(crate) language: Option<String>,
    text: Option<String>,
    refund: Option<String>,
    pub(crate) refund_turn: Option<i32>,
    lines_amount: Option<i64>,
    delivery_amount: Option<i64>,
    /// What of this refund goes to the gift card.
    on_card: Option<i64>,
    /// What the customer has back by the other presses of the return.
    other_refunds: Option<i64>,
    lower: bool,
}

impl Facts {
    fn amount(&self) -> i128 {
        i128::from(self.lines_amount.unwrap_or(0)) + i128::from(self.delivery_amount.unwrap_or(0))
    }

    pub(crate) fn refunded(&self) -> News<'_> {
        News::Refunded {
            amount: self.amount(),
            currency: &self.currency,
            on_card: self.on_card.map(i128::from),
            lower: self.text.as_deref().filter(|_| self.lower),
        }
    }

    pub(crate) fn refund_failed(&self) -> News<'_> {
        News::RefundFailed {
            amount: self.amount(),
            currency: &self.currency,
            on_card: self.on_card.filter(|n| *n > 0).map(i128::from),
            others: self.other_refunds.map(i128::from),
        }
    }
}

async fn facts(conn: &mut PgConnection, return_id: &str, press: i32, kind: ReturnMailKind) -> Result<Facts, Error> {
    sqlx::query_as(FACTS_SQL)
        .bind(return_id)
        .bind(press)
        .bind(kind.told_in())
        .fetch_one(conn)
        .await
        .map_err(internal)
}

/// What a mail about the refund of a press is written from.
pub(crate) async fn refund_facts(conn: &mut PgConnection, return_id: &str, press: i32) -> Result<Facts, Error> {
    facts(conn, return_id, press, ReturnMailKind::Refunded).await
}

#[async_trait]
impl MailJob for ClaimedReturnMail {
    const CLAIM_SQL: &'static str = claim_sql!(
        "shipping.return_mail_jobs",
        "return_id, kind, press",
        "FROM due JOIN shipping.returns r ON r.id = due.return_id \
          WHERE j.return_id = due.return_id AND j.kind = due.kind AND j.press = due.press",
        "j.return_id, j.kind, j.press, r.order_id, r.user_id, j.attempts, j.generation"
    );
    const RECORD_SQL: &'static str = record_sql!(
        "shipping.return_mail_jobs",
        "return_id = $5 AND kind = $6 AND press = $7"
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
        query.bind(&self.return_id).bind(&self.kind).bind(self.press)
    }

    fn label(&self) -> String {
        format!("return-{}", self.kind)
    }

    fn idempotency_key(&self) -> String {
        format!("shipping-return-{}-{}-{}", self.kind, self.return_id, self.press)
    }

    /// Store knows of a payment given back before the event stops the return.
    fn withheld(&self, order: &Order) -> Result<Option<Outcome>, Error> {
        let returned = order.refunded_at.is_some() || order.charged_back_at.is_some();
        let accepted = ReturnMailKind::parse(&self.kind)? == ReturnMailKind::Accepted;
        Ok((accepted && returned).then_some(Outcome::Closed("the payment was returned")))
    }

    async fn compose(&self, conn: &mut PgConnection, shop: &Url, order: &Order) -> Result<Composed, Error> {
        let kind = ReturnMailKind::parse(&self.kind)?;
        let facts = facts(conn, &self.return_id, self.press, kind).await?;
        let text = facts.text.as_deref();
        let news = match kind {
            ReturnMailKind::Accepted if facts.state == "accepted" => News::Accepted { text },
            ReturnMailKind::Rejected if facts.state == "rejected" => News::Rejected { text },
            ReturnMailKind::Accepted | ReturnMailKind::Rejected => {
                return Ok(Composed::Held(Outcome::Closed("the return has moved on")))
            }
            ReturnMailKind::Refunded if facts.refund.as_deref() == Some("made") => facts.refunded(),
            ReturnMailKind::Refunded => return Ok(Composed::Held(Outcome::Closed("the refund was not made"))),
        };
        let mail = return_mail(&news, shop, facts.language.as_deref(), order);
        Ok(match facts.email {
            Some(to) => Composed::Mail { to, mail },
            None => Composed::Held(Outcome::Waits("the order has no email")),
        })
    }
}

impl Service {
    /// Queues the mail about an operator's move, once per return; the caller holds the user's lock.
    pub(crate) async fn queue_return_mail(
        &self,
        conn: &mut PgConnection,
        return_id: &str,
        kind: ReturnMailKind,
    ) -> Result<(), sqlx::Error> {
        if self.order_mail.get().is_none() {
            return Ok(());
        }
        sqlx::query(QUEUE_SQL)
            .bind(return_id)
            .bind(kind.text())
            .execute(conn)
            .await?;
        Ok(())
    }

    /// Queues what the customer is owed about the refund asked for under `key` as it stands: that it was made, once per
    /// press, and after that mail each change of it. The caller holds the user's lock.
    pub(crate) async fn queue_refund_mail(
        &self,
        conn: &mut PgConnection,
        key: &str,
        order_id: &str,
    ) -> Result<(), sqlx::Error> {
        if self.order_mail.get().is_none() {
            return Ok(());
        }
        sqlx::query(QUEUE_REFUND_SQL)
            .bind(key)
            .bind(order_id)
            .execute(conn)
            .await?;
        Ok(())
    }
}
