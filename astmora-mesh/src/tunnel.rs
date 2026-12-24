use std::{
    future::Future,
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, RwLock},
    task::{Context, Poll},
    time::Duration,
};

use iroh::endpoint::{Connection, RecvStream, SendStream};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::{watch, Mutex},
    task::JoinHandle,
};
use tracing::{debug, info, warn};

use crate::alpn::PeerAuthInfo;
use crate::forward::{
    is_transient_accept_error, ACCEPT_RETRY_BACKOFF_MAX, ACCEPT_RETRY_BACKOFF_MIN,
};

/// Hard deadline for opening a QUIC bi-stream: without it, an exhausted peer stream limit pins the
/// task and its already-accepted TCP socket forever.
const OPEN_BI_TIMEOUT: Duration = Duration::from_secs(10);
/// Hard deadline for connecting to a local upstream TCP target in [`tcp_upstream_handler`].
const TCP_UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Hard deadline for re-establishing a dead QUIC connection in [`LoopbackTunnel`].
const RECONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Combined `AsyncRead + AsyncWrite` adapter over a QUIC `(SendStream, RecvStream)` pair,
/// suitable for embedding into `hyper` / `tokio_util` HTTP+WebSocket servers directly in-process.
pub struct QuicBiIo {
    send: SendStream,
    recv: RecvStream,
}

impl QuicBiIo {
    pub fn new(send: SendStream, recv: RecvStream) -> Self {
        Self { send, recv }
    }
}

impl AsyncRead for QuicBiIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.recv).poll_read(cx, buf)
    }
}

impl AsyncWrite for QuicBiIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        <SendStream as AsyncWrite>::poll_write(Pin::new(&mut self.send), cx, buf)
    }

    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        <SendStream as AsyncWrite>::poll_flush(Pin::new(&mut self.send), cx)
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        <SendStream as AsyncWrite>::poll_shutdown(Pin::new(&mut self.send), cx)
    }
}

/// Server-side handler invoked for each accepted `/astmora/workbench/1` QUIC bi-stream.
///
/// Hosts such as `astmora-server` plug an in-process Hyper + Axum handler here that injects
/// `MeshPeerContext` directly rather than forwarding over TCP `127.0.0.1` loopback.
pub type WorkbenchStreamHandler = Arc<
    dyn Fn(PeerAuthInfo, SendStream, RecvStream) -> Pin<Box<dyn Future<Output = ()> + Send>>
        + Send
        + Sync,
>;

/// Bidirectional stream bridge between a local TCP socket and a QUIC bi-stream.
pub async fn bridge_tcp_and_quic(
    tcp: TcpStream,
    mut quic_send: SendStream,
    mut quic_recv: RecvStream,
) -> std::io::Result<()> {
    // Disable Nagle's algorithm so interactive mouse/keyboard/WS control frames flush immediately.
    let _ = tcp.set_nodelay(true);
    let (mut tcp_read, mut tcp_write) = tcp.into_split();
    let res = {
        let client_to_peer = async {
            let r = tokio::io::copy(&mut tcp_read, &mut quic_send).await;
            if r.is_ok() {
                let _ = quic_send.finish();
            }
            r
        };
        let peer_to_client = async {
            let r = tokio::io::copy(&mut quic_recv, &mut tcp_write).await;
            if r.is_ok() {
                let _ = tcp_write.shutdown().await;
            }
            r
        };
        tokio::try_join!(client_to_peer, peer_to_client)
    };
    match res {
        Ok(_) => Ok(()),
        Err(err) => {
            let _ = quic_send.reset(0u32.into());
            let _ = quic_recv.stop(0u32.into());
            drop(tcp_read);
            drop(tcp_write);
            Err(err)
        }
    }
}

