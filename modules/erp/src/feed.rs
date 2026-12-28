//! The ERP's product list turned into the store's feed: what the store would refuse is left out
//! here, because one refused product fails its whole call.

use std::collections::{BTreeMap, HashMap};

use storeapi::{
    AxisValue, Category, LocalText, Offer, PriceSource, ProductDecl, ProductGroup, ProductKind, ProductTexts,
    CURRENCY_CODE_BYTES, MAX_AXIS_BYTES, MAX_AXIS_LABEL_BYTES, MAX_AXIS_VALUE_BYTES, MAX_CATEGORY_NAME_BYTES,
    MAX_CATEGORY_REF_BYTES, MAX_DESCRIPTION_BYTES, MAX_EXTERNAL_REF_BYTES, MAX_FAMILY_VARIANTS, MAX_GROUP_NAME_BYTES,
    MAX_GROUP_REF_BYTES, MAX_LOCAL_DESCRIPTION_BYTES, MAX_LOCAL_TITLE_BYTES, MAX_PRICE, MAX_PRODUCT_AXES,
    MAX_TITLE_BYTES, MAX_VAT_RATE_BP,
};

use crate::adapter::{ErpDetails, ErpProduct};

/// The part of a variant's title kept for its name, however long its axis values are.
const MIN_NAME_BYTES: usize = 16;

/// A product's axes and values, sorted.
type AxisKey = Vec<(String, String)>;
/// The members of one group: who holds which axis values.
type Members<'a> = HashMap<AxisKey, &'a str>;

pub(crate) struct Feed<'a> {
    /// Every reference the ERP lists that can name a product; one outside it has vanished.
    pub(crate) listed: Vec<String>,
    /// The products that are sent, in the ERP's order.
    pub(crate) products: Vec<&'a ErpProduct>,
    /// Their declarations, the members of one group next to each other.
    pub(crate) decls: Vec<ProductDecl>,
    /// Reference and reason of each product that is not sent.
    pub(crate) skipped: BTreeMap<String, String>,
    /// Reference and note of each product sent with something left out.
    pub(crate) notes: BTreeMap<String, String>,
}

/// Judges the whole list at once: a reference listed twice, and axis values or a group's size
/// across products. Of a group, the products the ERP lists first keep their place.
pub(crate) fn feed(all: &[ErpProduct]) -> Feed<'_> {
    let mut times: HashMap<&str, usize> = HashMap::new();
    for p in all {
        *times.entry(&p.external_ref).or_default() += 1;
    }
    let mut feed = Feed {
        listed: Vec::new(),
        products: Vec::new(),
        decls: Vec::new(),
        skipped: BTreeMap::new(),
        notes: BTreeMap::new(),
    };
    let mut kept = Vec::new();
    for p in all {
        // Postgres text holds no NUL, and no product was ever stored under such a reference.
        if !p.external_ref.contains('\0') {
            feed.listed.push(p.external_ref.clone());
        }
        let price = if times[p.external_ref.as_str()] > 1 {
            Err("external_ref appears more than once in the ERP list".to_string())
        } else {
            sellable_price(p)
        };
        let price = match price {
            Ok(price) => price,
            Err(reason) => {
                feed.skipped.insert(p.external_ref.replace('\0', "\\0"), reason);
                continue;
            }
        };
        let mut notes = p.details.notes.clone();
        let decl = decl(p, price, &mut notes);
        kept.push((p, decl, notes));
    }
    let names = Names::of(kept.iter().map(|(_, decl, _)| decl));
    let mut groups: HashMap<String, Members> = HashMap::new();
    for (p, mut decl, mut notes) in kept {
        names.name_category(&mut decl, &mut notes);
        if let Some(group) = &mut decl.group {
            let mut key: AxisKey = decl.axes.iter().map(|a| (a.axis.clone(), a.value.clone())).collect();
            key.sort();
            let members = groups.entry(group.reference.clone()).or_default();
            let alone = match names.groups.get(&group.reference) {
                None => Some("the group has no name".to_string()),
                Some(_) if members.contains_key(&key) => Some(format!("same axis values as {}", members[&key])),
                Some(_) if members.len() >= MAX_FAMILY_VARIANTS => Some(format!(
                    "group {} holds at most {MAX_FAMILY_VARIANTS} products",
                    group.reference
                )),
                Some(name) => {
                    members.insert(key, &p.external_ref);
                    if !group.name.is_empty() && group.name != *name {
                        notes.push(format!(
                            "group {} is named differently on an earlier product: that name is used",
                            group.reference
                        ));
                    }
                    group.name.clone_from(name);
                    None
                }
            };
            if let Some(why) = alone {
                notes.push(format!("{why}: listed on its own"));
                decl.group = None;
                decl.axes.clear();
            }
        }
        if !notes.is_empty() {
            feed.notes
                .insert(p.external_ref.clone(), notes.join("; ").replace('\0', ""));
        }
        feed.products.push(p);
        feed.decls.push(decl);
    }
    feed.decls.sort_by(|a, b| group_reference(a).cmp(&group_reference(b)));
    feed
}

