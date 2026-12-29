//! Reading requests for approval, a page of them in one statement.

use opsapi::{Error, Identity};
use serde::Deserialize;
use sqlx::types::Json;
use storeapi::{
    ApprovalDecision, ApprovalLine, ApprovalState, ApprovalVerdict, CompanyApproval, CompanyApprovalPage,
    CompanyOrderLimit, LocalText, OrderDelivery, WaitingApprovals, CHECKOUT_KEY_USED, COMPANY_APPROVALS_NOT_ALLOWED,
};

use crate::catalog::{decode_cursor, is_uuid_text, resolve_limit};
use crate::company_approvals::{ApprovalRequest, Seen};
use crate::company_orders::READERS;
use crate::order_read::ts;
use crate::orders::folded;
use crate::service::{caller, internal, Service};
use crate::vat::{net_of, net_of_delivery};

/// The lines of the revision `$revision` of the approvals `a`.
macro_rules! lines_of {
    ($revision:literal) => {
        concat!(
            "(SELECT json_agg(json_build_object('product_id', l.product_id, 'title', l.title, \
                                                'quantity', l.quantity, 'unit_price', l.unit_price, \
                                                'vat_rate_bp', l.vat_rate_bp) ORDER BY l.idx) \
                FROM store.company_approval_lines l WHERE l.approval_id = a.id AND l.revision = ",
            $revision,
            ")"
        )
    };
}

macro_rules! columns {
    () => {
        concat!(
            "a.id, a.company_id, a.user_id, s.state, a.revision, r.currency, r.total, r.net_total, r.limit_amount, \
             r.limit_currency, r.delivery_key, r.delivery_pl, r.delivery_en, r.delivery_kind, r.delivery_price, \
             r.delivery_vat_rate_bp, NULLIF(r.note, '') AS note, r.verdict, r.decided_by, \
             NULLIF(r.comment, '') AS comment, \
             CASE WHEN s.state = 'ordered' THEN o.id END AS order_id, ",
            lines_of!("a.revision"),
            " AS lines, ",
            ts!("a.created_at"),
            " AS created_at, ",
            ts!("r.asked_at"),
            " AS asked_at, ",
            ts!("r.decided_at"),
            " AS decided_at, CASE WHEN s.state IN ('waiting', 'changes_wanted', 'approved', 'expired') THEN ",
            ts!("a.expires_at"),
            " END AS expires_at "
        )
    };
}

macro_rules! approvals {
    () => {
        "FROM store.company_approvals a \
         JOIN store.company_approval_revisions r ON r.approval_id = a.id AND r.revision = a.revision \
         CROSS JOIN LATERAL (SELECT store.company_approval_order(a.id) AS id) o \
         CROSS JOIN LATERAL (SELECT store.company_approval_standing(a.state, a.expires_at, o.id) AS state) s "
    };
}

const MINE_SQL: &str = concat!(
    "SELECT ",
    columns!(),
    approvals!(),
    "WHERE a.company_id = $1 AND a.user_id = $2 \
       AND ($3::text IS NULL OR (a.created_at, a.id) < \
            (SELECT c.created_at, c.id FROM store.company_approvals c \
              WHERE c.id = $3 AND c.company_id = $1 AND c.user_id = $2)) \
     ORDER BY a.created_at DESC, a.id DESC LIMIT $4"
);

const ONE_OF_MINE_SQL: &str = concat!(
    "SELECT ",
    columns!(),
    approvals!(),
    "WHERE a.id = $3 AND a.company_id = $1 AND a.user_id = $2"
);

/// $3 is the state it stands in, when only those are asked for.
const OF_COMPANY_SQL: &str = concat!(
    "SELECT ",
    columns!(),
    approvals!(),
    "WHERE a.company_id = $1 AND ($3::text IS NULL OR s.state = $3) \
       AND ($2::text IS NULL OR (a.created_at, a.id) < \
            (SELECT c.created_at, c.id FROM store.company_approvals c WHERE c.id = $2 AND c.company_id = $1)) \
     ORDER BY a.created_at DESC, a.id DESC LIMIT $4"
);

