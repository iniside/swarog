//! The counts beside a listing. A facet counts a family by the variants that miss nothing but the
//! facet's own filter.

use std::collections::{BTreeMap, HashMap};

use storeapi::{
    AxisFacet, AxisValueFacet, CategoryFacet, FamilyFacets, LocalText, PriceFacet, StarsFacet, MAX_FACET_VALUES,
    MAX_STARS,
};

use crate::listing::{reaches, Fit, Question};
use crate::listing_read::Family;

struct Counted<T> {
    families: i64,
    /// The number of the family counted last, so one with several such variants counts once.
    last: usize,
    shown: T,
}

#[derive(Default)]
pub(crate) struct Tally<'a> {
    seen: usize,
    total: i64,
    in_stock: i64,
    /// By source, then reference.
    categories: HashMap<(&'a str, &'a str), Counted<LocalText>>,
    /// By axis, then value.
    values: HashMap<(&'a str, &'a str), Counted<LocalText>>,
    axis_labels: BTreeMap<&'a str, LocalText>,
    prices: BTreeMap<&'a str, (i64, i64)>,
    /// How many families have at least 1, 2, ... stars.
    stars: [i64; MAX_STARS as usize],
}

/// The entries `named` by the filter, then those of the most families, up to the cap; the answer is
/// in the order of `families`, then of the key.
fn capped<K: Ord, T>(
    counts: HashMap<K, Counted<T>>,
    named: impl Fn(&K) -> bool,
) -> impl Iterator<Item = (K, Counted<T>)> {
    let mut entries: Vec<(K, Counted<T>)> = counts.into_iter().collect();
    entries.sort_by(|(a_key, a), (b_key, b)| b.families.cmp(&a.families).then_with(|| a_key.cmp(b_key)));
    if entries.len() > MAX_FACET_VALUES {
        let (mut kept, rest): (Vec<_>, Vec<_>) = entries.into_iter().partition(|(key, _)| named(key));
        kept.extend(rest);
        kept.truncate(MAX_FACET_VALUES);
        kept.sort_by(|(a_key, a), (b_key, b)| b.families.cmp(&a.families).then_with(|| a_key.cmp(b_key)));
        entries = kept;
    }
    entries.into_iter()
}

impl<'a> Tally<'a> {
    /// Counts a family; `fits` says of each of its variants what it misses, `chosen` and `rated`
    /// whether the category and the stars of the filter let the family through. Families come in id order.
    pub(crate) fn add(&mut self, family: &Family<'a, '_>, fits: &[Fit], chosen: bool, rated: bool) {
        self.seen += 1;
        let seen = self.seen;
        let matching = fits.contains(&Fit::Full);
        if matching && chosen {
            for (families, stars) in self.stars.iter_mut().zip(1..) {
                *families += i64::from(reaches(family.rating, stars));
            }
        }
        if !rated {
            return;
        }
        if let (true, Some(category)) = (matching, &family.category) {
            let key = (category.source, category.reference);
            let counted = self.categories.entry(key).or_insert_with(|| Counted {
                families: 0,
                last: seen,
                shown: category.name(),
            });
            counted.families += 1;
        }
        if !chosen {
            return;
        }
        self.total += i64::from(matching);
        let variants = family.variants;
        let judged = || variants.iter().zip(fits);
        let stocked = judged().any(|(v, fit)| v.available > 0 && matches!(fit, Fit::Full | Fit::ButStock));
        self.in_stock += i64::from(stocked);
        for (v, fit) in judged() {
            if matches!(fit, Fit::Full | Fit::ButPrice) {
                let range = self.prices.entry(v.currency).or_insert((v.price, v.price));
                *range = (range.0.min(v.price), range.1.max(v.price));
            }
            for axis in v.axes.iter() {
                match fit {
                    Fit::Full => {}
                    Fit::ButAxis(missed) if *missed == axis.axis => {}
                    _ => continue,
                }
                self.axis_labels
                    .entry(&axis.axis)
                    .or_insert_with(|| axis.axis_label.to_local());
                let counted = self.values.entry((&axis.axis, &axis.value)).or_insert_with(|| Counted {
                    families: 0,
                    last: 0,
                    shown: axis.value_label.to_local(),
                });
                if counted.last != seen {
                    counted.last = seen;
                    counted.families += 1;
                }
            }
        }
    }

    pub(crate) fn finish(mut self, question: &Question) -> FamilyFacets {
        let categories = capped(self.categories, |(source, reference)| {
            question.names_category(source, reference)
        })
        .map(|((source, reference), counted)| CategoryFacet {
            source: source.to_string(),
            reference: reference.to_string(),
            name: counted.shown,
            families: counted.families,
        })
        .collect();
        let mut axes: BTreeMap<&str, AxisFacet> = BTreeMap::new();
        for ((axis, value), counted) in capped(self.values, |(axis, value)| question.names_value(axis, value)) {
            let facet = axes.entry(axis).or_insert_with(|| AxisFacet {
                axis: axis.to_string(),
                label: self.axis_labels.remove(axis).unwrap_or_default(),
                values: Vec::new(),
            });
            facet.values.push(AxisValueFacet {
                value: value.to_string(),
                label: counted.shown,
                families: counted.families,
            });
        }
        let prices = self.prices.into_iter().take(MAX_FACET_VALUES);
        FamilyFacets {
            total: self.total,
            categories,
            axes: axes.into_values().collect(),
            prices: prices
                .map(|(currency, (min, max))| PriceFacet {
                    currency: currency.to_string(),
                    min,
                    max,
                })
                .collect(),
            in_stock: self.in_stock,
            stars: (1..=MAX_STARS)
                .rev()
                .zip(self.stars.into_iter().rev())
                .filter(|(_, families)| *families > 0)
                .map(|(stars, families)| StarsFacet { stars, families })
                .collect(),
        }
    }
}
