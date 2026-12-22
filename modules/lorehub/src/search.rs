//! `lorehubapi::User::public_search`: the public repositories matching a query and a topic, the
//! latest push first.

use lorehubapi::{RepositoryPage, MAX_CURSOR_BYTES, MAX_QUERY_BYTES};
use opsapi::Error;

use crate::details::topic;
use crate::locks::{anonymous, page_limit};
use crate::service::{from_hex, internal, to_hex, MALFORMED_CURSOR};
use crate::store::{Search, SearchKey};
use crate::user::{without_pusher_ids, LorehubUser};

pub(crate) use lorehubapi::reasons::MALFORMED_QUERY;

/// The push time of a never pushed row in a cursor.
const NEVER: &str = "-";

/// A search page's cursor: empty starts at the first page; else `<pushed_us>.<id>` of the last
/// row of the previous page, [`NEVER`] for its time when it was never pushed.
fn after(cursor: &str) -> Result<Option<SearchKey>, Error> {
    if cursor.is_empty() {
        return Ok(None);
    }
    let malformed = || Error::invalid(MALFORMED_CURSOR);
    if cursor.len() > MAX_CURSOR_BYTES {
        return Err(malformed());
    }
    let (pushed_us, id) = cursor.split_once('.').ok_or_else(malformed)?;
    Ok(Some(SearchKey {
        pushed_us: match pushed_us {
            NEVER => None,
            us => Some(us.parse().map_err(|_| malformed())?),
        },
        id: from_hex(id).ok_or_else(malformed)?,
    }))
}

fn cursor_of(key: &SearchKey) -> String {
    let pushed_us = key.pushed_us.map_or_else(|| NEVER.to_string(), |us| us.to_string());
    format!("{pushed_us}.{}", to_hex(&key.id))
}

impl LorehubUser {
    pub(crate) async fn search_public(
        &self,
        query: String,
        topic_filter: String,
        cursor: String,
        limit: u32,
    ) -> Result<RepositoryPage, Error> {
        if query.len() > MAX_QUERY_BYTES || query.contains('\0') {
            return Err(Error::invalid(MALFORMED_QUERY));
        }
        let topic = if topic_filter.is_empty() {
            topic_filter
        } else {
            topic(&topic_filter)?
        };
        let after = after(&cursor)?;
        let limit = page_limit(limit)?;
        let Some(anonymous) = anonymous(self.public_client.as_ref()) else {
            return Ok(RepositoryPage::default());
        };
        let readable = self.readable_repositories(&anonymous).await?;
        if readable.as_ref().is_some_and(Vec::is_empty) {
            return Ok(RepositoryPage::default());
        }
        let search = Search {
            query: &query,
            topic: &topic,
            readable: readable.as_deref(),
        };
        let found = self.store.search(&search, after.as_ref(), limit + 1);
        let mut found = found.await.map_err(internal)?;
        let next = if found.len() as i64 > limit {
            found.truncate(limit as usize);
            found.last().map(|(key, _)| cursor_of(key)).unwrap_or_default()
        } else {
            String::new()
        };
        // An anonymous visitor holds nothing: no row names an action.
        let rows = found.into_iter().map(|(_, row)| (row, Vec::new())).collect();
        Ok(without_pusher_ids(self.shown(rows, next).await))
    }
}