const ONE_OF_COMPANY_SQL: &str = concat!(
    "SELECT ",
    columns!(),
    approvals!(),
    "WHERE a.id = $2 AND a.company_id = $1"
);

/// Those `store.company_approval_standing` calls waiting, from an index that holds no others.
const WAITING_SQL: &str = "\
SELECT count(*) FROM store.company_approvals WHERE company_id = $1 AND state = 'waiting' AND expires_at > now()";

const OF_KEY_SQL: &str = concat!(
    "SELECT ",
    columns!(),
    ", k.revision AS key_revision, k.delivery_key AS key_delivery, k.note AS key_note, ",
    lines_of!("k.revision"),
    " AS key_lines ",
    approvals!(),
    "JOIN store.company_approval_revisions k ON k.approval_id = a.id \
     WHERE k.user_id = $1 AND k.idempotency_key = $2"
);

#[derive(Deserialize)]
struct Line {
    product_id: String,
    title: String,
    quantity: i64,
    unit_price: i64,
    vat_rate_bp: i32,
}

#[derive(sqlx::FromRow)]
struct ApprovalRow {
    id: String,
    company_id: String,
    user_id: String,
    state: String,
    revision: i64,
    currency: String,
    total: i64,
    net_total: i64,
    limit_amount: i64,
    limit_currency: String,
    delivery_key: Option<String>,
    delivery_pl: Option<String>,
    delivery_en: Option<String>,
    delivery_kind: Option<String>,
    delivery_price: Option<i64>,
    delivery_vat_rate_bp: Option<i32>,
    note: Option<String>,
    verdict: Option<String>,
    decided_by: Option<String>,
    decided_at: Option<String>,
    comment: Option<String>,
    order_id: Option<String>,
    lines: Json<Vec<Line>>,
    created_at: String,
    asked_at: String,
    expires_at: Option<String>,
}

/// A request beside what was sent under one of its keys, which a later revision may have changed.
#[derive(sqlx::FromRow)]
struct KeyRow {
    #[sqlx(flatten)]
    now: ApprovalRow,
    key_revision: i64,
    key_delivery: Option<String>,
    key_note: Option<String>,
    key_lines: Json<Vec<Line>>,
}

fn parse_state(s: &str) -> Result<ApprovalState, Error> {
    Ok(match s {
        "waiting" => ApprovalState::Waiting,
        "changes_wanted" => ApprovalState::ChangesWanted,
        "approved" => ApprovalState::Approved,
        "ordered" => ApprovalState::Ordered,
        "rejected" => ApprovalState::Rejected,
        "withdrawn" => ApprovalState::Withdrawn,
        "expired" => ApprovalState::Expired,
        other => return Err(internal(format!("unknown state of an approval {other:?}"))),
    })
}

pub(crate) fn state_text(state: ApprovalState) -> &'static str {
    match state {
        ApprovalState::Waiting => "waiting",
        ApprovalState::ChangesWanted => "changes_wanted",
        ApprovalState::Approved => "approved",
        ApprovalState::Ordered => "ordered",
        ApprovalState::Rejected => "rejected",
        ApprovalState::Withdrawn => "withdrawn",
        ApprovalState::Expired => "expired",
    }
}

fn parse_verdict(s: &str) -> Result<ApprovalVerdict, Error> {
    Ok(match s {
        "approved" => ApprovalVerdict::Approved,
        "rejected" => ApprovalVerdict::Rejected,
        "changes_wanted" => ApprovalVerdict::ChangesWanted,
        other => return Err(internal(format!("unknown verdict {other:?}"))),
    })
}

fn line_of(line: Line) -> ApprovalLine {
    ApprovalLine {
        net_price: net_of(line.unit_price, line.vat_rate_bp),
        net_total: net_of(line.unit_price * line.quantity, line.vat_rate_bp),
        product_id: line.product_id,
        title: line.title,
        quantity: line.quantity,
        unit_price: line.unit_price,
    }
}

