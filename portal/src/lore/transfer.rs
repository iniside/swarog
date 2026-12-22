//! A file of any size as a stream of its bytes, read through `StorageService.Get` (D2 of the plan
//! `large-files-media-preview`). [`Lore::open`] reads the root and the first leaf, which show most of what
//! makes a file unreadable before a response has begun; [`File::stream`] then reads a byte range in order.
//!
//! A download asks for at most [`WINDOW_REQUESTS`] fragments and [`WINDOW_BYTES`] ahead of its client, and
//! may hold [`PATH_BYTES`] of lists beside them. Its
//! task takes loreserver's answers whether or not the client reads, so a client that stops holds that
//! buffer and nothing of loreserver's or of the connection. Each fragment is checked against its hash
//! (plain BLAKE3 of the decoded bytes, of the raw bytes for a list) before any of it is sent.
//!
//! The parts between the client and the end of the range wait in one queue in the order of their
//! offsets. A list stands in it for the fragments it has not yet asked for, and the first list of the
//! queue is asked first: that walks nested lists depth first whatever their shape.

use std::collections::VecDeque;
use std::ops::Range;
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::task::{ready, Context, Poll};
use std::time::Duration;

use futures::Stream;
use lore_wire::lore::model::v1::{Address, Fragment};
use lore_wire::lore::storage::v1::storage_service_client::StorageServiceClient;
use lore_wire::lore::storage::v1::GetResponse;
use lorefragment::{FRAGMENTED, OBLITERATION};
use tokio::sync::mpsc::{self, UnboundedSender};
use tokio::time::Instant;
use tonic::codegen::tokio_stream::wrappers::UnboundedReceiverStream;
use tonic::codegen::Bytes;
use tonic::transport::Channel;
use tonic::{Code, Status, Streaming};

use super::fragments::{corrupt, item, Hash, List, ANSWER_OVERHEAD, HOLE, MAX_DEPTH};
use super::{Lore, LoreError, RepositoryId};

/// The most bytes one download asks for or holds ahead of its client, the lists that came ahead of their
/// turn included. The lists on the path being read are taken also when there is no room, so a download
/// holds at most this and [`PATH_BYTES`].
pub(crate) const WINDOW_BYTES: u64 = 4 << 20;
/// The most fragments one download has asked for or holds ahead of its client.
pub(crate) const WINDOW_REQUESTS: usize = 64;
/// The most bytes of a fragment, stored or decoded (Lore's `FRAGMENT_SIZE_THRESHOLD`); a larger window is
/// a list's.
const FRAGMENT_MAX: u64 = 256 * 1024;
/// The most bytes of the lists from the root to the fragment being read.
const PATH_BYTES: u64 = MAX_DEPTH as u64 * FRAGMENT_MAX;

static ZEROS: [u8; FRAGMENT_MAX as usize] = [0; FRAGMENT_MAX as usize];

/// What [`Lore::open`] made of a file.
pub(crate) enum Opened {
    Ready(Box<File>),
    /// Its root or first leaf is obliterated or in a codec the portal does not decode (Oodle).
    CannotPreview {
        size: u64,
    },
}

/// A file whose root and first leaf were read and are sound. It holds one `Get` call open at loreserver;
/// dropping it ends that call.
pub(crate) struct File {
    size: u64,
    address: Address,
    first: Bytes,
    /// What reading on takes; none when `first` is the whole file.
    rest: Option<Rest>,
}

struct Rest {
    get: Get,
    root: List,
    /// The nodes the open read on its way to the first leaf.
    known: Vec<(Hash, Node)>,
    repository: RepositoryId,
    bound: Duration,
}

/// The bytes of a range, in order. It yields exactly the range's length and then ends, or ends with one
/// error, never short without one. Dropping it ends the read at loreserver.
pub(crate) struct Download {
    /// The bytes still owed.
    left: u64,
    first: Option<Bytes>,
    receive: Option<mpsc::Receiver<Result<Bytes, LoreError>>>,
}

