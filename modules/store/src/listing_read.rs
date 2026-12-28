//! The first read of a listing under a question: one statement gives every variant on sale, plain code
//! picks the families of the page and makes the facets and the suggestion. The variants of the page's
//! cards come from this read, so a card's price, stock and reduction are of one moment.

use std::borrow::Cow;
use std::collections::HashMap;
use std::rc::Rc;

use opsapi::Error;
use serde::Deserialize;
use sqlx::postgres::PgRow;
use sqlx::Row;
use storeapi::{CardVariant, FamilyFacets, FamilyRating, LocalText};

use crate::catalog::on_sale;
use crate::facets::Tally;
use crate::family_cards::{variant_rows, VariantRow};
use crate::listing::{Fit, Place, Question};
use crate::prices::current_claim_join;
use crate::ratings::{rating, review_sums};
use crate::search::{Hits, Needles, Vocabulary};
use crate::service::internal;
use crate::shop_texts::{shop_texts_join, shown_name};
use crate::{bulk_available, bulk_stock_join};

/// Every variant on sale, over [`variant_rows`] of the whole catalogue.
macro_rules! rows_on_sale {
    () => {
        concat!(
            "SELECT s.id, s.product_id, s.source, s.title, s.axes, s.price, s.currency, s.available, \
                    s.vat_rate_bp, s.lowest_price, s.reduced_at, s.category_id, s.pictured, s.reference, \
                    s.category_pl, s.category_en, s.title_pl, s.title_en, s.review_count, s.review_stars, \
                    s.external_ref \
               FROM (",
            variant_rows!(
                "COALESCE(m.family_id, p.id)",
                "m.axes",
                "store.products p LEFT JOIN store.family_members m ON m.product_id = p.id",
                "c.reference, c.name_pl AS category_pl, c.name_en AS category_en, \
                 fr.review_count, fr.review_stars, ",
                concat!(
                    "LEFT JOIN store.categories c ON c.id = pd.category_id \
                     LEFT JOIN (SELECT COALESCE(tm.family_id, t.product_id) AS id, ",
                    review_sums!(),
                    " FROM store.review_totals t \
                       LEFT JOIN store.family_members tm ON tm.product_id = t.product_id \
                      GROUP BY 1) fr ON fr.id = COALESCE(m.family_id, p.id) "
                )
            ),
            ") s WHERE s.on_sale"
        )
    };
}

pub(crate) const READ_SQL: &str = concat!(
    "SELECT r.*, NULL::text AS name, NULL::text AS shown_pl, NULL::text AS shown_en FROM (",
    rows_on_sale!(),
    ") r"
);

/// [`READ_SQL`] with the names of each family, which only a query needs.
pub(crate) const READ_NAMED_SQL: &str = concat!(
    "WITH r AS MATERIALIZED (",
    rows_on_sale!(),
    "), named AS ( \
       SELECT k.id, f.name, ",
    shown_name!("pl"),
    " AS shown_pl, ",
    shown_name!("en"),
    " AS shown_en \
         FROM (SELECT DISTINCT r.id FROM r) k \
         LEFT JOIN store.families f ON f.id = k.id \
         LEFT JOIN store.product_details d ON d.product_id = k.id ",
    shop_texts_join!(),
    ") SELECT r.*, named.name, named.shown_pl, named.shown_en FROM r JOIN named ON named.id = r.id"
);

#[derive(Default, Deserialize)]
pub(crate) struct Label<'r> {
    #[serde(borrow)]
    pl: Option<Cow<'r, str>>,
    #[serde(borrow)]
    en: Option<Cow<'r, str>>,
}

