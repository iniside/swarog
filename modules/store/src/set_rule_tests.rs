use std::collections::BTreeMap;

use storeapi::{MAX_CART_LINES, MAX_LINE_QUANTITY, MAX_PRICE};

use super::{price_in_sets, Cart, CartInSets, Pieces, ProductSet};
use crate::promo_rule::ListLine;

pub(crate) fn set(id: &str, percent: i32, parts: &[&[&str]]) -> ProductSet {
    let owned = |part: &&[&str]| part.iter().map(|p| (*p).to_owned()).collect();
    ProductSet {
        id: id.into(),
        name_pl: "Zestaw".into(),
        name_en: "Set".into(),
        percent,
        parts: parts.iter().map(owned).collect(),
    }
}

pub(crate) fn line(product_id: &str, quantity: i64, list_price: i64) -> ListLine<'_> {
    ListLine {
        product_id,
        quantity,
        list_price,
    }
}

fn outside(quantity: i64, price: i64) -> Pieces {
    Pieces {
        quantity,
        set: None,
        list_price: price,
        set_price: price,
    }
}

fn inside(set: usize, quantity: i64, list_price: i64, set_price: i64) -> Pieces {
    Pieces {
        quantity,
        set: Some(set),
        list_price,
        set_price,
    }
}

/// Prices the cart and checks what holds for every cart.
fn price<'a>(
    lines: &'a [ListLine<'a>],
    sets: &'a [ProductSet],
    delivery: Option<i64>,
    smallest_payable: i64,
) -> CartInSets<'a> {
    let priced = price_in_sets(&Cart {
        lines,
        sets,
        beside: delivery,
        smallest_payable,
        most_lines: MAX_CART_LINES,
    });
    assert_eq!(priced.lines.len(), lines.len());
    for (line, pieces) in lines.iter().zip(&priced.lines) {
        assert_eq!(pieces.iter().map(|p| p.quantity).sum::<i64>(), line.quantity);
        assert!(pieces.iter().all(|p| p.quantity > 0 && p.list_price == line.list_price));
    }
    let every = || priced.lines.iter().flatten();
    let paid: i64 = every().map(|p| p.set_price * p.quantity).sum();
    let listed: i64 = every().map(|p| p.list_price * p.quantity).sum();
    assert_eq!((priced.products_total, priced.taken_off), (paid, listed - paid));
    for (at, applied) in priced.sets.iter().enumerate() {
        let of_set = || {
            lines
                .iter()
                .zip(&priced.lines)
                .flat_map(|(l, pieces)| pieces.iter().map(move |p| (l, p)))
        };
        let of_set = || of_set().filter(|(_, p)| p.set == Some(at));
        for part in &applied.set.parts {
            let filled = of_set().filter(|(l, _)| part.iter().any(|id| id == l.product_id));
            assert_eq!(filled.map(|(_, p)| p.quantity).sum::<i64>(), applied.times);
        }
        let off = of_set().map(|(_, p)| (p.list_price - p.set_price) * p.quantity);
        assert_eq!(off.sum::<i64>(), applied.taken_off);
    }
    if lines.len() <= MAX_CART_LINES {
        assert!(every().count() <= MAX_CART_LINES);
    }
    priced
}

fn applied(priced: &CartInSets<'_>) -> Vec<(String, i64, i64)> {
    let of = |a: &super::AppliedSet<'_>| (a.set.id.clone(), a.times, a.taken_off);
    priced.sets.iter().map(of).collect()
}

pub(crate) fn permutations<'a>(lines: &[ListLine<'a>]) -> Vec<Vec<ListLine<'a>>> {
    if lines.is_empty() {
        return vec![Vec::new()];
    }
    let mut all = Vec::new();
    for at in 0..lines.len() {
        let mut rest = lines.to_vec();
        let first = rest.remove(at);
        for mut tail in permutations(&rest) {
            tail.insert(0, first);
            all.push(tail);
        }
    }
    all
}

#[test]
fn of_three_knives_and_one_sharpener_one_knife_is_cheaper() {
    let sets = [set("s", 10, &[&["knife"], &["sharpener"]])];
    let lines = [line("knife", 3, 1_000), line("sharpener", 1, 505), line("board", 1, 70)];
    let priced = price(&lines, &sets, None, 200);
    assert_eq!(
        priced.lines,
        [
            vec![inside(0, 1, 1_000, 900), outside(2, 1_000)],
            vec![inside(0, 1, 505, 454)],
            vec![outside(1, 70)],
        ]
    );
    assert_eq!(applied(&priced), [("s".to_owned(), 1, 151)]);
    assert_eq!(priced.products_total, 3_424);
}

