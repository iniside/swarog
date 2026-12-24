use std::collections::BTreeMap;

use storeapi::MAX_CART_LINES;

use super::{price_cart, PricedCart};
use crate::code_with_sets::CodeWithSets::{self, Both, CheapestPiece, DearestPiece, OneOfThem};
use crate::promo_rule::{ListLine, PromoCode, Refusal, SmallestSum};
use crate::set_rule::tests::{line, permutations, set};
use crate::set_rule::{Cart, ProductSet};

const EVERY: [CodeWithSets; 4] = [Both, OneOfThem, DearestPiece, CheapestPiece];

fn code(percent: i32) -> PromoCode {
    PromoCode {
        code: "SPRING".into(),
        percent,
        smallest_sum: None,
        covered: None,
    }
}

fn code_for(percent: i32, products: &[&str]) -> PromoCode {
    PromoCode {
        covered: Some(products.iter().map(|id| (*id).to_owned()).collect()),
        ..code(percent)
    }
}

fn cart<'a>(lines: &'a [ListLine<'a>], sets: &'a [ProductSet]) -> Cart<'a> {
    Cart {
        lines,
        sets,
        delivery: Some(0),
        smallest_payable: 200,
        most_lines: MAX_CART_LINES,
    }
}

/// Prices the cart and checks what holds for every cart.
fn price<'a>(cart: &Cart<'a>, with_code: CodeWithSets, code: Option<&PromoCode>) -> PricedCart<'a> {
    let priced = price_cart(cart, "PLN", with_code, code);
    assert_eq!(priced.lines.len(), cart.lines.len());
    let every = || {
        let of_lines = cart.lines.iter().zip(&priced.lines);
        of_lines.flat_map(|(l, paid)| paid.iter().map(move |p| (l, p)))
    };
    for (line, paid) in cart.lines.iter().zip(&priced.lines) {
        assert_eq!(paid.iter().map(|p| p.pieces.quantity).sum::<i64>(), line.quantity);
    }
    for (l, p) in every() {
        assert!(p.pieces.quantity > 0 && p.pieces.list_price == l.list_price);
        assert!(p.unit_price <= p.pieces.set_price && p.pieces.set_price <= l.list_price);
        assert!(p.pieces.set.is_some() || p.pieces.set_price == l.list_price);
    }
    let paid: i64 = every().map(|(_, p)| p.unit_price * p.pieces.quantity).sum();
    let listed: i64 = cart.lines.iter().map(|l| l.list_price * l.quantity).sum();
    let by_sets: i64 = priced.sets.iter().map(|s| s.taken_off).sum();
    assert_eq!(priced.products_total, paid);
    assert_eq!(listed - by_sets - priced.taken_off, paid);
    for (at, applied) in priced.sets.iter().enumerate() {
        let of_set = every().filter(|(_, p)| p.pieces.set == Some(at));
        let off = of_set.map(|(_, p)| (p.pieces.list_price - p.pieces.set_price) * p.pieces.quantity);
        assert_eq!(off.sum::<i64>(), applied.taken_off);
    }
    assert!(every().count() <= cart.most_lines);
    if code.is_some() {
        let without = price(cart, with_code, None);
        if priced.refusal.is_some() {
            let refusal = priced.refusal.clone();
            assert_eq!(
                priced,
                PricedCart { refusal, ..without },
                "refused as if no code was asked"
            );
        } else {
            assert!(priced.taken_off > 0 && priced.products_total < without.products_total);
        }
    }
    priced
}

/// Each line's pieces as (quantity, whether in a set, unit price).
fn pieces(priced: &PricedCart<'_>) -> Vec<Vec<(i64, bool, i64)>> {
    let of_line = |line: &Vec<super::PaidPieces>| {
        let told = line
            .iter()
            .map(|p| (p.pieces.quantity, p.pieces.set.is_some(), p.unit_price));
        told.collect()
    };
    priced.lines.iter().map(of_line).collect()
}

fn knife_and_sharpener(percent: i32) -> [ProductSet; 1] {
    [set("s", percent, &[&["knife"], &["sharpener"]])]
}

#[test]
fn each_setting_prices_the_knife_and_the_sharpener_as_the_owner_said() {
    let sets = knife_and_sharpener(10);
    let lines = [line("knife", 1, 40_000), line("sharpener", 1, 10_000)];
    let cart = cart(&lines, &sets);
    for (with_code, unit_prices, in_sets, by_code, total) in [
        (Both, [28_800, 7_200], 5_000, 9_000, 36_000),
        (OneOfThem, [32_000, 8_000], 0, 10_000, 40_000),
        (DearestPiece, [32_000, 9_000], 1_000, 8_000, 41_000),
        (CheapestPiece, [36_000, 8_000], 4_000, 2_000, 44_000),
    ] {
        let priced = price(&cart, with_code, Some(&code(20)));
        assert_eq!(priced.refusal, None);
        let paid: Vec<i64> = priced.lines.iter().map(|l| l[0].unit_price).collect();
        assert_eq!(paid, unit_prices, "{with_code:?}");
        assert_eq!(
            priced.sets.iter().map(|s| s.taken_off).sum::<i64>(),
            in_sets,
            "{with_code:?}"
        );
        assert_eq!(
            (priced.taken_off, priced.products_total),
            (by_code, total),
            "{with_code:?}"
        );
        assert_eq!(price(&cart, with_code, None).products_total, 45_000);
    }
}

