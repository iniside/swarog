//! Raw and Download as a client sees them: whole files and ranges, the conditions, who may read, the limits, and what a
//! client gets of a transfer that breaks or is dropped. The last ones run over a real connection.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use lore_wire::lore::thin_client::v1::RevisionTreeResponse;
use lorefragment::FRAGMENTED;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tonic::Code;
use tower::ServiceExt as _;

use super::tests::{
    anonymous_portal, anonymous_tuned, lore, node_of, portal, repository, sig, stored, tuned, PUBLIC_ONLY, REPO, SHARED,
};
use super::transfer::MAX_ADDRESSES;
use crate::fake_gateway::FakeGateway;
use crate::fake_issuer::{FakeIssuer, USER_ID};
use crate::lore::fake_lore::{list, put, FakeLore};
use crate::pages_history::hex;
use crate::session::SESSION_COOKIE;
use crate::transfers::{Limits, Reader, Slots};
use crate::visitor::Visitor;

pub(super) const HOLE: [u8; 32] = [0; 32];

/// `length` bytes, no two leaves of a file alike.
fn bytes(seed: u32, length: usize) -> Vec<u8> {
    (0..length as u32)
        .map(|i| (i.wrapping_mul(31).wrapping_add(seed.wrapping_mul(7919)) >> 3) as u8)
        .collect()
}

/// A file node at `path` of a list of `parts`, each a hash and a length.
pub(super) fn listed(fake: &FakeLore, path: &str, parts: &[([u8; 32], u64)]) -> RevisionTreeResponse {
    let mut end = 0;
    let references: Vec<_> = parts
        .iter()
        .map(|(hash, length)| {
            end += length;
            (*hash, end - length)
        })
        .collect();
    let payload = list(&references);
    let hash = *blake3::hash(&payload).as_bytes();
    put(fake, hash, FRAGMENTED, payload, end);
    node_of(path, hash, 0)
}

/// A file node at `path` of `pieces`, one leaf each.
fn pieced(fake: &FakeLore, path: &str, pieces: &[&[u8]]) -> RevisionTreeResponse {
    let parts: Vec<_> = pieces
        .iter()
        .map(|piece| {
            stored(fake, "leaf", piece);
            (*blake3::hash(piece).as_bytes(), piece.len() as u64)
        })
        .collect();
    listed(fake, path, &parts)
}

pub(super) fn holding(fake: &FakeLore, files: Vec<RevisionTreeResponse>) {
    fake.state.lock().unwrap().tree = files;
}

/// `big.bin`, three leaves of 100 bytes, and its content.
fn three() -> (FakeLore, Vec<u8>) {
    let fake = lore(Vec::new());
    let pieces = [bytes(1, 100), bytes(2, 100), bytes(3, 100)];
    let file = pieced(&fake, "big.bin", &[&pieces[0], &pieces[1], &pieces[2]]);
    holding(&fake, vec![file]);
    (fake, pieces.concat())
}

pub(super) async fn ask(
    app: &Router,
    method: Method,
    path: &str,
    session: Option<&str>,
    headers: &[(&str, &str)],
) -> Response {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(session) = session {
        request = request.header(header::COOKIE, format!("{SESSION_COOKIE}={session}"));
    }
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap()
}

pub(super) fn text_of(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    headers.get(name).map(|value| value.to_str().unwrap())
}

pub(super) async fn body_of(response: Response) -> Vec<u8> {
    to_bytes(response.into_body(), 1 << 24).await.unwrap().to_vec()
}

