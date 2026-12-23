//! The Reviews page of the admin's Shop section: one queue of all reviews, and the operator's moves.
//!
//! The shop promises to treat good and bad reviews alike, so the stars neither order the queue nor
//! change how a row looks. A move names its review in the audit row; the texts travel as form fields,
//! which the portal does not write there.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use controlplane::{
    ActionDecl, ActionPoint, Align, Cell, CellKind, Column, ContributionDecl, Emphasis, EntityRef, Field, FieldKind,
    FormSpec, InvokeCall, InvokeOutcome, Layout, Link, Manifest, NavEntry, NavSection, Noun, PageDecl, PageInfo,
    PanelBody, PanelQuery, Point, PrepareCall, Primitive, Provider, QueueItem, QueueState, ReasonReq, Role, SearchHit,
    SearchQuery, Then, WorkQueue, DEFAULT_PANEL_DEADLINE_MS,
};
use opsapi::Error;
use storeapi::MAX_CART_LINES;

use crate::moderate::{Moved, ReviewMove, SeenReview, MAX_REASON_BYTES, MAX_REPLY_BYTES};
use crate::service::{internal, Service};

pub(crate) const MODULE: &str = "opinions";
const SECTION: &str = "shop";
const SECTION_LABEL: &str = "Shop";
const SECTION_ORDER: i32 = 35;
const PAGE: &str = "reviews";
pub(crate) const QUEUE: &str = "reviews.queue";
pub(crate) const REVIEW_KIND: &str = "product_review";

pub(crate) const FIELD_TEXT: &str = "text";
pub(crate) const FIELD_VERSION: &str = "version";

const PAGE_SIZE: usize = 25;
/// Below the panel's deadline: a silent `store` costs the titles, not the queue.
const TITLES_TIMEOUT: Duration = Duration::from_millis(500);
const _: () = assert!(PAGE_SIZE <= MAX_CART_LINES);
/// The characters of a review a row shows; the forms show all of it.
const PREVIEW_CHARS: usize = 200;
/// The most bytes of a review in one form field, below the cap on an input value.
const PART_BYTES: usize = 3_000;

const FOOT: &str = "Visitors are told that the shop reads each review and shows good and bad ones alike: judge what a \
                    review says, never how many stars it gives.";

const ALL: &str = "all";
pub(crate) const TABS: [(&str, &str); 5] = [
    (ALL, "All"),
    ("waiting", "Waiting"),
    ("published", "Published"),
    ("rejected", "Rejected"),
    ("hidden", "Hidden"),
];

/// `v` is a version of the review `r`, `p` its published one.
macro_rules! from_reviews {
    () => {
        " FROM opinions.reviews r \
          JOIN opinions.review_versions v ON v.review_id = r.id \
          LEFT JOIN opinions.review_versions p ON p.review_id = r.id AND p.state = 'published' \
          LEFT JOIN opinions.review_moves m ON m.review_id = r.id \
          LEFT JOIN opinions.replies a ON a.review_id = r.id \
         WHERE NOT EXISTS (SELECT 1 FROM opinions.purged_users u WHERE u.user_id = r.user_id) "
    };
}

macro_rules! review_rows {
    ($rest:literal) => {
        concat!(
            "SELECT r.id, r.user_id, r.product_id, r.verified, r.hidden_at IS NOT NULL AS hidden, r.hidden_reason, \
                    COALESCE(m.moves, 0) AS moves, a.body AS reply, p.version AS public_version, \
                    v.version, v.state, v.stars, v.body, v.signature, v.language, \
                    (extract(epoch FROM v.sent_at) * 1000000)::bigint AS sent_micros, \
                    to_char(v.sent_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS sent",
            from_reviews!(),
            $rest
        )
    };
}

const COUNTS_SQL: &str = concat!(
    "SELECT count(*), count(*) FILTER (WHERE v.state = 'waiting'), \
            count(*) FILTER (WHERE p.version IS NOT NULL AND r.hidden_at IS NULL), \
            count(*) FILTER (WHERE v.state = 'rejected'), count(*) FILTER (WHERE r.hidden_at IS NOT NULL)",
    from_reviews!(),
    "AND v.version = r.last_version"
);

