//! How the shop's mails write a text that comes from an operator or the ERP, and an amount.

/// Byte cap on a currency in a mail.
const MAX_CURRENCY_BYTES: usize = 128;

/// `text` on one line, with no character a reader cannot see, cut to `cap` bytes.
pub fn clean(text: &str, cap: usize) -> String {
    let seen: String = text
        .chars()
        .filter_map(|c| match c {
            c if c.is_control() || c.is_whitespace() => Some(' '),
            c if invisiblechars::is_invisible(c) => None,
            c => Some(c),
        })
        .collect();
    let line = seen.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.len() <= cap {
        return line;
    }
    let mut end = cap.saturating_sub('…'.len_utf8());
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", line[..end].trim_end())
}

/// How many digits of an amount follow the decimal mark: the ISO 4217 minor units the shop's pages use
/// (`UILayout/shop/src/lib/money.ts`).
pub fn minor_digits(currency: &str) -> u32 {
    match currency {
        "BIF" | "CLP" | "DJF" | "GNF" | "ISK" | "JPY" | "KMF" | "KRW" | "PYG" | "RWF" | "UGX" | "UYI" | "VND"
        | "VUV" | "XAF" | "XOF" | "XPF" => 0,
        "BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => 3,
        "CLF" | "UYW" => 4,
        _ => 2,
    }
}

/// An amount in minor units of `currency`, with a decimal comma in Polish.
pub fn money(minor: i128, currency: &str, polish: bool) -> String {
    let digits = minor_digits(currency);
    let unit = 10u128.pow(digits);
    let sign = if minor < 0 { "-" } else { "" };
    let abs = minor.unsigned_abs();
    let currency = clean(currency, MAX_CURRENCY_BYTES);
    if digits == 0 {
        return format!("{sign}{abs} {currency}");
    }
    let mark = if polish { ',' } else { '.' };
    let width = digits as usize;
    format!("{sign}{}{mark}{:0width$} {currency}", abs / unit, abs % unit)
}

#[cfg(test)]
mod tests;
