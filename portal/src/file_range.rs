//! The conditions and the range a request for a file's bytes carries (RFC 9110), against its strong ETag and size.

use std::ops::Range;

use axum::http::{header, HeaderMap};

/// What of the file a `GET` is answered with.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Asked {
    Whole,
    Part(Range<u64>),
    /// The range starts past the end: 416.
    PastEnd,
}

/// Whether `If-None-Match` names `etag`, weakly compared: the client holds these bytes.
pub(crate) fn not_modified(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|line| line.to_str().ok())
        .flat_map(|line| line.split(','))
        .map(str::trim)
        .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag)
}

/// The one range `headers` ask for. Several ranges, a range that does not parse, an `If-Range` other than `etag` (a
/// date and a weak tag included) and any range of an empty file ask for the whole file.
pub(crate) fn asked(headers: &HeaderMap, etag: &str, size: u64) -> Asked {
    let mut lines = headers.get_all(header::RANGE).iter();
    let (Some(line), None) = (lines.next(), lines.next()) else {
        return Asked::Whole;
    };
    if size == 0 || headers.get(header::IF_RANGE).is_some_and(|tag| tag != etag) {
        return Asked::Whole;
    }
    line.to_str()
        .ok()
        .and_then(|line| range(line, size))
        .unwrap_or(Asked::Whole)
}

/// `line` as one range of a file of `size` bytes; none when it is not one.
fn range(line: &str, size: u64) -> Option<Asked> {
    let (unit, range) = line.split_once('=')?;
    if !unit.trim().eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (first, last) = range.trim().split_once('-')?;
    if first.is_empty() {
        return Some(match number(last)? {
            0 => Asked::PastEnd,
            length => Asked::Part(size - length.min(size)..size),
        });
    }
    let start = number(first)?;
    let end = match last {
        "" => size,
        last => {
            let last = number(last)?;
            if last < start {
                return None;
            }
            last.saturating_add(1).min(size)
        }
    };
    Some(if start < size {
        Asked::Part(start..end)
    } else {
        Asked::PastEnd
    })
}

/// A decimal number, one too large for a `u64` as the largest.
fn number(digits: &str) -> Option<u64> {
    let ok = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    ok.then(|| digits.parse().unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAG: &str = "\"ab\"";

    fn headers(pairs: &[(header::HeaderName, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.append(name, value.parse().unwrap());
        }
        headers
    }

    #[test]
    fn one_range_is_cut_to_the_file_and_never_overflows() {
        let cases = [
            ("bytes=0-0", Asked::Part(0..1)),
            ("bytes=2-5", Asked::Part(2..6)),
            ("Bytes=2-", Asked::Part(2..10)),
            ("bytes=2-99999999999999999999999", Asked::Part(2..10)),
            ("bytes=2-18446744073709551615", Asked::Part(2..10)),
            ("bytes=-3", Asked::Part(7..10)),
            ("bytes=-99999999999999999999999", Asked::Part(0..10)),
            ("bytes=9-", Asked::Part(9..10)),
            ("bytes=10-", Asked::PastEnd),
            ("bytes=99999999999999999999999-", Asked::PastEnd),
            ("bytes=-0", Asked::PastEnd),
            ("bytes=5-2", Asked::Whole),
            ("bytes=0-1,3-4", Asked::Whole),
            ("bytes=-", Asked::Whole),
            ("bytes=+1-2", Asked::Whole),
            ("bytes=a-", Asked::Whole),
            ("items=0-1", Asked::Whole),
            ("bytes", Asked::Whole),
        ];
        for (line, answer) in cases {
            assert_eq!(asked(&headers(&[(header::RANGE, line)]), TAG, 10), answer, "{line}");
        }
        let line = headers(&[(header::RANGE, "bytes=0-")]);
        assert_eq!(asked(&line, TAG, 0), Asked::Whole, "an empty file has no range");
        assert_eq!(asked(&line, TAG, u64::MAX), Asked::Part(0..u64::MAX));
        let twice = headers(&[(header::RANGE, "bytes=0-1"), (header::RANGE, "bytes=3-4")]);
        assert_eq!(asked(&twice, TAG, 10), Asked::Whole);
    }

    #[test]
    fn if_range_takes_the_strong_tag_alone() {
        let with = |tag| {
            asked(
                &headers(&[(header::RANGE, "bytes=1-2"), (header::IF_RANGE, tag)]),
                TAG,
                10,
            )
        };
        assert_eq!(with(TAG), Asked::Part(1..3));
        for other in ["W/\"ab\"", "\"cd\"", "ab", "Tue, 22 Dec 2026 07:00:00 GMT"] {
            assert_eq!(with(other), Asked::Whole, "{other}");
        }
    }

    #[test]
    fn if_none_match_takes_a_list_a_weak_tag_and_a_star() {
        for (line, held) in [
            (TAG, true),
            ("W/\"ab\"", true),
            ("\"x\", \"ab\"", true),
            ("*", true),
            ("\"x\"", false),
            ("ab", false),
        ] {
            assert_eq!(
                not_modified(&headers(&[(header::IF_NONE_MATCH, line)]), TAG),
                held,
                "{line}"
            );
        }
        assert!(!not_modified(&HeaderMap::new(), TAG));
    }
}