/// Helper handler that forwards incoming `/astmora/workbench/1` streams to a dedicated upstream
/// TCP socket (used in standalone tunnel mode and tests; `astmora-server` uses an in-process
/// router handler to preserve `MeshPeerContext`).
pub fn tcp_upstream_handler(upstream_addr: SocketAddr) -> WorkbenchStreamHandler {
    Arc::new(move |_peer, mut quic_send, mut quic_recv| {
        Box::pin(async move {
            match tokio::time::timeout(
                TCP_UPSTREAM_CONNECT_TIMEOUT,
                TcpStream::connect(upstream_addr),
            )
            .await
            {
                Ok(Ok(tcp)) => {
                    if let Err(err) = bridge_tcp_and_quic(tcp, quic_send, quic_recv).await {
                        debug!("workbench upstream stream closed with error: {err}");
                    }
                }
                Ok(Err(err)) => {
                    warn!("failed to connect workbench upstream {upstream_addr}: {err}");
                    let _ = quic_send.reset(502u32.into());
                    let _ = quic_recv.stop(502u32.into());
                }
                Err(_) => {
                    warn!(
                        "connecting workbench upstream {upstream_addr} timed out after {TCP_UPSTREAM_CONNECT_TIMEOUT:?}"
                    );
                    let _ = quic_send.reset(504u32.into());
                    let _ = quic_recv.stop(504u32.into());
                }
            }
        })
    })
}

/// Callback invoked by [`LoopbackTunnel`] when its underlying QUIC connection closes or fails
/// to open a bidirectional stream, transparently redialing the remote peer without changing the
/// local `127.0.0.1:<port>` loopback URL.
pub type TunnelReconnectFn = Arc<
    dyn Fn() -> Pin<Box<dyn Future<Output = Result<Connection, String>> + Send>> + Send + Sync,
>;

/// Client-side local loopback proxy (`http://127.0.0.1:<ephemeral_port>`) forwarding every
/// accepted TCP connection over a dedicated `/astmora/workbench/1` QUIC bi-stream.
pub struct LoopbackTunnel {
    local_addr: std::net::SocketAddr,
    conn_slot: Arc<RwLock<Connection>>,
    stop_tx: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
}

impl LoopbackTunnel {
    pub async fn start(conn: Connection) -> std::io::Result<Self> {
        Self::start_with_reconnect(conn, None).await
    }

    pub async fn start_with_reconnect(
        conn: Connection,
        reconnect: Option<TunnelReconnectFn>,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let local_addr = listener.local_addr()?;
        crate::forward::register_blocked_local_jump_port(local_addr.port());
        let (stop_tx, mut stop_rx) = watch::channel(false);
        let conn_slot = Arc::new(RwLock::new(conn));
        let conn_slot_task = conn_slot.clone();
        let reconnect_lock = Arc::new(Mutex::new(()));

        let task = tokio::spawn(async move {
            let mut backoff = ACCEPT_RETRY_BACKOFF_MIN;
            loop {
                // Keep the `match` outside the `select!`: awaiting inside a branch would hold the
                // (non-`Send`) select output across an await point.
                let accepted = tokio::select! {
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            break;
                        }
                        continue;
                    }
                    accepted = listener.accept() => accepted,
                };
                match accepted {
                    Ok((tcp, _peer)) => {
                        backoff = ACCEPT_RETRY_BACKOFF_MIN;
                        let conn_slot_c = conn_slot_task.clone();
                        let reconnect_c = reconnect.clone();
                        let reconnect_lock_c = reconnect_lock.clone();
                        tokio::spawn(async move {
                            let Some((quic_send, quic_recv)) = open_bi_with_reconnect(
                                &conn_slot_c,
                                reconnect_c.as_ref(),
                                &reconnect_lock_c,
                            )
                            .await
                            else {
                                return;
                            };
                            if let Err(err) = bridge_tcp_and_quic(tcp, quic_send, quic_recv).await {
                                debug!("loopback tunnel stream ended: {err}");
                            }
                        });
                    }
                    Err(err) => {
                        if !is_transient_accept_error(&err) {
                            warn!("loopback tunnel accept failed: {err}");
                            break;
                        }
                        warn!("loopback tunnel accept failed (transient, retrying): {err}");
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(ACCEPT_RETRY_BACKOFF_MAX);
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            conn_slot,
            stop_tx,
            task: Some(task),
        })
    }

    pub fn is_alive(&self) -> bool {
        self.task.as_ref().is_some_and(|t| !t.is_finished())
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.local_addr)
    }

