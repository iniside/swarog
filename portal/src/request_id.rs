//! The portal's own id of each request: [`tag`] draws it, runs the request inside a tracing span that carries it,
//! so the access log line and every line logged while the request is served name it, answers it in
//! `x-request-id` and keeps it in a task-local an error page reads ([`current`]). An incoming `x-request-id` is
//! dropped, never used: the id is always the portal's own. The same task-local carries whether a read the page
//! leaves out or replaces missed ([`left_out`]), which the shell's stale banner reads ([`partial_retry`]), and the
//! page a Retry reloads, none for a POST ([`retry_target`]); the banner's Retry is a GET form to it ([`retry_form`]).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use axum::extract::Request;
use axum::http::{HeaderName, HeaderValue, Method, Uri};
use axum::middleware::Next;
use axum::response::Response;
use rand::RngCore as _;
use serde::Serialize;
use tracing::Instrument as _;

use crate::auth::routes::safe_return_to;
use crate::lock_release::{LOCK, RELEASE};

/// The response header that carries the id.
pub(crate) const REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

/// The request a task serves: its id, the page a Retry link reloads and whether part of the page was left out.
#[derive(Clone, Debug)]
pub(crate) struct RequestTag {
    /// 12 hex digits; pages show it as `req:<id>`.
    pub(crate) id: String,
    /// The page a Retry reloads ([`retry_target`]); none for a request a link cannot repeat (a POST).
    pub(crate) retry: Option<String>,
    /// Set by [`left_out`]: a read the page needs failed or missed its budget, so the page shows partial data.
    pub(crate) partial: Arc<AtomicBool>,
}

tokio::task_local! {
    static REQUEST: RequestTag;
}

/// A fresh id: 6 random bytes as 12 hex digits.
fn fresh_id() -> String {
    let mut bytes = [0u8; 6];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The request this task serves; none outside [`tag`] (a unit test rendering a page directly).
pub(crate) fn current() -> Option<RequestTag> {
    REQUEST.try_with(Clone::clone).ok()
}

/// Marks the page this task serves as partial: a read it needs failed or missed its budget, so the page leaves that
/// data out or shows an older copy of it. Nothing outside [`tag`].
pub(crate) fn left_out() {
    let _ = REQUEST.try_with(|tag| tag.partial.store(true, Ordering::Relaxed));
}

/// A page [`left_out`] marked partial, as the shell's stale banner reads it.
#[derive(Serialize)]
pub(crate) struct Partial {
    /// The Retry form; none for a request a link cannot repeat, whose banner offers no Retry.
    pub(crate) retry: Option<RetryForm>,
}

/// The stale banner's Retry: a GET form to the retry target's path, its query pairs as hidden inputs (a GET form
/// drops the query of its action, so each pair rides as a field).
#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct RetryForm {
    pub(crate) action: String,
    pub(crate) fields: Vec<Field>,
}

/// One hidden input of a [`RetryForm`]: a query pair, decoded.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Field {
    pub(crate) name: String,
    pub(crate) value: String,
}

/// The Retry form of `target`, a path with an optional query: the path is the action, each query pair decoded
/// into a field.
pub(crate) fn retry_form(target: &str) -> RetryForm {
    let (action, query) = target.split_once('?').unwrap_or((target, ""));
    let fields = url::form_urlencoded::parse(query.as_bytes())
        .map(|(name, value)| Field {
            name: name.into_owned(),
            value: value.into_owned(),
        })
        .collect();
    RetryForm {
        action: action.to_string(),
        fields,
    }
}

/// The page this task serves when [`left_out`] marked it partial; none when every read made it.
pub(crate) fn partial_retry() -> Option<Partial> {
    REQUEST
        .try_with(|tag| {
            tag.partial.load(Ordering::Relaxed).then(|| Partial {
                retry: tag.retry.as_deref().map(retry_form),
            })
        })
        .ok()
        .flatten()
}

/// The page a Retry link reloads for a request of `method` to `uri`: its path and query through [`safe_return_to`],
/// without the [`RELEASE`] and [`LOCK`] keys, which report a form's outcome a reload did not repeat; none for a
/// method other than GET or HEAD, as a link only GETs.
fn retry_target(method: &Method, uri: &Uri) -> Option<String> {
    if method != Method::GET && method != Method::HEAD {
        return None;
    }
    let path = uri.path();
    let kept: Vec<&str> = uri
        .query()
        .unwrap_or_default()
        .split('&')
        .filter(|pair| {
            let key = pair.split_once('=').map_or(*pair, |(key, _)| key);
            let key: String = url::form_urlencoded::parse(key.as_bytes())
                .map(|(key, _)| key.into_owned())
                .collect();
            !pair.is_empty() && key != RELEASE && key != LOCK
        })
        .collect();
    let target = if kept.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{}", kept.join("&"))
    };
    Some(safe_return_to(Some(&target)))
}

/// Gives the request a fresh id: the span around it, the task-local and the response's `x-request-id`.
pub(crate) async fn tag(mut request: Request, next: Next) -> Response {
    request.headers_mut().remove(REQUEST_ID);
    let id = fresh_id();
    let retry = retry_target(request.method(), request.uri());
    let span = tracing::info_span!("request", id = %format!("req:{id}"));
    let tag = RequestTag {
        id: id.clone(),
        retry,
        partial: Arc::default(),
    };
    let mut response = REQUEST.scope(tag, next.run(request).instrument(span)).await;
    response.headers_mut().insert(
        REQUEST_ID,
        HeaderValue::from_str(&id).expect("hex digits are header-safe"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::{retry_form, Field, RetryForm};

    fn field(name: &str, value: &str) -> Field {
        Field {
            name: name.to_string(),
            value: value.to_string(),
        }
    }

    #[test]
    fn a_retry_form_posts_nothing_and_carries_each_query_pair_decoded() {
        assert_eq!(
            retry_form("/locks"),
            RetryForm {
                action: "/locks".to_string(),
                fields: Vec::new()
            }
        );
        let form = retry_form("/r/abc/blob?path=Content%2FMy%20Map.umap&branch=feature%2Fx&q=a+b&flag");
        assert_eq!(form.action, "/r/abc/blob");
        let expected = [
            field("path", "Content/My Map.umap"),
            field("branch", "feature/x"),
            field("q", "a b"),
            field("flag", ""),
        ];
        assert_eq!(form.fields, expected);
    }
}
