//! The routes that serve a file's bytes, raw and as a download: whole or one range, of any size, within the portal's
//! transfer limits ([`crate::transfers`]).

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::response::Response;
use axum::Extension;
use lore_wire::lore::model::v1::Address;
use tonic::codegen::Bytes;

use crate::branch_switch::{refused, Opening};
use crate::connection::Connection;
use crate::file_range::{asked, not_modified, Asked};
use crate::file_types::{self, Serve};
use crate::lore::browse::{not_found, BrowseError, Repo};
use crate::lore::transfer::{File, Opened};
use crate::lore::RepositoryId;
use crate::pages::{self, StateKind};
use crate::pages_history::hex;
use crate::session::Session;
use crate::transfers::{self, Reader, Slot};
use crate::visitor::Visitor;
use crate::Portal;

use super::file_page::{locate, Located};
use super::{clean, open_files, signature, state_page, FilesParam, Reached};

/// How long the address of a path is remembered: lost access to a repository shows at the latest then.
pub(crate) const ADDRESS_TTL: Duration = Duration::from_secs(60);
/// The most addresses remembered, and the longest path of one.
pub(crate) const MAX_ADDRESSES: usize = 4096;
const MAX_ADDRESS_PATH: usize = 1024;

/// The largest file served: proxies and browsers read `Content-Length` as a signed 64-bit number. No stored file comes
/// near it, but a list of holes may claim more.
const MAX_LENGTH: u64 = i64::MAX as u64;

/// The file's content in the browser: text as `text/plain`, never as a page ([`file_types::headers`]).
pub(super) async fn raw(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path((id, path)): Path<(String, String)>,
    Query(params): Query<FilesParam>,
    request: Parts,
) -> Response {
    serve(&portal, session.as_deref(), &id, &path, &params, (Serve::Raw, &request)).await
}

/// The file's content saved under its name.
pub(super) async fn download(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path((id, path)): Path<(String, String)>,
    Query(params): Query<FilesParam>,
    request: Parts,
) -> Response {
    serve(
        &portal,
        session.as_deref(),
        &id,
        &path,
        &params,
        (Serve::Download, &request),
    )
    .await
}

/// The file `path` of repository `id` on the branch or revision `params` names, or the state page of what refused it: a
/// folder and a repository nothing was pushed to are Not found, a file stored in a form the portal cannot read is not
/// served. `nosniff` is on every answer, the error pages too.
async fn serve(
    portal: &Portal,
    session: Option<&Session>,
    id: &str,
    path: &str,
    params: &FilesParam,
    (how, request): (Serve, &Parts),
) -> Response {
    let served = async {
        let path = clean(path).ok_or_else(|| not_found(format_args!("the file path {path:?} is not clean")))?;
        let (repo, address) = address_of(portal, session, id, &path, params).await?;
        let visitor = request.extensions.get::<Visitor>().copied();
        let visitor = visitor.ok_or_else(|| BrowseError::Failed("a request with no visitor".into()))?;
        let Ok(slot) = portal.transfers.acquire(Reader::of(session, visitor)).await else {
            return Err(Refusal::Busy);
        };
        let size = match repo.open_content(address).await? {
            Opened::Ready(file) if file.size() <= MAX_LENGTH => {
                return Ok(respond(how, request, pages::base_name(&path), *file, slot));
            }
            Opened::Ready(file) => file.size(),
            Opened::CannotPreview { size } => size,
        };
        tracing::info!("a file of {size} bytes is not served: too large, or in a form the portal cannot read");
        Err(Refusal::CannotServe)
    }
    .await;
    let mut response = match served {
        Ok(response) => response,
        Err(Refusal::Opening(opening)) => refused(portal, session, opening).await,
        Err(Refusal::CannotServe) => {
            state_page(portal, session, StateKind::CannotServe, StatusCode::NOT_IMPLEMENTED).await
        }
        Err(Refusal::Busy) => {
            tracing::info!("a transfer found no place");
            let mut page = state_page(portal, session, StateKind::Busy, StatusCode::SERVICE_UNAVAILABLE).await;
            page.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(transfers::RETRY_SECONDS));
            page
        }
    };
    response
        .headers_mut()
        .insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response
}

/// Why a file is not served.
enum Refusal {
    Opening(Opening),
    CannotServe,
    Busy,
}

impl From<Opening> for Refusal {
    fn from(opening: Opening) -> Self {
        Refusal::Opening(opening)
    }
}

