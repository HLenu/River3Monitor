//! Async Windows Named Pipe NDJSON RPC + broadcast push server.

use river3_ipc::{
    decode_ndjson, encode_ndjson, IpcPayload, IpcRequest, PushEvent, RpcEnvelope, RpcReply,
};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, watch};

const MAX_NDJSON_LINE_BYTES: usize = 1024 * 1024;
const IPC_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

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
    let mut reader = BufReader::new(reader);
    let mut subscribed = false;
    let mut push_open = true;

    loop {
        if *stop_rx.borrow() {
            break;
        }

        enum LoopEvent {
            Stop,
            Line(std::io::Result<Option<String>>),
            Push(Result<PushEvent, broadcast::error::RecvError>),
        }

        let ev = tokio::select! {
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() {
                    LoopEvent::Stop
                } else {
                    continue;
                }
            }
            line_res = read_bounded_line(&mut reader, MAX_NDJSON_LINE_BYTES) => {
                LoopEvent::Line(line_res)
            }
            push_res = recv_push(&mut push_rx, push_open) => {
                LoopEvent::Push(push_res)
            }
        };

        match ev {
            LoopEvent::Stop => break,
            LoopEvent::Line(Ok(Some(line))) => {
                if line.trim().is_empty() {
                    continue;
                }
                let env = match decode_ndjson::<RpcEnvelope>(&line) {
                    Ok(env) => env,
                    Err(err) => {
                        let reply = RpcReply::err(0, err.to_string());
                        if write_ndjson_bounded(&mut writer, &reply, &mut stop_rx)
                            .await
                            .is_err()
                        {
                            break;
                        }
                        continue;
                    }
                };

                let is_subscribe = matches!(env.request, IpcRequest::Subscribe);
                let is_stop = matches!(env.request, IpcRequest::StopDaemon);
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

                if is_stop {
                    // Flush the StopDaemon acknowledgement without racing against
                    // the stop_rx signal that handler.handle() just triggered.
                    let _ =
                        write_ndjson_timeout(&mut writer, &reply, Duration::from_millis(500)).await;
                    break;
                }

                if write_ndjson_bounded(&mut writer, &reply, &mut stop_rx)
                    .await
                    .is_err()
                {
                    break;
                }
            }
            LoopEvent::Line(Ok(None)) => break,
            LoopEvent::Line(Err(err)) => {
                if err.kind() == std::io::ErrorKind::InvalidData {
                    let reply = RpcReply::err(0, err.to_string());
                    let _ = write_ndjson_bounded(&mut writer, &reply, &mut stop_rx).await;
                }
                break;
            }
            LoopEvent::Push(Ok(event)) => {
                if subscribed
                    && write_ndjson_bounded(&mut writer, &event, &mut stop_rx)
                        .await
                        .is_err()
                {
                    break;
                }
            }
            LoopEvent::Push(Err(broadcast::error::RecvError::Lagged(skipped))) => {
                tracing::debug!(skipped, "IPC subscriber lagged; continuing");
            }
            LoopEvent::Push(Err(broadcast::error::RecvError::Closed)) => {
                push_open = false;
                if subscribed {
                    break;
                }
            }
        }
    }
}

async fn read_bounded_line<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    max_bytes: usize,
) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            let line = String::from_utf8(buf)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            return Ok(Some(line));
        }
        if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if buf.len().saturating_add(take) > max_bytes {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "IPC frame exceeds 1 MiB limit",
                ));
            }
            buf.extend_from_slice(&chunk[..take]);
            reader.consume(take);
            let line = String::from_utf8(buf)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            return Ok(Some(line));
        }
        let chunk_len = chunk.len();
        if buf.len().saturating_add(chunk_len) > max_bytes {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "IPC frame exceeds 1 MiB limit",
            ));
        }
        buf.extend_from_slice(chunk);
        reader.consume(chunk_len);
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

async fn write_ndjson_timeout<W, T>(
    writer: &mut W,
    value: &T,
    timeout: Duration,
) -> std::io::Result<()>
where
    W: AsyncWrite + Unpin,
    T: serde::Serialize,
{
    let encoded = encode_ndjson(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let write_fut = async {
        writer.write_all(encoded.as_bytes()).await?;
        writer.flush().await
    };
    match tokio::time::timeout(timeout, write_fut).await {
        Ok(io_res) => io_res,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "IPC write timed out",
        )),
    }
}

async fn write_ndjson_bounded<W, T>(
    writer: &mut W,
    value: &T,
    stop_rx: &mut watch::Receiver<bool>,
) -> std::io::Result<()>
where
    W: AsyncWrite + Unpin,
    T: serde::Serialize,
{
    tokio::select! {
        res = write_ndjson_timeout(writer, value, IPC_WRITE_TIMEOUT) => res,
        _ = stop_rx.changed() => {
            Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "IPC server stopping",
            ))
        }
    }
}