impl Label<'_> {
    pub(crate) fn to_local(&self) -> LocalText {
        LocalText {
            pl: self.pl.as_deref().map(str::to_owned),
            en: self.en.as_deref().map(str::to_owned),
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct Axis<'r> {
    #[serde(borrow)]
    pub(crate) axis: Cow<'r, str>,
    #[serde(borrow)]
    pub(crate) value: Cow<'r, str>,
    #[serde(borrow, default)]
    pub(crate) axis_label: Label<'r>,
    #[serde(borrow, default)]
    pub(crate) value_label: Label<'r>,
}

impl Axis<'_> {
    /// What a shopper reads: the labels, or the bare name or value where there is none.
    fn texts(&self) -> impl Iterator<Item = &str> {
        [(&self.axis_label, &self.axis), (&self.value_label, &self.value)]
            .into_iter()
            .flat_map(|(label, bare)| {
                let unlabelled = label.pl.is_none() && label.en.is_none();
                [
                    label.pl.as_deref(),
                    label.en.as_deref(),
                    unlabelled.then_some(bare.as_ref()),
                ]
            })
            .flatten()
    }
}

pub(crate) struct Slim<'r> {
    row: &'r PgRow,
    family: &'r str,
    product: &'r str,
    source: &'r str,
    title: &'r str,
    pub(crate) axes: Rc<[Axis<'r>]>,
    pub(crate) price: i64,
    pub(crate) currency: &'r str,
    pub(crate) available: i64,
    category: Option<&'r str>,
    /// That of the whole family.
    rating: Option<FamilyRating>,
    /// The words of the query its own texts hold.
    hits: Hits,
}

/// The axes of a stored list with the words of the query they hold; variants share many of them.
type KnownAxes<'r> = HashMap<&'r str, (Rc<[Axis<'r>]>, Hits)>;

impl<'r> Slim<'r> {
    fn read(row: &'r PgRow, needles: Option<&Needles>, known: &mut KnownAxes<'r>) -> Result<Slim<'r>, Error> {
        let get = || -> Result<_, sqlx::Error> {
            let axes: Option<&'r str> = row.try_get(4)?;
            let slim = Slim {
                row,
                family: row.try_get(0)?,
                product: row.try_get(1)?,
                source: row.try_get(2)?,
                title: row.try_get(3)?,
                axes: Rc::new([]),
                price: row.try_get(5)?,
                currency: row.try_get(6)?,
                available: row.try_get(7)?,
                category: row.try_get(13)?,
                rating: rating(row.try_get(18)?, row.try_get(19)?),
                hits: 0,
            };
            Ok((slim, axes))
        };
        let (mut slim, axes) = get().map_err(internal)?;
        if let Some(json) = axes {
            if !known.contains_key(json) {
                let axes: Vec<Axis<'r>> = serde_json::from_str(json).map_err(internal)?;
                let hits = needles.map_or(0, |n| axes_hits(&axes, n));
                known.insert(json, (axes.into(), hits));
            }
            if let Some((axes, hits)) = known.get(json) {
                slim.axes = axes.clone();
                slim.hits = *hits;
            }
        }
        if let Some(needles) = needles {
            slim.hits |= slim.titles().map(|t| needles.hits(t)).fold(0, |a, b| a | b);
        }
        Ok(slim)
    }

    fn optional(&self, column: usize) -> Option<&'r str> {
        self.row.try_get(column).ok().flatten()
    }

    /// The titles the feed gave the product.
    fn titles(&self) -> impl Iterator<Item = &'r str> {
        [Some(self.title), self.optional(16), self.optional(17)]
            .into_iter()
            .flatten()
    }

    fn card(&self, fit: &Fit) -> Result<CardVariant, Error> {
        let get = || -> Result<VariantRow, sqlx::Error> {
            Ok(VariantRow {
                product_id: self.product.to_string(),
                code: self.row.try_get(20)?,
                title: self.title.to_string(),
                titles: LocalText {
                    pl: self.row.try_get(16)?,
                    en: self.row.try_get(17)?,
                },
                axes: self.row.try_get(4)?,
                price: self.price,
                currency: self.currency.to_string(),
                available: self.available,
                vat_rate_bp: self.row.try_get(8)?,
                lowest_price: self.row.try_get(9)?,
                reduced_at: self.row.try_get(10)?,
            })
        };
        let mut variant = get().map_err(internal)?.into_variant()?;
        variant.filtered_out = *fit != Fit::Full;
        Ok(variant)
    }
}

fn axes_hits(axes: &[Axis], needles: &Needles) -> Hits {
    let texts = axes.iter().flat_map(Axis::texts);
    texts.map(|t| needles.hits(t)).fold(0, |a, b| a | b)
}

