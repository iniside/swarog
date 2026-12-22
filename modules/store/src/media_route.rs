//! `GET /store/media/{sha256}`: the bytes of one accepted file. The shop shares its origin with the
//! admin, so every answer carries headers under which a browser never treats it as a page.

use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use sqlx::postgres::PgRow;
use sqlx::PgPool;
use storeapi::{MediaType, MEDIA_SHA256_BYTES};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use crate::service::{internal, Service};

const PREFIX: &str = "/store/media/";

/// Where a file is served, on the gateway as on the store's own origin.
pub(crate) fn path_of(sha256: &str) -> String {
    format!("{PREFIX}{sha256}")
}

pub(crate) const MEDIA_ROUTE: &str = "/store/media/{sha256}";

const IMMUTABLE: &str = "public, max-age=31536000, immutable";

const CSP: &str = "default-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; sandbox";

const CHUNK_BYTES: usize = 64 * 1024;

/// Semaphore permits count KiB, so a budget fits their `u32`.
const PERMIT_BYTES: usize = 1024;

const FILE_SQL: &str = "SELECT media_type, octet_length(data) FROM store.media_files WHERE sha256 = $1";

const BYTES_SQL: &str = "SELECT data FROM store.media_files WHERE sha256 = $1";

/// Most reads at once, whatever the size of the database pool.
const MAX_READS: u32 = 4;

#[derive(Clone, Copy)]
pub(crate) struct Limits {
    /// Bytes of 3D models held for answers at once.
    pub(crate) models: usize,
    /// The same for pictures, a share of their own, so slow downloads of models do not stop them.
    pub(crate) pictures: usize,
    /// How long a request waits for a read and for its share of the above before it is a 503.
    pub(crate) wait: Duration,
    /// How long a client may take to receive a file before its bytes are dropped.
    pub(crate) send: Duration,
}

const LIMITS: Limits = Limits {
    models: 48 << 20,
    pictures: 16 << 20,
    wait: Duration::from_secs(5),
    send: Duration::from_secs(120),
};

/// How many of the pool's connections this route may use: one always stays for the other work of
/// the process, unless the pool has only one.
fn reads_of(pool: &PgPool) -> usize {
    let spare = pool.options().get_max_connections().saturating_sub(1);
    spare.clamp(1, MAX_READS) as usize
}

struct MediaRoute {
    svc: Arc<Service>,
    limits: Limits,
    models: Arc<Semaphore>,
    pictures: Arc<Semaphore>,
    reads: Semaphore,
}

/// A file being sent, with its share of the memory for its type.
struct Held {
    data: Vec<u8>,
    _memory: OwnedSemaphorePermit,
}

struct Sending {
    held: Arc<Mutex<Option<Held>>>,
    at: usize,
    deadline: tokio::task::JoinHandle<()>,
}

impl Drop for Sending {
    fn drop(&mut self) {
        self.deadline.abort();
    }
}

impl Sending {
    fn new(held: Held, limit: Duration) -> Sending {
        let held = Arc::new(Mutex::new(Some(held)));
        let weak: Weak<Mutex<Option<Held>>> = Arc::downgrade(&held);
        // A task of its own: the server does not poll the body of a client that stopped reading.
        let deadline = tokio::spawn(async move {
            tokio::time::sleep(limit).await;
            if let Some(held) = weak.upgrade() {
                held.lock().unwrap_or_else(PoisonError::into_inner).take();
            }
        });
        Sending { held, at: 0, deadline }
    }

    /// The next chunk, a copy, so the file goes as soon as the last one is taken.
    fn next(&mut self) -> std::io::Result<Bytes> {
        let mut slot = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(held) = slot.as_ref() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "the client took too long",
            ));
        };
        let end = held.data.len().min(self.at + CHUNK_BYTES);
        let chunk = Bytes::copy_from_slice(&held.data[self.at..end]);
        self.at = end;
        if end == held.data.len() {
            slot.take();
        }
        Ok(chunk)
    }

    fn into_body(self, len: usize) -> Body {
        Body::from_stream(futures::stream::unfold(Some(self), move |sending| async move {
            let mut sending = sending.filter(|s| s.at < len)?;
            match sending.next() {
                Ok(chunk) => Some((Ok(chunk), Some(sending))),
                Err(e) => Some((Err(e), None)),
            }
        }))
    }
}

/// The one spelling of a hash that is an address: 64 lowercase hex digits, not percent-encoded.
pub(crate) fn is_address(s: &str) -> bool {
    s.len() == MEDIA_SHA256_BYTES && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether an `If-None-Match` names `etag`, by the weak comparison RFC 9110 asks for.
fn names_etag(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag)
}

