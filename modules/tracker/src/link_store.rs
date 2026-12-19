//! The comment and link rows, one statement per function on the pgpipe handle; the writes are the
//! functions of `link_schema.rs`. Every item, project and user id is a canonical uuid.

use pgpipe::tokio_postgres::types::Type;
use pgpipe::{Error, Pipe};

use trackerapi::MAX_SHOWN;

/// The projects a caller reads beyond the public ones: every one with `all`, else `readable`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Scope {
    pub(crate) all: bool,
    pub(crate) readable: Vec<String>,
}

/// The item keys a text names, as project keys and numbers, and the scope its links are kept to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Mentions {
    pub(crate) keys: Vec<String>,
    pub(crate) ns: Vec<i64>,
    pub(crate) scope: Scope,
}

/// The users of a comment or link write; an empty `on_behalf_of` is none.
pub(crate) struct Writer<'a> {
    pub(crate) actor: &'a str,
    pub(crate) on_behalf_of: &'a str,
    pub(crate) model: &'a str,
}

/// What a comment, link, unlink or decision write answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LinkWritten {
    /// The comment's or decision's id (empty for a link) and the write's time (empty for an unlink).
    Done {
        id: String,
        at: String,
    },
    /// A user of the write is deleted.
    Purged(String),
    /// The from item is gone.
    Gone,
    /// The item linked to is gone.
    GoneTo,
    /// The link is there already.
    Exists,
    /// No such link to remove.
    NoLink,
    Unexpected(String),
}

pub(crate) fn link_written(
    status: &str,
    detail: Option<String>,
    id: Option<String>,
    at: Option<String>,
) -> LinkWritten {
    match status {
        "ok" => LinkWritten::Done {
            id: id.unwrap_or_default(),
            at: at.unwrap_or_default(),
        },
        "purged" => LinkWritten::Purged(detail.unwrap_or_default()),
        "gone" => LinkWritten::Gone,
        "gone-to" => LinkWritten::GoneTo,
        "exists" => LinkWritten::Exists,
        "no-link" => LinkWritten::NoLink,
        other => LinkWritten::Unexpected(other.to_string()),
    }
}

/// Adds the comment and its mentions in `tracker.add_comment`'s one transaction.
pub(crate) async fn add_comment(
    pipe: &Pipe,
    item: &str,
    project: &str,
    body: &str,
    by: &Writer<'_>,
    mentions: &Mentions,
) -> Result<LinkWritten, Error> {
    let sql =
        "SELECT out_status, out_detail, out_id, out_at FROM tracker.add_comment($1::uuid, $2::uuid, $3, $4::uuid, \
               NULLIF($5, '')::uuid, $6, $7::text[], $8::bigint[], $9, $10::text[]::uuid[])";
    let row = pipe
        .query_one(
            sql,
            &[
                (&item, Type::TEXT),
                (&project, Type::TEXT),
                (&body, Type::TEXT),
                (&by.actor, Type::TEXT),
                (&by.on_behalf_of, Type::TEXT),
                (&by.model, Type::TEXT),
                (&mentions.keys, Type::TEXT_ARRAY),
                (&mentions.ns, Type::INT8_ARRAY),
                (&mentions.scope.all, Type::BOOL),
                (&mentions.scope.readable, Type::TEXT_ARRAY),
            ],
        )
        .await?;
    let status: String = row.get(0);
    Ok(link_written(&status, row.get(1), row.get(2), row.get(3)))
}

/// A manual link of `item` in `tracker.add_link`'s one transaction; `to_project` is the project of an
/// item `to`, empty for an external value.
pub(crate) async fn add_link(
    pipe: &Pipe,
    item: &str,
    project: &str,
    edge: (&str, &str, &str),
    to_project: &str,
    by: &Writer<'_>,
) -> Result<LinkWritten, Error> {
    let (kind, to_kind, to) = edge;
    let sql = "SELECT out_status, out_detail, out_at FROM tracker.add_link($1::uuid, $2::uuid, $3, $4, $5, \
               NULLIF($6, '')::uuid, $7::uuid, NULLIF($8, '')::uuid, $9)";
    let row = pipe
        .query_one(
            sql,
            &[
                (&item, Type::TEXT),
                (&project, Type::TEXT),
                (&kind, Type::TEXT),
                (&to_kind, Type::TEXT),
                (&to, Type::TEXT),
                (&to_project, Type::TEXT),
                (&by.actor, Type::TEXT),
                (&by.on_behalf_of, Type::TEXT),
                (&by.model, Type::TEXT),
            ],
        )
        .await?;
    let status: String = row.get(0);
    Ok(link_written(&status, row.get(1), None, row.get(2)))
}