#[test]
fn of_the_sets_alone_and_the_code_alone_the_lower_sum_wins_and_the_sets_when_equal() {
    let sets = knife_and_sharpener(10);
    let lines = [
        line("knife", 1, 40_000),
        line("sharpener", 1, 10_000),
        line("board", 1, 50_000),
    ];
    let cart = cart(&lines, &sets);
    let ask = |code: &PromoCode| {
        let priced = price(&cart, OneOfThem, Some(code));
        (priced.refusal, priced.sets.len(), priced.products_total)
    };
    // The sets take 5000 off, a code for every product 1000 for each percent.
    assert_eq!(ask(&code(4)), (Some(Refusal::SetsCheaper), 1, 95_000));
    assert_eq!(ask(&code(5)), (Some(Refusal::SetsCheaper), 1, 95_000));
    assert_eq!(ask(&code(6)), (None, 0, 94_000));
    assert_eq!(ask(&code_for(90, &["other"])), (Some(Refusal::NoProduct), 1, 95_000));
}

#[test]
fn the_code_lowers_one_piece_of_the_highest_or_the_lowest_list_price() {
    let sets = knife_and_sharpener(10);
    let ask = |lines: &[ListLine<'_>], with_code, code: &PromoCode| {
        let priced = price(&cart(lines, &sets), with_code, Some(code));
        assert_eq!(priced.refusal, None);
        assert_eq!(priced.sets[0].times, 1, "the set still counts");
        pieces(&priced)
    };
    let lines = [
        line("knife", 3, 1_000),
        line("sharpener", 1, 500),
        line("board", 2, 100),
    ];
    let all = code(20);
    assert_eq!(
        ask(&lines, DearestPiece, &all),
        [
            vec![(1, true, 900), (1, false, 800), (1, false, 1_000)],
            vec![(1, true, 450)],
            vec![(2, false, 100)],
        ],
        "of equal prices the piece outside the set, which the code lowers more"
    );
    assert_eq!(
        ask(&lines, CheapestPiece, &all),
        [
            vec![(1, true, 900), (2, false, 1_000)],
            vec![(1, true, 450)],
            vec![(1, false, 80), (1, false, 100)],
        ]
    );
    let named = code_for(20, &["sharpener"]);
    for with_code in [DearestPiece, CheapestPiece] {
        assert_eq!(
            ask(&lines, with_code, &named)[1],
            [(1, false, 400)],
            "only a covered piece is chosen"
        );
    }
    let two = [line("knife", 2, 1_000), line("sharpener", 2, 500)];
    let priced = price(&cart(&two, &sets), DearestPiece, Some(&all));
    assert_eq!(
        pieces(&priced),
        [vec![(1, false, 800), (1, true, 900)], vec![(2, true, 450)]]
    );
    assert_eq!(
        (priced.sets[0].times, priced.sets[0].taken_off, priced.taken_off),
        (2, 200, 200)
    );
}

#[test]
fn of_pieces_with_one_list_price_the_most_lowered_then_the_lower_ids_are_taken() {
    let sets = [
        set("a", 15, &[&["knife"], &["x"]]),
        set("b", 10, &[&["knife"], &["y"]]),
        set("c", 10, &[&["axe"], &["knife"], &["z"]]),
    ];
    let small = [line("x", 1, 10), line("y", 1, 10), line("z", 1, 10)];
    let lowered = |own: &[ListLine<'static>]| {
        let lines: Vec<ListLine<'_>> = own.iter().chain(&small).copied().collect();
        let priced = price(&cart(&lines, &sets), DearestPiece, Some(&code(20)));
        assert_eq!(priced.refusal, None);
        let line = priced.lines.iter().position(|l| l.iter().any(|p| p.unit_price == 800));
        let off: Vec<(String, i64)> = priced.sets.iter().map(|s| (s.set.id.clone(), s.taken_off)).collect();
        (lines[line.unwrap()].product_id, off)
    };
    let off = |of: &[(&str, i64)]| of.iter().map(|(id, off)| ((*id).to_owned(), *off)).collect::<Vec<_>>();
    // A small piece gives two minor units in the first set and one in the others.
    assert_eq!(
        lowered(&[line("knife", 2, 1_000)]),
        ("knife", off(&[("a", 152), ("b", 1)])),
        "the set of the lower percentage gives its piece"
    );
    assert_eq!(
        lowered(&[line("knife", 3, 1_000), line("axe", 1, 1_000)]),
        ("axe", off(&[("a", 152), ("b", 101), ("c", 101)])),
        "the lower product id"
    );
    let equal = [set("a", 10, &[&["knife"], &["x"]]), set("b", 10, &[&["knife"], &["y"]])];
    let lines = [line("knife", 2, 1_000), small[0], small[1]];
    let priced = price(&cart(&lines, &equal), DearestPiece, Some(&code(20)));
    let off: Vec<i64> = priced.sets.iter().map(|s| s.taken_off).collect();
    assert_eq!(off, [1, 101], "the lower set id");
}