/// One name per group and per category reference, whatever call a product travels in: the first
/// non-empty one the ERP lists, per language for a category.
struct Names {
    groups: HashMap<String, String>,
    categories: HashMap<String, LocalText>,
}

impl Names {
    fn of<'a>(decls: impl Iterator<Item = &'a ProductDecl>) -> Names {
        let mut names = Names {
            groups: HashMap::new(),
            categories: HashMap::new(),
        };
        for d in decls {
            if let Some(g) = d.group.as_ref().filter(|g| !g.name.is_empty()) {
                names
                    .groups
                    .entry(g.reference.clone())
                    .or_insert_with(|| g.name.clone());
            }
            if let Some(c) = &d.category {
                let won = names.categories.entry(c.reference.clone()).or_default();
                won.pl = won.pl.take().or_else(|| c.name.pl.clone());
                won.en = won.en.take().or_else(|| c.name.en.clone());
            }
        }
        names
    }

    fn name_category(&self, decl: &mut ProductDecl, notes: &mut Vec<String>) {
        let Some(category) = &mut decl.category else { return };
        let Some(won) = self.categories.get(&category.reference) else {
            return;
        };
        let differs = |own: &Option<String>, won: &Option<String>| own.is_some() && own != won;
        if differs(&category.name.pl, &won.pl) || differs(&category.name.en, &won.en) {
            notes.push(format!(
                "category {} is named differently on an earlier product: that name is used",
                category.reference
            ));
        }
        category.name = won.clone();
    }
}

fn group_reference(d: &ProductDecl) -> Option<&str> {
    d.group.as_ref().map(|g| g.reference.as_str())
}

/// The price the product is sold for, or why it cannot be sold at all.
fn sellable_price(p: &ErpProduct) -> Result<i64, String> {
    if let Some(why) = reference_fault(&p.external_ref) {
        return Err(why);
    }
    // A name with axis values after it is shortened to make room for them.
    let name = name(p);
    if name.is_empty() || (name.len() > MAX_TITLE_BYTES && p.details.title_values.is_empty()) {
        return Err(format!("title must be 1..={MAX_TITLE_BYTES} bytes"));
    }
    if name.contains('\0') {
        return Err("title must not contain a NUL byte".into());
    }
    let Some(price) = p.price else {
        return Err("the ERP gives no price, or one that is not a number".into());
    };
    match price_fault(price).or_else(|| currency_fault(&p.currency)) {
        Some(why) => Err(why),
        None => Ok(price),
    }
}

/// Why the store would refuse a product reference; the two below say it of a price and a currency.
pub(crate) fn reference_fault(external_ref: &str) -> Option<String> {
    if external_ref.is_empty() || external_ref.len() > MAX_EXTERNAL_REF_BYTES {
        return Some(format!("external_ref must be 1..={MAX_EXTERNAL_REF_BYTES} bytes"));
    }
    external_ref
        .contains('\0')
        .then(|| "external_ref must not contain a NUL byte".into())
}

pub(crate) fn price_fault(price: i64) -> Option<String> {
    (!(0..=MAX_PRICE).contains(&price)).then(|| format!("price must be 0..={MAX_PRICE}"))
}

pub(crate) fn currency_fault(currency: &str) -> Option<String> {
    let fits = currency.len() == CURRENCY_CODE_BYTES && currency.bytes().all(|c| c.is_ascii_uppercase());
    (!fits).then(|| "currency must be an ISO 4217 code such as PLN".into())
}