/// Waits until `done` holds.
async fn until(what: &str, done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(20), "{what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_whole_file_and_its_head_carry_the_length_the_tag_and_the_ranges() {
    let issuer = FakeIssuer::start().await;
    let (fake, content) = three();
    let (app, session) = portal(&issuer, &fake).await;
    for route in ["raw", "download"] {
        let path = format!("/r/{REPO}/{route}/big.bin");
        let whole = ask(&app, Method::GET, &path, Some(&session), &[]).await;
        let head = ask(&app, Method::HEAD, &path, Some(&session), &[("range", "bytes=0-9")]).await;
        for response in [&whole, &head] {
            let headers = response.headers();
            assert_eq!(response.status(), StatusCode::OK, "{route}: HEAD has no range");
            assert_eq!(text_of(headers, header::CONTENT_LENGTH), Some("300"));
            assert_eq!(text_of(headers, header::ACCEPT_RANGES), Some("bytes"));
            assert_eq!(text_of(headers, header::CACHE_CONTROL), Some("private, no-cache"));
            assert_eq!(text_of(headers, header::X_CONTENT_TYPE_OPTIONS), Some("nosniff"));
            assert_eq!(headers.get(header::CONTENT_RANGE), None);
            let tag = text_of(headers, header::ETAG).unwrap();
            assert!(
                tag.len() == 70 && tag.starts_with('"') && tag.ends_with("-300\""),
                "{tag}"
            );
        }
        let headers = |response: &Response| {
            let mut headers = response.headers().clone();
            headers.remove("x-request-id");
            headers
        };
        assert_eq!(headers(&whole), headers(&head), "{route}");
        assert_eq!(body_of(head).await, b"");
        assert_eq!(body_of(whole).await, content);
    }
}

#[tokio::test]
async fn one_range_is_a_part_several_are_the_whole_and_one_past_the_end_is_416() {
    let issuer = FakeIssuer::start().await;
    let (fake, content) = three();
    let (app, session) = portal(&issuer, &fake).await;
    let path = format!("/r/{REPO}/download/big.bin");
    let tag = ask(&app, Method::HEAD, &path, Some(&session), &[]).await.headers()[header::ETAG].clone();
    let tag = tag.to_str().unwrap();
    for (range, start, end) in [
        ("bytes=0-0", 0, 1),
        ("bytes=95-204", 95, 205),
        ("bytes=250-", 250, 300),
        ("bytes=-120", 180, 300),
        ("bytes=299-99999999999999999999999", 299, 300),
    ] {
        for condition in [&[("range", range)][..], &[("range", range), ("if-range", tag)][..]] {
            let part = ask(&app, Method::GET, &path, Some(&session), condition).await;
            assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT, "{range}");
            let headers = part.headers();
            let shown = format!("bytes {start}-{}/300", end - 1);
            assert_eq!(text_of(headers, header::CONTENT_RANGE), Some(shown.as_str()));
            assert_eq!(
                text_of(headers, header::CONTENT_LENGTH),
                Some((end - start).to_string().as_str())
            );
            assert_eq!(text_of(headers, header::ETAG), Some(tag));
            assert!(headers.contains_key(header::CONTENT_DISPOSITION));
            assert_eq!(body_of(part).await, content[start..end], "{range}");
        }
    }
    for whole in [
        &[("range", "bytes=0-1,5-6")][..],
        &[("range", "bytes=5-2")],
        &[("range", "bytes=0-1"), ("if-range", "\"other\"")],
        &[("range", "bytes=0-1"), ("if-range", "Tue, 22 Dec 2026 07:00:00 GMT")],
    ] {
        let response = ask(&app, Method::GET, &path, Some(&session), whole).await;
        assert_eq!(response.status(), StatusCode::OK, "{whole:?}");
        assert_eq!(response.headers().get(header::CONTENT_RANGE), None);
        assert_eq!(body_of(response).await, content, "{whole:?}");
    }
    let past = ask(&app, Method::GET, &path, Some(&session), &[("range", "bytes=300-")]).await;
    assert_eq!(past.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(text_of(past.headers(), header::CONTENT_RANGE), Some("bytes */300"));
    assert_eq!(body_of(past).await, b"");
}