impl From<BrowseError> for Refusal {
    fn from(error: BrowseError) -> Self {
        Refusal::Opening(error.into())
    }
}

/// The answer to `request` for `file`, named `name`; `slot` goes with the body, if there is one.
fn respond(how: Serve, request: &Parts, name: &str, file: File, slot: Slot) -> Response {
    let size = file.size();
    // A list's hash does not cover the size it is stored with, by which the hole at its end is as long.
    let etag = format!("\"{}-{size}\"", hex(&file.address().hash));
    let mut response = Response::new(Body::empty());
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(header::ETAG, ascii(&etag));
    if not_modified(&request.headers, &etag) {
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        return response;
    }
    // A range is defined for GET alone.
    let get = request.method == Method::GET;
    let asked = if get {
        asked(&request.headers, &etag, size)
    } else {
        Asked::Whole
    };
    let (status, range) = match asked {
        Asked::Whole => (StatusCode::OK, 0..size),
        Asked::Part(range) => {
            let part = format!("bytes {}-{}/{size}", range.start, range.end - 1);
            headers.insert(header::CONTENT_RANGE, ascii(&part));
            (StatusCode::PARTIAL_CONTENT, range)
        }
        Asked::PastEnd => {
            headers.insert(header::CONTENT_RANGE, ascii(&format!("bytes */{size}")));
            *response.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
            return response;
        }
    };
    let length = range.end - range.start;
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    headers.extend(file_types::headers(how, name, is_text(file.first(), size)));
    *response.status_mut() = status;
    if get && length > 0 {
        let connection = request.extensions.get::<Arc<Connection>>().cloned();
        *response.body_mut() = transfers::body(file.stream(range), length, slot, connection);
    }
    response
}

fn ascii(value: &str) -> HeaderValue {
    HeaderValue::from_str(value).expect("hex and digits are header-safe")
}

/// Whether a file of `size` bytes that starts with `first` is served as text: UTF-8 with no NUL, the last character of
/// `first` cut when more follows.
fn is_text(first: &[u8], size: u64) -> bool {
    let utf8 = match std::str::from_utf8(first) {
        Ok(_) => true,
        Err(error) => error.error_len().is_none() && (first.len() as u64) < size,
    };
    utf8 && !first.contains(&0)
}

/// The repository opened for the caller and the content address of `path` in the revision `params` names, which the
/// caller's token, their own or the anonymous client's, read at most [`ADDRESS_TTL`] ago.
async fn address_of<'a>(
    portal: &'a Portal,
    session: Option<&Session>,
    id: &str,
    path: &str,
    params: &FilesParam,
) -> Result<(Repo<'a>, Address), Opening> {
    let now = Instant::now();
    if let (Some(revision), Some(id)) = (signature(params)?, RepositoryId::parse(id)) {
        let repo = Repo::open(portal, session, id, now).await?;
        if let Some(address) = portal.addresses.get(&key(session, &repo, &id, &revision, path), now) {
            return Ok((repo, address));
        }
    }
    let opened = open_files(portal, session, id, params).await?;
    if opened.is_empty() {
        return Err(not_found(format_args!("nothing was pushed to repository {id}")).into());
    }
    let revision = opened.query(&Reached(String::new()))?.revision;
    let key = key(session, &opened.repo, &opened.listed.id, &revision, path);
    if let Some(address) = portal.addresses.get(&key, now) {
        return Ok((opened.repo, address));
    }
    let node = match locate(&opened, path).await? {
        Located::File(_, node) => node,
        Located::Folder => return Err(not_found(format_args!("{path:?} is a folder, not a file")).into()),
    };
    let address = node
        .address
        .ok_or_else(|| BrowseError::Failed("a file node has no address".into()))?;
    if path.len() <= MAX_ADDRESS_PATH {
        portal.addresses.insert(key, address.clone(), now + ADDRESS_TTL, now);
    }
    Ok((opened.repo, address))
}

/// What an address is remembered under: whose token read it (a session, by its random CSRF token, or the anonymous
/// client), the repository, the revision and the path.
fn key(session: Option<&Session>, repo: &Repo<'_>, id: &RepositoryId, revision: &Bytes, path: &str) -> String {
    let reader = match session {
        Some(session) if !repo.opened_publicly() => session.csrf.as_str(),
        _ => "public",
    };
    format!("{reader} {} {} {path}", id.hex(), hex(revision))
}