impl Lore {
    /// Reads the root and the first leaf of the content at `address` in `repository`, both within the
    /// request bound. A missing fragment is [`LoreError::NotFound`], a damaged one `DATA_LOSS`. An empty
    /// file (a zero hash) is answered without a call, so loreserver has checked no right for it.
    ///
    /// The caller owes what this does not do:
    /// - the right to read: that `address` came from `repository` by a read with this caller's `token`;
    /// - how many files are open and streaming at once, and any wait for a place, before this call;
    /// - the client's own bounds: a client that reads slowly or not at all is waited for without end.
    pub(crate) async fn open(
        &self,
        repository: &RepositoryId,
        token: &str,
        address: Address,
    ) -> Result<Opened, LoreError> {
        if address.hash.as_ref() == HOLE {
            return Ok(Opened::Ready(Box::new(File {
                size: 0,
                address,
                first: Bytes::new(),
                rest: None,
            })));
        }
        let shown = show(&address);
        self.open_stored(repository, token, address)
            .await
            .inspect_err(|e| tracing::warn!("opening {shown} of repository {}: {e}", repository.hex()))
    }

    async fn open_stored(&self, repository: &RepositoryId, token: &str, address: Address) -> Result<Opened, LoreError> {
        let hash: Hash = address
            .hash
            .as_ref()
            .try_into()
            .map_err(|_| corrupt("the address has no 32-byte hash"))?;
        let (send, receive) = mpsc::unbounded_channel();
        let request = self.request(UnboundedReceiverStream::new(receive), Some(repository), token)?;
        let mut client = StorageServiceClient::new(self.transfer_channel())
            .max_decoding_message_size(FRAGMENT_MAX as usize + ANSWER_OVERHEAD);
        self.bounded(async move {
            // The receiver lives in the request until the call ends, so this send cannot fail.
            let _ = send.send(address.clone());
            let mut get = Get {
                send,
                context: address.context.clone(),
                answers: client.get(request).await?.into_inner(),
            };
            let (answered, fragment, payload) = get.next().await?;
            if answered != hash {
                return Err(corrupt("the first answer is not the root"));
            }
            let size = fragment.size_content;
            let Some(root) = Node::checked(&hash, fragment, &payload)? else {
                return Ok(Opened::CannotPreview { size });
            };
            if !root.is_list() {
                return Ok(Opened::Ready(Box::new(File {
                    size,
                    address,
                    first: root.bytes,
                    rest: None,
                })));
            }
            let root = List::root(&root.fragment, root.bytes)?;
            let start = root.window().start;
            let mut reader = Reader::new(get, root.clone(), start..start + 1);
            let mut known = Vec::new();
            let first = loop {
                reader.fill()?;
                if let Some(Part::Leaf { content, .. }) = reader.queue.front() {
                    break content.clone();
                }
                let Some(node) = reader.take().await? else {
                    return Ok(Opened::CannotPreview { size });
                };
                known.push(node);
            };
            Ok(Opened::Ready(Box::new(File {
                size,
                address,
                first,
                rest: Some(Rest {
                    get: reader.get,
                    root,
                    known,
                    repository: *repository,
                    bound: self.request,
                }),
            })))
        })
        .await
    }

    /// One of the connections kept for transfers, in turn.
    fn transfer_channel(&self) -> Channel {
        let turn = self.next_transfer.fetch_add(1, Ordering::Relaxed);
        self.transfers[turn % self.transfers.len()].clone()
    }
}

impl File {
    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    /// The content address; the same bytes always have the same hash.
    pub(crate) fn address(&self) -> &Address {
        &self.address
    }

    /// The first leaf: at least one byte unless the file is empty, at most 256 KiB, often not the whole
    /// file.
    pub(crate) fn first(&self) -> &Bytes {
        &self.first
    }

    /// The bytes of `range`, cut to the file. Past the first leaf a task reads them, so this needs a
    /// runtime. Each answer of loreserver has the request bound to arrive in, counted only while one is
    /// awaited; a fault past the first leaf (also a fragment that is obliterated or in a codec the portal
    /// does not decode) ends the stream with an error and is logged. The caller must let that error cut
    /// its response, never end it as if it were whole.
    pub(crate) fn stream(self, range: Range<u64>) -> Download {
        let end = range.end.min(self.size);
        let start = range.start.min(end);
        let left = end - start;
        let Some(rest) = self.rest.filter(|_| left > 0 && end > self.first.len() as u64) else {
            // Without a `rest` the first leaf is the whole file.
            return Download {
                left,
                first: (left > 0).then(|| self.first.slice(start as usize..end as usize)),
                receive: None,
            };
        };
        let base = rest.root.window().start;
        let mut reader = Reader::new(rest.get, rest.root, base + start..base + end);
        reader.known = rest.known;
        let (send, receive) = mpsc::channel(1);
        let (repository, bound, shown) = (rest.repository, rest.bound, show(&self.address));
        tokio::spawn(async move {
            // `run` takes the reader, so its buffer and its call are gone before the client takes the error.
            if let Err(e) = reader.run(&send, bound).await {
                tracing::warn!("a download of {shown} of repository {} is cut: {e}", repository.hex());
                let _ = send.send(Err(e)).await;
            }
        });
        Download {
            left,
            first: None,
            receive: Some(receive),
        }
    }
}

