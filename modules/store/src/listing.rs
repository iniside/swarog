//! The family listing under a question: filters and a price order. One statement reads every variant
//! on sale, plain code picks the families of the page, a second statement reads their cards.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use opsapi::Error;
use serde::Serialize;
use storeapi::{
    CardAxis, FamilyFilter, FamilyPage, FamilySort, CURRENCY_CODE_BYTES, MAX_AXIS_BYTES, MAX_AXIS_VALUE_BYTES,
    MAX_CATEGORY_REF_BYTES, MAX_CURSOR_BYTES, MAX_FILTER_VALUES, MAX_PRICE, MAX_SOURCE_BYTES,
};
use tokio::sync::SemaphorePermit;

use crate::catalog::{is_uuid_text, on_sale};
use crate::families::check_line;
use crate::service::{internal, Service};
use crate::{bulk_available, bulk_stock_join};

/// Most questions answered at once, whatever the size of the database pool.
pub(crate) const MAX_READS: u32 = 3;

/// How long a question waits for its turn before it is answered as unavailable.
const WAIT: Duration = Duration::from_secs(1);

/// The most variants on sale this read is meant for; past it the listing needs a stored index.
const DESIGNED_FOR_VARIANTS: usize = 10_000;

/// `$1` is whether the axes are wanted, `$2` the categories. `OFFSET 0` is there for the reason it is in `card_select`.
const SLIM_SQL: &str = concat!(
    "SELECT s.family_id, s.id, s.source, s.reference, s.axes, s.price, s.currency, s.in_stock \
       FROM (SELECT COALESCE(m.family_id, p.id) AS family_id, p.id, p.source, c.reference, \
                    CASE WHEN $1 THEN m.axes::text END AS axes, o.price, o.currency, ",
    bulk_available!(),
    " > 0 AS in_stock, ",
    on_sale!(),
    " AS on_sale \
               FROM store.products p JOIN store.offers o ON o.product_id = p.id \
               LEFT JOIN store.family_members m ON m.product_id = p.id \
               LEFT JOIN store.product_details d ON $2 AND d.product_id = p.id \
               LEFT JOIN store.categories c ON c.id = d.category_id ",
    bulk_stock_join!(),
    "OFFSET 0) s \
      WHERE s.on_sale"
);

type SlimRow = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    i64,
    String,
    bool,
);

struct Slim {
    family: String,
    product: String,
    source: String,
    category: Option<String>,
    axes: Vec<CardAxis>,
    price: i64,
    currency: String,
    in_stock: bool,
}

impl Slim {
    fn new(row: SlimRow) -> Result<Slim, Error> {
        let (family, product, source, category, axes, price, currency, in_stock) = row;
        Ok(Slim {
            family,
            product,
            source,
            category,
            axes: match axes {
                Some(json) => serde_json::from_str(&json).map_err(internal)?,
                None => Vec::new(),
            },
            price,
            currency,
            in_stock,
        })
    }
}

/// What a listing is asked for beside a page, in one spelling: two requests that ask the same are equal.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Question {
    sort: Option<FamilySort>,
    /// By source, then reference.
    categories: BTreeSet<(String, String)>,
    currency: Option<String>,
    price_min: Option<i64>,
    price_max: Option<i64>,
    in_stock: bool,
    axes: BTreeMap<String, BTreeSet<String>>,
}

/// Where a family stands in a listing. `price` is there only in a price order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    price: Option<(String, i64)>,
    id: String,
}

/// The families of one page, in order, and the cursor behind the last of them.
pub(crate) struct Found {
    pub(crate) ids: Vec<String>,
    pub(crate) next_cursor: String,
}

fn check_currency(code: &str) -> Result<(), Error> {
    if code.len() != CURRENCY_CODE_BYTES || !code.bytes().all(|c| c.is_ascii_uppercase()) {
        return Err(Error::invalid("currency must be an ISO 4217 code such as PLN"));
    }
    Ok(())
}

fn malformed() -> Error {
    Error::invalid("malformed cursor, or one of another listing")
}

