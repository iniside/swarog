//! The fake ERP's demo catalogue: a few KOVAN products, most of them variants of a family, and price lists
//! for companies.

use storeapi::{AxisValue, Category, LocalText, PriceListDecl, PriceRowDecl, ProductGroup, ProductTexts};

use crate::adapter::{ErpDetails, ErpProduct};

/// Polish first, English second.
type Words = (&'static str, &'static str);

struct Variant {
    suffix: &'static str,
    /// Axis, its value and the value's label.
    values: &'static [(&'static str, &'static str, Words)],
    price: i64,
    level: i64,
}

struct Family {
    reference: &'static str,
    name: Words,
    description: Words,
    category: (&'static str, Words),
    /// A family of one variant with no axis values is a product alone.
    variants: &'static [Variant],
}

const OAK: (&str, &str, Words) = ("wood", "oak", ("Dąb wędzony", "Smoked oak"));
const WALNUT: (&str, &str, Words) = ("wood", "walnut", ("Orzech", "Walnut"));
const ASH: (&str, &str, Words) = ("wood", "ash", ("Jesion", "Ash"));
const SATIN: (&str, &str, Words) = ("finish", "satin", ("Satyna", "Satin"));
const FORGE: (&str, &str, Words) = ("finish", "forge", ("Zgorzelina kuźnicza", "Forge scale"));

const fn variant(
    suffix: &'static str,
    values: &'static [(&'static str, &'static str, Words)],
    price: i64,
    level: i64,
) -> Variant {
    Variant {
        suffix,
        values,
        price,
        level,
    }
}

const KNIVES: (&str, Words) = ("knives", ("Noże", "Knives"));
const PANS: (&str, Words) = ("pans", ("Patelnie", "Pans"));
const FIRE: (&str, Words) = ("fire", ("Siekiery i narzędzia do ognia", "Axes and fire tools"));

const FAMILIES: &[Family] = &[
    Family {
        reference: "KOVAN-CHEF-210",
        name: ("Nóż szefa 210", "Chef knife 210"),
        description: (
            "Profil gyuto 210 mm kuty z jednego pręta stali węglowej, cienko zeszlifowany za krawędzią.",
            "A 210 mm gyuto profile forged from one bar of carbon steel, ground thin behind the edge.",
        ),
        category: KNIVES,
        variants: &[
            variant("OAK-SATIN", &[OAK, SATIN], 68_900, 6),
            variant("OAK-FORGE", &[OAK, FORGE], 71_900, 4),
            variant("WALNUT-SATIN", &[WALNUT, SATIN], 72_900, 3),
            variant("WALNUT-FORGE", &[WALNUT, FORGE], 75_900, 0),
        ],
    },
    Family {
        reference: "KOVAN-PAN-CARBON",
        name: ("Patelnia ze stali węglowej", "Carbon-steel pan"),
        description: (
            "Wyoblana i kuta ze stali węglowej 3 mm, z nitowaną kutą rączką.",
            "Spun and hammered from 3 mm carbon steel with a riveted forged handle.",
        ),
        category: PANS,
        variants: &[
            variant("24", &[("size", "24", ("24 cm", "24 cm"))], 38_900, 8),
            variant("28", &[("size", "28", ("28 cm", "28 cm"))], 44_900, 5),
            variant("32", &[("size", "32", ("32 cm", "32 cm"))], 50_900, 2),
        ],
    },
    Family {
        reference: "KOVAN-HATCHET",
        name: ("Toporek", "Hatchet"),
        description: (
            "Głowica 600 g na stylisku 38 cm, do noszenia przy pasie.",
            "A 600 g head on a 38 cm handle that rides on a belt.",
        ),
        category: FIRE,
        variants: &[
            variant("OAK", &[OAK], 46_900, 7),
            variant("WALNUT", &[WALNUT], 50_900, 3),
            variant("ASH", &[ASH], 44_900, 5),
        ],
    },
    Family {
        reference: "KOVAN-FIRE-POKER",
        name: ("Pogrzebacz", "Fire poker"),
        description: (
            "Pogrzebacz 75 cm z hakiem i kółkiem do zawieszenia.",
            "A 75 cm poker with a hook and a ring for hanging.",
        ),
        category: FIRE,
        variants: &[variant("", &[], 18_900, 11)],
    },
];

fn words((pl, en): Words) -> LocalText {
    LocalText {
        pl: Some(pl.into()),
        en: Some(en.into()),
    }
}

fn axis_label(axis: &str) -> Words {
    match axis {
        "wood" => ("Drewno rękojeści", "Handle wood"),
        "finish" => ("Wykończenie", "Finish"),
        _ => ("Rozmiar", "Size"),
    }
}

/// The name of one variant: the family's, then its values.
fn titled(name: &str, values: impl Iterator<Item = &'static str>) -> String {
    values.fold(name.to_owned(), |title, v| format!("{title}, {}", v.to_lowercase()))
}

fn product(family: &Family, variant: &Variant) -> ErpProduct {
    let grouped = !variant.values.is_empty();
    let title_pl = titled(family.name.0, variant.values.iter().map(|v| v.2 .0));
    let title_en = titled(family.name.1, variant.values.iter().map(|v| v.2 .1));
    let external_ref = match variant.suffix {
        "" => family.reference.to_owned(),
        suffix => format!("{}-{suffix}", family.reference),
    };
    ErpProduct {
        id: external_ref.clone(),
        external_ref,
        title: title_pl.clone(),
        description: family.description.0.into(),
        price: Some(variant.price),
        currency: "PLN".into(),
        active: true,
        level: variant.level,
        details: ErpDetails {
            group: grouped.then(|| ProductGroup {
                reference: family.reference.into(),
                name: family.name.0.into(),
            }),
            axes: variant
                .values
                .iter()
                .map(|(axis, value, label)| AxisValue {
                    axis: (*axis).into(),
                    value: (*value).into(),
                    axis_label: words(axis_label(axis)),
                    value_label: words(*label),
                })
                .collect(),
            category: Some(Category {
                reference: family.category.0.into(),
                name: words(family.category.1),
            }),
            vat_rate_bp: Some(2_300),
            texts: ProductTexts {
                title: LocalText {
                    pl: Some(title_pl),
                    en: Some(title_en),
                },
                description: words(family.description),
            },
            ..ErpDetails::default()
        },
    }
}

pub(crate) fn catalogue() -> Vec<ErpProduct> {
    FAMILIES
        .iter()
        .flat_map(|f| f.variants.iter().map(|v| product(f, v)))
        .collect()
}

/// Reference and name of each demo price list, and its rows: product, least quantity and price.
type DemoPrices = (&'static str, &'static str, &'static [(&'static str, i64, i64)]);