const LIST_SQL: &str = review_rows!(
    "AND v.version = r.last_version \
     AND CASE $1 WHEN 'all' THEN true WHEN 'waiting' THEN v.state = 'waiting' \
                 WHEN 'published' THEN p.version IS NOT NULL AND r.hidden_at IS NULL \
                 WHEN 'rejected' THEN v.state = 'rejected' ELSE r.hidden_at IS NOT NULL END \
     AND ($2::text IS NULL OR r.id ILIKE $2 OR r.product_id ILIKE $2 OR r.user_id ILIKE $2 OR v.signature ILIKE $2) \
     AND ($3::boolean IS NULL OR \
          (v.state <> 'waiting', (extract(epoch FROM v.sent_at) * 1000000)::bigint, r.id) > ($3, $4::bigint, $5::text)) \
   ORDER BY v.state <> 'waiting', (extract(epoch FROM v.sent_at) * 1000000)::bigint, r.id LIMIT $6"
);

const REVIEW_SQL: &str = review_rows!("AND r.id = $1 AND v.state = $2");

#[derive(sqlx::FromRow)]
struct ReviewRow {
    id: String,
    user_id: String,
    product_id: String,
    verified: bool,
    hidden: bool,
    hidden_reason: Option<String>,
    moves: i64,
    reply: Option<String>,
    public_version: Option<i64>,
    version: i64,
    state: String,
    stars: i16,
    body: String,
    signature: String,
    language: String,
    sent_micros: i64,
    sent: String,
}

impl ReviewRow {
    fn takes(&self, what: ReviewMove) -> bool {
        let published = self.public_version.is_some();
        match what {
            ReviewMove::Accept | ReviewMove::Reject => self.state == "waiting",
            ReviewMove::Hide => published && !self.hidden,
            ReviewMove::Show => self.hidden,
            ReviewMove::Reply => published,
            ReviewMove::RemoveReply => self.reply.is_some(),
        }
    }

    fn visitors_see(&self) -> String {
        match self.public_version {
            None => "nothing".to_string(),
            Some(_) if self.hidden => "nothing, hidden".to_string(),
            Some(version) if version == self.version => "this version".to_string(),
            Some(_) => "the version before".to_string(),
        }
    }
}

/// The place after the last row of a page, by its values: the row may move or go before the next page is read.
struct Cursor {
    decided: bool,
    micros: i64,
    id: String,
}

impl Cursor {
    fn after(row: &ReviewRow) -> String {
        format!("{}.{}.{}", u8::from(row.state != "waiting"), row.sent_micros, row.id)
    }

    fn parse(raw: &str) -> Result<Cursor, Error> {
        let mut parts = raw.splitn(3, '.');
        let (decided, micros, id) = (parts.next(), parts.next(), parts.next());
        let decided = match decided {
            Some("0") => Some(false),
            Some("1") => Some(true),
            _ => None,
        };
        match (decided, micros.and_then(|m| m.parse().ok()), id) {
            (Some(decided), Some(micros), Some(id)) => Ok(Cursor {
                decided,
                micros,
                id: id.to_string(),
            }),
            _ => Err(Error::invalid("opinions: malformed cursor")),
        }
    }
}

pub(crate) struct OpinionsAdmin {
    svc: Arc<Service>,
}

impl OpinionsAdmin {
    pub(crate) fn new(svc: Arc<Service>) -> OpinionsAdmin {
        OpinionsAdmin { svc }
    }
}

fn text(kind: CellKind, value: impl Into<String>) -> Cell {
    Cell {
        kind,
        value: value.into(),
        tone: None,
        link: None,
        bar: None,
        more: Vec::new(),
        row: false,
        label: None,
    }
}

fn column(key: &str, label: &str, kind: CellKind) -> Column {
    Column {
        key: key.to_string(),
        label: label.to_string(),
        kind,
        sortable: false,
        align: Align::Left,
        sorted: None,
        wrap: false,
    }
}

fn like(needle: &str) -> String {
    let mut out = String::with_capacity(needle.len() + 2);
    out.push('%');
    for c in needle.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

pub(crate) fn action_of(what: ReviewMove) -> &'static str {
    match what {
        ReviewMove::Accept => "accept-review",
        ReviewMove::Reject => "reject-review",
        ReviewMove::Hide => "hide-review",
        ReviewMove::Show => "show-review",
        ReviewMove::Reply => "reply-review",
        ReviewMove::RemoveReply => "remove-reply",
    }
}

