//! The cursor trail a paged list carries in its URL so its Previous (or Newer) link can go back one page from any
//! page: the cursors of the pages before the asked one, oldest first, the first page's (which has none) left out.

/// `trail` as the query carries it: each cursor with `%` and `,` escaped, joined by `,`.
pub(crate) fn trail_text(trail: &[String]) -> String {
    trail.iter().map(|cursor| cursor.replace('%', "%25").replace(',', "%2C")).collect::<Vec<_>>().join(",")
}

/// The cursors [`trail_text`] carries; none for an empty text.
pub(crate) fn trail_of(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    text.split(',').map(|cursor| cursor.replace("%2C", ",").replace("%25", "%")).collect()
}