/// A MIME type the store itself writes; a row holding any other is not served.
fn accepted_type(stored: &str) -> Option<MediaType> {
    [MediaType::Png, MediaType::Jpeg, MediaType::Webp, MediaType::Glb]
        .into_iter()
        .find(|media_type| media_type.mime() == stored)
}

fn uncached(status: StatusCode, message: &'static str) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], message).into_response()
}

/// Why a well-formed address got no file.
enum Refused {
    Unknown,
    Busy,
    Failed,
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        match self {
            Refused::Unknown => uncached(StatusCode::NOT_FOUND, "not found"),
            Refused::Failed => uncached(StatusCode::INTERNAL_SERVER_ERROR, "store: the file could not be read"),
            Refused::Busy => {
                let mut resp = uncached(StatusCode::SERVICE_UNAVAILABLE, "too many files are being sent");
                resp.headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
                resp
            }
        }
    }
}

impl MediaRoute {
    /// One statement about one file. Every query of the route goes through here, under `reads`.
    async fn read<T>(&self, sql: &'static str, sha256: &str, by: Instant) -> Result<T, Refused>
    where
        T: for<'r> sqlx::FromRow<'r, PgRow> + Send + Unpin,
    {
        let Ok(Ok(_read)) = tokio::time::timeout_at(by, self.reads.acquire()).await else {
            return Err(Refused::Busy);
        };
        let row = sqlx::query_as(sql)
            .bind(sha256)
            .fetch_optional(&self.svc.pool)
            .await
            .map_err(|e| {
                internal(e);
                Refused::Failed
            })?;
        row.ok_or(Refused::Unknown)
    }

    /// The body of a file of `len` bytes. Its memory is taken before its bytes are read.
    async fn body(&self, sha256: &str, media_type: MediaType, len: usize, by: Instant) -> Result<Body, Refused> {
        let share = match media_type {
            MediaType::Glb => &self.models,
            MediaType::Png | MediaType::Jpeg | MediaType::Webp => &self.pictures,
        };
        let permits = len.div_ceil(PERMIT_BYTES) as u32;
        let Ok(Ok(memory)) = tokio::time::timeout_at(by, share.clone().acquire_many_owned(permits)).await else {
            return Err(Refused::Busy);
        };
        let (data,): (Vec<u8>,) = self.read(BYTES_SQL, sha256, by).await?;
        Ok(Sending::new(Held { data, _memory: memory }, self.limits.send).into_body(len))
    }

    async fn file(&self, sha256: &str, method: &Method, headers: &HeaderMap) -> Result<Response, Refused> {
        let by = Instant::now() + self.limits.wait;
        let etag = format!("\"{sha256}\"");
        let (stored_type, len): (String, i32) = self.read(FILE_SQL, sha256, by).await?;
        let Some(media_type) = accepted_type(&stored_type) else {
            tracing::error!(
                sha256,
                stored_type,
                "store: a media file has a type the store does not accept"
            );
            return Err(Refused::Failed);
        };
        let (status, body) = if names_etag(headers, &etag) {
            (StatusCode::NOT_MODIFIED, Body::empty())
        } else if method == Method::HEAD {
            (StatusCode::OK, Body::empty())
        } else {
            let body = self.body(sha256, media_type, len as usize, by).await?;
            (StatusCode::OK, body)
        };
        let head = [
            (header::CONTENT_TYPE, media_type.mime().to_owned()),
            (header::CONTENT_LENGTH, len.to_string()),
            (header::ETAG, etag),
            (header::CACHE_CONTROL, IMMUTABLE.to_owned()),
        ];
        Ok((status, head, body).into_response())
    }

    async fn answer(&self, method: Method, uri: Uri, headers: HeaderMap) -> Response {
        // The raw path: axum's `Path` would percent-decode a second spelling into the first.
        let mut resp = match uri.path().strip_prefix(PREFIX).filter(|s| is_address(s)) {
            Some(sha256) => self.file(sha256, &method, &headers).await.into_response(),
            None => uncached(StatusCode::NOT_FOUND, "not found"),
        };
        let out = resp.headers_mut();
        out.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
        out.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP));
        resp
    }
}

pub(crate) fn router(svc: Arc<Service>) -> Router {
    router_with(svc, LIMITS)
}

fn router_with(svc: Arc<Service>, limits: Limits) -> Router {
    let route = Arc::new(MediaRoute {
        limits,
        models: Arc::new(Semaphore::new(limits.models / PERMIT_BYTES)),
        pictures: Arc::new(Semaphore::new(limits.pictures / PERMIT_BYTES)),
        reads: Semaphore::new(reads_of(&svc.pool)),
        svc,
    });
    Router::new().route(
        MEDIA_ROUTE,
        get(
            move |method: Method, uri: Uri, headers: HeaderMap| async move { route.answer(method, uri, headers).await },
        ),
    )
}

#[cfg(test)]
#[path = "media_route_tests.rs"]
mod tests;
