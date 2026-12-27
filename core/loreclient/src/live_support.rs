//! What the live tests share: repositories of their own on the loreserver that
//! `scripts/lore-live-test/loreserver.sh loreclient` starts, driven through the `lore` CLI, and a relay
//! in front of that server.

use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lore_revision::link::link_pins_by_path;
use lore_revision::metadata::Metadata;
use lore_revision::node::{node_to_file_metadata, NodeFileMetadata, NodeFileMetadataBlock, NodeFlags, ROOT_NODE};
use lore_revision::state::{State, StateNodeChildrenWithNameIterator};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

use super::*;

pub(crate) const WRITE: &str = "read,write";

fn var(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name}: run scripts/lore-live-test/loreserver.sh loreclient"))
}

/// The real server's port, for a [`Relay`] to reach.
pub(crate) fn server_port() -> u16 {
    let url = var("LORE_TEST_LORE_URL");
    url.rsplit_once(':').expect("port").1.parse().expect("port")
}

/// A new token of `person` with `permissions` on `resource`, `*` for every repository.
pub(crate) fn token(person: &str, permissions: &str, resource: &str) -> String {
    let issuer = var("LORE_TEST_ISSUER");
    let mut stream = std::net::TcpStream::connect(&issuer).expect("issuer");
    write!(
        stream,
        "GET /mint?sub={person}&permission={permissions}&resource={resource} HTTP/1.1\r\nHost: {issuer}\r\nConnection: close\r\n\r\n"
    )
    .expect("ask the issuer");
    let mut answer = String::new();
    stream.read_to_string(&mut answer).expect("a token");
    let token = answer.lines().last().expect("a token").trim().to_owned();
    assert_eq!(token.matches('.').count(), 2, "{answer}");
    token
}

/// A repository of its own with a working copy on `main`.
pub(crate) struct Live {
    pub id: [u8; 16],
    pub dir: PathBuf,
    pub name: String,
    admin: String,
}

impl Live {
    pub fn new(what: &str) -> Live {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("{what}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let dir = PathBuf::from(var("LORE_TEST_WORK")).join(&name);
        std::fs::create_dir_all(&dir).expect("a working copy");
        let admin = token("admin", "read,write,admin,create-repo,push-protected", "*");
        let mut live = Live {
            id: [0; 16],
            dir,
            name: name.clone(),
            admin,
        };
        live.lore(&["repository", "create", &format!("{}/{name}", var("LORE_TEST_LORE_URL"))]);
        let info = live.lore(&["repository", "info"]);
        let id = info
            .split_once('(')
            .and_then(|(_, rest)| rest.split_once(')'))
            .expect("id")
            .0;
        live.id = unhex(id).try_into().expect("a repository id");
        live
    }

    /// Runs the CLI as the admin and answers what it printed.
    pub fn lore(&self, args: &[&str]) -> String {
        let admin = self.admin.clone();
        self.lore_as(&admin, args)
    }

    pub fn lore_as(&self, token: &str, args: &[&str]) -> String {
        let work = PathBuf::from(var("LORE_TEST_WORK"));
        let out = Command::new("lore")
            .args(args)
            .current_dir(&self.dir)
            .env("LORE_GLOBAL_PATH", work.join("global"))
            .env("LORE_AUTH_PATH", work.join("auth"))
            .env("LORE_ACCESS_TOKEN", token)
            .output()
            .expect("the lore CLI");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "lore {args:?}: {text}");
        text
    }

    pub fn write(&self, path: &str, content: impl AsRef<[u8]>) {
        let path = self.dir.join(path);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
        std::fs::write(path, content).expect("write");
    }

    pub fn rename(&self, from: &str, to: &str) {
        std::fs::rename(self.dir.join(from), self.dir.join(to)).expect("rename");
    }

    pub fn remove(&self, path: &str) {
        std::fs::remove_file(self.dir.join(path)).expect("remove");
    }

    /// Commits everything in the working copy and pushes it.
    pub fn save(&self, message: &str) {
        self.lore(&["stage", "--scan", "--case", "rename", "."]);
        self.commit(message);
    }

    pub fn commit(&self, message: &str) {
        self.lore(&["commit", message]);
        self.lore(&["push"]);
    }

    /// A new pushed branch at the head of `from`, switched to.
    pub fn branch(&self, from: &str, name: &str) {
        self.switch(from);
        self.lore(&["branch", "create", name]);
        self.lore(&["push"]);
    }

    pub fn switch(&self, name: &str) {
        self.lore(&["branch", "switch", name]);
    }

    pub async fn open(&self, person: &str, permissions: &str) -> Repository {
        self.open_with(&var("LORE_TEST_LORE_URL"), person, &token(person, permissions, "*"))
            .await
            .expect("open")
    }

    pub async fn open_with(&self, url: &str, person: &str, token: &str) -> Result<Repository, Error> {
        let credentials = Credentials::new(person, token).expect("credentials");
        Server::new(url).expect("url").open(self.id, credentials).await
    }
}