#[test]
fn a_piece_the_set_makes_as_cheap_leaves_the_code_out() {
    let lines = [line("knife", 1, 40_000), line("sharpener", 1, 10_000)];
    for with_code in [DearestPiece, CheapestPiece] {
        for (in_set, refusal) in [
            (19, None),
            (20, Some(Refusal::SetsCheaper)),
            (21, Some(Refusal::SetsCheaper)),
        ] {
            let sets = knife_and_sharpener(in_set);
            let priced = price(&cart(&lines, &sets), with_code, Some(&code(20)));
            assert_eq!(priced.refusal, refusal, "{with_code:?} {in_set}");
        }
    }
    let free = [line("knife", 1, 40_000), line("sharpener", 1, 1)];
    let sets = knife_and_sharpener(10);
    let priced = price(&cart(&free, &sets), CheapestPiece, Some(&code(20)));
    assert_eq!(
        priced.refusal,
        Some(Refusal::TakesNothing),
        "it has no lower price to give"
    );
}

#[test]
fn without_a_set_in_the_cart_every_setting_prices_the_code_alone() {
    let sets = [set("s", 50, &[&["knife"], &["sharpener"]])];
    let lines = [line("knife", 3, 999), line("board", 2, 1_000), line("knife", 1, 999)];
    for (code, alone) in [
        (code(15), Ok(([849, 850, 849], 900))),
        (code_for(15, &["knife"]), Ok(([849, 1_000, 849], 600))),
        (code_for(15, &["other"]), Err(Refusal::NoProduct)),
    ] {
        for with_code in EVERY {
            let priced = price(&cart(&lines, &sets), with_code, Some(&code));
            assert!(priced.lines.iter().all(|l| l.len() == 1));
            match &alone {
                Ok((unit_prices, taken_off)) => {
                    let whole: Vec<i64> = priced.lines.iter().map(|l| l[0].unit_price).collect();
                    assert_eq!((whole, priced.taken_off), (unit_prices.to_vec(), *taken_off));
                }
                Err(refusal) => assert_eq!(priced.refusal.as_ref(), Some(refusal)),
            }
        }
    }
}

#[test]
fn a_code_has_one_line_in_reserve_only_where_it_lowers_one_piece() {
    let sets = knife_and_sharpener(20);
    let ids: Vec<String> = (0..MAX_CART_LINES).map(|n| format!("other-{n:02}")).collect();
    let ask = |others: usize, knives, with_code, code: Option<&PromoCode>| {
        let own = [line("knife", knives, 1_000), line("sharpener", 1, 100)];
        let others = ids.iter().take(others).map(|id| line(id, 1, 100));
        let lines: Vec<ListLine<'_>> = own.into_iter().chain(others).collect();
        let priced = price(&cart(&lines, &sets), with_code, code);
        let count = priced.lines.iter().map(Vec::len).sum::<usize>();
        (priced.refusal, priced.sets.len(), count, priced.products_total)
    };
    let (all, one) = (code(10), code_for(10, &["other-00"]));
    let most = MAX_CART_LINES;
    assert_eq!(ask(most - 2, 1, Both, Some(&all)), (None, 1, most, 5_112));
    for with_code in [DearestPiece, CheapestPiece] {
        assert_eq!(ask(most - 2, 1, with_code, None), (None, 1, most, 5_680));
        assert_eq!(
            ask(most - 2, 1, with_code, Some(&all)),
            (None, 0, most, 5_310),
            "no line is left for the set, so the code lowers everything"
        );
        assert_eq!(
            ask(most - 2, 1, with_code, Some(&one)),
            (Some(Refusal::SetsCheaper), 1, most, 5_680),
            "the cart without the code has its set again"
        );
        assert_eq!(ask(most - 3, 1, with_code, Some(&one)), (None, 1, most - 1, 5_570));
    }
    assert_eq!(
        ask(most - 4, 3, DearestPiece, Some(&all)),
        (None, 1, most, 7_380),
        "the split of the set and that of the code fill the order"
    );
    assert_eq!(ask(most - 3, 3, DearestPiece, Some(&all)), (None, 0, most - 1, 7_020));
}