#[tokio::test]
async fn a_file_that_changed_under_its_branch_has_another_tag_and_is_sent_whole() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    holding(&fake, vec![stored(&fake, "a.txt", b"first")]);
    let (app, session) = portal(&issuer, &fake).await;
    let path = format!("/r/{REPO}/raw/a.txt");
    let first = ask(&app, Method::GET, &path, Some(&session), &[]).await;
    let tag = first.headers()[header::ETAG].to_str().unwrap().to_string();
    assert_eq!(body_of(first).await, b"first");
    let same = ask(&app, Method::GET, &path, Some(&session), &[("if-none-match", &tag)]).await;
    assert_eq!(same.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(text_of(same.headers(), header::ETAG), Some(tag.as_str()));
    assert_eq!(body_of(same).await, b"");

    holding(&fake, vec![stored(&fake, "a.txt", b"second")]);
    fake.state.lock().unwrap().branches[0].latest = sig("second");
    for condition in [
        &[("if-none-match", tag.as_str())][..],
        &[("range", "bytes=0-1"), ("if-range", tag.as_str())],
    ] {
        let changed = ask(&app, Method::GET, &path, Some(&session), condition).await;
        assert_eq!(changed.status(), StatusCode::OK, "{condition:?}");
        assert_ne!(text_of(changed.headers(), header::ETAG), Some(tag.as_str()));
        assert_eq!(body_of(changed).await, b"second", "{condition:?}");
    }
}

#[tokio::test]
async fn raw_is_text_only_when_the_first_leaf_is() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    let split = "ab\u{0142}cd".as_bytes();
    let files = vec![
        pieced(&fake, "split.txt", &[&split[..3], &split[3..]]),
        pieced(&fake, "later.txt", &[b"text", b"\0\xff"]),
        stored(&fake, "cut.txt", &split[..3]),
        stored(&fake, "nul.txt", b"a\0b"),
        node_of("empty.txt", HOLE, 0),
    ];
    holding(&fake, files);
    let (app, session) = portal(&issuer, &fake).await;
    let (plain, binary) = ("text/plain; charset=utf-8", "application/octet-stream");
    for (name, kind) in [
        ("split.txt", plain),
        ("later.txt", plain),
        ("cut.txt", binary),
        ("nul.txt", binary),
        ("empty.txt", plain),
    ] {
        let path = format!("/r/{REPO}/raw/{name}");
        let response = ask(&app, Method::GET, &path, Some(&session), &[]).await;
        assert_eq!(response.status(), StatusCode::OK, "{name}");
        assert_eq!(text_of(response.headers(), header::CONTENT_TYPE), Some(kind), "{name}");
        assert_eq!(
            text_of(response.headers(), header::X_CONTENT_TYPE_OPTIONS),
            Some("nosniff")
        );
    }
    let path = format!("/r/{REPO}/raw/empty.txt");
    let empty = ask(&app, Method::GET, &path, Some(&session), &[("range", "bytes=0-")]).await;
    assert_eq!(empty.status(), StatusCode::OK);
    assert_eq!(text_of(empty.headers(), header::CONTENT_LENGTH), Some("0"));
}

#[tokio::test]
async fn a_size_past_what_http_clients_count_is_refused_and_the_largest_other_is_not() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    let most = i64::MAX as u64;
    let files = vec![
        listed(&fake, "most.bin", &[(HOLE, most)]),
        listed(&fake, "more.bin", &[(HOLE, 1), (HOLE, most)]),
        listed(&fake, "endless.bin", &[(HOLE, 2), (HOLE, u64::MAX - 2)]),
    ];
    holding(&fake, files);
    let (app, session) = portal(&issuer, &fake).await;
    let path = format!("/r/{REPO}/download/most.bin");
    let head = ask(&app, Method::HEAD, &path, Some(&session), &[]).await;
    assert_eq!(
        text_of(head.headers(), header::CONTENT_LENGTH),
        Some(most.to_string().as_str())
    );
    let last = ask(&app, Method::GET, &path, Some(&session), &[("range", "bytes=-5")]).await;
    let shown = format!("bytes {}-{}/{most}", most - 5, most - 1);
    assert_eq!(text_of(last.headers(), header::CONTENT_RANGE), Some(shown.as_str()));
    assert_eq!(body_of(last).await, [0; 5]);
    for name in ["more.bin", "endless.bin"] {
        let path = format!("/r/{REPO}/download/{name}");
        for range in [&[][..], &[("range", "bytes=0-1")]] {
            let refused = ask(&app, Method::GET, &path, Some(&session), range).await;
            assert_eq!(refused.status(), StatusCode::NOT_IMPLEMENTED, "{name}");
            assert_eq!(refused.headers().get(header::ACCEPT_RANGES), None, "{name}");
        }
    }
}

