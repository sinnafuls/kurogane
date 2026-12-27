//! Accepts TLS connections for the gRPC server, and limits what one that is not serving a
//! node may do: how many there are, how long they last and, without a certificate, how much
//! they may send.

use std::{
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    task::{Context, Poll, Waker},
    time::Duration,
};

use kurogane_db::{PgPool, nodes};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::{OwnedSemaphorePermit, Semaphore, mpsc},
    time::{Instant, Sleep},
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};
use tonic::transport::server::Connected;

use super::authority::fingerprint;

const HANDSHAKE: Duration = Duration::from_secs(10);
/// How long a connection has to start serving a node. Enrolling has to fit in it.
const UNUSED: Duration = Duration::from_secs(30);
/// What is left after a node's stream ends, to deliver why.
const FAREWELL: Duration = Duration::from_secs(5);
/// Connections that do not serve a node, the ones still shaking hands among them.
// shortcut: one pool for every address, so one of them can fill it; give each address its
// own limit when nodes are reported unable to reconnect.
const UNUSED_CONNECTIONS: usize = 128;
/// Enough to enrol, which is all that a connection without a node's certificate can do.
const ANONYMOUS_BYTES: usize = 64 * 1024;

/// What the gRPC handlers know about the connection a call came in on.
#[derive(Clone)]
pub struct Peer(Arc<Shared>);

struct Shared {
    address: IpAddr,
    certificate: Option<[u8; 32]>,
    state: Mutex<State>,
}

struct State {
    /// Node streams being served. While there is one, there is no deadline.
    streams: usize,
    deadline: Instant,
    /// Frees a place for another connection once this one serves a node.
    place: Option<OwnedSemaphorePermit>,
    task: Option<Waker>,
}

/// Keeps the connection open for as long as it lives.
pub struct Serving(Peer);

impl Peer {
    pub fn address(&self) -> IpAddr {
        self.0.address
    }

    /// The SHA-256 of the client certificate, if one was presented.
    pub fn certificate(&self) -> Option<[u8; 32]> {
        self.0.certificate
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn serving(&self) -> Serving {
        let mut state = self.state();
        state.streams += 1;
        state.place = None;
        Serving(self.clone())
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.streams -= 1;
        if state.streams == 0 {
            state.deadline = Instant::now() + FAREWELL;
            if let Some(task) = state.task.take() {
                task.wake();
            }
        }
    }
}

pub struct NodeStream {
    tls: TlsStream<TcpStream>,
    peer: Peer,
    timer: Pin<Box<Sleep>>,
    /// Bytes it may still send. Unlimited when absent.
    budget: Option<usize>,
}

impl NodeStream {
    /// Fails the connection once its deadline has passed. Registers the task, so that it is
    /// woken then even when the peer says nothing.
    fn check(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        let mut state = self.peer.state();
        state.task = Some(cx.waker().clone());
        if state.streams > 0 {
            return Ok(());
        }
        let deadline = state.deadline;
        drop(state);
        if self.timer.deadline() != deadline {
            self.timer.as_mut().reset(deadline);
        }
        match self.timer.as_mut().poll(cx) {
            Poll::Ready(()) => Err(io::ErrorKind::TimedOut.into()),
            Poll::Pending => Ok(()),
        }
    }
}

impl AsyncRead for NodeStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.check(cx)?;
        let before = buffer.filled().len();
        let read = Pin::new(&mut self.tls).poll_read(cx, buffer);
        let count = buffer.filled().len() - before;
        if let Some(budget) = &mut self.budget {
            let Some(left) = budget.checked_sub(count) else {
                return Poll::Ready(Err(io::ErrorKind::FileTooLarge.into()));
            };
            *budget = left;
        }
        read
    }
}

impl AsyncWrite for NodeStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.check(cx)?;
        Pin::new(&mut self.tls).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check(cx)?;
        Pin::new(&mut self.tls).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check(cx)?;
        Pin::new(&mut self.tls).poll_shutdown(cx)
    }
}

impl Connected for NodeStream {
    type ConnectInfo = Peer;

    fn connect_info(&self) -> Peer {
        self.peer.clone()
    }
}

/// Accepts for as long as the receiver is held, handing over each finished handshake.
pub async fn accept(
    listener: TcpListener,
    tls: TlsAcceptor,
    db: PgPool,
    accepted: mpsc::Sender<io::Result<NodeStream>>,
) {
    let places = Arc::new(Semaphore::new(UNUSED_CONNECTIONS));
    loop {
        let (stream, address) = tokio::select! {
            new = listener.accept() => match new {
                Ok(new) => new,
                Err(error) => {
                    // Usually out of file descriptors, which waiting can cure.
                    tracing::warn!(%error, "could not accept a node connection");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
            },
            () = accepted.closed() => return,
        };
        let Ok(place) = places.clone().try_acquire_owned() else {
            tracing::debug!(%address, "too many unused node connections; refusing one");
            continue;
        };
        tokio::spawn(handshake(
            stream,
            address,
            tls.clone(),
            db.clone(),
            place,
            accepted.clone(),
        ));
    }
}

async fn handshake(
    stream: TcpStream,
    address: SocketAddr,
    tls: TlsAcceptor,
    db: PgPool,
    place: OwnedSemaphorePermit,
    accepted: mpsc::Sender<io::Result<NodeStream>>,
) {
    if let Err(error) = stream.set_nodelay(true) {
        tracing::debug!(%error, "could not set TCP_NODELAY");
    }
    let tls = match tokio::time::timeout(HANDSHAKE, tls.accept(stream)).await {
        Ok(Ok(tls)) => tls,
        Ok(Err(error)) => {
            tracing::debug!(%error, %address, "a node TLS handshake failed");
            return;
        }
        Err(_) => return,
    };
    let certificate = tls
        .get_ref()
        .1
        .peer_certificates()
        .and_then(<[_]>::first)
        .map(|leaf| fingerprint(leaf));
    // A revoked certificate still passes TLS, so only a current one lifts the limit.
    let known = match certificate {
        Some(fingerprint) => match nodes::find_by_fingerprint(&db, &fingerprint).await {
            Ok(node) => node.is_some(),
            Err(error) => {
                tracing::warn!(%error, "could not look up a node's certificate");
                false
            }
        },
        None => false,
    };
    let deadline = Instant::now() + UNUSED;
    let peer = Peer(Arc::new(Shared {
        address: address.ip().to_canonical(),
        certificate,
        state: Mutex::new(State {
            streams: 0,
            deadline,
            place: Some(place),
            task: None,
        }),
    }));
    let stream = NodeStream {
        tls,
        peer,
        timer: Box::pin(tokio::time::sleep_until(deadline)),
        budget: (!known).then_some(ANONYMOUS_BYTES),
    };
    // Fails only when the server has stopped.
    let _ = accepted.send(Ok(stream)).await;
}
