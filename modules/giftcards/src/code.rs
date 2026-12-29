//! The code that opens a card nobody has yet: random, read by people, and kept only as its digest.

use rand::Rng as _;
use sha2::{Digest as _, Sha256};

/// Letters and digits that are not mistaken for one another: none of 0, O, 1, I, L, Z, S, G, B and U is among
/// them.
const ALPHABET: &[u8; 26] = b"23456789ACDEFHJKMNPQRTVWXY";
/// Over 112 bits.
const LETTERS: usize = 24;
const GROUP: usize = 4;

/// A new code. It is told once, in a mail or to the operator, and never logged: `Debug` leaves it out.
#[derive(Clone, PartialEq, Eq)]
pub struct Code(String);

impl Code {
    pub(crate) fn random() -> Code {
        let mut rng = rand::rngs::OsRng;
        Code(
            (0..LETTERS)
                .map(|_| char::from(ALPHABET[rng.gen_range(0..ALPHABET.len())]))
                .collect(),
        )
    }

    /// As people read it, in groups with dashes between them.
    pub fn text(&self) -> String {
        let letters: Vec<char> = self.0.chars().collect();
        let groups: Vec<String> = letters.chunks(GROUP).map(|group| group.iter().collect()).collect();
        groups.join("-")
    }

    pub(crate) fn digest(&self) -> Vec<u8> {
        Sha256::digest(self.0.as_bytes()).to_vec()
    }

    /// The code in what a person typed, whatever its case, spaces and dashes; `None` when it cannot be one.
    pub(crate) fn typed(text: &str) -> Option<Code> {
        let letters: String = text
            .chars()
            .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '\u{2010}'..='\u{2015}' | '\u{2212}'))
            .map(|c| c.to_ascii_uppercase())
            .collect();
        let whole = letters.len() == LETTERS && letters.bytes().all(|b| ALPHABET.contains(&b));
        whole.then_some(Code(letters))
    }
}

impl std::fmt::Debug for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Code(..)")
    }
}

#[cfg(test)]
#[path = "code_tests.rs"]
mod tests;