pub(crate) fn no_such_request() -> Error {
    Error::not_found("no such request")
}

/// An id that no request can have never reaches a statement.
pub(crate) fn check_approval_id(id: &str) -> Result<(), Error> {
    if is_uuid_text(id) {
        return Ok(());
    }
    Err(no_such_request())
}

/// Who a request is told to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reader {
    /// Who decided is left out.
    Buyer,
    Company,
}

impl ApprovalRow {
    fn told_to(self, reader: Reader) -> Result<CompanyApproval, Error> {
        let delivery = self
            .delivery_key
            .zip(self.delivery_price)
            .map(|(key, price)| OrderDelivery {
                key,
                names: LocalText {
                    pl: self.delivery_pl,
                    en: self.delivery_en,
                },
                price,
                kind: self.delivery_kind,
                net_price: net_of_delivery((self.delivery_vat_rate_bp, price)),
                estimated_days: None,
            });
        let decision = match self.verdict.zip(self.decided_at) {
            None => None,
            Some((verdict, decided_at)) => Some(ApprovalDecision {
                verdict: parse_verdict(&verdict)?,
                decided_by: self.decided_by.filter(|_| reader == Reader::Company),
                decided_at,
                comment: self.comment,
            }),
        };
        Ok(CompanyApproval {
            id: self.id,
            company_id: self.company_id,
            user_id: self.user_id,
            state: parse_state(&self.state)?,
            revision: self.revision,
            currency: self.currency,
            lines: self.lines.0.into_iter().map(line_of).collect(),
            products_total: self.total - delivery.as_ref().map_or(0, |d| d.price),
            delivery,
            total: self.total,
            net_total: self.net_total,
            limit: CompanyOrderLimit {
                amount: self.limit_amount,
                currency: self.limit_currency,
            },
            note: self.note,
            created_at: self.created_at,
            asked_at: self.asked_at,
            expires_at: self.expires_at,
            decision,
            order_id: self.order_id,
        })
    }
}

/// The page of the rows, one more than `limit` when there is a next one.
fn page_of(mut rows: Vec<ApprovalRow>, limit: i64, reader: Reader) -> Result<CompanyApprovalPage, Error> {
    let more = rows.len() as i64 > limit;
    rows.truncate(limit as usize);
    let next_cursor = match (more, rows.last()) {
        (true, Some(last)) => last.id.clone(),
        _ => String::new(),
    };
    let items: Result<_, _> = rows.into_iter().map(|row| row.told_to(reader)).collect();
    Ok(CompanyApprovalPage {
        items: items?,
        next_cursor,
    })
}

impl Service {
    /// The request that was sent under the key, or whose revision after `seen` was, as it stands now; a conflict when
    /// something else was.
    pub(crate) async fn approval_of_key(
        &self,
        user: &str,
        company_id: &str,
        request: &ApprovalRequest,
        seen: Option<&Seen>,
    ) -> Result<Option<CompanyApproval>, Error> {
        let row: Option<KeyRow> = sqlx::query_as(OF_KEY_SQL)
            .bind(user)
            .bind(&request.key)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let sent = row.key_lines.iter().map(|l| (l.product_id.as_str(), l.quantity));
        let asked = request.lines.iter().map(|l| (l.product_id.as_str(), l.quantity));
        let same_place = match seen {
            None => row.key_revision == 1,
            Some(seen) => row.now.id == seen.approval_id && row.key_revision - 1 == seen.revision,
        };
        let same = same_place
            && row.now.company_id == company_id
            && row.key_delivery == request.delivery_method
            // An emptied note cannot be compared any more.
            && (row.key_note == request.note || row.key_note.as_deref() == Some(""))
            && request.code.is_none()
            && folded(sent) == folded(asked);
        if !same {
            return Err(Error::conflict(format!(
                "{CHECKOUT_KEY_USED}: the idempotency key was used for a request with other contents"
            )));
        }
        row.now.told_to(Reader::Buyer).map(Some)
    }