/// Removes a link of `item`, whatever wrote it, in `tracker.remove_link`'s one transaction.
pub(crate) async fn remove_link(
    pipe: &Pipe,
    item: &str,
    project: &str,
    edge: (&str, &str, &str),
    by: &Writer<'_>,
) -> Result<LinkWritten, Error> {
    let (kind, to_kind, to) = edge;
    let sql = "SELECT out_status, out_detail FROM tracker.remove_link($1::uuid, $2::uuid, $3, $4, $5, $6::uuid, \
               NULLIF($7, '')::uuid, $8)";
    let row = pipe
        .query_one(
            sql,
            &[
                (&item, Type::TEXT),
                (&project, Type::TEXT),
                (&kind, Type::TEXT),
                (&to_kind, Type::TEXT),
                (&to, Type::TEXT),
                (&by.actor, Type::TEXT),
                (&by.on_behalf_of, Type::TEXT),
                (&by.model, Type::TEXT),
            ],
        )
        .await?;
    let status: String = row.get(0);
    Ok(link_written(&status, row.get(1), None, None))
}

/// A comment row with its users as ids, `None` for none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CommentRow {
    pub(crate) id: String,
    pub(crate) author: Option<String>,
    pub(crate) on_behalf_of: Option<String>,
    pub(crate) on_behalf_of_deleted: bool,
    pub(crate) model: String,
    pub(crate) body: String,
    pub(crate) created_at: String,
    pub(crate) created_at_us: i64,
}

/// A link row as `get` shows it: both ends as keys or values, its users as ids.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinkRow {
    pub(crate) id: String,
    pub(crate) from: String,
    pub(crate) kind: String,
    pub(crate) to_kind: String,
    pub(crate) to: String,
    pub(crate) source: String,
    pub(crate) source_ref: String,
    pub(crate) created_by: Option<String>,
    pub(crate) on_behalf_of: Option<String>,
    pub(crate) on_behalf_of_deleted: bool,
    pub(crate) model: String,
    pub(crate) created_at: String,
    pub(crate) created_at_us: i64,
}

/// [`MAX_SHOWN`] and one more, to tell whether more exist.
const SHOWN_LIMIT: i64 = MAX_SHOWN as i64 + 1;

/// Up to `limit` comments of `item` strictly older than `before`, newest first (caller reverses if needed).
pub(crate) async fn comments_page(
    pipe: &Pipe,
    item: &str,
    before: Option<(i64, &str)>,
    limit: i64,
) -> Result<Vec<CommentRow>, Error> {
    let (has_cursor, before_us, before_id) = match before {
        Some((us, id)) => (true, us, id),
        None => (false, 0, ""),
    };
    let sql = "SELECT id::text, author::text, on_behalf_of::text, on_behalf_of_deleted, model, body, \
               tracker.utc_text(created_at), (extract(epoch from created_at) * 1000000)::bigint \
               FROM tracker.comments WHERE item_id = $1::uuid \
                 AND ($2 = false OR (created_at, id) < ('1970-01-01T00:00:00Z'::timestamptz + ($3::bigint * interval '1 microsecond'), NULLIF($4, '')::uuid)) \
               ORDER BY created_at DESC, id DESC LIMIT $5";
    let rows = pipe
        .query(
            sql,
            &[
                (&item, Type::TEXT),
                (&has_cursor, Type::BOOL),
                (&before_us, Type::INT8),
                (&before_id, Type::TEXT),
                (&limit, Type::INT8),
            ],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|row| CommentRow {
            id: row.get(0),
            author: row.get(1),
            on_behalf_of: row.get(2),
            on_behalf_of_deleted: row.get(3),
            model: row.get(4),
            body: row.get(5),
            created_at: row.get(6),
            created_at_us: row.get(7),
        })
        .collect())
}

/// The newest [`MAX_SHOWN`] comments of `item`, oldest first, and whether older ones exist.
pub(crate) async fn comments(pipe: &Pipe, item: &str) -> Result<(Vec<CommentRow>, bool), Error> {
    let mut comments = comments_page(pipe, item, None, SHOWN_LIMIT).await?;
    let more = comments.len() > MAX_SHOWN;
    comments.truncate(MAX_SHOWN);
    comments.reverse();
    Ok((comments, more))
}