/// The category a card shows.
pub(crate) struct ShownCategory<'r> {
    pub(crate) source: &'r str,
    pub(crate) reference: &'r str,
    names: [Option<&'r str>; 2],
}

impl ShownCategory<'_> {
    pub(crate) fn name(&self) -> LocalText {
        LocalText {
            pl: self.names[0].map(str::to_owned),
            en: self.names[1].map(str::to_owned),
        }
    }
}

/// A family with all it has on sale, in product id order.
pub(crate) struct Family<'a, 'r> {
    pub(crate) variants: &'a [Slim<'r>],
    pub(crate) category: Option<ShownCategory<'r>>,
    pub(crate) rating: Option<FamilyRating>,
    /// The words of the query its names hold.
    named: Hits,
    /// The same with its category.
    hits: Hits,
}

impl<'a, 'r> Family<'a, 'r> {
    /// None for no variants.
    fn new(variants: &'a [Slim<'r>], needles: Option<&Needles>) -> Option<Family<'a, 'r>> {
        // A card shows the category of its first variant that has one.
        let category = variants.iter().find_map(|v| {
            Some(ShownCategory {
                source: v.source,
                reference: v.category?,
                names: [v.optional(14), v.optional(15)],
            })
        });
        let first = variants.first()?;
        let mut family = Family {
            variants,
            category,
            rating: first.rating,
            named: 0,
            hits: 0,
        };
        if let Some(needles) = needles {
            let hits = |texts: &mut dyn Iterator<Item = &str>| texts.map(|t| needles.hits(t)).fold(0, |a, b| a | b);
            family.named = hits(&mut names(first));
            family.hits = family.named | hits(&mut family.category_names());
        }
        Some(family)
    }

    fn category_names(&self) -> impl Iterator<Item = &'r str> + use<'r> {
        self.category.as_ref().map(|c| c.names).into_iter().flatten().flatten()
    }

    fn worded(&self, variant: &Slim, needles: Option<&Needles>) -> bool {
        needles.is_none_or(|n| n.all(self.hits | variant.hits))
    }

    fn rank(&self, needles: Option<&Needles>) -> Option<u8> {
        needles.map(|n| u8::from(!n.all(self.named)))
    }

    /// Whether some variant holds the words with its family, whatever the filter says.
    fn holds(&self, needles: &Needles) -> bool {
        let of = |texts: &mut dyn Iterator<Item = &str>| texts.map(|t| needles.hits(t)).fold(0, |a, b| a | b);
        let Some(first) = self.variants.first() else {
            return false;
        };
        let family = of(&mut names(first)) | of(&mut self.category_names());
        self.variants
            .iter()
            .any(|v| needles.all(family | of(&mut v.titles()) | axes_hits(&v.axes, needles)))
    }
}

/// The names of the family of a variant: the feed's and the ones shown.
fn names<'r>(first: &Slim<'r>) -> impl Iterator<Item = &'r str> + use<'r> {
    let feed = first.optional(21).or(Some(first.title));
    [feed, first.optional(22), first.optional(23)].into_iter().flatten()
}

/// What a listing is asked: the question, the place its page starts behind and what else to answer.
pub(crate) struct Ask {
    pub(crate) question: Question,
    /// The query as typed, for the suggestion.
    pub(crate) query: Option<String>,
    pub(crate) after: Option<Place>,
    pub(crate) limit: usize,
    pub(crate) facets: bool,
}

/// A family of the page: what its card takes from the first read.
pub(crate) struct FoundFamily {
    pub(crate) id: String,
    pub(crate) source: String,
    pub(crate) title: String,
    pub(crate) category_id: Option<String>,
    /// The first variant with a picture.
    pub(crate) pictured: Option<String>,
    pub(crate) rating: Option<FamilyRating>,
    pub(crate) variants: Vec<CardVariant>,
}

/// The families of one page, in order, the cursor behind the last of them, and the rest of the answer.
pub(crate) struct Found {
    pub(crate) families: Vec<FoundFamily>,
    pub(crate) next_cursor: String,
    pub(crate) facets: Option<FamilyFacets>,
    pub(crate) suggestion: Option<String>,
}