/// A list ending in a hole has one hash however long that hole is.
#[tokio::test]
async fn files_of_one_hash_and_two_sizes_have_two_tags() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    let (app, session) = portal(&issuer, &fake).await;
    let path = format!("/r/{REPO}/raw/holes.bin");
    let mut tags = Vec::new();
    for size in [5, 6] {
        holding(&fake, vec![listed(&fake, "holes.bin", &[(HOLE, size)])]);
        let head = ask(&app, Method::HEAD, &path, Some(&session), &[]).await;
        assert_eq!(
            text_of(head.headers(), header::CONTENT_LENGTH),
            Some(size.to_string().as_str())
        );
        tags.push(head.headers()[header::ETAG].clone());
    }
    assert_ne!(tags[0], tags[1]);
}

#[tokio::test]
async fn a_damaged_or_missing_first_leaf_is_refused_before_the_answer() {
    let issuer = FakeIssuer::start().await;
    let (fake, _) = three();
    let (app, session) = portal(&issuer, &fake).await;
    let path = format!("/r/{REPO}/download/big.bin");
    let first = *blake3::hash(&bytes(1, 100)).as_bytes();
    put(&fake, first, 0, bytes(9, 100), 100);
    for method in [Method::GET, Method::HEAD] {
        let damaged = ask(&app, method, &path, Some(&session), &[("range", "bytes=250-")]).await;
        assert_eq!(damaged.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(damaged.headers().get(header::CONTENT_DISPOSITION), None);
    }
    fake.state.lock().unwrap().blobs.remove(&first[..]);
    let missing = ask(&app, Method::GET, &path, Some(&session), &[]).await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_name_that_would_break_the_header_is_written_so_that_it_cannot() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    holding(&fake, vec![stored(&fake, "a\"; filename=\"x.exe\\\u{0142}.txt", b"x")]);
    let (app, session) = portal(&issuer, &fake).await;
    let path = format!("/r/{REPO}/download/a%22%3B%20filename%3D%22x.exe%5C%C5%82.txt");
    let response = ask(&app, Method::GET, &path, Some(&session), &[]).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        text_of(response.headers(), header::CONTENT_DISPOSITION),
        Some(
            "attachment; filename=\"a__ filename__x.exe__.txt\"; \
             filename*=UTF-8''a%22%3B%20filename%3D%22x.exe%5C%C5%82.txt"
        )
    );
    let path = format!("/r/{REPO}/download/a%0D%0ASet-Cookie:%20x=1");
    let broken = ask(&app, Method::GET, &path, Some(&session), &[]).await;
    assert_eq!(broken.status(), StatusCode::NOT_FOUND);
    assert_eq!(broken.headers().get(header::SET_COOKIE), None);
}

/// Repository no list names and the anonymous client may not read.
pub(super) const PRIVATE: &str = "fedcba9876543210fedcba9876543210";

/// [`three`] in the signed-in user's own list (`SHARED`) and the public one (`SHARED`, `PUBLIC_ONLY`).
fn shared() -> (FakeLore, Vec<u8>) {
    let (fake, content) = three();
    let mut state = fake.state.lock().unwrap();
    state.repositories = vec![repository(SHARED, "shared-game")];
    state.public = vec![
        repository(SHARED, "shared-game"),
        repository(PUBLIC_ONLY, "public-demo"),
    ];
    drop(state);
    (fake, content)
}

