//! Async Windows Named Pipe NDJSON RPC + broadcast push server.

use river3_ipc::{decode_ndjson, encode_ndjson, IpcPayload, IpcRequest, PushEvent, RpcEnvelope, RpcReply};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, watch};

/// Async RPC request dispatcher implemented by the daemon runtime.
pub trait RpcHandler: Send + Sync {
    fn handle(
        &self,
        req: IpcRequest,
    ) -> Pin<Box<dyn Future<Output = Result<IpcPayload, String>> + Send + '_>>;
}

/// Async Named Pipe server dispatching NDJSON RPC calls and streaming `PushEvent`s.
pub struct IpcServer {
    pipe_name: String,
    handler: Arc<dyn RpcHandler>,
    push_tx: broadcast::Sender<PushEvent>,
    stop_rx: watch::Receiver<bool>,
}

impl IpcServer {
    pub fn new(
        pipe_name: String,
        handler: Arc<dyn RpcHandler>,
        push_tx: broadcast::Sender<PushEvent>,
        stop_rx: watch::Receiver<bool>,
    ) -> Self {
        Self {
            pipe_name,
            handler,
            push_tx,
            stop_rx,
        }
    }

    pub async fn serve(
        pipe_name: impl Into<String>,
        handler: Arc<dyn RpcHandler>,
        push_tx: broadcast::Sender<PushEvent>,
        stop_rx: watch::Receiver<bool>,
    ) -> std::io::Result<()> {
        Self::new(pipe_name.into(), handler, push_tx, stop_rx)
            .run()
            .await
    }

    pub async fn run(mut self) -> std::io::Result<()> {
        if *self.stop_rx.borrow() {
            return Ok(());
        }

        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::ServerOptions;

            let mut server = ServerOptions::new()
                .first_pipe_instance(true)
                .create(&self.pipe_name)?;

            loop {
                tokio::select! {
                    res = server.connect() => {
                        res?;
                        let connected = server;
                        // Create the next listening instance immediately before spawning client task.
                        server = ServerOptions::new().create(&self.pipe_name)?;
                        let handler = Arc::clone(&self.handler);
                        let push_rx = self.push_tx.subscribe();
                        let stop_rx = self.stop_rx.clone();
                        tokio::spawn(async move {
                            serve_connection(connected, handler, push_rx, stop_rx).await;
                        });
                    }
                    changed = self.stop_rx.changed() => {
                        if changed.is_err() || *self.stop_rx.borrow() {
                            break;
                        }
                    }
                }
            }
            Ok(())
        }

        #[cfg(not(windows))]
        {
            let _ = (&self.pipe_name, &self.handler, &self.push_tx);
            while self.stop_rx.changed().await.is_ok() {
                if *self.stop_rx.borrow() {
                    break;
                }
            }
            Ok(())
        }
    }
}

/// Serves a single NDJSON IPC connection (usable with Named Pipes or in-memory duplex streams).
pub async fn serve_connection<S>(
    stream: S,
    handler: Arc<dyn RpcHandler>,
    mut push_rx: broadcast::Receiver<PushEvent>,
    mut stop_rx: watch::Receiver<bool>,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let (reader, mut writer) = tokio::io::split(stream);
    let mut lines = BufReader::new(reader).lines();
    let mut subscribed = false;
    let mut push_open = true;

    loop {
        if *stop_rx.borrow() {
            break;
        }

        tokio::select! {
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() {
                    break;
                }
            }
            line_res = lines.next_line() => {
                match line_res {
                    Ok(Some(line)) => {
                        if line.trim().is_empty() {
                            continue;
                        }
                        let env = match decode_ndjson::<RpcEnvelope>(&line) {
                            Ok(env) => env,
                            Err(err) => {
                                let reply = RpcReply::err(0, err.to_string());
                                if write_ndjson(&mut writer, &reply).await.is_err() {
                                    break;
                                }
                                continue;
                            }
                        };

                        let is_subscribe = matches!(env.request, IpcRequest::Subscribe);
                        let reply = match handler.handle(env.request).await {
                            Ok(payload) => {
                                let normalized = if is_subscribe {
                                    subscribed = true;
                                    match payload {
                                        IpcPayload::Status(status) => IpcPayload::Subscribed(status),
                                        other => other,
                                    }
                                } else {
                                    payload
                                };
                                RpcReply::ok(env.id, normalized)
                            }
                            Err(err) => RpcReply::err(env.id, err),
                        };

                        if write_ndjson(&mut writer, &reply).await.is_err() {
                            break;
                        }
                    }
                    Ok(None) | Err(_) => break,
                }
            }
            push_res = recv_push(&mut push_rx, push_open) => {
                match push_res {
                    Ok(event) => {
                        if subscribed && write_ndjson(&mut writer, &event).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::debug!(skipped, "IPC subscriber lagged; continuing");
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        push_open = false;
                        if subscribed {
                            break;
                        }
                    }
                }
            }
        }
    }
}

async fn recv_push(
    rx: &mut broadcast::Receiver<PushEvent>,
    open: bool,
) -> Result<PushEvent, broadcast::error::RecvError> {
    if open {
        rx.recv().await
    } else {
        std::future::pending().await
    }
}

async fn write_ndjson<W, T>(writer: &mut W, value: &T) -> std::io::Result<()>
where
    W: AsyncWrite + Unpin,
    T: serde::Serialize,
{
    let encoded = encode_ndjson(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    writer.write_all(encoded.as_bytes()).await?;
    writer.flush().await
}
