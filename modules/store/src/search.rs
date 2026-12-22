//! The words a listing is searched for: how a text is split and folded, how a word is matched, and
//! the closest words of the shop when nothing matched. Both sides of a comparison go through here.

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};

use opsapi::Error;
use storeapi::{MAX_QUERY_BYTES, MAX_QUERY_WORDS, MAX_SUGGESTION_CANDIDATES};
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

/// The longest word, in letters, a suggestion replaces or offers.
const LONGEST_SUGGESTED: usize = 40;

/// The words of a text as it spells them; any character that is no letter, digit or accent parts them.
fn spelled(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && !is_combining_mark(c))
        .filter(|w| !w.is_empty())
}

/// A word in lower case without accents, in Latin letters where they are only variants of one.
fn fold(word: &str) -> String {
    if word.is_ascii() {
        return word.to_ascii_lowercase();
    }
    let mut out = String::with_capacity(word.len());
    for c in word.nfkd().flat_map(char::to_lowercase) {
        match c {
            'ł' => out.push('l'),
            'đ' | 'ð' => out.push('d'),
            'ø' => out.push('o'),
            'ı' => out.push('i'),
            'ß' => out.push_str("ss"),
            'æ' => out.push_str("ae"),
            'œ' => out.push_str("oe"),
            'þ' => out.push_str("th"),
            c if c.is_alphanumeric() => out.push(c),
            _ => {}
        }
    }
    out
}

/// The different words of a query, folded: none for a blank one, and an empty set for one that has
/// characters but no word, which nothing matches.
pub(crate) fn parse(query: &str) -> Result<Option<BTreeSet<String>>, Error> {
    if query.len() > MAX_QUERY_BYTES {
        return Err(Error::invalid(format!("a query is at most {MAX_QUERY_BYTES} bytes")));
    }
    if query.trim().is_empty() {
        return Ok(None);
    }
    let words: Vec<String> = spelled(query).map(fold).filter(|w| !w.is_empty()).collect();
    if words.len() > MAX_QUERY_WORDS {
        return Err(Error::invalid(format!("a query is at most {MAX_QUERY_WORDS} words")));
    }
    Ok(Some(words.into_iter().collect()))
}

/// Which words of a query were found, a bit for each.
pub(crate) type Hits = u16;
const _: () = assert!(MAX_QUERY_WORDS <= Hits::BITS as usize);

/// The folded words looked for.
pub(crate) struct Needles<'q>(Vec<&'q str>);

impl<'q> Needles<'q> {
    pub(crate) fn new(words: &'q BTreeSet<String>) -> Needles<'q> {
        Needles(words.iter().map(String::as_str).collect())
    }

    /// The needles that start a word of `text`.
    pub(crate) fn hits(&self, text: &str) -> Hits {
        let mut hits = 0;
        for word in spelled(text) {
            let folded = (!word.is_ascii()).then(|| fold(word));
            for (n, needle) in self.0.iter().enumerate() {
                let starts = match &folded {
                    Some(folded) => folded.starts_with(needle),
                    None => word
                        .as_bytes()
                        .get(..needle.len())
                        .is_some_and(|start| start.eq_ignore_ascii_case(needle.as_bytes())),
                };
                hits |= Hits::from(starts) << n;
            }
        }
        hits
    }

    /// Whether `hits` has every needle; never when there is none to look for.
    pub(crate) fn all(&self, hits: Hits) -> bool {
        !self.0.is_empty() && hits.count_ones() as usize == self.0.len()
    }
}

struct Candidate {
    shown: String,
    letters: Vec<char>,
    families: usize,
    last_family: usize,
}

/// The words a suggestion may use, by their folded form.
#[derive(Default)]
pub(crate) struct Vocabulary(HashMap<String, Candidate>);

impl Vocabulary {
    /// Adds the words of a text of the family numbered `family`; families come one after another.
    pub(crate) fn add(&mut self, family: usize, text: &str) {
        for word in spelled(text) {
            let folded = fold(word);
            if let Some(known) = self.0.get_mut(&folded) {
                if known.last_family != family {
                    known.families += 1;
                    known.last_family = family;
                }
                continue;
            }
            let letters: Vec<char> = folded.chars().take(LONGEST_SUGGESTED + 1).collect();
            if self.0.len() < MAX_SUGGESTION_CANDIDATES && (1..=LONGEST_SUGGESTED).contains(&letters.len()) {
                let candidate = Candidate {
                    shown: word.to_lowercase(),
                    letters,
                    families: 1,
                    last_family: family,
                };
                self.0.insert(folded, candidate);
            }
        }
    }

    /// The word closest to `folded`, of those the one in the most families, then the first by letters.
    fn closest(&self, folded: &str) -> Option<&str> {
        let letters: Vec<char> = folded.chars().take(LONGEST_SUGGESTED + 1).collect();
        let most = match letters.len() {
            0..=2 => return None,
            3..=5 => 1,
            6..=LONGEST_SUGGESTED => 2,
            _ => return None,
        };
        self.0
            .iter()
            .filter_map(|(word, c)| Some(((distance(&letters, &c.letters, most)?, Reverse(c.families), word), c)))
            .min_by(|(a, _), (b, _)| a.cmp(b))
            .map(|(_, c)| c.shown.as_str())
    }

    /// The query with each word nothing starts with replaced by the closest one; none when a word has
    /// none close, when no word changed, or when the result could not be asked.
    pub(crate) fn suggest(&self, query: &str) -> Option<String> {
        let mut out: Vec<&str> = Vec::new();
        for word in spelled(query) {
            let folded = fold(word);
            if folded.is_empty() {
                continue;
            }
            let known = self.0.keys().any(|w| w.starts_with(&folded));
            out.push(if known { word } else { self.closest(&folded)? });
        }
        let suggestion = out.join(" ");
        let words = parse(&suggestion).ok()??;
        (parse(query).ok()?? != words).then_some(suggestion)
    }
}

/// How many letters to change, add, drop or swap with their neighbour to turn `a` into `b`, when that
/// is at most `most`. Only cells that near the diagonal are looked at.
fn distance(a: &[char], b: &[char], most: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > most {
        return None;
    }
    let over = most + 1;
    let mut before = vec![over; b.len() + 1];
    let mut above: Vec<usize> = (0..=b.len()).map(|j| j.min(over)).collect();
    for i in 1..=a.len() {
        let mut row = vec![over; b.len() + 1];
        if i <= most {
            row[0] = i;
        }
        for j in i.saturating_sub(most).max(1)..=(i + most).min(b.len()) {
            let same = a[i - 1] == b[j - 1];
            let mut cost = (above[j - 1] + usize::from(!same))
                .min(above[j] + 1)
                .min(row[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                cost = cost.min(before[j - 2] + 1);
            }
            row[j] = cost.min(over);
        }
        if row.iter().all(|cost| *cost > most) {
            return None;
        }
        before = std::mem::replace(&mut above, row);
    }
    Some(above[b.len()]).filter(|cost| *cost <= most)
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;
