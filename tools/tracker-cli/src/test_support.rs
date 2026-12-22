use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::thread;

use crate::config::{write_json, Env, Profile, Store, DEFAULT_CLIENT_ID};
use crate::lore::Runner;
use crate::slots::{SlotLease, SlotState};
use crate::Fail;

/// One request the stub read.
#[derive(Debug)]
pub struct Seen {
    /// The request line without its line ending ("POST /x HTTP/1.1").
    pub line: String,
    /// Lower-cased names.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Seen {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header == name)
            .map(|(_, value)| value.as_str())
    }
}

pub const HANG: u16 = 1;

/// Serves the canned (status, body) answers in order, one per connection, and sends back each
/// request it read. A body starting with `{` goes out as JSON, any other as `text/plain`. Status
/// 0 reads the request and closes the connection without an answer (a lost response); [`HANG`] reads it and
/// holds the connection unanswered until a later answer's request ends the stub.
pub fn stub(answers: Vec<(u16, &'static str)>) -> (String, mpsc::Receiver<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let (sent, received) = mpsc::channel();
    thread::spawn(move || {
        let mut held = Vec::new();
        for (status, body) in answers {
            let Ok((stream, _)) = listener.accept() else { return };
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).expect("request line");
            let mut headers = Vec::new();
            let mut length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).expect("header");
                if header == "\r\n" || header.is_empty() {
                    break;
                }
                if let Some((name, value)) = header.trim_end().split_once(':') {
                    let (name, value) = (name.trim().to_ascii_lowercase(), value.trim().to_string());
                    if name == "content-length" {
                        length = value.parse().expect("content-length");
                    }
                    headers.push((name, value));
                }
            }
            let mut request_body = vec![0; length];
            reader.read_exact(&mut request_body).expect("body");
            let content_type = if body.starts_with('{') {
                "application/json"
            } else {
                "text/plain; charset=utf-8"
            };
            let mut stream = reader.into_inner();
            let seen = Seen {
                line: line.trim_end().to_string(),
                headers,
                body: String::from_utf8(request_body).expect("utf-8"),
            };
            if status == HANG {
                held.push(stream);
                let _ = sent.send(seen);
                continue;
            }
            if status == 0 {
                drop(stream);
                let _ = sent.send(seen);
                continue;
            }
            write!(
                stream,
                "HTTP/1.1 {status} Stub\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .expect("answer");
            let _ = sent.send(seen);
        }
    });
    (base, received)
}

/// A fresh config root, removed on drop.
pub struct TempDir {
    pub path: PathBuf,
}

impl TempDir {
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "tracker-cli-test-{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("temp dir");
        TempDir { path }
    }

    pub fn env(&self) -> Env {
        Env::from_pairs(&[("TRACKER_CONFIG_DIR", self.path.to_str().expect("utf-8 path"))])
    }

    pub fn store(&self) -> Store {
        Store::open(&self.env()).expect("store")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub fn profile(gateway: &str) -> Profile {
    Profile {
        gateway: gateway.to_string(),
        api_key: "key-1".to_string(),
        client_id: DEFAULT_CLIENT_ID.to_string(),
        project: None,
        projects: BTreeMap::new(),
        on_behalf_of: None,
        lore_client_id: String::new(),
        api_key_inherited: false,
    }
}

/// A ready lease of slot 1 for `task` to session `s1` of profile `me` in `dir`'s store; returns the slot's path.
pub fn lease(dir: &TempDir, task: &str) -> PathBuf {
    let path = dir.path.join("slot-1");
    let lease = SlotLease {
        slot: 1,
        path: path.clone(),
        session: "s1".into(),
        task: task.into(),
        profile: "me".into(),
        since: String::new(),
        state: SlotState::Ready,
    };
    write_json(&dir.store().slot_path(1), &lease).unwrap();
    path
}

/// A Lore runner answering each command with the next scripted (exit code, stdout), recording the commands
/// and the directory each ran in.
pub struct Scripted {
    answers: RefCell<VecDeque<(i32, String)>>,
    calls: RefCell<Vec<String>>,
    dirs: RefCell<Vec<Option<PathBuf>>>,
}

impl Scripted {
    pub fn new(answers: Vec<(i32, String)>) -> Self {
        Scripted {
            answers: RefCell::new(answers.into()),
            calls: RefCell::new(Vec::new()),
            dirs: RefCell::new(Vec::new()),
        }
    }

    fn answer(&self, args: &[String], dir: Option<&Path>) -> (i32, String) {
        self.calls.borrow_mut().push(args.join(" "));
        self.dirs.borrow_mut().push(dir.map(Path::to_path_buf));
        self.answers
            .borrow_mut()
            .pop_front()
            .expect("an unscripted lore command")
    }

    pub fn commands(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }

    pub fn dirs(&self) -> Vec<Option<PathBuf>> {
        self.dirs.borrow().clone()
    }
}

impl Runner for Scripted {
    fn run(&self, _: &str, args: &[String], _: &[(&str, &str)], _: &[&str], dir: Option<&Path>) -> Result<i32, Fail> {
        Ok(self.answer(args, dir).0)
    }

    fn capture(
        &self,
        _: &str,
        args: &[String],
        _: &[(&str, &str)],
        _: &[&str],
        dir: Option<&Path>,
    ) -> Result<(i32, String), Fail> {
        Ok(self.answer(args, dir))
    }
}

/// Runs the CLI: (exit code, stdout, stderr).
pub fn run(env: &Env, argv: &[&str]) -> (i32, String, String) {
    let argv: Vec<String> = argv.iter().map(|arg| arg.to_string()).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = crate::run(&argv, env, &mut out, &mut err);
    (
        code,
        String::from_utf8(out).expect("utf-8"),
        String::from_utf8(err).expect("utf-8"),
    )
}
