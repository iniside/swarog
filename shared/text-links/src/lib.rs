//! Whether a customer's text holds a link or an internet address. It is read as a person sees it, so
//! characters that show nothing or look like others do not hide one. A missing space after a full stop
//! ("Polecam.Do tego") is common, so an ending that is also a word counts only where the rest of the
//! text makes it an address.

use unicode_normalization::UnicodeNormalization;

/// Endings that are no word: always an address.
const ENDINGS: &[&str] = &[
    "com", "net", "org", "edu", "gov", "biz", "pl", "eu", "de", "uk", "cz", "sk", "ua", "ru", "fr", "nl", "lt", "lv",
    "dk", "cn", "jp", "io", "ly", "gl", "gd", "cc", "xyz", "dev", "tk",
];

/// Endings that are also words: an address unless capitalised, as the first word of a sentence is.
const WORD_ENDINGS: &[&str] = &[
    "info", "shop", "store", "online", "site", "website", "app", "blog", "click", "club",
];

/// Endings that are mostly words: an address only with a path or a port after them.
const PATH_ENDINGS: &[&str] = &[
    "br", "to", "do", "me", "co", "be", "at", "it", "is", "in", "no", "by", "es", "us", "tv", "ai", "am", "as", "so",
    "gg", "ro", "se", "fi", "ch", "hu", "ee", "link", "email", "top", "pro", "live", "life", "space", "fun", "today",
    "world", "sale", "vip", "tech",
];

/// Names before the country of a size, as in "rozm.EU 42".
const SIZE_NAMES: &[&str] = &["r", "roz", "rozm", "rozmiar", "size"];

/// Shown as nothing, beside the characters `invisiblechars` tells: joiners, fillers, variation
/// selectors, tags, and combining marks left alone; and the spaces too thin to part two words.
pub fn unseen(c: char) -> bool {
    invisiblechars::is_invisible(c)
        || matches!(c, '\u{300}'..='\u{36f}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}'
            | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}' | '\u{2006}' | '\u{2008}'..='\u{200a}' | '\u{202f}'
            | '\u{20d0}'..='\u{20ff}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{ffa0}' | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

/// The character a reader takes `c` for.
fn seen_as(c: char) -> char {
    match c {
        '\u{b7}' | '\u{660}' | '\u{6d4}' | '\u{701}' | '\u{702}' | '\u{2022}' | '\u{2027}' | '\u{2219}'
        | '\u{22c5}' | '\u{3002}' | '\u{30fb}' => '.',
        '\u{2044}' | '\u{2215}' | '\u{29f8}' => '/',
        '\u{2236}' | '\u{a789}' | '\u{589}' => ':',
        'а' | 'α' => 'a',
        'с' | 'ϲ' => 'c',
        'ԁ' => 'd',
        'е' => 'e',
        'ɡ' => 'g',
        'і' | 'ι' | 'ı' => 'i',
        'ј' => 'j',
        'ӏ' => 'l',
        'м' => 'm',
        'п' => 'n',
        'о' | 'ο' => 'o',
        'р' | 'ρ' => 'p',
        'ѕ' => 's',
        'т' | 'τ' => 't',
        'υ' => 'u',
        'ԝ' => 'w',
        'х' | 'χ' => 'x',
        'у' => 'y',
        'А' | 'Α' => 'A',
        'С' => 'C',
        'Е' | 'Ε' => 'E',
        'І' | 'Ι' => 'I',
        'М' | 'Μ' => 'M',
        'Ν' => 'N',
        'О' | 'Ο' => 'O',
        'Р' | 'Ρ' => 'P',
        'Т' | 'Τ' => 'T',
        other => other,
    }
}

/// Whether a reader sees a link, a web address or an email address in `text`.
pub fn has_link(text: &str) -> bool {
    let seen: String = text
        .chars()
        .filter(|c| !unseen(*c))
        .nfkc()
        .filter(|c| !unseen(*c))
        .map(seen_as)
        .collect();
    let seen = ["[.]", "(.)", "{.}"].iter().fold(seen, |s, dot| s.replace(dot, "."));
    let seen: Vec<char> = seen.chars().collect();
    (0..seen.len()).any(|i| match seen[i] {
        ':' => scheme_at(&seen, i),
        '.' => host_at(&seen, i),
        '@' => mail_at(&seen, i),
        _ => false,
    })
}

fn scheme_at(text: &[char], colon: usize) -> bool {
    colon > 0
        && text[colon - 1].is_ascii_alphanumeric()
        && text[colon + 1..].starts_with(&['/', '/'])
        && text.get(colon + 3).is_some_and(|c| !c.is_whitespace())
}

/// Whether the `@` parts a mailbox from a host, whatever its ending.
fn mail_at(text: &[char], at: usize) -> bool {
    let len = text[at + 1..]
        .iter()
        .take_while(|c| in_label(**c) || **c == '.')
        .count();
    let host = &text[at + 1..][..len];
    at > 0
        && in_label(text[at - 1])
        && (1..len).any(|i| host[i] == '.' && host[i + 1..].iter().take_while(|c| c.is_alphabetic()).count() >= 2)
}

fn in_label(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_')
}

/// Whether the dot parts a name from what makes it an address.
fn host_at(text: &[char], dot: usize) -> bool {
    let start = text[..dot].iter().rposition(|c| !in_label(*c)).map_or(0, |i| i + 1);
    let (name, after) = (&text[start..dot], &text[dot + 1..]);
    if name.is_empty() || !after.first().is_some_and(|c| in_label(*c)) {
        return false;
    }
    let lower = |s: &[char]| s.iter().flat_map(|c| c.to_lowercase()).collect::<String>();
    if lower(name) == "www" || lower(&after[..after.len().min(4)]) == "xn--" {
        return true;
    }
    let len = after.iter().take_while(|c| c.is_alphabetic()).count();
    let (ending, rest) = after.split_at(len);
    if rest.first().is_some_and(|c| c.is_alphanumeric()) {
        return false;
    }
    let sized = !name.iter().any(|c| c.is_alphabetic()) || SIZE_NAMES.contains(&lower(name).as_str());
    if len == 2 && sized {
        return false;
    }
    let known = lower(ending);
    let is_one_of = |list: &[&str]| list.contains(&known.as_str());
    if is_one_of(ENDINGS) {
        return true;
    }
    let goes_on = match rest {
        ['/', c, ..] => c.is_alphanumeric(),
        [':', c, ..] => c.is_ascii_digit(),
        _ => false,
    };
    let capitalised = matches!(ending, [first, others @ ..]
        if first.is_uppercase() && others.iter().all(|c| c.is_lowercase()));
    (is_one_of(WORD_ENDINGS) && (goes_on || !capitalised)) || (is_one_of(PATH_ENDINGS) && goes_on)
}

#[cfg(test)]
mod tests;