impl Stream for Download {
    type Item = Result<Bytes, LoreError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.left == 0 {
            return Poll::Ready(None);
        }
        let next = match (self.first.take(), &mut self.receive) {
            (Some(first), _) => Some(Ok(first)),
            (None, Some(receive)) => ready!(receive.poll_recv(cx)),
            (None, None) => None,
        };
        Poll::Ready(Some(match next {
            Some(Ok(bytes)) => {
                self.left = self.left.saturating_sub(bytes.len() as u64);
                Ok(bytes)
            }
            failed => {
                self.left = 0;
                // A task that ended without a word (a panic, a runtime going down) is a cut too.
                failed.unwrap_or_else(|| {
                    Err(LoreError::Failed {
                        code: Code::Aborted,
                        message: "the read stopped before the end of the file".to_string(),
                    })
                })
            }
        }))
    }
}

/// One `Get` call.
struct Get {
    send: UnboundedSender<Address>,
    context: Bytes,
    answers: Streaming<GetResponse>,
}

impl Get {
    fn ask(&self, hash: &Hash) {
        // A closed receiver ends the call, which the next answer reports.
        let _ = self.send.send(Address {
            hash: Bytes::copy_from_slice(hash),
            context: self.context.clone(),
        });
    }

    /// The next answer, whichever fragment it is for. Dropping the future loses no answer.
    async fn next(&mut self) -> Result<(Hash, Fragment, Bytes), Status> {
        let answer = self
            .answers
            .message()
            .await?
            .ok_or_else(|| corrupt("the stream ended early"))?;
        let hash = answer
            .address
            .as_ref()
            .filter(|address| address.context == self.context)
            .and_then(|address| Hash::try_from(address.hash.as_ref()).ok())
            .ok_or_else(|| corrupt("an answer for an address not asked for"))?;
        let (fragment, payload) = item(answer)?;
        Ok((hash, fragment, payload))
    }
}

/// A fragment that is what its hash says: a list's raw bytes, or a leaf's decoded ones.
#[derive(Clone)]
struct Node {
    fragment: Fragment,
    bytes: Bytes,
}

impl Node {
    /// The fragment `hash` names, or `None` for a form the portal cannot read (obliterated, or a codec it
    /// does not decode).
    fn checked(hash: &Hash, fragment: Fragment, payload: &[u8]) -> Result<Option<Node>, Status> {
        if fragment.flags & OBLITERATION != 0 {
            return Ok(None);
        }
        let bytes = if fragment.flags & FRAGMENTED != 0 {
            if payload.len() as u64 > FRAGMENT_MAX {
                return Err(corrupt("a fragment list is larger than Lore allows"));
            }
            // A copy: a slice of the answer would keep the connection's larger buffer.
            Bytes::copy_from_slice(payload)
        } else {
            match lorefragment::decode(fragment.flags, fragment.size_content, payload, FRAGMENT_MAX) {
                Ok(Some(content)) => content.into(),
                Ok(None) => return Ok(None),
                Err(e) => return Err(corrupt(&e.to_string())),
            }
        };
        if blake3::hash(&bytes) != *hash {
            return Err(corrupt("a fragment's bytes do not match its hash"));
        }
        Ok(Some(Node { fragment, bytes }))
    }

    fn is_list(&self) -> bool {
        self.fragment.flags & FRAGMENTED != 0
    }
}

/// One piece of the range between the client and its end.
enum Part {
    /// Asked for, not answered.
    Asked(Wanted),
    /// A small list that came ahead of its turn when there was no room; it is asked for again once it is
    /// first.
    Later(Wanted),
    /// Checked content, or a piece of a hole, that starts at `start`.
    Leaf { content: Bytes, start: u64 },
    /// The references of a list not asked for yet.
    List(Branch),
}

/// A fragment a list names, `depth` being that list's.
#[derive(Clone)]
struct Wanted {
    hash: Hash,
    window: Range<u64>,
    depth: usize,
}

impl Wanted {
    fn is_wide(&self) -> bool {
        is_wide(&self.window)
    }
}