fn move_named(action: &str) -> Result<ReviewMove, Error> {
    ReviewMove::ALL
        .into_iter()
        .find(|m| action_of(*m) == action)
        .ok_or_else(|| Error::not_found(format!("{MODULE} has no action {action:?}")))
}

fn submit_label(what: ReviewMove) -> &'static str {
    match what {
        ReviewMove::Accept => "Accept",
        ReviewMove::Reject => "Reject",
        ReviewMove::Hide => "Hide",
        ReviewMove::Show => "Show again",
        ReviewMove::Reply => "Save the reply",
        ReviewMove::RemoveReply => "Remove the reply",
    }
}

fn form(what: ReviewMove, fields: Vec<Field>) -> FormSpec {
    FormSpec {
        fields,
        hidden: BTreeMap::new(),
        submit_label: submit_label(what).to_string(),
        note: None,
        revision: None,
        title: None,
        modes: Vec::new(),
        reason: ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    }
}

fn field(key: &str, label: &str, kind: FieldKind) -> Field {
    Field {
        key: key.to_string(),
        label: label.to_string(),
        kind,
        required: false,
        help: None,
        default: None,
        readonly: false,
        mono: false,
        placeholder: None,
    }
}

fn shown(key: &str, label: &str, kind: FieldKind, value: impl Into<String>) -> Field {
    Field {
        readonly: true,
        default: Some(value.into()),
        ..field(key, label, kind)
    }
}

fn action(what: ReviewMove, order: i32) -> ActionDecl {
    let (label, icon) = match what {
        ReviewMove::Accept => ("Accept…", "check"),
        ReviewMove::Reject => ("Reject…", "x"),
        ReviewMove::Hide => ("Hide…", "ban"),
        ReviewMove::Show => ("Show again…", "eye"),
        ReviewMove::Reply => ("Reply…", "edit"),
        ReviewMove::RemoveReply => ("Remove the reply…", "trash"),
    };
    ActionDecl {
        id: action_of(what).to_string(),
        point: ActionPoint::QueueRow(QUEUE.to_string()),
        label: label.to_string(),
        icon: icon.to_string(),
        order,
        danger: matches!(what, ReviewMove::Reject | ReviewMove::Hide | ReviewMove::RemoveReply),
        multi: false,
        min_role: Role::Operator,
        then: Then::Form(form(what, Vec::new())),
        implemented: true,
        emphasis: Emphasis::Default,
        trailing_icon: false,
        icon_only: false,
        when_empty: false,
        prepare: true,
    }
}

pub(crate) fn manifest() -> Manifest {
    Manifest {
        module: MODULE.to_string(),
        sections: vec![NavSection {
            id: SECTION.to_string(),
            label: SECTION_LABEL.to_string(),
            order: SECTION_ORDER,
        }],
        entries: vec![NavEntry {
            section: SECTION.to_string(),
            id: PAGE.to_string(),
            label: "Reviews".to_string(),
            icon: "inbox".to_string(),
            order: 28,
            page: PAGE.to_string(),
            counter: None,
        }],
        pages: vec![PageDecl {
            id: PAGE.to_string(),
            title: "Reviews".to_string(),
            subtitle: "What customers say about the products they received. Nothing is public before it is accepted."
                .to_string(),
            head_actions: Vec::new(),
            tiles: Vec::new(),
            layout: Layout::Stack(vec![QUEUE.to_string()]),
            params: Vec::new(),
        }],
        entity_kinds: Vec::new(),
        contributions: vec![ContributionDecl {
            id: QUEUE.to_string(),
            point: Point::Page(PAGE.to_string()),
            order: 0,
            title: "Reviews".to_string(),
            icon: String::new(),
            min_role: Role::Viewer,
            cache_ttl_s: Some(60),
            deadline_ms: DEFAULT_PANEL_DEADLINE_MS,
            readonly: None,
        }],
        actions: ReviewMove::ALL
            .into_iter()
            .zip([10, 20, 30, 40, 50, 60])
            .map(|(what, order)| action(what, order))
            .collect(),
        search: Vec::new(),
        writes: true,
    }
}

fn preview(body: &str) -> String {
    match body.char_indices().nth(PREVIEW_CHARS) {
        Some((at, _)) => format!("{}…", &body[..at]),
        None => body.to_string(),
    }
}