#[test]
fn the_smallest_payable_amount_is_judged_first_for_the_sets_then_for_the_code() {
    let sets = [set("s", 10, &[&["a"], &["b"]])];
    let lines = [line("a", 1, 100), line("b", 1, 100)];
    let ask = |with_code, percent, delivery, smallest_payable| {
        let cart = Cart {
            delivery,
            smallest_payable,
            ..cart(&lines, &sets)
        };
        let priced = price(&cart, with_code, Some(&code(percent)));
        (priced.refusal, priced.sets.len(), priced.products_total)
    };
    let too_small = Some(Refusal::TotalTooSmall(100));
    for (with_code, sum) in [(Both, 18), (OneOfThem, 20)] {
        assert_eq!(ask(with_code, 90, Some(0), 100), (too_small.clone(), 1, 180));
        assert_eq!(ask(with_code, 90, Some(99 - sum), 100), (too_small.clone(), 1, 180));
        assert_eq!(ask(with_code, 90, Some(100 - sum), 100).2, sum);
        assert_eq!(ask(with_code, 90, None, 100).2, sum, "no method, no judgement");
    }
    for with_code in [DearestPiece, CheapestPiece] {
        assert_eq!(
            ask(with_code, 90, Some(0), 100),
            (None, 1, 100),
            "too large for the whole cart but not for one piece"
        );
        let too_small = Some(Refusal::TotalTooSmall(101));
        assert_eq!(ask(with_code, 90, Some(0), 101), (too_small, 1, 180));
        assert_eq!(ask(with_code, 90, None, 101), (None, 1, 100));
    }
    for with_code in EVERY {
        assert_eq!(
            ask(with_code, 1, Some(0), 190),
            (None, 0, 198),
            "the sets would come to 180, so the code is priced without them"
        );
        let too_small = Some(Refusal::TotalTooSmall(190));
        assert_eq!(ask(with_code, 90, Some(0), 190), (too_small, 0, 200));
    }
}

#[test]
fn a_code_refused_for_its_own_reason_keeps_it_and_the_sets_stand() {
    let sets = knife_and_sharpener(50);
    let lines = [line("knife", 1, 1_000), line("sharpener", 1, 500), line("screw", 9, 1)];
    let least = |amount, currency: &str| PromoCode {
        smallest_sum: Some(SmallestSum {
            amount,
            currency: currency.into(),
        }),
        ..code(10)
    };
    let sum = SmallestSum {
        amount: 1_510,
        currency: "PLN".into(),
    };
    for with_code in EVERY {
        for (code, refusal) in [
            (least(1, "EUR"), Refusal::OtherCurrency),
            (code_for(10, &["other"]), Refusal::NoProduct),
            (least(1_510, "PLN"), Refusal::SumTooSmall(sum.clone())),
            (code_for(10, &["screw"]), Refusal::TakesNothing),
        ] {
            let priced = price(&cart(&lines, &sets), with_code, Some(&code));
            assert_eq!(priced.refusal, Some(refusal), "{with_code:?}");
            assert_eq!((priced.sets.len(), priced.products_total), (1, 759), "{with_code:?}");
        }
    }
    let priced = price(&cart(&lines, &sets), Both, Some(&least(1_509, "PLN")));
    assert_eq!(priced.refusal, None, "the smallest sum is measured at list prices");
}

#[test]
fn the_order_of_the_cart_changes_no_price() {
    let sets = [
        set("a", 15, &[&["knife", "axe"], &["sharpener"]]),
        set("b", 15, &[&["knife"], &["board"]]),
        set("c", 30, &[&["axe"], &["board"], &["sharpener"]]),
    ];
    let lines = [
        line("knife", 2, 1_999),
        line("sharpener", 3, 333),
        line("axe", 2, 1_999),
        line("knife", 1, 1_999),
        line("board", 3, 555),
    ];
    for with_code in EVERY {
        for code in [code(16), code_for(31, &["sharpener", "board"])] {
            let outcome = |lines: &[ListLine<'_>]| {
                let priced = price(&cart(lines, &sets), with_code, Some(&code));
                let mut kinds: BTreeMap<(String, Option<usize>, i64), i64> = BTreeMap::new();
                for (l, paid) in lines.iter().zip(&priced.lines) {
                    for p in paid {
                        let kind = (l.product_id.to_owned(), p.pieces.set, p.unit_price);
                        *kinds.entry(kind).or_default() += p.pieces.quantity;
                    }
                }
                (priced.refusal, priced.products_total, kinds)
            };
            let want = outcome(&lines);
            for other in permutations(&lines) {
                assert_eq!(outcome(&other), want, "{with_code:?} {other:?}");
            }
        }
    }
}