#[test]
fn a_cart_without_a_whole_set_is_priced_as_it_is() {
    let sets = [set("s", 10, &[&["knife"], &["sharpener"], &["board"]])];
    let lines = [line("knife", 3, 1_000), line("sharpener", 1, 500)];
    for sets in [&sets[..], &[]] {
        let priced = price(&lines, sets, Some(0), 200);
        assert_eq!(priced.lines, [vec![outside(3, 1_000)], vec![outside(1, 500)]]);
        assert!(priced.sets.is_empty());
    }
}

#[test]
fn a_piece_goes_to_the_set_with_the_highest_percentage_then_the_lower_id() {
    let with = |id, percent, other| set(id, percent, &[&["knife"], &[other]]);
    let cart = |knives| {
        [
            line("knife", knives, 1_000),
            line("board", 1, 100),
            line("sharpener", 1, 100),
        ]
    };
    let sets = [with("a", 10, "sharpener"), with("b", 20, "board")];
    assert_eq!(applied(&price(&cart(1), &sets, None, 200)), [("b".to_owned(), 1, 220)]);
    let both = cart(3);
    let priced = price(&both, &sets, None, 200);
    assert_eq!(applied(&priced), [("b".to_owned(), 1, 220), ("a".to_owned(), 1, 110)]);
    assert_eq!(
        priced.lines[0],
        [inside(0, 1, 1_000, 800), inside(1, 1, 1_000, 900), outside(1, 1_000)]
    );
    let equal = [with("b", 10, "board"), with("a", 10, "sharpener")];
    assert_eq!(applied(&price(&cart(1), &equal, None, 200)), [("a".to_owned(), 1, 110)]);
    let two = cart(2);
    assert_eq!(
        price(&two, &equal, None, 200).lines[0],
        [inside(0, 1, 1_000, 900), inside(1, 1, 1_000, 900)],
        "equal prices in two sets stay apart"
    );
}

#[test]
fn the_dearest_products_fill_a_part_first_then_the_lower_id() {
    let sets = [set("s", 10, &[&["cheap", "dear-a", "dear-b"], &["sharpener"]])];
    let lines = |sharpeners| {
        [
            line("cheap", 5, 1_000),
            line("dear-b", 1, 2_000),
            line("sharpener", sharpeners, 100),
            line("dear-a", 1, 2_000),
        ]
    };
    let taken = |sharpeners| {
        let lines = lines(sharpeners);
        let priced = price(&lines, &sets, None, 200);
        [0, 1, 3].map(|at| {
            let in_set = priced.lines[at].iter().filter(|p| p.set.is_some());
            in_set.map(|p| p.quantity).sum::<i64>()
        })
    };
    assert_eq!(taken(1), [0, 0, 1]);
    assert_eq!(taken(2), [0, 1, 1]);
    assert_eq!(taken(4), [2, 1, 1]);
    assert_eq!(taken(9), [5, 1, 1], "seven of nine sharpeners find a knife");
}