/// The id alone when `store` told no title.
fn product_cell(id: &str, title: Option<&str>) -> Cell {
    let id = text(CellKind::Mono, id);
    match title {
        Some(title) => Cell {
            more: vec![id],
            ..text(CellKind::Text, title)
        },
        None => id,
    }
}

fn review_item(r: ReviewRow, title: Option<&str>) -> QueueItem {
    let actions = ReviewMove::ALL
        .into_iter()
        .filter(|m| r.takes(*m))
        .map(|m| action_of(m).to_string())
        .collect();
    let cells = vec![
        text(CellKind::Text, format!("{} of 5", r.stars)),
        text(CellKind::Text, preview(&r.body)),
        text(CellKind::Text, r.signature.as_str()),
        product_cell(&r.product_id, title),
        Cell {
            link: Some(Link::Entity(EntityRef {
                kind: "user".to_string(),
                id: r.user_id.clone(),
            })),
            ..text(CellKind::User, r.user_id.as_str())
        },
        text(CellKind::Text, if r.verified { "yes" } else { "no" }),
        text(CellKind::Text, r.visitors_see()),
        text(CellKind::Text, preview(r.reply.as_deref().unwrap_or("—"))),
        text(CellKind::Time, r.sent.as_str()),
    ];
    QueueItem {
        // Names the review in the audit row of its moves.
        entity: Some(EntityRef {
            kind: REVIEW_KIND.to_string(),
            id: r.id.clone(),
        }),
        id: r.id,
        state: r.state,
        attempts: 0,
        max_attempts: 0,
        next_attempt_at: None,
        last_error: None,
        payload_preview: None,
        actions,
        cells,
    }
}

/// The version a move is about, whole and read-only.
fn version_fields(r: &ReviewRow) -> Vec<Field> {
    let mut fields = vec![
        shown("stars", "Stars", FieldKind::String, format!("{} of 5", r.stars)),
        shown("signature", "Signed", FieldKind::String, r.signature.as_str()),
        shown("language", "Language", FieldKind::String, r.language.as_str()),
    ];
    let mut rest = r.body.as_str();
    for part in 1.. {
        let (piece, tail) = rest.split_at(rest.floor_char_boundary(PART_BYTES));
        let label = if part == 1 { "Review" } else { "Review, continued" };
        fields.push(shown(&format!("review{part}"), label, FieldKind::Text, piece));
        rest = tail;
        if rest.is_empty() {
            break;
        }
    }
    if r.body.is_empty() {
        fields.last_mut().expect("the text has a field").help = Some("The author gave stars alone.".to_string());
    }
    fields
}

fn operator_text(what: ReviewMove, r: &ReviewRow) -> Option<Field> {
    let (label, help, default) = match what {
        ReviewMove::Reject => (
            "Reason",
            format!("The author reads this reason with their review. At most {MAX_REASON_BYTES} bytes."),
            None,
        ),
        ReviewMove::Hide => (
            "Reason",
            format!(
                "The author reads this reason with their review while it is hidden. At most {MAX_REASON_BYTES} \
                 bytes."
            ),
            None,
        ),
        ReviewMove::Reply => (
            "The shop's reply",
            format!("Public: every visitor reads it under the review. At most {MAX_REPLY_BYTES} bytes."),
            r.reply.clone(),
        ),
        ReviewMove::Accept | ReviewMove::Show | ReviewMove::RemoveReply => return None,
    };
    Some(Field {
        required: true,
        help: Some(help),
        default,
        ..field(FIELD_TEXT, label, FieldKind::Text)
    })
}

fn note(what: ReviewMove, r: &ReviewRow) -> String {
    let mut notes = vec![match what {
        ReviewMove::Accept if r.hidden => "Accepts exactly this version. The review is hidden and stays hidden.",
        ReviewMove::Accept => "Makes exactly this version public.",
        ReviewMove::Reject => "This version is not shown. The author can send another.",
        ReviewMove::Hide => "Visitors no longer see the review and its stars do not count until it is shown again.",
        ReviewMove::Show => "Visitors see the review again and its stars count.",
        ReviewMove::Reply if r.hidden => "The review is hidden, so visitors see the reply once it is shown again.",
        ReviewMove::Reply => "The reply is public at once.",
        ReviewMove::RemoveReply => "Visitors no longer see the reply. The review stays.",
    }];
    if r.public_version.is_some() {
        match what {
            ReviewMove::Accept => notes.push("It replaces the version accepted before."),
            ReviewMove::Reject => notes.push("The version accepted before stays."),
            _ => {}
        }
        if what == ReviewMove::Accept && r.reply.is_some() {
            notes.push("The shop's reply stays: check that it still fits.");
        }
    }
    notes.join(" ")
}

