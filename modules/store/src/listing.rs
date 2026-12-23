//! The family listing under a question: filters, an order by price or rating and a query, with facets. `listing_read`
//! answers it over every variant on sale; a second statement reads the rest of the page's cards.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use opsapi::Error;
use serde::Serialize;
use storeapi::{
    FamilyFilter, FamilyPage, FamilyRating, FamilySort, CURRENCY_CODE_BYTES, MAX_AXIS_BYTES, MAX_AXIS_VALUE_BYTES,
    MAX_CATEGORY_REF_BYTES, MAX_CURSOR_BYTES, MAX_FILTER_VALUES, MAX_PRICE, MAX_SOURCE_BYTES, MAX_STARS,
};
use tokio::sync::OwnedSemaphorePermit;

use crate::catalog::{decode_cursor, is_uuid_text};
use crate::families::check_line;
use crate::listing_read::{select, Ask, Found, Slim, READ_NAMED_SQL, READ_SQL};
use crate::search;
use crate::service::{internal, Service};

/// Most questions answered at once, whatever the size of the database pool.
pub(crate) const MAX_READS: u32 = 3;

/// How long a question waits for its turn before it is answered as unavailable.
const WAIT: Duration = Duration::from_secs(1);

/// The most variants on sale this read is meant for; past it the listing needs a stored index.
const DESIGNED_FOR_VARIANTS: usize = 10_000;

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
    /// The folded words of the query.
    #[serde(skip_serializing_if = "Option::is_none")]
    query: Option<BTreeSet<String>>,
    /// Left out of the digest when absent, so the cursors of a release without it stay good.
    #[serde(skip_serializing_if = "Option::is_none")]
    stars_min: Option<i64>,
}

/// What a variant that holds the words of the query lacks to match the filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fit<'q> {
    Full,
    /// The currency or a price bound, and nothing else.
    ButPrice,
    ButStock,
    /// The values of this axis only.
    ButAxis(&'q str),
    /// More than one, or the words.
    No,
}

/// Where a family stands in a listing. `price` is there only in a price order, `rating` only in that by
/// rating: the average and the count, both 0 without a review. `rank` is there only for a query without
/// an order: 0 when a name holds every word, 1 otherwise.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    price: Option<(String, i64)>,
    rating: Option<(i64, i64)>,
    rank: Option<u8>,
    id: String,
}

pub(crate) fn check_currency(code: &str) -> Result<(), Error> {
    if code.len() != CURRENCY_CODE_BYTES || !code.bytes().all(|c| c.is_ascii_uppercase()) {
        return Err(Error::invalid("currency must be an ISO 4217 code such as PLN"));
    }
    Ok(())
}

fn malformed() -> Error {
    Error::invalid("malformed cursor, or one of another listing")
}

/// Whether a family of this rating has at least `stars` on average.
pub(crate) fn reaches(rating: Option<FamilyRating>, stars: i64) -> bool {
    rating.is_some_and(|r| r.average_hundredths >= stars * 100)
}

impl Question {
    pub(crate) fn new(
        filter: Option<FamilyFilter>,
        sort: Option<FamilySort>,
        query: Option<&str>,
    ) -> Result<Question, Error> {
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
            query: query.map(search::parse).transpose()?.flatten(),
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
        if filter.stars_min.is_some_and(|stars| !(1..=MAX_STARS).contains(&stars)) {
            return Err(Error::invalid(format!("stars_min must be 1..={MAX_STARS}")));
        }
        if let Some(code) = &filter.currency {
            check_currency(code)?;
        }
        question.currency = filter.currency;
        question.price_min = filter.price_min;
        question.price_max = filter.price_max;
        question.stars_min = filter.stars_min;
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

    pub(crate) fn words(&self) -> Option<&BTreeSet<String>> {
        self.query.as_ref()
    }

    pub(crate) fn names_category(&self, source: &str, reference: &str) -> bool {
        self.categories.iter().any(|(s, r)| s == source && r == reference)
    }

    pub(crate) fn names_value(&self, axis: &str, value: &str) -> bool {
        self.axes.get(axis).is_some_and(|values| values.contains(value))
    }

    /// The cursor behind `place`; that of the plain listing is the family's id.
    pub(crate) fn encode(&self, place: &Place) -> Result<String, Error> {
        let id = &place.id;
        if self.is_plain() {
            return Ok(id.clone());
        }
        let digest = self.digest()?;
        if let Some(rank) = place.rank {
            return Ok(format!("{digest}.rank.{rank}.{id}"));
        }
        if let Some((average, count)) = place.rating {
            return Ok(format!("{digest}.rating.{average}.{count}.{id}"));
        }
        Ok(match (self.sort, &place.price) {
            (Some(FamilySort::PriceAsc), Some((currency, price))) => format!("{digest}.asc.{currency}.{price}.{id}"),
            (Some(FamilySort::PriceDesc), Some((currency, price))) => format!("{digest}.desc.{currency}.{price}.{id}"),
            _ => format!("{digest}.id.{id}"),
        })
    }

    /// The place a cursor of this very question names; none for the first page.
    pub(crate) fn decode(&self, cursor: &str) -> Result<Option<Place>, Error> {
        if self.is_plain() || cursor.is_empty() {
            return Ok(decode_cursor(cursor)?.map(|id| Place {
                price: None,
                rating: None,
                rank: None,
                id: id.to_string(),
            }));
        }
        if cursor.len() > MAX_CURSOR_BYTES {
            return Err(malformed());
        }
        let parts: Vec<&str> = cursor.split('.').collect();
        let (digest, price, rating, rank, id) = match (self.sort, parts.as_slice()) {
            (None, [digest, "id", id]) if self.query.is_none() => (digest, None, None, None, id),
            (None, [digest, "rank", rank @ ("0" | "1"), id]) if self.query.is_some() => {
                (digest, None, None, Some(u8::from(*rank == "1")), id)
            }
            (Some(FamilySort::PriceAsc), [digest, "asc", currency, price, id])
            | (Some(FamilySort::PriceDesc), [digest, "desc", currency, price, id]) => {
                check_currency(currency).map_err(|_| malformed())?;
                let price = price.parse().map_err(|_| malformed())?;
                (digest, Some((currency.to_string(), price)), None, None, id)
            }
            (Some(FamilySort::Rating), [digest, "rating", average, count, id]) => {
                let average = average.parse().map_err(|_| malformed())?;
                let count = count.parse().map_err(|_| malformed())?;
                (digest, None, Some((average, count)), None, id)
            }
            _ => return Err(malformed()),
        };
        if *digest != self.digest()? || !is_uuid_text(id) {
            return Err(malformed());
        }
        Ok(Some(Place {
            price,
            rating,
            rank,
            id: id.to_string(),
        }))
    }

    /// What `v`, which holds the words of the query, lacks to match the filter.
    pub(crate) fn fit(&self, v: &Slim) -> Fit<'_> {
        let priced = self.currency.as_ref().is_none_or(|c| *c == v.currency)
            && self.price_min.is_none_or(|min| v.price >= min)
            && self.price_max.is_none_or(|max| v.price <= max);
        let missed_axes = self
            .axes
            .iter()
            .filter(|(axis, values)| {
                !v.axes
                    .iter()
                    .any(|a| a.axis == axis.as_str() && values.contains(a.value.as_ref()))
            })
            .map(|(axis, _)| Fit::ButAxis(axis));
        let mut missed = (!priced)
            .then_some(Fit::ButPrice)
            .into_iter()
            .chain((self.in_stock && v.available <= 0).then_some(Fit::ButStock))
            .chain(missed_axes);
        match (missed.next(), missed.next()) {
            (None, _) => Fit::Full,
            (Some(only), None) => only,
            _ => Fit::No,
        }
    }

