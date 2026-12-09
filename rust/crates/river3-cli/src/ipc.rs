use std::{io, path::Path, time::Duration};

use anyhow::{bail, ensure, Context, Result};
use river3_ipc::{
    decode_ndjson, encode_ndjson, IpcPayload, IpcRequest, PushEvent, RpcEnvelope, RpcReply,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    time,
};

#[cfg(windows)]
type Pipe = tokio::net::windows::named_pipe::NamedPipeClient;
#[cfg(not(windows))]
type Pipe = tokio::io::DuplexStream;

const RPC_TIMEOUT: Duration = Duration::from_secs(3);
const REQUEST_ID: u64 = 1;

#[derive(Debug)]
struct Unavailable(io::Error);

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "daemon pipe unavailable: {}", self.0)
    }
}

impl std::error::Error for Unavailable {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

pub(crate) fn unavailable(error: &anyhow::Error) -> bool {
    error.is::<Unavailable>()
}

#[cfg(windows)]
async fn connect(path: &Path) -> io::Result<Pipe> {
    use tokio::net::windows::named_pipe::ClientOptions;

    const ERROR_PIPE_BUSY: i32 = 231;
    let pipe = river3_ipc::pipe_name_for_config(path);
    loop {
        match ClientOptions::new().open(&pipe) {
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                time::sleep(Duration::from_millis(30)).await;
            }
            result => return result,
        }
    }
}

#[cfg(not(windows))]
async fn connect(_path: &Path) -> io::Result<Pipe> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Windows Named Pipes require Windows",
    ))
}

async fn exchange(
    path: &Path,
    request: IpcRequest,
) -> Result<(IpcPayload, Lines<BufReader<Pipe>>)> {
    let mut pipe = match connect(path).await {
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::Unsupported
            ) =>
        {
            return Err(Unavailable(error).into());
        }
        result => result.context("opening daemon pipe")?,
    };
    let line = encode_ndjson(&RpcEnvelope {
        id: REQUEST_ID,
        request,
    })?;
    pipe.write_all(line.as_bytes()).await?;

    let mut lines = BufReader::new(pipe).lines();
    let line = lines
        .next_line()
        .await?
        .context("daemon disconnected before replying")?;
    let reply: RpcReply = decode_ndjson(&line)?;
    ensure!(
        reply.id == REQUEST_ID,
        "unexpected daemon reply ID {}",
        reply.id
    );
    ensure!(
        reply.ok,
        "{}",
        reply.error.as_deref().unwrap_or("daemon request failed")
    );
    Ok((reply.payload, lines))
}

pub(crate) async fn ipc_call(path: &Path, request: IpcRequest) -> Result<IpcPayload> {
    let (payload, _) = time::timeout(RPC_TIMEOUT, exchange(path, request))
        .await
        .context("daemon RPC timed out")??;
    Ok(payload)
}

async fn ipc_subscribe(path: &Path) -> Result<(river3_ipc::DaemonStatus, Lines<BufReader<Pipe>>)> {
    let (payload, lines) = time::timeout(RPC_TIMEOUT, exchange(path, IpcRequest::Subscribe))
        .await
        .context("daemon subscription timed out")??;
    let IpcPayload::Subscribed(status) = payload else {
        bail!("unexpected response to Subscribe");
    };
    Ok((status, lines))
}

pub(crate) async fn watch(path: &Path) -> Result<()> {
    let (status, mut lines) = ipc_subscribe(path).await?;
    crate::lifecycle::print_live(&status);
    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);
    loop {
        tokio::select! {
            signal = &mut ctrl_c => return signal.map_err(Into::into),
            line = lines.next_line() => {
                let line = line?.context("daemon disconnected")?;
                match decode_ndjson::<PushEvent>(&line)? {
                    PushEvent::StatusUpdate(status) => crate::lifecycle::print_live(&status),
                    PushEvent::DeviceEvent(event) => {
                        println!("{}  {}  {}  {}  {}", event.time_local, event.level,
                            event.device_id, event.title, event.body.replace(['\r', '\n'], " "));
                    }
                    _ => {}
                }
            }
        }
    }
}