#[tokio::test]
async fn a_visitor_reads_a_public_file_and_learns_nothing_of_a_private_one() {
    let issuer = FakeIssuer::start().await;
    let (fake, content) = shared();
    let (app, _, _, _) = anonymous_portal(&issuer, &fake, true).await;
    let public = ask(&app, Method::GET, &format!("/r/{SHARED}/raw/big.bin"), None, &[]).await;
    assert_eq!(public.status(), StatusCode::OK);
    let tag = public.headers()[header::ETAG].to_str().unwrap().to_string();
    assert_eq!(body_of(public).await, content);
    let missing = "00000000000000000000000000000001";
    let rev = hex(&[1; 32]);
    for route in ["raw", "download"] {
        for condition in [&[][..], &[("if-none-match", tag.as_str())], &[("if-none-match", "*")]] {
            for query in [String::new(), format!("?rev={rev}")] {
                let mut answers = Vec::new();
                for id in [PRIVATE, missing] {
                    let path = format!("/r/{id}/{route}/big.bin{query}");
                    let answer = ask(&app, Method::GET, &path, None, condition).await;
                    assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{path} {condition:?}");
                    assert_eq!(answer.headers().get(header::ETAG), None);
                    let body = String::from_utf8(body_of(answer).await).unwrap();
                    answers.push(body.replace(id, "ID"));
                }
                let plain = |body: &str| body.split("req:").next().unwrap().to_string();
                assert_eq!(plain(&answers[0]), plain(&answers[1]));
            }
        }
        // The visitor's burst is 20 requests.
        tokio::time::sleep(Duration::from_secs(4)).await;
    }
    let (closed, _, _, _) = anonymous_portal(&issuer, &fake, false).await;
    let path = format!("/r/{SHARED}/raw/big.bin");
    let answer = ask(&closed, Method::GET, &path, None, &[("if-none-match", &tag)]).await;
    assert_eq!(answer.status(), StatusCode::SEE_OTHER, "to the sign-in page");
}

#[tokio::test]
async fn ranges_of_one_revision_look_the_path_up_once_for_each_token() {
    let issuer = FakeIssuer::start().await;
    let (fake, content) = shared();
    let revision = lore_wire::lore::thin_client::v1::Revision {
        signature: sig("old"),
        number: 5,
        ..Default::default()
    };
    fake.state
        .lock()
        .unwrap()
        .revisions
        .insert(sig("old").to_vec(), revision);
    let (app, portal, session, gateway) = anonymous_portal(&issuer, &fake, true).await;
    let path = format!("/r/{SHARED}/raw/big.bin?rev={}", hex(b"old"));
    let trees = || fake.state.lock().unwrap().trees.len();
    let part = async |session| {
        let part = ask(&app, Method::GET, &path, session, &[("range", "bytes=150-159")]).await;
        assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(body_of(part).await, content[150..160]);
    };
    part(Some(session.as_str())).await;
    let (own, calls) = (trees(), gateway.calls().len());
    part(Some(session.as_str())).await;
    assert_eq!(
        (trees(), gateway.calls().len()),
        (own, calls),
        "a hit opens no repository"
    );
    part(None).await;
    let public = trees();
    assert!(public > own, "the user's entry does not serve a visitor");
    part(None).await;
    assert_eq!(trees(), public);
    assert_eq!(portal.addresses.len(), 2);
    assert!(portal.addresses.len() <= MAX_ADDRESSES);

    // loreserver checks the token of a hit, with a tag the client holds too.
    fake.state.lock().unwrap().refuse_method = Some(("Get", Code::PermissionDenied));
    for condition in [("range", "bytes=0-1"), ("if-none-match", "*")] {
        let refused = ask(&app, Method::GET, &path, Some(&session), &[condition]).await;
        assert_eq!(refused.status(), StatusCode::NOT_FOUND, "{condition:?}");
    }
}

