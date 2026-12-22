//! How many file transfers run at once, how long each may take, and the wait for a place (D4 of the plan
//! `large-files-media-preview`). A transfer holds its [`Slot`] from before its file is opened until its last byte has
//! left the portal; [`body`] is the response body that drops one whose client is too slow.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::pin::{pin, Pin};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{ready, Context, Poll};
use std::time::Duration;

use axum::body::Body;
use futures::{Stream, StreamExt as _};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use tonic::codegen::Bytes;
use tracing::Instrument as _;

use crate::connection::Connection;
use crate::limiter::bucket_key;
use crate::lore::transfer::Download;
use crate::session::Session;
use crate::visitor::Visitor;

/// What a refused reader is told to wait, by `Retry-After` and by the page.
pub(crate) const RETRY_SECONDS: u64 = 30;

/// The bounds of one kind of transfer.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    /// The most at once for one [`Reader`], for the portal, and for its visitors together.
    pub(crate) reader: usize,
    pub(crate) portal: usize,
    pub(crate) visitors: usize,
    /// How long a request waits for a place, and the most that wait for one reader and in the portal.
    pub(crate) wait: Duration,
    pub(crate) reader_waiting: usize,
    pub(crate) portal_waiting: usize,
    /// A transfer that moves less than `least` bytes in a `window` is dropped.
    pub(crate) window: Duration,
    pub(crate) least: u64,
    /// The longest a transfer of a user and of a visitor lasts.
    pub(crate) longest: Duration,
    pub(crate) visitor_longest: Duration,
}

impl Limits {
    pub(crate) const TRANSFERS: Limits = Limits {
        reader: 8,
        portal: 64,
        visitors: 32,
        wait: Duration::from_secs(10),
        reader_waiting: 16,
        portal_waiting: 128,
        window: Duration::from_secs(60),
        least: 1 << 20,
        longest: Duration::from_secs(6 * 60 * 60),
        visitor_longest: Duration::from_secs(60 * 60),
    };

    /// The images of the media route: a page's pictures come at once and share their reader's line.
    pub(crate) const IMAGES: Limits = Limits {
        reader: 48,
        portal: 128,
        visitors: 64,
        wait: Duration::from_secs(30),
        reader_waiting: 48,
        portal_waiting: 128,
        window: Duration::from_secs(60),
        least: 64 << 10,
        longest: Duration::from_secs(10 * 60),
        visitor_longest: Duration::from_secs(10 * 60),
    };
}

/// Whose transfers count together: a user's over all sessions, or those of a visitor's address (as [`bucket_key`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Reader {
    User(String),
    Visitor(IpAddr),
}

impl Reader {
    pub(crate) fn of(session: Option<&Session>, Visitor(address): Visitor) -> Reader {
        match session {
            Some(session) => Reader::User(session.user_id.clone()),
            None => Reader::Visitor(bucket_key(address)),
        }
    }

    fn is_visitor(&self) -> bool {
        matches!(self, Reader::Visitor(_))
    }
}

/// No place came free in time, or too many wait already.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Busy;

/// The places of one kind of transfer.
pub(crate) struct Slots {
    limits: Limits,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    running: usize,
    visitors: usize,
    /// The running transfers of each reader that has one.
    readers: HashMap<Reader, usize>,
    /// Who waits, the longest first. None of them fits: every place that comes free goes to the first it fits.
    queue: VecDeque<Queued>,
    next: u64,
}

struct Queued {
    id: u64,
    reader: Reader,
    granted: oneshot::Sender<()>,
}

impl State {
    fn fits(&self, limits: &Limits, reader: &Reader) -> bool {
        self.running < limits.portal
            && self.readers.get(reader).copied().unwrap_or(0) < limits.reader
            && (!reader.is_visitor() || self.visitors < limits.visitors)
    }

    fn start(&mut self, reader: &Reader) {
        self.running += 1;
        self.visitors += usize::from(reader.is_visitor());
        *self.readers.entry(reader.clone()).or_default() += 1;
    }

    fn finish(&mut self, limits: &Limits, reader: &Reader) {
        self.running -= 1;
        self.visitors -= usize::from(reader.is_visitor());
        if let Some(count) = self.readers.get_mut(reader) {
            *count -= 1;
            if *count == 0 {
                self.readers.remove(reader);
            }
        }
        while let Some(at) = self.queue.iter().position(|queued| self.fits(limits, &queued.reader)) {
            let Some(queued) = self.queue.remove(at) else { break };
            self.start(&queued.reader);
            // A turn that is gone took itself out of the queue, so this one is there to take it.
            let _ = queued.granted.send(());
        }
    }
}