    pub fn ws_url(&self, path: &str) -> String {
        let clean = if path.starts_with('/') {
            path.to_owned()
        } else {
            format!("/{path}")
        };
        format!("ws://{}{}", self.local_addr, clean)
    }

    pub async fn shutdown(mut self) {
        let _ = self.stop_tx.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
        let conn = self
            .conn_slot
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if conn.close_reason().is_none() {
            conn.close(0u32.into(), b"tunnel shutdown");
        }
    }
}

impl Drop for LoopbackTunnel {
    fn drop(&mut self) {
        crate::forward::unregister_blocked_local_jump_port(self.local_addr.port());
        let _ = self.stop_tx.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
        }
        let conn = self
            .conn_slot
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if conn.close_reason().is_none() {
            conn.close(0u32.into(), b"tunnel dropped");
        }
    }
}

/// Opens a bi-stream under [`OPEN_BI_TIMEOUT`]. `Connection::open_bi` only allocates the stream
/// once it returns `Ready`, so cancelling the pending future leaks nothing.
async fn open_bi_within(conn: &Connection) -> Result<(SendStream, RecvStream), String> {
    match tokio::time::timeout(OPEN_BI_TIMEOUT, conn.open_bi()).await {
        Ok(Ok(pair)) => Ok(pair),
        Ok(Err(err)) => Err(format!("open bi-stream failed: {err}")),
        Err(_) => Err(format!("open bi-stream timed out after {OPEN_BI_TIMEOUT:?}")),
    }
}

async fn open_bi_with_reconnect(
    conn_slot: &RwLock<Connection>,
    reconnect: Option<&TunnelReconnectFn>,
    reconnect_lock: &Mutex<()>,
) -> Option<(SendStream, RecvStream)> {
    let cur = conn_slot.read().unwrap_or_else(|e| e.into_inner()).clone();
    let failed_id = cur.stable_id();
    if cur.close_reason().is_none() {
        match open_bi_within(&cur).await {
            Ok(pair) => return Some(pair),
            Err(err) => {
                debug!("workbench bi-stream open failed on existing QUIC conn: {err}");
            }
        }
    }

    let reconnect_fn = reconnect?;
    let _guard = reconnect_lock.lock().await;
    let latest = conn_slot.read().unwrap_or_else(|e| e.into_inner()).clone();
    if latest.stable_id() != failed_id && latest.close_reason().is_none() {
        if let Ok(pair) = open_bi_within(&latest).await {
            return Some(pair);
        }
    }

    let reconnect_res = match tokio::time::timeout(RECONNECT_TIMEOUT, reconnect_fn()).await {
        Ok(res) => res,
        Err(_) => Err(format!("reconnect timed out after {RECONNECT_TIMEOUT:?}")),
    };
    match reconnect_res {
        Ok(fresh) => {
            info!(
                remote = %fresh.remote_id(),
                "loopback workbench tunnel self-healed QUIC connection"
            );
            let old = {
                let mut guard = conn_slot.write().unwrap_or_else(|e| e.into_inner());
                std::mem::replace(&mut *guard, fresh.clone())
            };
            if old.stable_id() != fresh.stable_id() && old.close_reason().is_none() {
                old.close(0u32.into(), b"tunnel reconnected");
            }
            match open_bi_within(&fresh).await {
                Ok(pair) => Some(pair),
                Err(err) => {
                    debug!("failed to open workbench bi-stream after QUIC reconnect: {err}");
                    None
                }
            }
        }
        Err(err) => {
            debug!("loopback workbench tunnel reconnect failed: {err}");
            None
        }
    }
}
