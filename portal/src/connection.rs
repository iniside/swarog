//! The portal's client connections: each request learns the peer's address and the [`Connection`] it came on, by which
//! a transfer closes a connection whose client no longer takes bytes and learns when its last ones have left.

use std::io::{self, IoSlice};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use axum::extract::connect_info::{ConnectInfo, Connected};
use axum::extract::Request;
use axum::serve::{IncomingStream, Listener};
use futures::task::AtomicWaker;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

/// One client connection as a transfer on it sees it.
#[derive(Default)]
pub(crate) struct Connection {
    cut: AtomicBool,
    writer: AtomicWaker,
    tails: Mutex<Tails>,
}

#[derive(Default)]
struct Tails {
    closed: bool,
    waiting: Vec<oneshot::Sender<()>>,
}

impl Connection {
    /// Closes the connection at its next write, one that waits for the client included.
    pub(crate) fn cut(&self) {
        self.cut.store(true, Ordering::Release);
        self.writer.wake();
    }

    /// Drops `sent` once every byte the server holds for this connection is with the kernel, or the connection is gone.
    pub(crate) fn once_flushed(&self, sent: oneshot::Sender<()>) {
        let mut tails = self.tails.lock().unwrap_or_else(PoisonError::into_inner);
        if !tails.closed {
            tails.waiting.push(sent);
        }
    }

    fn flushed(&self, closed: bool) {
        let mut tails = self.tails.lock().unwrap_or_else(PoisonError::into_inner);
        tails.closed |= closed;
        tails.waiting.clear();
    }

    fn check(&self, cx: &Context<'_>) -> io::Result<()> {
        self.writer.register(cx.waker());
        if self.cut.load(Ordering::Acquire) {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "a transfer on it was dropped"));
        }
        Ok(())
    }
}

/// The portal's listener, whose connections carry a [`Connection`].
pub(crate) struct Connections(pub(crate) TcpListener);

impl Listener for Connections {
    type Io = Tracked;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Tracked, SocketAddr) {
        let (stream, address) = Listener::accept(&mut self.0).await;
        let connection = Arc::default();
        (Tracked { stream, connection }, address)
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.0.local_addr()
    }
}

/// A client's stream with its [`Connection`].
pub(crate) struct Tracked {
    stream: TcpStream,
    connection: Arc<Connection>,
}

impl Drop for Tracked {
    fn drop(&mut self) {
        self.connection.flushed(true);
    }
}

impl AsyncRead for Tracked {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for Tracked {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        self.connection.check(cx)?;
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.connection.check(cx)?;
        Pin::new(&mut self.stream).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    /// hyper flushes the stream only once its own buffer is empty.
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.connection.check(cx)?;
        let flushed = Pin::new(&mut self.stream).poll_flush(cx);
        if let Poll::Ready(Ok(())) = flushed {
            self.connection.flushed(false);
        }
        flushed
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// What the server tells each request of its connection; [`unpack`] takes it apart.
#[derive(Clone)]
pub(crate) struct Peer {
    address: SocketAddr,
    connection: Arc<Connection>,
}

impl Connected<IncomingStream<'_, Connections>> for Peer {
    fn connect_info(stream: IncomingStream<'_, Connections>) -> Self {
        Peer {
            address: *stream.remote_addr(),
            connection: stream.io().connection.clone(),
        }
    }
}

/// `request` with its peer's address as `ConnectInfo<SocketAddr>` and its `Arc<Connection>` in its extensions.
pub(crate) async fn unpack(mut request: Request) -> Request {
    if let Some(ConnectInfo(peer)) = request.extensions_mut().remove::<ConnectInfo<Peer>>() {
        request.extensions_mut().insert(ConnectInfo(peer.address));
        request.extensions_mut().insert(peer.connection);
    }
    request
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::AsyncWriteExt as _;
    use tokio::sync::oneshot::error::TryRecvError;

    use super::*;

    /// A connection the listener accepted, and its client's end.
    async fn connected() -> (Tracked, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        (Connections(listener).accept().await.0, client)
    }

    #[tokio::test]
    async fn a_tail_waits_for_the_flush_or_the_end_of_the_connection() {
        let (mut stream, _client) = connected().await;
        let connection = stream.connection.clone();
        let (sent, mut flushed) = oneshot::channel();
        connection.once_flushed(sent);
        stream.write_all(b"x").await.unwrap();
        assert_eq!(flushed.try_recv(), Err(TryRecvError::Empty), "a write is no flush");
        stream.flush().await.unwrap();
        assert_eq!(flushed.try_recv(), Err(TryRecvError::Closed));

        let (sent, mut before) = oneshot::channel();
        connection.once_flushed(sent);
        drop(stream);
        assert_eq!(before.try_recv(), Err(TryRecvError::Closed));
        let (sent, mut after) = oneshot::channel();
        connection.once_flushed(sent);
        assert_eq!(after.try_recv(), Err(TryRecvError::Closed));
    }

    #[tokio::test]
    async fn a_cut_wakes_a_write_that_waits_for_the_client() {
        let (mut stream, _client) = connected().await;
        let connection = stream.connection.clone();
        let writer = tokio::spawn(async move {
            loop {
                if let Err(error) = stream.write_all(&[0; 1 << 16]).await {
                    return error.kind();
                }
            }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!writer.is_finished());
        connection.cut();
        let ended = tokio::time::timeout(Duration::from_secs(10), writer).await;
        assert_eq!(ended.expect("the write hangs").unwrap(), io::ErrorKind::TimedOut);
    }
}