const PRICE_LISTS: &[DemoPrices] = &[
    (
        "KOVAN-GASTRO",
        "Gastronomia",
        &[
            ("KOVAN-CHEF-210-OAK-SATIN", 1, 65_900),
            ("KOVAN-CHEF-210-OAK-SATIN", 5, 61_900),
            ("KOVAN-PAN-CARBON-24", 1, 36_900),
            ("KOVAN-PAN-CARBON-24", 5, 34_900),
            ("KOVAN-PAN-CARBON-24", 20, 31_900),
            ("KOVAN-PAN-CARBON-28", 5, 39_900),
        ],
    ),
    (
        "KOVAN-HURT",
        "Hurt",
        &[
            ("KOVAN-HATCHET-OAK", 10, 39_900),
            ("KOVAN-HATCHET-WALNUT", 10, 43_900),
            ("KOVAN-HATCHET-ASH", 10, 37_900),
            ("KOVAN-FIRE-POKER", 1, 16_900),
            ("KOVAN-FIRE-POKER", 10, 14_900),
        ],
    ),
];

pub(crate) fn price_lists() -> Vec<PriceListDecl> {
    PRICE_LISTS
        .iter()
        .map(|(reference, name, rows)| PriceListDecl {
            reference: (*reference).into(),
            name: (*name).into(),
            currency: "PLN".into(),
            rows: rows
                .iter()
                .map(|(external_ref, least_quantity, price)| PriceRowDecl {
                    external_ref: (*external_ref).into(),
                    least_quantity: *least_quantity,
                    price: *price,
                })
                .collect(),
        })
        .collect()
}
