//! Accepts connections. `axum::serve` cannot limit how long a client takes to send its
//! headers, so this does the same job with that limit and a bounded shutdown.

use std::{net::SocketAddr, time::Duration};

use axum::{
    Router,
    body::Body,
    extract::{ConnectInfo, Request},
    serve::Listener,
};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::{net::TcpListener, sync::watch};
use tower::ServiceExt;

struct Limits {
    /// For the headers of a request, and for an idle connection to send its next one.
    headers: Duration,
    /// For open requests to finish after the signal to stop.
    shutdown: Duration,
}

const LIMITS: Limits = Limits {
    // Longer than the two minutes for which Caddy keeps an idle connection, so that the
    // proxy, not the panel, closes it. The other way round a request could be lost.
    headers: Duration::from_secs(130),
    // Docker kills a container ten seconds after asking it to stop.
    shutdown: Duration::from_secs(8),
};

/// Serves `app` until `stop` resolves, then lets open requests finish for a moment.
pub async fn serve(listener: TcpListener, app: Router, stop: impl Future<Output = ()>) {
    serve_with(listener, app, stop, LIMITS).await;
}

async fn serve_with(
    mut listener: TcpListener,
    app: Router,
    stop: impl Future<Output = ()>,
    limits: Limits,
) {
    let mut http = http1::Builder::new();
    http.timer(TokioTimer::new())
        .header_read_timeout(limits.headers);
    // Every connection holds a receiver: it hears the signal, and its end can be awaited.
    let (stopping, _) = watch::channel(());
    let mut stop = std::pin::pin!(stop);

    loop {
        let (stream, peer): (_, SocketAddr) = tokio::select! {
            // Waits and retries by itself when accepting fails.
            accepted = Listener::accept(&mut listener) => accepted,
            () = &mut stop => break,
        };
        let app = app.clone();
        let service = service_fn(move |mut request: Request<Incoming>| {
            request.extensions_mut().insert(ConnectInfo(peer));
            app.clone().oneshot(request.map(Body::new))
        });
        let connection = http
            .serve_connection(TokioIo::new(stream), service)
            .with_upgrades();
        let mut stopped = stopping.subscribe();
        tokio::spawn(async move {
            let mut connection = std::pin::pin!(connection);
            let ended = tokio::select! {
                ended = &mut connection => ended,
                _ = stopped.changed() => {
                    connection.as_mut().graceful_shutdown();
                    connection.await
                }
            };
            if let Err(error) = ended {
                tracing::debug!(%error, %peer, "connection ended early");
            }
        });
    }

    drop(listener);
    stopping.send_replace(());
    if tokio::time::timeout(limits.shutdown, stopping.closed())
        .await
        .is_err()
    {
        tracing::warn!("some connections were still open and have been cut");
    }
}

#[cfg(test)]
mod tests {
    use std::{
        net::SocketAddr,
        time::{Duration, Instant},
    };

    use axum::{Router, extract::ConnectInfo, routing::get};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        sync::oneshot,
        time::timeout,
    };

    use super::{Limits, serve_with};

    const SOON: Duration = Duration::from_secs(10);

    async fn start(headers: Duration) -> (SocketAddr, oneshot::Sender<()>, impl Future) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let app = Router::new().route(
            "/",
            get(async |ConnectInfo(peer): ConnectInfo<SocketAddr>| peer.to_string()),
        );
        let (stop, stopped) = oneshot::channel();
        let limits = Limits {
            headers,
            shutdown: Duration::from_millis(300),
        };
        let server = tokio::spawn(async move {
            let stopped = async {
                let _ = stopped.await;
            };
            serve_with(listener, app, stopped, limits).await;
        });
        (address, stop, server)
    }

    #[tokio::test]
    async fn answers_with_the_peer_address_and_drops_slow_headers() {
        let (address, _stop, _server) = start(Duration::from_millis(300)).await;
        let mut good = TcpStream::connect(address).await.expect("connect");
        let mut slow = TcpStream::connect(address).await.expect("connect");
        slow.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n")
            .await
            .expect("write");
        good.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .await
            .expect("write");
        let mut reply = String::new();
        good.read_to_string(&mut reply).await.expect("read");
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        let me = good.local_addr().expect("address").to_string();
        assert!(reply.ends_with(&me), "{reply}");

        let mut rest = Vec::new();
        timeout(SOON, slow.read_to_end(&mut rest))
            .await
            .expect("the panel closes the connection")
            .ok();
        assert!(!rest.starts_with(b"HTTP/1.1 200"));
    }

    #[tokio::test]
    async fn a_hung_connection_does_not_hold_up_stopping() {
        let (address, stop, server) = start(Duration::from_secs(60)).await;
        let mut hung = TcpStream::connect(address).await.expect("connect");
        hung.write_all(b"GET / HTTP/1.1\r\n").await.expect("write");
        tokio::time::sleep(Duration::from_millis(50)).await;
        let asked = Instant::now();
        stop.send(()).expect("running");
        timeout(SOON, server).await.expect("stops");
        assert!(asked.elapsed() < SOON);
    }
}