impl Slots {
    pub(crate) fn new(limits: Limits) -> Arc<Slots> {
        Arc::new(Slots {
            limits,
            state: Mutex::default(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A place for `reader`, waited for within the limits. Dropping the future gives up the wait.
    pub(crate) async fn acquire(self: &Arc<Self>, reader: Reader) -> Result<Slot, Busy> {
        let (mut turn, granted) = {
            let mut state = self.lock();
            if state.fits(&self.limits, &reader) {
                state.start(&reader);
                return Ok(Slot {
                    slots: self.clone(),
                    reader,
                });
            }
            let waiting = state.queue.iter().filter(|queued| queued.reader == reader).count();
            if waiting >= self.limits.reader_waiting || state.queue.len() >= self.limits.portal_waiting {
                return Err(Busy);
            }
            let (send, granted) = oneshot::channel();
            let id = state.next;
            state.next += 1;
            state.queue.push_back(Queued {
                id,
                reader: reader.clone(),
                granted: send,
            });
            let turn = Turn {
                slots: self,
                id,
                reader,
                claimed: false,
            };
            (turn, granted)
        };
        match tokio::time::timeout(self.limits.wait, granted).await {
            Ok(Ok(())) => {
                turn.claimed = true;
                Ok(Slot {
                    slots: self.clone(),
                    reader: turn.reader.clone(),
                })
            }
            _ => Err(Busy),
        }
    }

    /// How many transfers run and how many wait.
    #[cfg(test)]
    pub(crate) fn load(&self) -> (usize, usize) {
        let state = self.lock();
        (state.running, state.queue.len())
    }
}

/// A wait in the queue: dropped unclaimed, it leaves the queue or gives back the place it was granted.
struct Turn<'a> {
    slots: &'a Slots,
    id: u64,
    reader: Reader,
    claimed: bool,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        if self.claimed {
            return;
        }
        let mut state = self.slots.lock();
        match state.queue.iter().position(|queued| queued.id == self.id) {
            Some(at) => drop(state.queue.remove(at)),
            None => state.finish(&self.slots.limits, &self.reader),
        }
    }
}

/// A place taken by one transfer, given back when dropped.
pub(crate) struct Slot {
    slots: Arc<Slots>,
    reader: Reader,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.slots.lock().finish(&self.slots.limits, &self.reader);
    }
}

/// The time a transfer has: a new window each time enough bytes moved in the last, up to its end.
struct Pace {
    window: Duration,
    least: u64,
    moved: u64,
    window_ends: Instant,
    ends: Instant,
}

impl Pace {
    fn new(limits: &Limits, visitor: bool) -> Pace {
        let now = Instant::now();
        let longest = if visitor {
            limits.visitor_longest
        } else {
            limits.longest
        };
        Pace {
            window: limits.window,
            least: limits.least,
            moved: 0,
            window_ends: now + limits.window,
            ends: now + longest,
        }
    }

    /// What `work` answers, or why the transfer is to be dropped before it does.
    async fn within<T>(&mut self, work: impl Future<Output = T>) -> Result<T, &'static str> {
        let mut work = pin!(work);
        loop {
            let limit = self.window_ends.min(self.ends);
            if Instant::now() < limit {
                if let Ok(done) = tokio::time::timeout_at(limit, &mut work).await {
                    return Ok(done);
                }
            }
            if limit == self.ends {
                return Err("it lasted too long");
            }
            if self.moved < self.least {
                return Err("its client takes too little");
            }
            self.moved = 0;
            self.window_ends = Instant::now() + self.window;
        }
    }
}

/// The response body of `download`, `length` bytes. It ends with an error, which makes hyper close the connection short
/// of its `Content-Length`, when the read fails or the transfer is dropped for its [`Limits`]; a dropped one also
/// closes `connection`, whose client may never take another byte. `slot` is held until the last byte left the portal.
pub(crate) fn body(download: Download, length: u64, slot: Slot, connection: Option<Arc<Connection>>) -> Body {
    let (send, receive) = mpsc::channel(1);
    let (sent, all_sent) = oneshot::channel();
    let watched = connection.clone();
    let task = async move {
        if let Err(why) = carry(download, send, all_sent, &slot).await {
            tracing::warn!("a transfer of {:?} is dropped: {why}", slot.reader);
            if let Some(connection) = watched {
                connection.cut();
            }
        }
    };
    tokio::spawn(task.in_current_span());
    Body::from_stream(Transfer {
        left: length,
        receive,
        sent: Some(sent),
        connection,
    })
}

/// Hands `download` to the body until it ends or its client is gone; an error says why it is to be dropped.
async fn carry(
    mut download: Download,
    send: mpsc::Sender<io::Result<Bytes>>,
    all_sent: oneshot::Receiver<()>,
    slot: &Slot,
) -> Result<(), &'static str> {
    let mut pace = Pace::new(&slot.slots.limits, slot.reader.is_visitor());
    loop {
        let next = tokio::select! {
            () = send.closed() => return Ok(()),
            next = pace.within(download.next()) => next?,
        };
        let Some(next) = next else { break };
        let (failed, length) = (next.is_err(), next.as_ref().map_or(0, |bytes| bytes.len() as u64));
        let Ok(room) = pace.within(send.reserve()).await? else {
            return Ok(());
        };
        room.send(next.map_err(io::Error::other));
        if failed {
            return Ok(());
        }
        pace.moved += length;
    }
    // Resolves by the sender's drop: the body's, or the connection's once it is flushed.
    let _ = pace.within(all_sent).await?;
    Ok(())
}

/// The body's end of a transfer.
struct Transfer {
    left: u64,
    receive: mpsc::Receiver<io::Result<Bytes>>,
    sent: Option<oneshot::Sender<()>>,
    connection: Option<Arc<Connection>>,
}

impl Stream for Transfer {
    type Item = io::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.left == 0 {
            return Poll::Ready(None);
        }
        let next = ready!(self.receive.poll_recv(cx));
        let next = next.unwrap_or_else(|| Err(io::Error::other("the transfer was dropped")));
        self.left = match &next {
            Ok(bytes) => self.left.saturating_sub(bytes.len() as u64),
            Err(_) => 0,
        };
        Poll::Ready(Some(next))
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        if let (Some(sent), Some(connection)) = (self.sent.take(), &self.connection) {
            connection.once_flushed(sent);
        }
    }
}

#[cfg(test)]
#[path = "transfers_tests.rs"]
mod tests;