fn decl(p: &ErpProduct, price: i64, notes: &mut Vec<String>) -> ProductDecl {
    let d = &p.details;
    let title = title(p, notes);
    let description = fit(
        d.description.as_deref().unwrap_or(&p.description),
        MAX_DESCRIPTION_BYTES,
        |c| c == '\0',
        "description",
        notes,
    )
    .unwrap_or_default();
    let (group, axes) = match grouping(d) {
        Ok(None) => (None, Vec::new()),
        // An empty name takes the group's name from the other products.
        Ok(Some((reference, name))) => (
            Some(ProductGroup {
                reference: reference.to_owned(),
                name: fit(name, MAX_GROUP_NAME_BYTES, char::is_control, "group name", notes).unwrap_or_default(),
            }),
            axes(&d.axes, notes),
        ),
        Err(why) => {
            notes.push(format!("{why}: listed on its own"));
            (None, Vec::new())
        }
    };
    let category = d.category.as_ref().and_then(|c| {
        if !is_key(&c.reference, MAX_CATEGORY_REF_BYTES) {
            notes.push(format!(
                "category left out: its reference must be 1..={MAX_CATEGORY_REF_BYTES} bytes without control characters"
            ));
            return None;
        }
        Some(Category {
            reference: c.reference.clone(),
            name: line(&c.name, MAX_CATEGORY_NAME_BYTES, "category name", notes),
        })
    });
    let vat_rate_bp = d.vat_rate_bp.filter(|rate| {
        let fits = *rate <= MAX_VAT_RATE_BP;
        if !fits {
            notes.push(format!("VAT rate left out: it is over {MAX_VAT_RATE_BP} basis points"));
        }
        fits
    });
    let texts = ProductTexts {
        title: local_titles(d, notes),
        description: local(
            &d.texts.description,
            MAX_LOCAL_DESCRIPTION_BYTES,
            |c| c.is_control() && c != '\n' && c != '\t',
            "description",
            notes,
        ),
    };
    ProductDecl {
        external_ref: p.external_ref.clone(),
        kind: ProductKind::Physical,
        title,
        description,
        offer: Offer {
            price,
            price_source: PriceSource::Fiat,
            currency: p.currency.clone(),
            available_from: None,
            available_until: None,
            active: p.active,
        },
        group,
        axes,
        category,
        vat_rate_bp,
        texts,
    }
}

/// The product's name of no stated language.
fn name(p: &ErpProduct) -> &str {
    p.details.name.as_deref().unwrap_or(&p.title)
}

fn title(p: &ErpProduct, notes: &mut Vec<String>) -> String {
    let values: Vec<&str> = p.details.title_values.iter().map(String::as_str).collect();
    if values.is_empty() {
        return name(p).to_owned();
    }
    titled(name(p), &values, MAX_TITLE_BYTES, |c| c == '\0', "title", notes).unwrap_or_default()
}

/// The title per language. A part in one language only is the same in both or missing in the other,
/// so it stands in for the other too.
fn local_titles(d: &ErpDetails, notes: &mut Vec<String>) -> LocalText {
    let parts = || std::iter::once(&d.texts.title).chain(&d.title_value_texts);
    let mut one = |own: fn(&LocalText) -> &Option<String>, other: fn(&LocalText) -> &Option<String>, what: &str| {
        if parts().all(|part| own(part).is_none()) {
            return None;
        }
        let word = |part| own(part).as_deref().or(other(part).as_deref());
        let name = word(&d.texts.title)?;
        let values: Vec<&str> = d.title_value_texts.iter().filter_map(word).collect();
        titled(name, &values, MAX_LOCAL_TITLE_BYTES, char::is_control, what, notes)
    };
    LocalText {
        pl: one(|t| &t.pl, |t| &t.en, "title (pl)"),
        en: one(|t| &t.en, |t| &t.pl, "title (en)"),
    }
}

