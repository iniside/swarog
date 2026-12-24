//! The Polish VAT number (NIP) of a company.

const DIGITS: usize = 10;
const WEIGHTS: [u32; DIGITS - 1] = [6, 5, 7, 2, 3, 4, 5, 6, 7];

/// The check digit of the nine digits before it; `None` when no number starts with them.
pub(crate) fn check_digit(nine: &[u32]) -> Option<u32> {
    if nine.iter().all(|digit| *digit == 0) {
        return None;
    }
    let sum: u32 = WEIGHTS.iter().zip(nine).map(|(weight, digit)| weight * digit).sum();
    Some(sum % 11).filter(|digit| *digit < 10)
}

/// The ten digits of the number, without the spaces and dashes it was written with; `None` for a text that is
/// no NIP.
pub(crate) fn parse(text: &str) -> Option<String> {
    let mut digits = Vec::with_capacity(DIGITS);
    for c in text.chars().filter(|c| !c.is_whitespace() && *c != '-') {
        if digits.len() == DIGITS || !c.is_ascii_digit() {
            return None;
        }
        digits.push(c.to_digit(10)?);
    }
    let (last, nine) = digits.split_last()?;
    if nine.len() != WEIGHTS.len() || check_digit(nine) != Some(*last) {
        return None;
    }
    Some(digits.iter().filter_map(|digit| char::from_digit(*digit, 10)).collect())
}

#[cfg(test)]
#[path = "tax_number_tests.rs"]
mod tests;
