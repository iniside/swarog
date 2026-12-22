use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use outbound::Allowlist;
use reqwest::Url;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::{ApiKey, Json2, OdooErp};

pub(crate) const KEY: &str = "0123456789abcdef-test-api-key";

#[derive(Clone, Debug)]
pub(crate) struct Recorded {
    pub(crate) path: String,
    pub(crate) headers: HashMap<String, String>,
    pub(crate) body: Value,
}

/// What a standing answer makes of a request's body; `None` never answers.
type Answer = Arc<dyn Fn(&Value) -> Option<(u16, Value)> + Send + Sync>;
type Answers = Arc<Mutex<HashMap<String, Answer>>>;
type Replies = Arc<Mutex<HashMap<String, VecDeque<(u16, Value)>>>>;

/// A plain-HTTP Odoo on 127.0.0.1 that answers each path with the answers queued for it, in
/// order, and records every request.
pub(crate) struct OdooDouble {
    addr: SocketAddr,
    replies: Replies,
    answers: Answers,
    seen: Arc<Mutex<Vec<Recorded>>>,
    delay: Arc<Mutex<Duration>>,
}

impl OdooDouble {
    pub(crate) async fn start() -> OdooDouble {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let replies: Replies = Arc::default();
        let seen: Arc<Mutex<Vec<Recorded>>> = Arc::default();
        let delay: Arc<Mutex<Duration>> = Arc::default();
        let answers = Answers::default();
        let (r, a, s, d) = (replies.clone(), answers.clone(), seen.clone(), delay.clone());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let wait = *d.lock().unwrap();
                tokio::spawn(serve(stream, r.clone(), a.clone(), s.clone(), wait));
            }
        });
        OdooDouble {
            addr,
            replies,
            answers,
            seen,
            delay,
        }
    }

    /// Holds each later answer back by `delay`.
    pub(crate) fn delay_each(&self, delay: Duration) {
        *self.delay.lock().unwrap() = delay;
    }

    /// Queues `body` with `status` as the next answer to `model.method`.
    pub(crate) fn reply(&self, model: &str, method: &str, status: u16, body: Value) {
        self.replies
            .lock()
            .unwrap()
            .entry(format!("/json/2/{model}/{method}"))
            .or_default()
            .push_back((status, body));
    }

    /// Answers every `model.search_read` that has no queued answer.
    pub(crate) fn answer(&self, model: &str, answer: impl Fn(&Value) -> Option<(u16, Value)> + Send + Sync + 'static) {
        let path = format!("/json/2/{model}/search_read");
        self.answers.lock().unwrap().insert(path, Arc::new(answer));
    }

    pub(crate) fn seen(&self) -> Vec<Recorded> {
        self.seen.lock().unwrap().clone()
    }

    pub(crate) fn paths(&self) -> Vec<String> {
        self.seen().into_iter().map(|r| r.path).collect()
    }

    pub(crate) fn url(&self) -> Url {
        Url::parse(&format!("http://{}/", self.addr)).unwrap()
    }

    pub(crate) fn odoo(&self) -> OdooErp {
        OdooErp::new(Json2::new(
            self.url(),
            "shop".into(),
            Allowlist::parse("127.0.0.1").unwrap(),
            ApiKey::new(KEY.into()),
        ))
    }
}

async fn serve(
    mut stream: TcpStream,
    replies: Replies,
    answers: Answers,
    seen: Arc<Mutex<Vec<Recorded>>>,
    delay: Duration,
) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let path = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .unwrap_or_default()
        .to_owned();
    let headers: HashMap<String, String> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let length: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    while buf.len() < head_end + length {
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let body = serde_json::from_slice(&buf[head_end..head_end + length]).unwrap_or(Value::Null);
    let standing = answers.lock().unwrap().get(&path).cloned();
    let standing = standing.map(|answer| answer(&body));
    seen.lock().unwrap().push(Recorded {
        path: path.clone(),
        headers,
        body,
    });
    let queued = replies.lock().unwrap().get_mut(&path).and_then(VecDeque::pop_front);
    let (status, answer) = match (queued, standing) {
        (Some(queued), _) => queued,
        (None, Some(Some(answer))) => answer,
        (None, Some(None)) => std::future::pending().await,
        (None, None) => (
            404,
            json!({"name": "werkzeug.exceptions.NotFound", "message": "no recorded answer"}),
        ),
    };
    tokio::time::sleep(delay).await;
    let answer = answer.to_string();
    let response = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
        answer.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}
