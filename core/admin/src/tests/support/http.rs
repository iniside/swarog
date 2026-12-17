//! Request plumbing and drawn-HTML readers: the portal GET/POST senders, their responses, DOM parsing and the flash assertions.

use super::*;

/// Builds a form request with the ConnectInfo extension `app::run` injects in
/// production (`into_make_service_with_connect_info`).
pub(in crate::tests) fn form_req(
    method: &str,
    uri: &str,
    peer: &str,
    cookie: Option<&str>,
    body: Option<String>,
) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        b = b.header("cookie", c);
    }
    let mut req = match body {
        Some(body) => b
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap(),
        None => b.body(Body::empty()).unwrap(),
    };
    let addr: SocketAddr = peer.parse().unwrap();
    req.extensions_mut().insert(ConnectInfo(addr));
    req
}

pub(in crate::tests) async fn send(st: &Arc<AdminState>, req: Request<Body>) -> Response {
    router(st.clone()).oneshot(req).await.unwrap()
}

pub(in crate::tests) async fn body_string(resp: Response) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    String::from_utf8_lossy(&bytes).to_string()
}

pub(in crate::tests) fn set_cookie(resp: &Response) -> String {
    resp.headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

/// Extracts the session token from a minting Set-Cookie value.
pub(in crate::tests) fn token_of(set_cookie: &str) -> String {
    set_cookie
        .strip_prefix("admin_session=")
        .and_then(|rest| rest.split(';').next())
        .unwrap_or_default()
        .to_string()
}

pub(in crate::tests) fn location_of(resp: &Response) -> String {
    resp.headers()
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

pub(in crate::tests) async fn post_login(st: &Arc<AdminState>, peer: &str, user: &str, pass: &str) -> Response {
    send(
        st,
        form_req(
            "POST",
            "/admin/login",
            peer,
            None,
            Some(format!("username={user}&password={pass}")),
        ),
    )
    .await
}

pub(in crate::tests) async fn csrf_of(pool: &PgPool, token: &str) -> String {
    let (csrf,): (String,) = sqlx::query_as("SELECT csrf_token FROM admin.sessions WHERE token = $1")
        .bind(token_digest(token))
        .fetch_one(pool)
        .await
        .unwrap();
    csrf
}

pub(in crate::tests) async fn portal_get(
    engine: &Arc<Engine>,
    st: &Arc<AdminState>,
    cookie: &str,
    uri: &str,
) -> (StatusCode, String) {
    let portal = crate::routes::Portal {
        st: st.clone(),
        engine: engine.clone(),
    };
    let req = Request::builder()
        .uri(uri)
        .header("cookie", cookie)
        .body(Body::empty())
        .unwrap();
    let resp = crate::routes::router(portal).oneshot(req).await.unwrap();
    let status = resp.status();
    (status, body_string(resp).await)
}

/// The `<button class="tab ..">` of tab `id` in an entity page.
pub(in crate::tests) fn tab_button<'a>(raw: &'a str, id: &str) -> &'a str {
    let href = format!(r#"data-href="&#x2f;admin&#x2f;e&#x2f;user&#x2f;p-1?tab={id}""#);
    let at = raw.find(&href).unwrap_or_else(|| panic!("tab {id} in {raw}"));
    &raw[at..at + raw[at..].find("</button>").expect("the tab closes")]
}

pub(in crate::tests) async fn portal_post(
    engine: &Arc<Engine>,
    st: &Arc<AdminState>,
    cookie: &str,
    uri: &str,
    body: &str,
) -> (StatusCode, String) {
    let portal = crate::routes::Portal {
        st: st.clone(),
        engine: engine.clone(),
    };
    let req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("cookie", cookie)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = crate::routes::router(portal).oneshot(req).await.unwrap();
    let status = resp.status();
    (status, body_string(resp).await)
}

/// The `_form` instance id a drawn form posts.
pub(in crate::tests) fn form_id_of(raw: &str) -> String {
    let marker = r#"name="_form" value=""#;
    let at = raw.find(marker).unwrap_or_else(|| panic!("no form instance: {raw}")) + marker.len();
    raw[at..].split('"').next().unwrap().to_string()
}

/// The drawn request id field of a form posting as `form_id`: its value is that id, read-only
/// and with no `name`.
pub(in crate::tests) fn assert_request_id_drawn(raw: &str, form_id: &str) {
    let drawn = format!(r#"<input class="input mono" style="width:100%;max-width:520px" value="{form_id}" readonly>"#);
    assert!(
        raw.contains(&drawn),
        "the request id field shows the instance id: {raw}"
    );
    assert!(
        !raw.contains(r#"name="rid""#),
        "the request id field posts nothing: {raw}"
    );
}

/// A portal POST answered in full; `htmx` sends it as htmx does.
pub(in crate::tests) async fn portal_send(
    engine: &Arc<Engine>,
    st: &Arc<AdminState>,
    cookie: &str,
    uri: &str,
    body: &str,
    htmx: bool,
) -> Response {
    let portal = crate::routes::Portal {
        st: st.clone(),
        engine: engine.clone(),
    };
    let mut req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("cookie", cookie)
        .header("content-type", "application/x-www-form-urlencoded");
    if htmx {
        req = req.header("hx-request", "true");
    }
    let req = req.body(Body::from(body.to_string())).unwrap();
    crate::routes::router(portal).oneshot(req).await.unwrap()
}

/// [`portal_send`] without htmx on a task of its own, so it can be held while others run.
pub(in crate::tests) fn spawn_post(
    engine: &Arc<Engine>,
    st: &Arc<AdminState>,
    cookie: &str,
    uri: &str,
    body: &str,
) -> tokio::task::JoinHandle<Response> {
    let (engine, st) = (engine.clone(), st.clone());
    let (cookie, uri, body) = (cookie.to_string(), uri.to_string(), body.to_string());
    tokio::spawn(async move { portal_send(&engine, &st, &cookie, &uri, &body, false).await })
}

/// Sends `post` and asserts the repeated-click answer: the neutral toast to htmx, else a
/// bare 303 with no flash, and no flash row of `mark` (the provider's `Ok` message) written.
/// The answer must come within 10 s, so a POST that waits on a held invoke fails, not hangs.
pub(in crate::tests) async fn assert_repeated(
    pool: &PgPool,
    mark: &str,
    post: impl std::future::Future<Output = Response>,
    htmx: bool,
    why: &str,
) {
    let before = flashes(pool, mark).await;
    let resp = tokio::time::timeout(Duration::from_secs(10), post)
        .await
        .unwrap_or_else(|_| panic!("{why}: answered without waiting on the held invoke"));
    if htmx {
        assert_eq!(resp.status(), StatusCode::OK, "{why}");
        assert!(resp.headers().get("hx-redirect").is_none(), "{why}: no redirect");
        let raw = body_string(resp).await;
        assert!(raw.contains("Already submitted"), "{why}: {raw}");
    } else {
        assert_eq!(resp.status(), StatusCode::SEE_OTHER, "{why}");
        let at = location_of(&resp);
        assert!(!at.contains("reveal="), "{why}: no flash is stashed: {at}");
    }
    assert_eq!(flashes(pool, mark).await, before, "{why}: no flash row is written");
}

/// The 303 of a completed invoke, carrying its flash.
pub(in crate::tests) fn assert_completed(resp: &Response, why: &str) {
    assert_eq!(resp.status(), StatusCode::SEE_OTHER, "{why}");
    assert!(
        location_of(resp).contains("reveal="),
        "{why}: the answer carries its flash"
    );
}

/// `raw` with the HTML escapes the portal's templates write undone.
pub(in crate::tests) fn unescape(raw: &str) -> String {
    raw.replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&#39;", "'")
        .replace("&#x2f;", "/")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// The value of attribute `name` in the attribute text `attrs` of one tag.
pub(in crate::tests) fn attr(attrs: &str, name: &str) -> Option<String> {
    let marker = format!(" {name}=\"");
    let at = attrs.find(&marker)? + marker.len();
    Some(unescape(attrs[at..].split('"').next().unwrap_or_default()))
}

/// Whether the attribute text `attrs` of one tag carries the bare attribute `name`; quoted
/// values are not read, so a class word is never taken for one.
pub(in crate::tests) fn flag(attrs: &str, name: &str) -> bool {
    let mut quoted = false;
    let bare: String = attrs
        .chars()
        .map(|c| {
            if c == '"' {
                quoted = !quoted;
            }
            if quoted || c == '"' {
                ' '
            } else {
                c
            }
        })
        .collect();
    bare.split_whitespace().any(|w| w == name)
}

/// What a browser posts for the first form in `raw` drawing a `_form`: every named, enabled
/// `input` (a checkbox only when ticked), `textarea` and `select` (its selected option, else its
/// first), in document order.
pub(in crate::tests) fn own_inputs(raw: &str) -> Vec<(String, String)> {
    let at = raw
        .find(r#"name="_form""#)
        .unwrap_or_else(|| panic!("no form instance: {raw}"));
    let start = raw[..at].rfind("<form").expect("the form tag");
    let end = at + raw[at..].find("</form>").expect("the form's end");
    let mut pairs = Vec::new();
    let mut rest = &raw[start..end];
    while let Some(open) = rest.find('<') {
        rest = &rest[open + 1..];
        let close = rest.find('>').expect("a closed tag");
        let (kind, attrs) = rest[..close].split_once(' ').unwrap_or((&rest[..close], ""));
        let attrs = format!(" {attrs}");
        let Some(name) = attr(&attrs, "name") else { continue };
        if flag(&attrs, "disabled") {
            continue;
        }
        match kind {
            "input" if attr(&attrs, "type").as_deref() == Some("checkbox") && !flag(&attrs, "checked") => {}
            "input" => pairs.push((name, attr(&attrs, "value").unwrap_or_default())),
            "textarea" => {
                let text = &rest[close + 1..];
                pairs.push((
                    name,
                    unescape(&text[..text.find("</textarea>").expect("a closed textarea")]),
                ));
            }
            "select" => {
                let text = &rest[close + 1..];
                let options = &text[..text.find("</select>").expect("a closed select")];
                let mut drawn = options.split("<option").skip(1);
                let picked = drawn
                    .clone()
                    .find(|o| o.starts_with(" selected"))
                    .or_else(|| drawn.next());
                let value = picked.and_then(|o| o.split_once('>')).map(|(_, t)| t.split('<').next());
                let value = value.flatten().unwrap_or_default();
                pairs.push((name, unescape(value)));
            }
            _ => {}
        }
    }
    pairs
}

/// The posted values of `key` among `pairs`.
pub(in crate::tests) fn values_of(pairs: &[(String, String)], key: &str) -> Vec<String> {
    pairs.iter().filter(|(k, _)| k == key).map(|(_, v)| v.clone()).collect()
}

/// `pairs` as an `application/x-www-form-urlencoded` body.
pub(in crate::tests) fn urlencode(pairs: &[(String, String)]) -> String {
    let enc = |s: &str| -> String {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => (b as char).to_string(),
                b' ' => "+".to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect()
    };
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// An answer's status, its `HX-Retarget` and its body.
pub(in crate::tests) async fn answered(resp: Response) -> (StatusCode, Option<String>, String) {
    let status = resp.status();
    let retarget = resp
        .headers()
        .get("hx-retarget")
        .map(|v| v.to_str().unwrap().to_string());
    (status, retarget, body_string(resp).await)
}

/// A portal GET sent as htmx sends it, answered in full.
pub(in crate::tests) async fn portal_get_htmx(
    engine: &Arc<Engine>,
    st: &Arc<AdminState>,
    cookie: &str,
    uri: &str,
) -> Response {
    let portal = crate::routes::Portal {
        st: st.clone(),
        engine: engine.clone(),
    };
    let req = Request::builder()
        .uri(uri)
        .header("cookie", cookie)
        .header("hx-request", "true");
    crate::routes::router(portal)
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap()
}
