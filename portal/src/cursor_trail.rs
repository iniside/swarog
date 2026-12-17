//! The cursor trail a paged list carries in its URL so its Previous (or Newer) link can go back one page from any
//! page: the cursors of the pages before the asked one, oldest first, the first page's (which has none) left out.
//! The trail keeps only the last [`MAX_TRAIL`] cursors; past them, going back reaches the first page.

/// The most cursors a trail carries, the newest kept. A cursor costs about 67-131 bytes of URL (a hex revision
/// signature, or a merge request cursor), so 50 keeps the trail near 7 KB at most: far below the 65,534 bytes the
/// http crate takes in a URI, and under the 8 KB request line common proxies allow. Paging back more than 50 pages
/// from a deep page lands on the first page.
pub(crate) const MAX_TRAIL: usize = 50;

/// The last [`MAX_TRAIL`] cursors of `trail`.
fn bounded(trail: &[String]) -> &[String] {
    &trail[trail.len().saturating_sub(MAX_TRAIL)..]
}

/// `trail` as the query carries it: its last [`MAX_TRAIL`] cursors, each with `%` and `,` escaped, joined by `,`.
pub(crate) fn trail_text(trail: &[String]) -> String {
    bounded(trail)
        .iter()
        .map(|cursor| cursor.replace('%', "%25").replace(',', "%2C"))
        .collect::<Vec<_>>()
        .join(",")
}

/// The cursors [`trail_text`] carries, the last [`MAX_TRAIL`] of a longer (typed) one; none for an empty text.
pub(crate) fn trail_of(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let trail: Vec<String> = text
        .split(',')
        .map(|cursor| cursor.replace("%2C", ",").replace("%25", "%"))
        .collect();
    bounded(&trail).to_vec()
}