impl Question {
    pub(crate) fn new(filter: Option<FamilyFilter>, sort: Option<FamilySort>) -> Result<Question, Error> {
        let filter = filter.unwrap_or_default();
        let values = filter.categories.len() + filter.axes.iter().map(|a| a.values.len()).sum::<usize>();
        // An axis without values is refused below, so this bounds the axes too.
        if values > MAX_FILTER_VALUES || filter.axes.len() > MAX_FILTER_VALUES {
            return Err(Error::invalid(format!(
                "a filter names at most {MAX_FILTER_VALUES} values"
            )));
        }
        let mut question = Question {
            sort,
            in_stock: filter.in_stock,
            ..Question::default()
        };
        for c in filter.categories {
            check_line("a category's source", &c.source, MAX_SOURCE_BYTES)?;
            check_line("a category's reference", &c.reference, MAX_CATEGORY_REF_BYTES)?;
            question.categories.insert((c.source, c.reference));
        }
        for a in filter.axes {
            check_line("an axis", &a.axis, MAX_AXIS_BYTES)?;
            if a.values.is_empty() {
                return Err(Error::invalid("an axis filter needs a value"));
            }
            for value in &a.values {
                check_line("an axis value", value, MAX_AXIS_VALUE_BYTES)?;
            }
            question.axes.entry(a.axis).or_default().extend(a.values);
        }
        for bound in [filter.price_min, filter.price_max].into_iter().flatten() {
            if filter.currency.is_none() {
                return Err(Error::invalid("a price bound needs a currency"));
            }
            if !(0..=MAX_PRICE).contains(&bound) {
                return Err(Error::invalid(format!("a price bound must be 0..={MAX_PRICE}")));
            }
        }
        if let (Some(min), Some(max)) = (filter.price_min, filter.price_max) {
            if min > max {
                return Err(Error::invalid("price_min must not be above price_max"));
            }
        }
        if let Some(code) = &filter.currency {
            check_currency(code)?;
        }
        question.currency = filter.currency;
        question.price_min = filter.price_min;
        question.price_max = filter.price_max;
        Ok(question)
    }

    /// Whether nothing is asked, so the listing is the plain one in id order.
    pub(crate) fn is_plain(&self) -> bool {
        *self == Question::default()
    }

    fn digest(&self) -> Result<String, Error> {
        let spelled = serde_json::to_vec(self).map_err(internal)?;
        let hash = ring::digest::digest(&ring::digest::SHA256, &spelled);
        Ok(hash.as_ref()[..16].iter().map(|b| format!("{b:02x}")).collect())
    }

    fn encode(&self, place: &Place) -> Result<String, Error> {
        let digest = self.digest()?;
        let id = &place.id;
        Ok(match (self.sort, &place.price) {
            (Some(FamilySort::PriceAsc), Some((currency, price))) => format!("{digest}.asc.{currency}.{price}.{id}"),
            (Some(FamilySort::PriceDesc), Some((currency, price))) => format!("{digest}.desc.{currency}.{price}.{id}"),
            _ => format!("{digest}.id.{id}"),
        })
    }

    /// The place a cursor of this very question names; none for the first page.
    pub(crate) fn decode(&self, cursor: &str) -> Result<Option<Place>, Error> {
        if cursor.is_empty() {
            return Ok(None);
        }
        if cursor.len() > MAX_CURSOR_BYTES {
            return Err(malformed());
        }
        let parts: Vec<&str> = cursor.split('.').collect();
        let (digest, price, id) = match (self.sort, parts.as_slice()) {
            (None, [digest, "id", id]) => (digest, None, id),
            (Some(FamilySort::PriceAsc), [digest, "asc", currency, price, id])
            | (Some(FamilySort::PriceDesc), [digest, "desc", currency, price, id]) => {
                check_currency(currency).map_err(|_| malformed())?;
                let price = price.parse().map_err(|_| malformed())?;
                (digest, Some((currency.to_string(), price)), id)
            }
            _ => return Err(malformed()),
        };
        if *digest != self.digest()? || !is_uuid_text(id) {
            return Err(malformed());
        }
        Ok(Some(Place {
            price,
            id: id.to_string(),
        }))
    }