    /// Whether the filter lets through a family that shows this category, by source and reference.
    pub(crate) fn lets_category(&self, shown: Option<(&str, &str)>) -> bool {
        self.categories.is_empty() || shown.is_some_and(|(source, reference)| self.names_category(source, reference))
    }

    /// Whether the filter lets through a family of this rating.
    pub(crate) fn lets_rating(&self, rating: Option<FamilyRating>) -> bool {
        self.stars_min.is_none_or(|stars| reaches(rating, stars))
    }

    /// Where the family `id` stands by its matching `offers`, each whether it is in stock, its
    /// currency and its price; none without one.
    pub(crate) fn place<'v>(
        &self,
        id: &str,
        rank: Option<u8>,
        rating: Option<FamilyRating>,
        offers: impl Iterator<Item = (bool, &'v str, i64)>,
    ) -> Option<Place> {
        let (_, currency, price) = offers.min_by_key(|(in_stock, currency, price)| (!in_stock, *currency, *price))?;
        let by_rating = self.sort == Some(FamilySort::Rating);
        Some(Place {
            price: (self.sort.is_some() && !by_rating).then(|| (currency.to_string(), price)),
            rating: by_rating.then(|| rating.map_or((0, 0), |r| (r.average_hundredths, r.count))),
            rank: rank.filter(|_| self.sort.is_none()),
            id: id.to_string(),
        })
    }

    pub(crate) fn compare(&self, a: &Place, b: &Place) -> Ordering {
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
        let by_rating = b.rating.cmp(&a.rating);
        by_price
            .then(by_rating)
            .then(a.rank.cmp(&b.rank))
            .then_with(|| a.id.cmp(&b.id))
    }
}

impl Service {
    async fn listing_turn(&self) -> Result<OwnedSemaphorePermit, Error> {
        match tokio::time::timeout(WAIT, self.listing_reads.clone().acquire_owned()).await {
            Ok(turn) => turn.map_err(internal),
            Err(_) => Err(Error::unavailable("the listing is busy, try again")),
        }
    }

    /// The families that answer `ask`, with the turn they were read in, to be held for as long as the
    /// request reads.
    pub(crate) async fn find_families(&self, ask: Ask) -> Result<(Found, OwnedSemaphorePermit), Error> {
        let turn = self.listing_turn().await?;
        let sql = if ask.question.words().is_some() {
            READ_NAMED_SQL
        } else {
            READ_SQL
        };
        let rows = sqlx::query(sql)
            .persistent(false)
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
        // The turn goes along: a caller that gives up does not stop the work.
        let work = move || select(&rows, &ask).map(|found| (found, turn));
        tokio::task::spawn_blocking(work).await.map_err(internal)?
    }

    /// `Storefront::list_families` with a filter, an order, a query or facets. The turn covers both
    /// statements.
    pub(crate) async fn answer(&self, ask: Ask) -> Result<FamilyPage, Error> {
        let (found, _turn) = self.find_families(ask).await?;
        self.found_page(found).await
    }
}
