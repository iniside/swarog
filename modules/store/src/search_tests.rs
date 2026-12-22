use std::time::Instant;

use super::*;

fn folded(text: &str) -> Vec<String> {
    spelled(text).map(fold).collect()
}

#[test]
fn letters_lose_their_case_and_accents_on_both_sides() {
    for (text, want) in [
        ("Zażółć GĘŚLĄ jaźń", "zazolc gesla jazn"),
        ("Łódź ŁYŻKA", "lodz lyzka"),
        ("Crème Brûlée", "creme brulee"),
        ("Straße STRASSE", "strasse strasse"),
        ("Ærø İstanbul ılık", "aero istanbul ilik"),
        ("no\u{301}z\u{307}", "noz"),
        ("\u{ff2e}oz m²", "noz m2"),
        ("ΝΆΞΟΣ", "ναξοσ"),
    ] {
        assert_eq!(folded(text).join(" "), want, "{text}");
        let words = parse(text).unwrap().unwrap();
        let needles = Needles::new(&words);
        assert!(needles.all(needles.hits(text)), "{text} finds itself");
        assert!(needles.all(needles.hits(want)), "{want} is found by {text}");
    }
}

#[test]
fn a_word_is_found_by_its_start_and_never_by_a_pattern() {
    let found = |query: &str, text: &str| {
        let words = parse(query).unwrap().unwrap();
        let needles = Needles::new(&words);
        needles.all(needles.hits(text))
    };
    assert!(found("de kro", "Deska do krojenia"));
    assert!(!found("eska", "Deska do krojenia"), "not from the middle");
    assert!(!found("deskaa", "Deska do krojenia"));
    assert!(found("8.5", "Nóż 8,5 cm"));
    assert!(found("Deska (duża)", "duża deska"), "order and brackets do not matter");
    for pattern in [
        "%",
        "_",
        "*",
        ".*",
        "\\",
        "^$",
        "' OR 1=1 --",
        "d%a",
        "d_ska",
        "d.ska",
        "[a-z]+ka",
        "\0",
    ] {
        assert!(!found(pattern, "Deska do krojenia"), "{pattern}");
    }
    assert!(found("100%", "100 % bawełny"));
    assert!(
        found("deska%", "Deska do krojenia"),
        "a sign after a word parts nothing off"
    );
}

#[test]
fn a_query_outside_its_caps_is_refused() {
    let words = |n: usize| vec!["a"; n].join(" ");
    assert!(parse(&words(MAX_QUERY_WORDS)).is_ok());
    assert!(parse(&words(MAX_QUERY_WORDS + 1)).is_err());
    assert!(parse(&"a".repeat(MAX_QUERY_BYTES)).is_ok());
    assert!(parse(&"a".repeat(MAX_QUERY_BYTES + 1)).is_err());
    assert!(
        parse(&"ł".repeat(MAX_QUERY_BYTES / 2 + 1)).is_err(),
        "bytes, not letters"
    );
    assert_eq!(parse(" \t ").unwrap(), None);
    assert_eq!(parse("%%").unwrap(), Some(BTreeSet::new()));
    assert_eq!(parse("Nóż dąb").unwrap(), parse(" DAB, noz noz").unwrap());
}

#[test]
fn distances_are_those_of_one_letter_steps() {
    let of = |a: &str, b: &str, most| {
        let letters = |s: &str| s.chars().collect::<Vec<char>>();
        let there = distance(&letters(a), &letters(b), most);
        assert_eq!(there, distance(&letters(b), &letters(a), most), "{a} {b}");
        there
    };
    assert_eq!(of("deska", "deska", 1), Some(0));
    assert_eq!(of("deska", "daska", 1), Some(1));
    assert_eq!(of("deska", "deskaa", 1), Some(1));
    assert_eq!(of("deska", "eska", 1), Some(1));
    assert_eq!(of("deska", "dseka", 1), Some(1), "two neighbours swapped");
    assert_eq!(of("deska", "daski", 1), None);
    assert_eq!(of("deska", "daski", 2), Some(2));
    assert_eq!(of("santoku", "nakiri", 2), None);
}

#[test]
fn a_suggestion_takes_the_closest_word_then_the_commonest() {
    let mut words = Vocabulary::default();
    for (n, text) in ["Nóż Santoku", "Deska dębowa", "Taska", "Taska Santoku"]
        .into_iter()
        .enumerate()
    {
        words.add(n, text);
    }
    let suggest = |query: &str| words.suggest(query);
    assert_eq!(suggest("santokku").as_deref(), Some("santoku"));
    assert_eq!(
        suggest("Nóż santokku").as_deref(),
        Some("Nóż santoku"),
        "a good word stays as typed"
    );
    assert_eq!(suggest("debowq").as_deref(), Some("dębowa"), "in the shop's spelling");
    assert_eq!(
        suggest("daska").as_deref(),
        Some("taska"),
        "two families have it, one has deska"
    );
    for none in ["santoku", "SANTOKU", "san", "ab", "zzzzzz", "santokku zzzzzz", "%", ""] {
        assert_eq!(suggest(none), None, "{none:?}");
    }
}

#[test]
fn a_hostile_query_costs_a_bounded_time() {
    let mut words = Vocabulary::default();
    for n in 0..MAX_SUGGESTION_CANDIDATES + 5_000 {
        words.add(n, &format!("aaaaaaaaaaaaaa{n:05}"));
    }
    assert_eq!(words.0.len(), MAX_SUGGESTION_CANDIDATES);
    words.add(0, &"a".repeat(MAX_QUERY_BYTES));
    assert!(words.0.keys().all(|w| w.len() <= LONGEST_SUGGESTED));
    let query = ["aaaaaaaaaaaaaaxxxxx"; MAX_QUERY_WORDS].join(" ");
    let start = Instant::now();
    assert_eq!(words.suggest(&query), None);
    println!("the worst suggestion took {:?}", start.elapsed());
    assert_eq!(words.suggest(&"a".repeat(MAX_QUERY_BYTES)), None);
}