    fn admits(&self, v: &Slim) -> bool {
        self.currency.as_ref().is_none_or(|c| *c == v.currency)
            && self.price_min.is_none_or(|min| v.price >= min)
            && self.price_max.is_none_or(|max| v.price <= max)
            && (v.in_stock || !self.in_stock)
            && self
                .axes
                .iter()
                .all(|(axis, values)| v.axes.iter().any(|a| a.axis == *axis && values.contains(&a.value)))
    }

    /// Where the family of `variants`, all it has on sale in product id order, stands; none when the question leaves it out.
    fn place(&self, variants: &[Slim]) -> Option<Place> {
        if !self.categories.is_empty() {
            // A card shows the category of its first variant that has one.
            let shown = variants
                .iter()
                .find_map(|v| Some((v.source.clone(), v.category.clone()?)))?;
            if !self.categories.contains(&shown) {
                return None;
            }
        }
        let matching = || variants.iter().filter(|v| self.admits(v));
        let first = matching().next()?;
        let any_in_stock = matching().any(|v| v.in_stock);
        let lowest = matching()
            .filter(|v| v.in_stock || !any_in_stock)
            .map(|v| (&v.currency, v.price))
            .min()?;
        Some(Place {
            price: self.sort.map(|_| (lowest.0.clone(), lowest.1)),
            id: first.family.clone(),
        })
    }

    fn compare(&self, a: &Place, b: &Place) -> Ordering {
        let by_price = match (&a.price, &b.price) {
            (Some((a_currency, a_price)), Some((b_currency, b_price))) => {
                let amounts = match self.sort {
                    Some(FamilySort::PriceDesc) => b_price.cmp(a_price),
                    _ => a_price.cmp(b_price),
                };
                a_currency.cmp(b_currency).then(amounts)
            }
            _ => Ordering::Equal,
        };
        by_price.then_with(|| a.id.cmp(&b.id))
    }
}

impl Service {
    async fn listing_turn(&self) -> Result<SemaphorePermit<'_>, Error> {
        match tokio::time::timeout(WAIT, self.listing_reads.acquire()).await {
            Ok(turn) => turn.map_err(internal),
            Err(_) => Err(Error::unavailable("the listing is busy, try again")),
        }
    }

    /// The families that answer the question behind `after`, at most `limit`.
    pub(crate) async fn find_families(
        &self,
        question: &Question,
        after: Option<&Place>,
        limit: usize,
    ) -> Result<Found, Error> {
        // Planned with its values, the statement leaves out a join it is not asked for.
        let rows: Vec<SlimRow> = sqlx::query_as(SLIM_SQL)
            .persistent(false)
            .bind(!question.axes.is_empty())
            .bind(!question.categories.is_empty())
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        if rows.len() > DESIGNED_FOR_VARIANTS {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                tracing::warn!(
                    variants = rows.len(),
                    "store: more variants on sale than a filtered listing is meant to read"
                );
            });
        }
        let mut variants = rows.into_iter().map(Slim::new).collect::<Result<Vec<_>, _>>()?;
        variants.sort_unstable_by(|a, b| (&a.family, &a.product).cmp(&(&b.family, &b.product)));
        let mut places: Vec<Place> = variants
            .chunk_by(|a, b| a.family == b.family)
            .filter_map(|family| question.place(family))
            .filter(|place| after.is_none_or(|after| question.compare(place, after).is_gt()))
            .collect();
        places.sort_unstable_by(|a, b| question.compare(a, b));
        let more = places.len() > limit;
        places.truncate(limit);
        let next_cursor = match (more, places.last()) {
            (true, Some(last)) => question.encode(last)?,
            _ => String::new(),
        };
        Ok(Found {
            ids: places.into_iter().map(|p| p.id).collect(),
            next_cursor,
        })
    }

    /// `Storefront::list_families` with a filter or an order. The turn covers both statements.
    pub(crate) async fn answer(&self, question: &Question, cursor: &str, limit: i64) -> Result<FamilyPage, Error> {
        let after = question.decode(cursor)?;
        let _turn = self.listing_turn().await?;
        let found = self.find_families(question, after.as_ref(), limit as usize).await?;
        self.found_page(found).await
    }
}