fn picked(item: Option<&str>) -> Result<&str, Error> {
    item.filter(|s| !s.is_empty())
        .ok_or_else(|| Error::invalid("opinions: this action needs a review"))
}

fn done(message: &str) -> InvokeOutcome {
    InvokeOutcome::Ok {
        message: message.to_string(),
        reveal: None,
        redirect: None,
    }
}

impl OpinionsAdmin {
    /// The titles of the rows' products, off sale and retired ones too; none when `store` does not tell.
    async fn titles(&self, rows: &[ReviewRow]) -> HashMap<String, String> {
        let mut ids: Vec<String> = rows.iter().map(|r| r.product_id.clone()).collect();
        ids.sort();
        ids.dedup();
        if ids.is_empty() {
            return HashMap::new();
        }
        let asked = async { self.svc.storefront()?.check_products(ids).await };
        let answer = tokio::time::timeout(TITLES_TIMEOUT, asked)
            .await
            .unwrap_or_else(|_| Err(Error::unavailable("store did not answer in time")));
        match answer {
            Ok(products) => products.into_iter().map(|p| (p.product_id, p.title)).collect(),
            Err(e) => {
                tracing::warn!(error = %e, "opinions: store did not tell the titles of the reviewed products");
                HashMap::new()
            }
        }
    }

    async fn queue(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let selected = match req.queue_state.as_deref() {
            None => 0,
            Some(key) => TABS
                .iter()
                .position(|(k, _)| *k == key)
                .ok_or_else(|| Error::invalid(format!("opinions: unknown review state {key:?}")))?,
        };
        let tab = TABS[selected].0;
        let needle = req.search.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(like);
        let cursor = req.cursor.as_deref().map(Cursor::parse).transpose()?;
        let counts: (i64, i64, i64, i64, i64) = sqlx::query_as(COUNTS_SQL)
            .fetch_one(&self.svc.pool)
            .await
            .map_err(internal)?;
        let counts = [counts.0, counts.1, counts.2, counts.3, counts.4];
        let mut rows: Vec<ReviewRow> = sqlx::query_as(LIST_SQL)
            .bind(tab)
            .bind(needle.as_deref())
            .bind(cursor.as_ref().map(|c| c.decided))
            .bind(cursor.as_ref().map(|c| c.micros))
            .bind(cursor.as_ref().map(|c| c.id.as_str()))
            .bind(PAGE_SIZE as i64 + 1)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let next_cursor = if rows.len() > PAGE_SIZE {
            rows.truncate(PAGE_SIZE);
            rows.last().map(Cursor::after)
        } else {
            None
        };
        let titles = self.titles(&rows).await;
        let queue = WorkQueue {
            states: TABS
                .iter()
                .zip(counts)
                .map(|((key, label), count)| QueueState {
                    key: key.to_string(),
                    label: label.to_string(),
                    count: count.max(0) as u64,
                    tone: None,
                })
                .collect(),
            selected: tab.to_string(),
            items: rows
                .into_iter()
                .map(|r| {
                    let title = titles.get(&r.product_id).map(String::as_str);
                    review_item(r, title)
                })
                .collect(),
            item_label: "Review".to_string(),
            item_noun: Noun::new("review", "reviews"),
            columns: vec![
                column("stars", "Stars", CellKind::Text),
                Column {
                    wrap: true,
                    ..column("text", "Text", CellKind::Text)
                },
                column("signed", "Signed", CellKind::Text),
                Column {
                    wrap: true,
                    ..column("product", "Product", CellKind::Text)
                },
                column("author", "Author", CellKind::User),
                column("verified", "Verified purchase", CellKind::Text),
                column("visitors", "Visitors see", CellKind::Text),
                Column {
                    wrap: true,
                    ..column("reply", "Reply", CellKind::Text)
                },
                column("sent", "Sent", CellKind::Time),
            ],
            page: PageInfo {
                next_cursor,
                size: PAGE_SIZE as u32,
                total: needle.is_none().then(|| counts[selected].max(0) as u64),
            },
            filters: Vec::new(),
            search_placeholder: Some("Review id, product id, user or signature".to_string()),
            selectable: false,
        };
        let mut body = PanelBody::new(Primitive::WorkQueue(queue));
        body.foot = Some(FOOT.to_string());
        Ok(body)
    }