/// Up to `limit` links of `item` keyed `key`, both ways, whose other end `scope` reads, strictly after `after`, oldest first.
pub(crate) async fn links_page(
    pipe: &Pipe,
    item: &str,
    key: &str,
    scope: &Scope,
    after: Option<(i64, &str)>,
    limit: i64,
) -> Result<Vec<LinkRow>, Error> {
    let (has_cursor, after_us, after_id) = match after {
        Some((us, id)) => (true, us, id),
        None => (false, 0, ""),
    };
    let sql = "SELECT id::text, from_key, kind, to_kind, to_key, source, coalesce(source_ref, ''), created_by::text, \
               on_behalf_of::text, on_behalf_of_deleted, model, tracker.utc_text(created_at), \
               (extract(epoch from created_at) * 1000000)::bigint FROM ( \
                 SELECT l.id, $2::text AS from_key, l.kind, l.to_kind, \
                        CASE l.to_kind WHEN 'item' THEN tp.key || '-' || ti.n WHEN 'document' THEN td.slug \
                             ELSE l.to_id END AS to_key, \
                        l.source, l.source_ref, l.created_by, l.on_behalf_of, l.on_behalf_of_deleted, l.model, l.created_at \
                 FROM tracker.links l \
                 LEFT JOIN tracker.items ti ON ti.id = CASE WHEN l.to_kind = 'item' THEN l.to_id::uuid END \
                 LEFT JOIN tracker.documents td ON td.id = CASE WHEN l.to_kind = 'document' THEN l.to_id::uuid END \
                 LEFT JOIN tracker.projects tp ON tp.id = coalesce(ti.project_id, td.project_id) \
                 WHERE l.from_kind = 'item' AND l.from_id = $1 AND l.kind <> 'milestone' \
                   AND (l.to_kind NOT IN ('item', 'document') OR (tp.id IS NOT NULL \
                        AND tracker.project_readable(tp.granted, tp.public, tp.id, $3, $4::text[]::uuid[]))) \
                 UNION ALL \
                 SELECT l.id, CASE l.from_kind WHEN 'item' THEN fp.key || '-' || fi.n ELSE fd.slug END, \
                        l.kind, l.to_kind, $2::text, \
                        l.source, l.source_ref, l.created_by, l.on_behalf_of, l.on_behalf_of_deleted, l.model, l.created_at \
                 FROM tracker.links l \
                 LEFT JOIN tracker.items fi ON fi.id = CASE WHEN l.from_kind = 'item' THEN l.from_id::uuid END \
                 LEFT JOIN tracker.documents fd ON fd.id = CASE WHEN l.from_kind = 'document' THEN l.from_id::uuid END \
                 JOIN tracker.projects fp ON fp.id = coalesce(fi.project_id, fd.project_id) \
                 WHERE l.to_kind = 'item' AND l.to_id = $1 AND l.from_kind IN ('item', 'document') \
                   AND tracker.project_readable(fp.granted, fp.public, fp.id, $3, $4::text[]::uuid[]) \
               ) shown \
               WHERE ($6 = false OR (created_at, id) > ('1970-01-01T00:00:00Z'::timestamptz + ($7::bigint * interval '1 microsecond'), NULLIF($8, '')::uuid)) \
               ORDER BY created_at, id LIMIT $5";
    let rows = pipe
        .query(
            sql,
            &[
                (&item, Type::TEXT),
                (&key, Type::TEXT),
                (&scope.all, Type::BOOL),
                (&scope.readable, Type::TEXT_ARRAY),
                (&limit, Type::INT8),
                (&has_cursor, Type::BOOL),
                (&after_us, Type::INT8),
                (&after_id, Type::TEXT),
            ],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|row| LinkRow {
            id: row.get(0),
            from: row.get(1),
            kind: row.get(2),
            to_kind: row.get(3),
            to: row.get(4),
            source: row.get(5),
            source_ref: row.get(6),
            created_by: row.get(7),
            on_behalf_of: row.get(8),
            on_behalf_of_deleted: row.get(9),
            model: row.get(10),
            created_at: row.get(11),
            created_at_us: row.get(12),
        })
        .collect())
}

/// The links of the item `item` keyed `key`, both ways, whose other end `scope` reads, oldest first, at
/// most [`MAX_SHOWN`], and whether more such exist. A link to an external value is always shown; an item end
/// shows as its key, a document end as its slug, read through its project as an item end is.
pub(crate) async fn links(pipe: &Pipe, item: &str, key: &str, scope: &Scope) -> Result<(Vec<LinkRow>, bool), Error> {
    let mut links = links_page(pipe, item, key, scope, None, SHOWN_LIMIT).await?;
    let more = links.len() > MAX_SHOWN;
    links.truncate(MAX_SHOWN);
    Ok((links, more))
}