#[tokio::test]
async fn a_request_with_no_place_is_the_busy_page_which_names_the_retry() {
    let issuer = FakeIssuer::start().await;
    let (fake, content) = three();
    let limits = Limits {
        wait: Duration::from_millis(50),
        ..Limits::TRANSFERS
    };
    let slots = Slots::new(limits);
    let (app, session, _) = tuned(&issuer, &fake, &FakeGateway::over(&fake), |portal| {
        portal.transfers = slots.clone();
    })
    .await;
    let mut held = Vec::new();
    for _ in 0..8 {
        held.push(slots.acquire(Reader::User(USER_ID.to_string())).await.unwrap());
    }
    let path = format!("/r/{REPO}/download/big.bin");
    let busy = ask(&app, Method::GET, &path, Some(&session), &[]).await;
    assert_eq!(busy.status(), StatusCode::SERVICE_UNAVAILABLE);
    let retry = text_of(busy.headers(), header::RETRY_AFTER).unwrap().to_string();
    assert_eq!(retry, "30");
    assert_eq!(text_of(busy.headers(), header::X_CONTENT_TYPE_OPTIONS), Some("nosniff"));
    let body = String::from_utf8(body_of(busy).await).unwrap();
    assert!(body.contains("The server is busy"), "{body}");
    assert!(body.contains(&format!("try again in {retry} seconds")), "{body}");
    assert!(
        body.contains(">Retry</button>") && !body.contains("failed with"),
        "{body}"
    );
    assert!(fake.state.lock().unwrap().gets.is_empty(), "nothing was opened");

    held.pop();
    let served = ask(&app, Method::GET, &path, Some(&session), &[]).await;
    assert_eq!(served.status(), StatusCode::OK);
    assert_eq!(slots.load().0, 8, "it runs until its body is read");
    let head = ask(&app, Method::HEAD, &path, Some(&session), &[]).await;
    assert_eq!(
        head.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "a HEAD opens the file too"
    );
    assert_eq!(body_of(served).await, content);
    until("the place is kept", || slots.load().0 == 7).await;
    for condition in [("if-none-match", "*"), ("range", "bytes=900-")] {
        ask(&app, Method::GET, &path, Some(&session), &[condition]).await;
        assert_eq!(slots.load().0, 7, "{condition:?} holds no place");
    }
}

#[tokio::test]
async fn visitors_behind_the_trusted_proxy_count_by_their_own_address() {
    let issuer = FakeIssuer::start().await;
    let (fake, _) = shared();
    let slots = Slots::new(Limits {
        wait: Duration::ZERO,
        ..Limits::TRANSFERS
    });
    let (app, _, session, _) = anonymous_tuned(&issuer, &fake, true, |portal| {
        portal.transfers = slots.clone();
        portal.config.trusted_proxies = vec!["192.0.2.1/32".parse().unwrap()];
    })
    .await;
    let one = Reader::of(None, Visitor("198.51.100.7".parse().unwrap()));
    let mut held = Vec::new();
    for _ in 0..8 {
        held.push(slots.acquire(one.clone()).await.unwrap());
    }
    let path = format!("/r/{SHARED}/raw/big.bin");
    let from = async |forwarded: &str, session| {
        let forwarded = [("x-forwarded-for", forwarded)];
        ask(&app, Method::GET, &path, session, &forwarded).await.status()
    };
    assert_eq!(from("198.51.100.7", None).await, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        from("198.51.100.8, 198.51.100.7", None).await,
        StatusCode::SERVICE_UNAVAILABLE,
        "a hop the client wrote is not its address"
    );
    assert_eq!(from("198.51.100.8", None).await, StatusCode::OK);
    assert_eq!(
        from("198.51.100.7", Some(session.as_str())).await,
        StatusCode::OK,
        "a user is no visitor"
    );
}