/// A window no leaf fills: its fragment must be a list.
fn is_wide(window: &Range<u64>) -> bool {
    window.end - window.start > FRAGMENT_MAX
}

struct Branch {
    list: List,
    /// The next reference to look at.
    next: usize,
    /// Where what is still to be queued starts; the window's start until some of it was.
    from: u64,
}

impl Branch {
    fn new(list: List) -> Branch {
        let from = list.window().start;
        Branch { list, next: 0, from }
    }

    fn is_wide(&self) -> bool {
        is_wide(self.list.window())
    }

    /// The next piece that touches `range`: a fragment to ask for, or a piece of a hole.
    fn pull(&mut self, range: &Range<u64>) -> Option<Part> {
        loop {
            let (hash, window) = self.list.get(self.next)?;
            let start = window.start.max(self.from).max(range.start);
            if start >= range.end {
                return None;
            }
            if start >= window.end {
                self.next += 1;
                continue;
            }
            if hash != HOLE {
                self.from = window.end;
                return Some(Part::Asked(Wanted {
                    hash,
                    window,
                    depth: self.list.depth(),
                }));
            }
            // The length is bounded, not the end: offsets reach up to `u64::MAX`.
            let length = (window.end - start).min(FRAGMENT_MAX);
            self.from = start + length;
            let content = Bytes::from_static(&ZEROS[..length as usize]);
            return Some(Part::Leaf { content, start });
        }
    }
}

/// The read of one range.
struct Reader {
    get: Get,
    range: Range<u64>,
    queue: VecDeque<Part>,
    /// Nodes already read, used by the first [`Reader::fill`] in place of asking.
    known: Vec<(Hash, Node)>,
    /// The bytes in the client's channel: it took them once the channel has room again.
    lent: u64,
}

impl Reader {
    fn new(get: Get, root: List, range: Range<u64>) -> Reader {
        Reader {
            get,
            range,
            queue: VecDeque::from([Part::List(Branch::new(root))]),
            known: Vec::new(),
            lent: 0,
        }
    }

    /// Sends the range to `client`, then answers; also once the client is gone. `bound` is how long an
    /// answer may take while one is awaited.
    async fn run(mut self, client: &mpsc::Sender<Result<Bytes, LoreError>>, bound: Duration) -> Result<(), LoreError> {
        let mut deadline = Instant::now() + bound;
        loop {
            let idle = !self.is_waiting();
            self.fill()?;
            debug_assert!(self.holds() <= WINDOW_BYTES + PATH_BYTES, "{} bytes held", self.holds());
            if idle {
                deadline = Instant::now() + bound;
            }
            let waiting = self.is_waiting();
            let leaf = match self.queue.front() {
                None => return Ok(()),
                Some(Part::Leaf { content, start }) => Some(self.cut(content, *start)),
                Some(_) if waiting => None,
                Some(_) => return Err(corrupt("the read has nothing to wait for").into()),
            };
            tokio::select! {
                () = client.closed() => return Ok(()),
                room = client.reserve(), if leaf.is_some() => {
                    let (Ok(room), Some(leaf)) = (room, leaf) else { return Ok(()) };
                    self.lent = self.queue.pop_front().map_or(0, |part| part.holds());
                    room.send(Ok(leaf));
                }
                answer = tokio::time::timeout_at(deadline, self.take()), if waiting => {
                    if answer.map_err(|_| LoreError::Timeout)??.is_none() {
                        return Err(Status::failed_precondition("a fragment is stored in a form the portal cannot read").into());
                    }
                    deadline = Instant::now() + bound;
                }
            }
        }
    }

    /// Asks for what the window has room for.
    fn fill(&mut self) -> Result<(), Status> {
        while let Some(at) = self.next_to_ask() {
            let holds = self.holds();
            let parts = self.queue.iter().filter(|part| !matches!(part, Part::List(_))).count();
            match &mut self.queue[at] {
                Part::List(branch) => {
                    // A part of `WINDOW_REQUESTS` is always left for the first list: a list counts as one
                    // until it is taken in, and nothing behind it is asked for before its own.
                    if parts >= WINDOW_REQUESTS || (branch.is_wide() && holds + FRAGMENT_MAX > WINDOW_BYTES) {
                        break;
                    }
                    match branch.pull(&self.range) {
                        None => {
                            self.queue.remove(at);
                        }
                        Some(part) => {
                            self.queue.insert(at, part);
                            self.ask(at)?;
                        }
                    }
                }
                Part::Later(wanted) => {
                    self.queue[at] = Part::Asked(wanted.clone());
                    self.ask(at)?;
                }
                Part::Asked(_) | Part::Leaf { .. } => break,
            }
        }
        self.known = Vec::new();
        Ok(())
    }