#[test]
fn the_order_of_the_cart_and_of_the_sets_changes_no_price() {
    let mut sets = vec![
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
    let outcome = |lines: &[ListLine<'_>], sets: &[ProductSet]| {
        let priced = price(lines, sets, Some(0), 200);
        let mut kinds: BTreeMap<(String, Option<usize>, i64), i64> = BTreeMap::new();
        for (l, pieces) in lines.iter().zip(&priced.lines) {
            for p in pieces {
                *kinds.entry((l.product_id.to_owned(), p.set, p.set_price)).or_default() += p.quantity;
            }
        }
        (applied(&priced), priced.products_total, kinds)
    };
    let want = outcome(&lines, &sets);
    assert_eq!(want.0.len(), 3, "every set applies: {want:?}");
    for other in permutations(&lines) {
        assert_eq!(outcome(&other, &sets), want, "{other:?}");
    }
    sets.reverse();
    assert_eq!(outcome(&lines, &sets), want);
}

#[test]
fn the_pieces_in_a_set_go_to_the_first_lines_of_a_product_sent_twice() {
    let sets = [set("s", 10, &[&["knife"], &["sharpener"]])];
    let lines = [
        line("knife", 1, 1_000),
        line("sharpener", 2, 500),
        line("knife", 3, 1_000),
    ];
    assert_eq!(
        price(&lines, &sets, None, 200).lines,
        [
            vec![inside(0, 1, 1_000, 900)],
            vec![inside(0, 2, 500, 450)],
            vec![inside(0, 1, 1_000, 900), outside(2, 1_000)],
        ]
    );
}

#[test]
fn a_set_rounds_each_piece_as_a_code_does_and_one_that_takes_nothing_does_not_apply() {
    let half = [set("s", 50, &[&["a"], &["b"]])];
    let lines = [line("a", 2, 3), line("b", 2, 1)];
    let priced = price(&lines, &half, None, 200);
    assert_eq!(priced.lines, [vec![inside(0, 2, 3, 1)], vec![inside(0, 2, 1, 1)]]);
    let lines = [line("a", 1, 1), line("b", 1, 0)];
    assert!(price(&lines, &half, None, 200).sets.is_empty());

    let sets = [set("s", 2, &[&["a"], &["b"]]), set("t", 1, &[&["a"], &["c"]])];
    let lines = [line("a", 1, 24), line("b", 1, 24), line("c", 1, 50)];
    let priced = price(&lines, &sets, None, 200);
    assert_eq!(
        applied(&priced),
        [("t".to_owned(), 1, 1)],
        "its pieces are free for another"
    );
}

#[test]
fn a_set_that_would_pass_the_line_limit_is_passed_over() {
    let ids: Vec<String> = (0..MAX_CART_LINES).map(|n| format!("other-{n:02}")).collect();
    let cart = |others: usize, own: &[ListLine<'static>]| -> Vec<ListLine<'_>> {
        let others = ids.iter().take(others).map(|id| line(id, 1, 100));
        own.iter().copied().chain(others).collect()
    };
    let sets = [
        set("s", 20, &[&["knife"], &["sharpener"]]),
        set("t", 10, &[&["other-00"], &["sharpener"]]),
    ];
    let ids_of = |lines: &[ListLine<'_>]| -> Vec<String> {
        let priced = price(lines, &sets, None, 200);
        applied(&priced).into_iter().map(|(id, ..)| id).collect()
    };
    let most = MAX_CART_LINES;
    let (one, two) = (line("knife", 1, 1_000), line("knife", 2, 1_000));
    let sharpener = line("sharpener", 1, 100);
    assert_eq!(ids_of(&cart(most - 2, &[one, sharpener])), ["s"]);
    assert_eq!(ids_of(&cart(most - 3, &[two, sharpener])), ["s"]);
    assert_eq!(
        ids_of(&cart(most - 2, &[two, sharpener])),
        ["t"],
        "the split knife would be line 51; the other set splits nothing"
    );
    assert_eq!(
        ids_of(&cart(most - 3, &[one, one, sharpener])),
        ["t"],
        "the count is the same wherever the pieces fall"
    );
}

#[test]
fn no_set_applies_below_the_smallest_payable_amount() {
    let sets = [set("s", 50, &[&["a"], &["b"]]), set("t", 1, &[&["c"], &["d"]])];
    let lines = [line("a", 2, 100), line("b", 1, 100), line("c", 1, 50), line("d", 1, 50)];
    // With the sets the products come to 298.
    let ask = |delivery, smallest| {
        let priced = price(&lines, &sets, delivery, smallest);
        (priced.sets.len(), priced.products_total)
    };
    assert_eq!(ask(Some(0), 298), (2, 298));
    assert_eq!(ask(Some(0), 299), (0, 400));
    assert_eq!(ask(Some(1), 299), (2, 298));
    assert_eq!(ask(None, 299), (2, 298), "no method, no judgement");
    assert_eq!(ask(Some(0), 1_000), (0, 400));
    let none = price(&lines, &sets, Some(0), 299);
    assert_eq!(none.lines[0], [outside(2, 100)], "the line is whole again");
}

#[test]
fn the_dearest_cart_is_priced() {
    let sets = [set("s", 50, &[&["a"], &["b"]])];
    let half = MAX_CART_LINES / 2;
    let mut lines = vec![line("a", MAX_LINE_QUANTITY, MAX_PRICE); half];
    lines.extend(vec![line("b", MAX_LINE_QUANTITY, MAX_PRICE); half]);
    let listed = MAX_CART_LINES as i64 * MAX_LINE_QUANTITY * MAX_PRICE;
    let priced = price(&lines, &sets, Some(MAX_PRICE), 200);
    assert_eq!((priced.products_total, priced.taken_off), (listed / 2, listed / 2));
}