/// `app` served as `main` serves it, on a loopback port.
pub(super) async fn served(app: Router) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(crate::serve(listener, app, std::future::pending(), Duration::ZERO));
    addr
}

/// A `GET` of `path` on a connection of its own: the stream after the answer's head, the head, and the body bytes read
/// with it.
pub(super) async fn dial(addr: SocketAddr, path: &str, session: &str) -> (TcpStream, String, usize) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: portal\r\nCookie: {SESSION_COOKIE}={session}\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut read = Vec::new();
    loop {
        let mut chunk = [0; 1024];
        let count = stream.read(&mut chunk).await.unwrap();
        assert!(count > 0, "no answer");
        read.extend_from_slice(&chunk[..count]);
        if let Some(end) = read.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8(read[..end].to_vec()).unwrap().to_lowercase();
            return (stream, head, read.len() - end - 4);
        }
    }
}

/// How many bytes `stream` still gives until the server closes it.
async fn drain(mut stream: TcpStream) -> usize {
    let mut total = 0;
    let mut chunk = vec![0; 1 << 16];
    let read = async {
        while let Ok(count @ 1..) = stream.read(&mut chunk).await {
            total += count;
        }
    };
    let closed = tokio::time::timeout(Duration::from_secs(20), read).await;
    closed.expect("the connection stays open");
    total
}

/// The signed-in portal over `fake` with `slots`, served on a port, and the cookie.
async fn over_tcp(issuer: &FakeIssuer, fake: &FakeLore, slots: &Arc<Slots>) -> (SocketAddr, String) {
    let slots = slots.clone();
    let (app, session, _) = tuned(issuer, fake, &FakeGateway::over(fake), |portal| {
        portal.transfers = slots
    })
    .await;
    (served(app).await, session)
}

#[tokio::test]
async fn a_fault_in_the_middle_closes_the_connection_short_and_frees_the_place() {
    let issuer = FakeIssuer::start().await;
    let (fake, _) = three();
    let last = *blake3::hash(&bytes(3, 100)).as_bytes();
    fake.state.lock().unwrap().blobs.remove(&last[..]);
    let slots = Slots::new(Limits::TRANSFERS);
    let (addr, session) = over_tcp(&issuer, &fake, &slots).await;
    let (stream, head, read) = dial(addr, &format!("/r/{REPO}/download/big.bin"), &session).await;
    assert!(head.contains("content-length: 300"), "{head}");
    assert!(!head.contains("chunked"), "{head}");
    let got = read + drain(stream).await;
    assert!(got <= 200, "{got} bytes look like more than what was read");
    until("the place is kept", || slots.load() == (0, 0)).await;
}

/// A file of holes no client takes whole.
fn endless() -> FakeLore {
    let fake = lore(Vec::new());
    holding(&fake, vec![listed(&fake, "endless.bin", &[(HOLE, 1 << 40)])]);
    fake
}

#[tokio::test]
async fn a_client_that_goes_away_frees_the_place_and_ends_the_read() {
    let issuer = FakeIssuer::start().await;
    let fake = endless();
    let slots = Slots::new(Limits::TRANSFERS);
    let (addr, session) = over_tcp(&issuer, &fake, &slots).await;
    let (stream, head, _) = dial(addr, &format!("/r/{REPO}/raw/endless.bin"), &session).await;
    assert!(
        head.contains("200 ok") && head.contains(&format!("content-length: {}", 1u64 << 40)),
        "{head}"
    );
    assert_eq!(slots.load().0, 1);
    drop(stream);
    until("the place is kept", || slots.load().0 == 0).await;
    until("the read goes on", || fake.state.lock().unwrap().open_gets == 0).await;
}