    /// The bytes held or asked for, those with the client included.
    fn holds(&self) -> u64 {
        self.lent + self.queue.iter().map(Part::holds).sum::<u64>()
    }

    /// The first part with something to ask for. Nothing is asked past a wide fragment not yet
    /// answered, whose leaves come before all that follows it.
    fn next_to_ask(&self) -> Option<usize> {
        for (at, part) in self.queue.iter().enumerate() {
            match part {
                Part::List(_) => return Some(at),
                Part::Later(_) if at == 0 => return Some(at),
                Part::Asked(wanted) if wanted.is_wide() => return None,
                _ => {}
            }
        }
        None
    }

    /// Asks for the fragment of the part at `at`, unless it is known or asked for already.
    fn ask(&mut self, at: usize) -> Result<(), Status> {
        let Part::Asked(Wanted { hash, .. }) = &self.queue[at] else {
            return Ok(());
        };
        let hash = *hash;
        if let Some((_, node)) = self.known.iter().find(|(known, _)| *known == hash) {
            let node = node.clone();
            return self.place(&hash, &node);
        }
        let asked = |part: &Part| matches!(part, Part::Asked(wanted) if wanted.hash == hash);
        if self.queue.iter().filter(|part| asked(part)).count() == 1 {
            self.get.ask(&hash);
        }
        Ok(())
    }

    /// Takes one answer into the queue and returns it; `None` for a fragment the portal cannot read.
    /// Dropping the future loses no answer.
    async fn take(&mut self) -> Result<Option<(Hash, Node)>, Status> {
        let (hash, fragment, payload) = self.get.next().await?;
        let Some(node) = Node::checked(&hash, fragment, &payload)? else {
            return Ok(None);
        };
        self.place(&hash, &node)?;
        Ok(Some((hash, node)))
    }

    /// Puts `node` in every part that waits for `hash`.
    fn place(&mut self, hash: &Hash, node: &Node) -> Result<(), Status> {
        let mut placed = false;
        for at in 0..self.queue.len() {
            let Part::Asked(wanted) = &self.queue[at] else { continue };
            if wanted.hash != *hash {
                continue;
            }
            let wanted = wanted.clone();
            let window = wanted.window.clone();
            if window.end - window.start != node.fragment.size_content {
                return Err(corrupt("a fragment's size differs from the window its list gives it"));
            }
            placed = true;
            let part = if node.is_list() {
                let list = List::new(&node.fragment, node.bytes.clone(), window, wanted.depth + 1)?;
                // The first part is on the path; the room of a wide list was taken when it was asked for.
                if at == 0 || wanted.is_wide() || self.holds() + list.size() <= WINDOW_BYTES {
                    Part::List(Branch::new(list))
                } else {
                    Part::Later(wanted)
                }
            } else {
                Part::Leaf {
                    content: node.bytes.clone(),
                    start: window.start,
                }
            };
            self.queue[at] = part;
        }
        if !placed {
            return Err(corrupt("an answer for an address not asked for"));
        }
        Ok(())
    }

    fn is_waiting(&self) -> bool {
        self.queue.iter().any(|part| matches!(part, Part::Asked(_)))
    }

    /// The bytes of a leaf at `start` that lie in the range.
    fn cut(&self, content: &Bytes, start: u64) -> Bytes {
        let from = self.range.start.saturating_sub(start) as usize;
        let to = (self.range.end - start).min(content.len() as u64) as usize;
        content.slice(from..to)
    }
}

impl Part {
    /// The bytes the part holds, or may once it is answered.
    fn holds(&self) -> u64 {
        match self {
            Part::Asked(wanted) | Part::Later(wanted) => (wanted.window.end - wanted.window.start).min(FRAGMENT_MAX),
            Part::Leaf { content, .. } => content.len() as u64,
            // What is left of a small list's window stays taken for its leaves.
            Part::List(branch) if !branch.is_wide() => branch.list.size() + (branch.list.window().end - branch.from),
            Part::List(branch) => branch.list.size(),
        }
    }
}

/// An address as the logs show it.
fn show(address: &Address) -> String {
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    format!("{}-{}", hex(&address.hash), hex(&address.context))
}

#[cfg(test)]
#[path = "transfer_tests.rs"]
mod tests;