pub(crate) async fn merge_of(repository: &Repository, source: &str, target: &str) -> Merge {
    Merge {
        source: repository.branch_head(source).await.expect("source"),
        target: repository.branch_head(target).await.expect("target"),
        person: "writer".to_owned(),
        message: "merged".to_owned(),
        squash: false,
    }
}

pub(crate) fn push_of(merge: &Merge, built: &Built) -> Push {
    Push {
        source_branch: Some(merge.source.id),
        target_branch: merge.target.id,
        revision: built.revision,
        onto: built.onto,
        squash_of: merge.squash.then_some(merge.source.head),
        person: merge.person.clone(),
        start_by: tokio::time::Instant::now() + Duration::from_secs(30),
        answer_within: Duration::from_secs(30),
    }
}

pub(crate) fn add(path: &str, bytes: impl AsRef<[u8]>) -> FileChange {
    file(path, Action::Add(Contents::Bytes(bytes.as_ref().to_vec())))
}

pub(crate) fn replace(path: &str, bytes: impl AsRef<[u8]>) -> FileChange {
    file(path, Action::Replace(Contents::Bytes(bytes.as_ref().to_vec())))
}

pub(crate) fn file(path: &str, action: Action) -> FileChange {
    FileChange {
        path: path.to_owned(),
        action,
    }
}

pub(crate) fn change_on(branch: Branch, files: Vec<FileChange>) -> Change {
    Change {
        branch,
        person: "writer".to_owned(),
        message: "changed".to_owned(),
        files,
    }
}

pub(crate) fn push_change_of(change: &Change, built: &Built) -> Push {
    Push {
        source_branch: None,
        target_branch: change.branch.id,
        revision: built.revision,
        onto: built.onto,
        squash_of: None,
        person: change.person.clone(),
        start_by: tokio::time::Instant::now() + Duration::from_secs(30),
        answer_within: Duration::from_secs(30),
    }
}

/// What a revision is but for the time and branch it was made: its parents, number, metadata and
/// every node with its content, identity, mode, metadata and history, and the links.
pub(crate) async fn picture(repository: &Repository, revision: [u8; 32]) -> Vec<String> {
    let reading = async {
        let lore = &repository.lore;
        let state = State::deserialize(lore.clone(), revision.into())
            .await
            .expect("revision");
        let mut lines = vec![format!(
            "number {} parents {:?}",
            state.revision_number(),
            state.parents()
        )];
        let metadata = Metadata::deserialize(lore.clone(), state.metadata_hash())
            .await
            .expect("metadata");
        for (key, value, _) in metadata.entries() {
            let key = String::from_utf8_lossy(key).into_owned();
            let own = ["branch", "timestamp"].contains(&key.as_str());
            lines.push(if own {
                key
            } else {
                format!("{key}={}", value.escape_ascii())
            });
        }
        lines[1..].sort();
        let root = state.node(lore.clone(), ROOT_NODE).await.expect("root");
        lines.push(format!("root {}", root.address));
        let mut nodes = Vec::new();
        let mut folders = vec![(ROOT_NODE, String::new())];
        while let Some((folder, path)) = folders.pop() {
            let mut children = StateNodeChildrenWithNameIterator::new(state.clone(), lore.clone(), folder)
                .await
                .expect("children");
            let mut name = Vec::new();
            while let Some((id, node)) = children.next_with_name_bytes(&mut name).await.expect("child") {
                let path = format!("{path}/{}", String::from_utf8_lossy(&name));
                name.clear();
                let at = node_to_file_metadata(id);
                let block = state
                    .block_file_metadata(lore.clone(), NodeFileMetadataBlock::index(at))
                    .await
                    .expect("file metadata");
                let block = block.read();
                let kept = block.node(NodeFileMetadata::index(at));
                nodes.push(format!(
                    "{path} {} mode {:o} size {} flags {:x} metadata {} history {:?} {:?}",
                    node.address, node.mode, node.size, node.flags, kept.metadata, kept.revision, kept.action
                ));
                if node.flags & (NodeFlags::File.bits() | NodeFlags::Link.bits()) == 0 {
                    folders.push((id, path));
                }
            }
        }
        let links = link_pins_by_path(&state, lore.clone()).await.expect("links");
        nodes.extend(links.iter().map(|link| {
            let (of, pin) = (link.reference.repository(), link.reference.signature());
            format!("link {} of {of} at {pin}", link.path)
        }));
        nodes.sort();
        lines.extend(nodes);
        lines
    };
    LORE_CONTEXT.scope(repository.context.clone(), Box::pin(reading)).await
}

