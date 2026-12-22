//! The Products & offers page: its tiles and the product table.

use super::*;

const TILES_SQL: &str = "\
SELECT count(*), count(*) FILTER (WHERE p.retired_at IS NOT NULL), \
       count(*) FILTER (WHERE p.source <> $1), count(*) FILTER (WHERE p.source = $1), \
       count(*) FILTER (WHERE p.retired_at IS NULL AND COALESCE(s.level, 0) = 0) \
  FROM store.products p LEFT JOIN store.stock_levels s ON s.product_id = p.id";

const PRODUCTS_SQL: &str = "\
SELECT p.id, p.source, p.external_ref, p.kind, p.title, o.price, o.currency, o.active, \
       to_char(o.available_from AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), \
       to_char(o.available_until AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), \
       to_char(p.retired_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), \
       COALESCE(s.level, 0), \
       COALESCE((SELECT sum(r.quantity) FROM store.reservations r \
                  WHERE r.product_id = p.id AND r.expires_at > now()), 0)::bigint \
  FROM store.products p JOIN store.offers o ON o.product_id = p.id \
  LEFT JOIN store.stock_levels s ON s.product_id = p.id \
 WHERE ($1::text IS NULL OR p.title ILIKE $1 OR p.external_ref ILIKE $1) \
   AND ($2::text IS NULL OR p.source = $2) \
   AND ($3::text IS NULL OR CASE WHEN p.retired_at IS NOT NULL THEN 'retired' \
                                 WHEN o.active THEN 'active' ELSE 'inactive' END = $3) \
   AND ($4::text IS NULL OR (p.external_ref, p.id) > \
        (SELECT c.external_ref, c.id FROM store.products c WHERE c.id = $4)) \
 ORDER BY p.external_ref, p.id LIMIT $5";

type ProductRow = (
    String,
    String,
    String,
    String,
    String,
    i64,
    String,
    bool,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    i64,
);

fn tile(label: &str, value: i64, delta: &str) -> KpiTile {
    KpiTile {
        label: label.to_string(),
        value: thousands(value),
        unit: None,
        delta: Some(Delta {
            value: delta.to_string(),
            period: String::new(),
            tone: None,
        }),
        series: Vec::new(),
        spark: Palette::Chart1,
        capacity: None,
        link: None,
    }
}

impl StoreAdmin {
    pub(super) async fn tiles(&self) -> Result<PanelBody, Error> {
        let (all, retired, feed, own, out): (i64, i64, i64, i64, i64) = sqlx::query_as(TILES_SQL)
            .bind(SOURCE_OWN)
            .fetch_one(&self.svc.pool)
            .await
            .map_err(internal)?;
        Ok(PanelBody::new(Primitive::KpiTiles(vec![
            tile("Products", all, &format!("{} retired", thousands(retired))),
            tile("From the ERP", feed, "synced, read-only here"),
            tile("Own", own, "created in the portal"),
            tile("Out of stock", out, "level 0"),
        ])))
    }

    pub(super) async fn products(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let needle = search(req);
        let source = param(req, FILTER_SOURCE);
        let offer = param(req, FILTER_OFFER);
        if let Some(o) = offer.filter(|o| !OFFER_STATES.contains(o)) {
            return Err(Error::invalid(format!("store: unknown offer state {o:?}")));
        }
        let mut rows: Vec<ProductRow> = sqlx::query_as(PRODUCTS_SQL)
            .bind(needle.as_deref())
            .bind(source)
            .bind(offer)
            .bind(req.cursor.as_deref())
            .bind(PAGE_SIZE as i64 + 1)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let next_cursor = if rows.len() > PAGE_SIZE {
            rows.truncate(PAGE_SIZE);
            rows.last().map(|r| r.0.clone())
        } else {
            None
        };
        let narrowed = needle.is_some() || source.is_some() || offer.is_some();
        let total = if narrowed {
            None
        } else {
            let n: i64 = sqlx::query_scalar("SELECT count(*) FROM store.products")
                .fetch_one(&self.svc.pool)
                .await
                .map_err(internal)?;
            Some(n.max(0) as u64)
        };
        let table = DataTable {
            columns: vec![
                column("product", "Product", CellKind::Text, Align::Left),
                column("ref", "Reference", CellKind::Mono, Align::Left),
                column("source", "Source", CellKind::Badge, Align::Left),
                column("price", "Price", CellKind::Mono, Align::Right),
                column("offer", "Offer", CellKind::Badge, Align::Left),
                column("window", "Window", CellKind::Time, Align::Left),
                column("stock", "Stock", CellKind::Number, Align::Right),
                column("held", "Held", CellKind::Number, Align::Right),
            ],
            rows: rows.into_iter().map(product_row).collect(),
            page: PageInfo {
                next_cursor,
                size: PAGE_SIZE as u32,
                total,
            },
            filters: vec![
                FilterDef {
                    key: FILTER_SOURCE.to_string(),
                    label: "Source".to_string(),
                    kind: FilterKind::Text,
                },
                FilterDef {
                    key: FILTER_OFFER.to_string(),
                    label: "State".to_string(),
                    kind: FilterKind::Select(OFFER_STATES.iter().map(|s| s.to_string()).collect()),
                },
            ],
            search_placeholder: Some("Title or reference".to_string()),
            selectable: false,
            list_columns_for: None,
            list_columns_at: 0,
            item_noun: Some(Noun::new("product", "products")),
        };
        let mut body = PanelBody::new(Primitive::DataTable(table));
        body.banner = Some(Banner {
            tone: Tone::Info,
            text: ERP_NOTE.to_string(),
        });
        Ok(body)
    }
}

fn product_row(r: ProductRow) -> Row {
    let (id, source, external_ref, kind, title, price, currency, active, from, until, retired, level, held) = r;
    let offer = match retired {
        Some(at) => Cell {
            more: vec![text(CellKind::Time, at)],
            ..toned(CellKind::Badge, "retired", None)
        },
        None if active => toned(CellKind::Badge, "active", Some(Tone::Ok)),
        None => toned(CellKind::Badge, "inactive", Some(Tone::Warn)),
    };
    let window = if from.is_some() || until.is_some() {
        text(
            CellKind::Time,
            format!(
                "{} → {}",
                from.as_deref().unwrap_or("…"),
                until.as_deref().unwrap_or("…")
            ),
        )
    } else {
        dash()
    };
    let own = source == SOURCE_OWN;
    let actions = match (own, offer.value.as_str()) {
        (false, _) => Vec::new(),
        (true, "retired") => vec![EDIT_OFFER.to_string(), SET_STOCK.to_string()],
        (true, _) => vec![EDIT_OFFER.to_string(), SET_STOCK.to_string(), RETIRE.to_string()],
    };
    let source_tone = (!own).then_some(Tone::Info);
    Row {
        entity: None,
        cells: vec![
            Cell {
                more: vec![text(CellKind::Time, format!("{id} · {kind}"))],
                ..text(CellKind::Text, title)
            },
            text(CellKind::Mono, external_ref.clone()),
            toned(CellKind::Badge, source, source_tone),
            text(CellKind::Mono, money(price, &currency)),
            offer,
            window,
            toned(CellKind::Number, thousands(level), (level == 0).then_some(Tone::Err)),
            text(CellKind::Number, thousands(held)),
        ],
        highlight: false,
        item: Some(external_ref),
        actions,
    }
}