/// `name` with `values` after it; over the cap the name is shortened, so the values still tell the
/// variants apart.
fn titled(
    name: &str,
    values: &[&str],
    cap: usize,
    refused: fn(char) -> bool,
    what: &str,
    notes: &mut Vec<String>,
) -> Option<String> {
    let what_values = format!("{what} values");
    let readable: Vec<&str> = values
        .iter()
        .copied()
        .filter(|v| !v.chars().all(char::is_control))
        .collect();
    if readable.len() < values.len() {
        notes.push(format!("{what_values}: one with nothing to read was left out"));
    }
    let room = cap - MIN_NAME_BYTES - ", ".len();
    match fit(&readable.join(", "), room, char::is_control, &what_values, notes) {
        None => fit(name, cap, refused, what, notes),
        Some(values) => {
            let name = fit(name, cap - values.len() - ", ".len(), refused, what, notes)?;
            Some(format!("{}, {values}", name.trim_end()))
        }
    }
}

/// A value that identifies something, so it is never rewritten.
pub(crate) fn is_key(value: &str, cap: usize) -> bool {
    !value.is_empty() && value.len() <= cap && !value.chars().any(char::is_control)
}

/// The group's reference and name when the product can be grouped: a variant missing one of its
/// axes would be offered as something it is not, so any bad axis leaves it on its own.
fn grouping(d: &ErpDetails) -> Result<Option<(&str, &str)>, String> {
    let Some(group) = &d.group else {
        return match d.axes.is_empty() {
            true => Ok(None),
            false => Err("axis values need a group".into()),
        };
    };
    if !is_key(&group.reference, MAX_GROUP_REF_BYTES) {
        return Err(format!(
            "the group reference must be 1..={MAX_GROUP_REF_BYTES} bytes without control characters"
        ));
    }
    if d.axes.len() > MAX_PRODUCT_AXES {
        return Err(format!("more than {MAX_PRODUCT_AXES} axes"));
    }
    let mut seen = Vec::new();
    for a in &d.axes {
        if !is_key(&a.axis, MAX_AXIS_BYTES) || !is_key(&a.value, MAX_AXIS_VALUE_BYTES) {
            return Err(format!(
                "an axis must be 1..={MAX_AXIS_BYTES} and its value 1..={MAX_AXIS_VALUE_BYTES} bytes without control \
                 characters"
            ));
        }
        if seen.contains(&&a.axis) {
            return Err(format!("axis {} appears twice", a.axis));
        }
        seen.push(&a.axis);
    }
    Ok(Some((&group.reference, &group.name)))
}

fn axes(axes: &[AxisValue], notes: &mut Vec<String>) -> Vec<AxisValue> {
    axes.iter()
        .map(|a| AxisValue {
            axis: a.axis.clone(),
            value: a.value.clone(),
            axis_label: line(&a.axis_label, MAX_AXIS_LABEL_BYTES, "axis label", notes),
            value_label: line(&a.value_label, MAX_AXIS_LABEL_BYTES, "axis value label", notes),
        })
        .collect()
}

/// A one-line text in both languages.
pub(crate) fn line(text: &LocalText, cap: usize, what: &str, notes: &mut Vec<String>) -> LocalText {
    local(text, cap, char::is_control, what, notes)
}

fn local(text: &LocalText, cap: usize, refused: fn(char) -> bool, what: &str, notes: &mut Vec<String>) -> LocalText {
    let mut one = |value: &Option<String>, lang: &str| {
        value
            .as_deref()
            .and_then(|v| fit(v, cap, refused, &format!("{what} ({lang})"), notes))
    };
    LocalText {
        pl: one(&text.pl, "pl"),
        en: one(&text.en, "en"),
    }
}

/// `value` with CRLF read as LF, without the characters `refused` names (a line break or tab among
/// them becomes a space) and cut to `cap` bytes; `None` when nothing is left.
pub(crate) fn fit(
    value: &str,
    cap: usize,
    refused: fn(char) -> bool,
    what: &str,
    notes: &mut Vec<String>,
) -> Option<String> {
    let value = value.replace("\r\n", "\n");
    let mut kept: String = value
        .chars()
        .filter_map(|c| match c {
            c if !refused(c) => Some(c),
            '\n' | '\r' | '\t' => Some(' '),
            _ => None,
        })
        .collect();
    if kept != value {
        notes.push(format!("{what}: characters the store refuses were removed"));
    }
    if kept.len() > cap {
        let mut end = cap;
        while !kept.is_char_boundary(end) {
            end -= 1;
        }
        kept.truncate(end);
        notes.push(format!("{what} shortened to {cap} bytes"));
    }
    (!kept.is_empty()).then_some(kept)
}