    async fn move_form(&self, what: ReviewMove, item: Option<&str>) -> Result<FormSpec, Error> {
        let row: Option<ReviewRow> = sqlx::query_as(REVIEW_SQL)
            .bind(picked(item)?)
            .bind(if what.on_waiting() { "waiting" } else { "published" })
            .fetch_optional(&self.svc.pool)
            .await
            .map_err(internal)?;
        let r = row
            .filter(|r| r.takes(what))
            .ok_or_else(|| Error::conflict("opinions: the review changed or is gone; reload the page"))?;
        let mut fields = version_fields(&r);
        match what {
            ReviewMove::Show => fields.push(shown(
                "hidden_reason",
                "Hidden because",
                FieldKind::Text,
                r.hidden_reason.as_deref().unwrap_or_default(),
            )),
            ReviewMove::RemoveReply => fields.push(shown(
                "reply",
                "The shop's reply",
                FieldKind::Text,
                r.reply.as_deref().unwrap_or_default(),
            )),
            _ => fields.extend(operator_text(what, &r)),
        }
        Ok(FormSpec {
            hidden: BTreeMap::from([(FIELD_VERSION.to_string(), r.version.to_string())]),
            revision: Some(r.moves.max(0) as u64),
            note: Some(note(what, &r)),
            ..form(what, fields)
        })
    }

    async fn press(&self, what: ReviewMove, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let id = picked(req.item.as_deref())?;
        if req.entity.as_ref().is_some_and(|e| e.kind != REVIEW_KIND || e.id != id) {
            return Err(Error::invalid("opinions: the action names another review"));
        }
        let version = req.input.get(FIELD_VERSION).and_then(|v| v.parse().ok());
        let moves = req.expected_revision.and_then(|r| i64::try_from(r).ok());
        let (Some(version), Some(moves)) = (version, moves) else {
            return Err(Error::invalid(
                "opinions: the form does not say which review the operator saw",
            ));
        };
        let words = match what.checked_text(req.input.get(FIELD_TEXT).map_or("", String::as_str)) {
            Ok(words) => words,
            Err(e) => {
                return Ok(InvokeOutcome::FieldErrors(BTreeMap::from([(
                    FIELD_TEXT.to_string(),
                    e.msg,
                )])))
            }
        };
        let seen = SeenReview { id, moves, version };
        Ok(match self.svc.move_review(what, &seen, words.as_deref()).await? {
            Moved::Done => done(match what {
                ReviewMove::Accept => "The review is accepted",
                ReviewMove::Reject => "The review is rejected",
                ReviewMove::Hide => "The review is hidden",
                ReviewMove::Show => "The review is shown again",
                ReviewMove::Reply => "The reply is saved",
                ReviewMove::RemoveReply => "The reply is removed",
            }),
            Moved::AuthorGone => InvokeOutcome::NoOp {
                message: "The author's account was deleted, so nothing was stored and the review goes with it"
                    .to_string(),
            },
        })
    }
}

#[async_trait]
impl Provider for OpinionsAdmin {
    fn manifest(&self) -> Manifest {
        manifest()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, Error> {
        match req.contribution.as_str() {
            QUEUE => self.queue(&req).await,
            other => Err(Error::not_found(format!("{MODULE} has no contribution {other:?}"))),
        }
    }

    async fn search(&self, _req: SearchQuery) -> Result<Vec<SearchHit>, Error> {
        Ok(Vec::new())
    }

    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, Error> {
        if !controlplane::input_within_cap(&req.input) {
            return Err(Error::invalid(format!(
                "an input value is longer than {} bytes",
                controlplane::MAX_INPUT_VALUE_BYTES
            )));
        }
        self.press(move_named(&req.action)?, &req).await
    }

    async fn prepare(&self, req: PrepareCall) -> Result<Then, Error> {
        self.move_form(move_named(&req.action)?, req.item.as_deref())
            .await
            .map(Then::Form)
    }
}

#[cfg(test)]
#[path = "admin_tests.rs"]
mod tests;