/// Fails with the lines two revisions' [`picture`]s differ in, but for the history of `folders`: the CLI
/// stages a text it merged file by file, which gives the folder a second parent in its history that
/// no other changed file does and Lore's merge in memory leaves out.
pub(crate) async fn assert_same(repository: &Repository, ours: [u8; 32], theirs: [u8; 32], folders: &[&str]) {
    let picture = async |revision| -> Vec<String> {
        let lines = picture(repository, revision).await.into_iter();
        let cut = lines.map(|line| match line.split_once(" history ") {
            Some((node, _)) if folders.iter().any(|f| node.starts_with(&format!("{f} "))) => node.to_owned(),
            _ => line,
        });
        cut.collect()
    };
    let (ours, theirs) = (picture(ours).await, picture(theirs).await);
    let alone = |these: &[String], those: &[String]| -> Vec<String> {
        these.iter().filter(|line| !those.contains(line)).cloned().collect()
    };
    let (ours, theirs) = (alone(&ours, &theirs), alone(&theirs, &ours));
    assert!(
        ours.is_empty() && theirs.is_empty(),
        "ours {ours:#?}\ntheirs {theirs:#?}"
    );
}

const PASS: u8 = 0;
/// What the client sends arrives, what the server answers does not.
const MUTE: u8 = 1;
const DOWN: u8 = 2;

/// A relay of the server's one port, TCP and UDP, that can be cut.
pub(crate) struct Relay {
    pub url: String,
    state: Arc<AtomicU8>,
    open: Arc<AtomicUsize>,
    tasks: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
}

impl Relay {
    pub async fn new() -> Relay {
        let server = server_port();
        // A free port for both kinds: the TCP one is random, the UDP one may be taken.
        let (tcp, udp) = loop {
            let tcp = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            if let Ok(udp) = UdpSocket::bind(tcp.local_addr().expect("address")).await {
                break (tcp, Arc::new(udp));
            }
        };
        let relay = Relay {
            url: format!("lore://{}", tcp.local_addr().expect("address")),
            state: Arc::default(),
            open: Arc::default(),
            tasks: Arc::default(),
        };
        let (state, open, tasks) = (relay.state.clone(), relay.open.clone(), relay.tasks.clone());
        tokio::spawn(async move {
            while let Ok((client, _)) = tcp.accept().await {
                if state.load(Ordering::SeqCst) == DOWN {
                    continue;
                }
                let Ok(upstream) = TcpStream::connect(("127.0.0.1", server)).await else {
                    continue;
                };
                let (state, open) = (state.clone(), open.clone());
                open.fetch_add(1, Ordering::SeqCst);
                let counted = Counted(open);
                tasks.lock().expect("tasks").push(tokio::spawn(async move {
                    let _counted = counted;
                    carry(client, upstream, &state).await;
                }));
            }
        });
        tokio::spawn(datagrams(udp, server, relay.state.clone()));
        relay
    }

    /// Connections of gRPC that are open through the relay.
    pub fn open(&self) -> usize {
        self.open.load(Ordering::SeqCst)
    }

    pub fn mute(&self) {
        self.state.store(MUTE, Ordering::SeqCst);
    }

    /// Cuts every connection and refuses new ones.
    pub fn cut(&self) {
        self.state.store(DOWN, Ordering::SeqCst);
        for task in self.tasks.lock().expect("tasks").drain(..) {
            task.abort();
        }
    }
}

struct Counted(Arc<AtomicUsize>);

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn carry(client: TcpStream, server: TcpStream, state: &AtomicU8) {
    let ((mut from_client, mut to_client), (mut from_server, mut to_server)) =
        (client.into_split(), server.into_split());
    let up = async { tokio::io::copy(&mut from_client, &mut to_server).await.map(|_| ()) };
    let down = async {
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let read = from_server.read(&mut buffer).await?;
            if read == 0 {
                return Ok::<_, std::io::Error>(());
            }
            if state.load(Ordering::SeqCst) == PASS {
                to_client.write_all(&buffer[..read]).await?;
            }
        }
    };
    tokio::select! {
        _ = up => {}
        _ = down => {}
    }
}

async fn datagrams(relay: Arc<UdpSocket>, server: u16, state: Arc<AtomicU8>) {
    let mut upstreams = std::collections::HashMap::<_, Arc<UdpSocket>>::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        // Windows reports a port that a client closed as an error of the next receive.
        let Ok((read, client)) = relay.recv_from(&mut buffer).await else {
            continue;
        };
        if state.load(Ordering::SeqCst) == DOWN {
            continue;
        }
        if let std::collections::hash_map::Entry::Vacant(entry) = upstreams.entry(client) {
            let upstream = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind"));
            upstream.connect(("127.0.0.1", server)).await.expect("connect");
            entry.insert(upstream.clone());
            let (relay, state) = (relay.clone(), state.clone());
            tokio::spawn(async move {
                let mut buffer = vec![0; 64 * 1024];
                loop {
                    if let Ok(read) = upstream.recv(&mut buffer).await {
                        if state.load(Ordering::SeqCst) == PASS {
                            let _ = relay.send_to(&buffer[..read], client).await;
                        }
                    }
                }
            });
        }
        let _ = upstreams[&client].send(&buffer[..read]).await;
    }
}

pub(crate) fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex"))
        .collect()
}