    /// `Storefront::my_company_approvals`.
    pub(crate) async fn my_company_approvals(
        &self,
        identity: Identity,
        company_id: String,
        cursor: String,
        limit: i64,
    ) -> Result<CompanyApprovalPage, Error> {
        let user = caller(&identity, "reading requests for approval")?;
        let after = decode_cursor(&cursor)?;
        let limit = resolve_limit(limit)?;
        let company = self.company_of_buyer(&identity, &company_id).await?;
        let rows: Vec<ApprovalRow> = sqlx::query_as(MINE_SQL)
            .bind(&company.id)
            .bind(&user)
            .bind(after)
            .bind(limit + 1)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        page_of(rows, limit, Reader::Buyer)
    }

    /// `Storefront::my_company_approval`.
    pub(crate) async fn my_company_approval(
        &self,
        identity: Identity,
        company_id: String,
        approval_id: String,
    ) -> Result<CompanyApproval, Error> {
        let user = caller(&identity, "reading a request for approval")?;
        let company = self.company_of_buyer(&identity, &company_id).await?;
        self.approval_of_buyer(&user, &company.id, &approval_id).await
    }

    pub(crate) async fn approval_of_buyer(
        &self,
        user: &str,
        company_id: &str,
        approval_id: &str,
    ) -> Result<CompanyApproval, Error> {
        check_approval_id(approval_id)?;
        let row: Option<ApprovalRow> = sqlx::query_as(ONE_OF_MINE_SQL)
            .bind(company_id)
            .bind(user)
            .bind(approval_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        row.ok_or_else(no_such_request)?.told_to(Reader::Buyer)
    }

    async fn company_of_approval_reader(&self, identity: &Identity, company_id: &str) -> Result<String, Error> {
        let refusal = format!("{COMPANY_APPROVALS_NOT_ALLOWED}: the caller may not see the requests of this company");
        self.company_of_role(identity, company_id, &READERS, &refusal).await
    }

    /// `Storefront::company_approvals`.
    pub(crate) async fn company_approvals(
        &self,
        identity: Identity,
        company_id: String,
        state: Option<ApprovalState>,
        cursor: String,
        limit: i64,
    ) -> Result<CompanyApprovalPage, Error> {
        let after = decode_cursor(&cursor)?;
        let limit = resolve_limit(limit)?;
        let company_id = self.company_of_approval_reader(&identity, &company_id).await?;
        let rows: Vec<ApprovalRow> = sqlx::query_as(OF_COMPANY_SQL)
            .bind(&company_id)
            .bind(after)
            .bind(state.map(state_text))
            .bind(limit + 1)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        page_of(rows, limit, Reader::Company)
    }

    /// `Storefront::company_approval`.
    pub(crate) async fn company_approval(
        &self,
        identity: Identity,
        company_id: String,
        approval_id: String,
    ) -> Result<CompanyApproval, Error> {
        let company_id = self.company_of_approval_reader(&identity, &company_id).await?;
        self.approval_of_company(&company_id, &approval_id).await
    }

    /// `Storefront::waiting_company_approvals`.
    pub(crate) async fn waiting_company_approvals(
        &self,
        identity: Identity,
        company_id: String,
    ) -> Result<WaitingApprovals, Error> {
        let company_id = self.company_of_approval_reader(&identity, &company_id).await?;
        let count = sqlx::query_scalar(WAITING_SQL)
            .bind(&company_id)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        Ok(WaitingApprovals { count })
    }

    pub(crate) async fn approval_of_company(
        &self,
        company_id: &str,
        approval_id: &str,
    ) -> Result<CompanyApproval, Error> {
        check_approval_id(approval_id)?;
        let row: Option<ApprovalRow> = sqlx::query_as(ONE_OF_COMPANY_SQL)
            .bind(company_id)
            .bind(approval_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        row.ok_or_else(no_such_request)?.told_to(Reader::Company)
    }
}