#[tokio::test]
async fn a_stalled_and_a_slow_client_are_dropped_and_their_connections_closed() {
    let issuer = FakeIssuer::start().await;
    let fake = endless();
    // More than the sockets and hyper buffer, so that what moves is what the client takes.
    let slots = Slots::new(Limits {
        window: Duration::from_millis(500),
        least: 64 << 20,
        ..Limits::TRANSFERS
    });
    let (addr, session) = over_tcp(&issuer, &fake, &slots).await;
    let path = format!("/r/{REPO}/raw/endless.bin");
    let (stalled, _, _) = dial(addr, &path, &session).await;
    let (mut slow, _, _) = dial(addr, &path, &session).await;
    let trickle = tokio::spawn(async move {
        let mut chunk = [0; 1024];
        while let Ok(1..) = slow.read(&mut chunk).await {
            tokio::time::sleep(Duration::from_millis(5)).await;
            if slow.peek(&mut chunk).await.is_err() {
                break;
            }
        }
    });
    assert_eq!(slots.load().0, 2);
    until("a slow transfer keeps its place", || slots.load().0 == 0).await;
    until("the read goes on", || fake.state.lock().unwrap().open_gets == 0).await;
    let got = drain(stalled).await;
    assert!(got < 1 << 30, "{got}");
    trickle.abort();
}

#[tokio::test]
async fn a_transfer_past_its_time_is_dropped_however_fast_it_is() {
    let issuer = FakeIssuer::start().await;
    let fake = endless();
    let slots = Slots::new(Limits {
        longest: Duration::from_millis(300),
        ..Limits::TRANSFERS
    });
    let (addr, session) = over_tcp(&issuer, &fake, &slots).await;
    let (stream, _, _) = dial(addr, &format!("/r/{REPO}/raw/endless.bin"), &session).await;
    drain(stream).await;
    until("the place is kept", || slots.load().0 == 0).await;
}

#[tokio::test]
async fn a_kept_connection_serves_the_next_request_after_a_transfer() {
    let issuer = FakeIssuer::start().await;
    let (fake, content) = three();
    let slots = Slots::new(Limits {
        window: Duration::from_millis(200),
        ..Limits::TRANSFERS
    });
    let (addr, session) = over_tcp(&issuer, &fake, &slots).await;
    let http = reqwest::Client::builder().pool_max_idle_per_host(1).build().unwrap();
    let url = format!("http://{addr}/r/{REPO}/raw/big.bin");
    for method in [Method::HEAD, Method::GET, Method::GET] {
        let request = http
            .request(method.clone(), &url)
            .header(header::COOKIE, format!("{SESSION_COOKIE}={session}"));
        let answer = request.send().await.unwrap();
        assert_eq!(answer.status(), StatusCode::OK);
        assert_eq!(answer.headers()[header::CONTENT_LENGTH], "300");
        let body = answer.bytes().await.unwrap();
        assert!(method == Method::HEAD || body == content);
        until("a sent file keeps its place", || slots.load().0 == 0).await;
        // Past the window: a finished transfer cuts nothing.
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

#[tokio::test]
async fn a_stopping_portal_waits_for_transfers_no_longer_than_its_grace() {
    let issuer = FakeIssuer::start().await;
    let fake = endless();
    let (app, session) = portal(&issuer, &fake).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let stopped = async move {
        let _ = stopped.await;
    };
    let grace = Duration::from_millis(500);
    let mut running = tokio::spawn(crate::serve(listener, app, stopped, grace));
    let (_stalled, _, _) = dial(addr, &format!("/r/{REPO}/raw/endless.bin"), &session).await;
    let early = tokio::time::timeout(Duration::from_millis(200), &mut running).await;
    assert!(early.is_err(), "it stopped unasked");
    let asked = Instant::now();
    drop(stop);
    let ended = tokio::time::timeout(Duration::from_secs(10), running).await;
    ended.expect("the stop waits for the transfer").unwrap().unwrap();
    assert!(asked.elapsed() >= grace, "it did not wait");
}
