//! The item list's URL: the filter, columns and saved view it carries, the links built from them and the table's
//! columns.

/// A column of the list table the viewer can choose; Key and Title always show.
pub(crate) struct Column {
    /// The `trackerapi::SUMMARY_FIELDS` name, also the value of `cols`.
    pub(crate) field: &'static str,
    pub(crate) label: &'static str,
    in_default: bool,
}

const fn column(field: &'static str, label: &'static str, in_default: bool) -> Column {
    Column {
        field,
        label,
        in_default,
    }
}

/// The choosable columns, in the fixed order the table draws them.
pub(crate) const COLUMNS: [Column; 12] = [
    column("item_type", "Type", true),
    column("priority", "Priority", true),
    column("flags", "Flags", true),
    column("area", "Area", true),
    column("state", "State", true),
    column("milestone", "Milestone", true),
    column("plan", "Plan", false),
    column("owner", "Owner", true),
    column("delegate", "Delegate", true),
    column("claimed_for", "Claimed for", false),
    column("created_at", "Created", false),
    column("updated_at", "Updated", true),
];

/// The columns `names` chooses, in [`COLUMNS`] order; a name that is no column is dropped.
pub(crate) fn columns_of<S: AsRef<str>>(names: &[S]) -> Vec<&'static str> {
    COLUMNS
        .iter()
        .map(|c| c.field)
        .filter(|field| names.iter().any(|name| name.as_ref() == *field))
        .collect()
}

fn default_columns() -> Vec<&'static str> {
    COLUMNS.iter().filter(|c| c.in_default).map(|c| c.field).collect()
}

/// What the list's query string says.
#[derive(Clone, Debug, Default)]
pub(crate) struct ListRequest {
    /// `None` when the URL has no `q` at all.
    pub(crate) q: Option<String>,
    pub(crate) cursor: String,
    pub(crate) trail: String,
    /// The chosen columns; `None` when the URL has no `cols`, which shows the default set.
    pub(crate) cols: Option<Vec<&'static str>>,
    /// The saved view the URL names as open.
    pub(crate) view: Option<String>,
    /// The dialog asked for (`?confirm=`).
    pub(crate) confirm: Option<String>,
    /// The view whose rename form is asked for.
    pub(crate) rename: Option<String>,
}

impl ListRequest {
    /// Reads a raw query string. `cols` may repeat (the column chooser's form) or hold a comma-separated list; of any
    /// other key the first value counts.
    pub(crate) fn parse(raw: &str) -> Self {
        let mut request = ListRequest::default();
        let mut names: Option<Vec<String>> = None;
        let mut cursor = None;
        let mut trail = None;
        for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
            let value = value.into_owned();
            let slot = match &*key {
                "q" => &mut request.q,
                "cursor" => &mut cursor,
                "trail" => &mut trail,
                "view" => &mut request.view,
                "confirm" => &mut request.confirm,
                "rename" => &mut request.rename,
                "cols" => {
                    names
                        .get_or_insert_with(Vec::new)
                        .extend(value.split(',').map(str::to_string));
                    continue;
                }
                _ => continue,
            };
            slot.get_or_insert(value);
        }
        request.cursor = cursor.unwrap_or_default();
        request.trail = trail.unwrap_or_default();
        request.cols = names.map(|names| columns_of(&names));
        request.view = request.view.filter(|view| !view.is_empty());
        request
    }

    /// The columns the table shows.
    pub(crate) fn shown_columns(&self) -> Vec<&'static str> {
        self.cols.clone().unwrap_or_else(default_columns)
    }

    /// The columns are the default set, however the URL says so.
    pub(crate) fn has_default_columns(&self) -> bool {
        self.shown_columns() == default_columns()
    }
}

/// Where the list's own links point: its path and the parameters every link keeps.
#[derive(Clone, Copy)]
pub(crate) struct Links<'a> {
    pub(crate) base: &'a str,
    /// The `cols` value, comma-separated; `None` for the default columns.
    pub(crate) cols: Option<&'a str>,
    pub(crate) view: Option<&'a str>,
}

/// The list URL; `q` is `None` while the URL has no filter of its own, else it is written even when empty.
pub(crate) fn items_href(links: Links<'_>, q: Option<&str>, cursor: &str, trail: &[String]) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    if let Some(q) = q {
        query.append_pair("q", q.trim());
    }
    if let Some(cols) = links.cols {
        query.append_pair("cols", cols);
    }
    if let Some(view) = links.view {
        query.append_pair("view", view);
    }
    if !cursor.is_empty() {
        query.append_pair("cursor", cursor);
    }
    if !trail.is_empty() {
        query.append_pair("trail", &crate::cursor_trail::trail_text(trail));
    }
    let query = query.finish();
    if query.is_empty() {
        links.base.to_string()
    } else {
        format!("{}?{query}", links.base)
    }
}

/// The first page of the list filtered by `q`.
pub(crate) fn filtered_href(links: Links<'_>, q: &str) -> String {
    items_href(links, Some(q), "", &[])
}

pub(crate) fn items_pager(
    links: Links<'_>,
    q: Option<&str>,
    cursor: &str,
    trail: &[String],
    next_cursor: &str,
) -> (Option<String>, Option<String>) {
    let prev = (!cursor.is_empty()).then(|| match trail.split_last() {
        Some((last, before)) => items_href(links, q, last, before),
        None => items_href(links, q, "", &[]),
    });
    let next = (!next_cursor.is_empty()).then(|| {
        let mut after = trail.to_vec();
        if !cursor.is_empty() {
            after.push(cursor.to_string());
        }
        items_href(links, q, next_cursor, &after)
    });
    (prev, next)
}

/// The query's words as the module splits them: on whitespace, except inside a double-quoted value that follows a `:`
/// (`milestone:"Ashfall Alpha"`), which stays whole with its quotes.
pub(crate) fn query_tokens(q: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut start: Option<usize> = None;
    let mut quoted = false;
    let mut prev = ' ';
    for (at, ch) in q.char_indices() {
        if quoted {
            if ch == '"' {
                quoted = false;
            }
        } else if ch.is_whitespace() {
            if let Some(from) = start.take() {
                tokens.push(&q[from..at]);
            }
        } else {
            start.get_or_insert(at);
            if ch == '"' && prev == ':' {
                quoted = true;
            }
        }
        prev = ch;
    }
    if let Some(from) = start {
        tokens.push(&q[from..]);
    }
    tokens
}