fn found_family(variants: &[Slim], fits: &[Fit]) -> Result<Option<FoundFamily>, Error> {
    let Some(first) = variants.first() else {
        return Ok(None);
    };
    let pictured = variants.iter().find(|v| v.row.try_get(12).unwrap_or(false));
    let cards = variants.iter().zip(fits).map(|(v, fit)| v.card(fit));
    Ok(Some(FoundFamily {
        id: first.family.to_string(),
        source: first.source.to_string(),
        title: first.title.to_string(),
        category_id: variants.iter().find_map(|v| v.optional(11)).map(str::to_owned),
        pictured: pictured.map(|v| v.product.to_string()),
        rating: first.rating,
        variants: cards.collect::<Result<Vec<_>, _>>()?,
    }))
}

fn suggestion(families: &[Family], query: &str) -> Option<String> {
    let mut vocabulary = Vocabulary::default();
    for (n, family) in families.iter().enumerate() {
        let own = family.variants.first().into_iter().flat_map(names);
        for text in own.chain(family.category_names()) {
            vocabulary.add(n, text);
        }
        for v in family.variants {
            v.titles()
                .chain(v.axes.iter().flat_map(Axis::texts))
                .for_each(|t| vocabulary.add(n, t));
        }
    }
    let suggestion = vocabulary.suggest(query)?;
    let words = crate::search::parse(&suggestion).ok()??;
    let needles = Needles::new(&words);
    families.iter().any(|f| f.holds(&needles)).then_some(suggestion)
}

/// The answer to `ask` over the rows of the read.
pub(crate) fn select(rows: &[PgRow], ask: &Ask) -> Result<Found, Error> {
    let question = &ask.question;
    let needles = question.words().map(Needles::new);
    let needles = needles.as_ref();
    let mut known = KnownAxes::new();
    let read = rows.iter().map(|row| Slim::read(row, needles, &mut known));
    let mut variants = read.collect::<Result<Vec<_>, _>>()?;
    variants.sort_unstable_by(|a, b| (a.family, a.product).cmp(&(b.family, b.product)));
    let families: Vec<Family> = variants
        .chunk_by(|a, b| a.family == b.family)
        .filter_map(|variants| Family::new(variants, needles))
        .collect();

    let mut places = Vec::new();
    let mut tally = ask.facets.then(Tally::default);
    let mut worded = needles.is_none();
    for family in &families {
        let fits: Vec<Fit> = family
            .variants
            .iter()
            .map(|v| {
                let holds = family.worded(v, needles);
                worded |= holds;
                if holds {
                    question.fit(v)
                } else {
                    Fit::No
                }
            })
            .collect();
        let shown = family.category.as_ref().map(|c| (c.source, c.reference));
        let chosen = question.lets_category(shown);
        let rated = question.lets_rating(family.rating);
        if let Some(tally) = &mut tally {
            tally.add(family, &fits, chosen, rated);
        }
        let matching = family.variants.iter().zip(&fits).filter(|(_, fit)| **fit == Fit::Full);
        let offers = matching.map(|(v, _)| (v.available > 0, v.currency, v.price));
        if let (true, Some(first)) = (chosen && rated, family.variants.first()) {
            if let Some(place) = question.place(first.family, family.rank(needles), family.rating, offers) {
                if ask
                    .after
                    .as_ref()
                    .is_none_or(|after| question.compare(&place, after).is_gt())
                {
                    places.push((place, family, fits));
                }
            }
        }
    }
    places.sort_unstable_by(|(a, ..), (b, ..)| question.compare(a, b));
    let more = places.len() > ask.limit;
    places.truncate(ask.limit);
    let next_cursor = match (more, places.last()) {
        (true, Some((last, ..))) => question.encode(last)?,
        _ => String::new(),
    };
    let mut page = Vec::with_capacity(places.len());
    for (_, family, fits) in &places {
        page.extend(found_family(family.variants, fits)?);
    }
    Ok(Found {
        families: page,
        next_cursor,
        facets: tally.map(|t| t.finish(question)),
        suggestion: match &ask.query {
            Some(query) if !worded => suggestion(&families, query),
            _ => None,
        },
    })
}
