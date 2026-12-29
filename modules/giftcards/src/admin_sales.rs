//! The sales on the page Gift cards: every card somebody paid for, by how far it got, also those whose code could not be sent. It names no
//! recipient: whom a card is for is between the buyer and the shop's mails.

use super::card::or_dash;
use super::sale::money_cell;
use super::*;

pub(crate) const SALES: &str = "cards.sales";

/// The buyer's account was deleted before the day; it stays so after the money went back.
pub(crate) const STRANDED: &str = "stranded";
const SALE_TABS: [(&str, &str); 5] = [
    (ALL, "All"),
    ("paid", "Waiting for the day"),
    ("sent", "Sent"),
    (STRANDED, "Could not be sent"),
    ("taken_back", "Taken back"),
];

pub(super) fn has_tab(tab: &str) -> bool {
    tab != ALL && SALE_TABS.iter().any(|(key, _)| *key == tab)
}

/// `p` is the purchase and `r` the return of its money.
macro_rules! tab {
    () => {
        "CASE WHEN p.state = 'stranded' OR r.why = 'stranded' THEN 'stranded' ELSE p.state END"
    };
}

const LIST_SQL: &str = concat!(
    "SELECT * FROM (\
     SELECT p.n, p.id, p.card_id, c.number, ",
    tab!(),
    " AS tab, p.amount, p.currency, p.user_id, to_char(p.day, 'YYYY-MM-DD') AS day, \
            to_char(p.paid_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS paid, p.last_error, \
            r.state AS money, r.last_error AS money_error, \
            (SELECT COALESCE(-sum(m.amount), 0)::bigint FROM giftcards.movements m \
              WHERE m.card_id = p.card_id AND m.kind IN ('paid', 'released', 'returned')) AS spent \
       FROM giftcards.purchases p JOIN giftcards.cards c ON c.id = p.card_id \
            LEFT JOIN giftcards.sale_returns r ON r.purchase_id = p.id) s \
      WHERE ($1 = 'all' OR s.tab = $1) AND ($2::text IS NULL OR s.id = $2 OR s.number = $2 OR s.user_id = $2) \
        AND ($3::bigint IS NULL OR s.n < $3) \
      ORDER BY s.n DESC LIMIT $4"
);

const COUNTS_SQL: &str = concat!(
    "SELECT ",
    tab!(),
    ", count(*) FROM giftcards.purchases p LEFT JOIN giftcards.sale_returns r ON r.purchase_id = p.id \
      WHERE p.card_id IS NOT NULL GROUP BY 1"
);

#[derive(sqlx::FromRow)]
struct SoldRow {
    n: i64,
    id: String,
    card_id: String,
    number: String,
    tab: String,
    amount: i64,
    currency: String,
    user_id: Option<String>,
    day: String,
    paid: Option<String>,
    /// Why a paid one was not sent when it was due.
    last_error: Option<String>,
    money: Option<String>,
    money_error: Option<String>,
    spent: i64,
}

fn sold_item(s: SoldRow) -> QueueItem {
    let state = match s.tab.as_str() {
        "paid" => badge("waits for its day", Some(Tone::Info)),
        "sent" => badge("sent", Some(Tone::Ok)),
        STRANDED => badge("could not be sent", Some(Tone::Warn)),
        "taken_back" => badge("taken back", None),
        other => badge(other, None),
    };
    let why = match s.tab.as_str() {
        STRANDED => Some("the buyer's account was deleted before the day".to_owned()),
        _ => s.last_error,
    };
    QueueItem {
        entity: Some(card_ref(&s.card_id)),
        state: s.tab,
        attempts: 0,
        max_attempts: 0,
        next_attempt_at: None,
        last_error: None,
        payload_preview: None,
        actions: Vec::new(),
        cells: vec![
            Cell {
                link: Some(Link::Entity(card_ref(&s.card_id))),
                ..text(CellKind::Mono, s.number)
            },
            Cell {
                more: why.map(|why| text(CellKind::Dim, why)).into_iter().collect(),
                ..state
            },
            sum(s.amount, &s.currency),
            match s.user_id {
                Some(user) => Cell {
                    link: Some(Link::Entity(EntityRef {
                        kind: USER_KIND.to_owned(),
                        id: user.clone(),
                    })),
                    ..text(CellKind::User, user)
                },
                None => text(CellKind::Muted, "a deleted account"),
            },
            or_dash(CellKind::Time, s.paid),
            text(CellKind::Time, s.day),
            sum(s.spent, &s.currency),
            match s.money {
                Some(money) => money_cell(&money, s.money_error),
                None => or_dash(CellKind::Text, None),
            },
        ],
        id: s.id,
    }
}

impl GiftcardsAdmin {
    pub(super) async fn sales(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let search = req.search.as_deref().map(str::trim).filter(|q| !q.is_empty());
        // A tab in the address of the page reaches both of its queues.
        let tab = match req.queue_state.as_deref() {
            Some(tab) if has_tab(tab) => tab,
            Some(tab) if tab != ALL && !TABS.iter().any(|(key, _)| *key == tab) => {
                return Err(Error::invalid(format!("giftcards: unknown tab {tab:?}")));
            }
            _ => ALL,
        };
        if search.is_some_and(|q| q.contains('\0')) {
            return Err(Error::invalid("giftcards: a search has no NUL"));
        }
        let before = decode_cursor(req.cursor.as_deref().unwrap_or(""))?;
        let counts = sqlx::query_as::<_, (String, i64)>(COUNTS_SQL).fetch_all(&self.pool);
        let sold = sqlx::query_as::<_, SoldRow>(LIST_SQL)
            .bind(tab)
            .bind(search)
            .bind(before)
            .bind(PAGE_SIZE as i64 + 1)
            .fetch_all(&self.pool);
        let (counts, mut sold) = tokio::try_join!(counts, sold).map_err(unavailable)?;
        let count = |tab: &str| -> u64 {
            let of = counts.iter().filter(|(state, _)| tab == ALL || state == tab);
            of.map(|(_, n)| n.max(&0).unsigned_abs()).sum()
        };
        let more = sold.len() > PAGE_SIZE;
        sold.truncate(PAGE_SIZE);
        let next_cursor = sold.last().filter(|_| more).map(|s| s.n.to_string());
        let states = SALE_TABS.iter().map(|(key, label)| QueueState {
            key: (*key).to_owned(),
            label: (*label).to_owned(),
            count: count(key),
            tone: None,
        });
        Ok(PanelBody::new(Primitive::WorkQueue(WorkQueue {
            states: states.collect(),
            selected: tab.to_owned(),
            items: sold.into_iter().map(sold_item).collect(),
            item_label: "Sale".to_owned(),
            item_noun: Noun::new("sale", "sales"),
            columns: vec![
                column("number", "Card", CellKind::Mono),
                column("state", "Sale", CellKind::Badge),
                column("price", "Price", CellKind::Mono),
                column("buyer", "Buyer", CellKind::User),
                column("paid", "Paid (UTC)", CellKind::Time),
                column("day", "Day of the mail", CellKind::Time),
                column("spent", "Used for orders", CellKind::Mono),
                column("money", "Money back", CellKind::Badge),
            ],
            page: PageInfo {
                next_cursor,
                size: PAGE_SIZE as u32,
                total: search.is_none().then(|| count(tab)),
            },
            filters: Vec::new(),
            search_placeholder: Some("Number of a card, key of the payment or id of the buyer".to_owned()),
            selectable: false,
        })))
    }
}

#[cfg(test)]
#[path = "admin_sales_tests.rs"]
mod tests;
