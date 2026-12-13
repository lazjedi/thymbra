//! The client side of the daemon protocol: the CLI and, later, `thymbra mcp`.

use std::io;

use interprocess::local_socket::tokio::Stream;
use serde::de::DeserializeOwned;
use thymbra_core::workspace::Workspace;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines, ReadHalf, WriteHalf};

use crate::endpoint::Endpoint;
use crate::protocol::{Call, Hello, PROTOCOL, Request, Response, RpcError, VERSION};

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    /// No daemon listens: nothing at the endpoint, or a stale socket.
    #[error("the daemon is not running")]
    NotRunning,
    #[error("cannot reach the daemon: {0}")]
    Io(#[source] io::Error),
    #[error("the daemon did not answer `hello`: {0}")]
    Handshake(#[source] CallError),
}

#[derive(Debug, thiserror::Error)]
pub enum CallError {
    /// The daemon answered with an error.
    #[error(transparent)]
    Rpc(#[from] RpcError),
    #[error("the connection to the daemon broke: {0}")]
    Io(#[from] io::Error),
    #[error("the daemon sent something unexpected: {0}")]
    Protocol(String),
}

/// A connection to a workspace's daemon, after `hello`.
#[derive(Debug)]
pub struct Client {
    lines: Lines<BufReader<ReadHalf<Stream>>>,
    writer: WriteHalf<Stream>,
    next_id: u64,
    /// The protocol and version this client said `hello` with.
    claimed: (u32, String),
    /// The daemon's answer to `hello`.
    pub daemon: Hello,
}

impl Client {
    /// Connects to `ws`'s daemon and says `hello` with this version.
    pub async fn connect(ws: &Workspace) -> Result<Client, ConnectError> {
        Client::connect_as(ws, PROTOCOL, VERSION).await
    }

    /// Like [`Client::connect`], claiming another version (tests).
    pub async fn connect_as(
        ws: &Workspace,
        protocol: u32,
        version: &str,
    ) -> Result<Client, ConnectError> {
        let endpoint = Endpoint::for_client(ws).map_err(ConnectError::Io)?;
        let stream = endpoint.connect().await.map_err(|e| match e.kind() {
            // Unix: no socket file, or one nobody listens on. Windows: no pipe.
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => ConnectError::NotRunning,
            _ => ConnectError::Io(e),
        })?;
        let (r, writer) = tokio::io::split(stream);
        let mut client = Client {
            lines: BufReader::new(r).lines(),
            writer,
            next_id: 0,
            claimed: (protocol, version.into()),
            daemon: Hello {
                protocol: 0,
                version: String::new(),
                pid: 0,
            },
        };
        let hello = Call::Hello {
            protocol,
            version: version.into(),
        };
        client.daemon = client.call(hello).await.map_err(ConnectError::Handshake)?;
        Ok(client)
    }

    /// Whether this client may use the daemon. If not, only
    /// [`Call::Shutdown`] works: the daemon must be restarted.
    pub fn compatible(&self) -> bool {
        self.daemon.protocol == self.claimed.0 && self.daemon.version == self.claimed.1
    }

    /// Sends `call` and waits for its answer, read as `T`.
    pub async fn call<T: DeserializeOwned>(&mut self, call: Call) -> Result<T, CallError> {
        self.next_id += 1;
        let id = self.next_id;
        let mut line = serde_json::to_string(&Request::new(id, call))
            .map_err(|e| CallError::Protocol(e.to_string()))?;
        line.push('\n');
        self.writer.write_all(line.as_bytes()).await?;
        self.writer.flush().await?;
        let answer = self
            .lines
            .next_line()
            .await?
            .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
        let resp: Response =
            serde_json::from_str(&answer).map_err(|e| CallError::Protocol(e.to_string()))?;
        if resp.id != Some(id) {
            return Err(CallError::Protocol(format!(
                "answer to request {:?}, expected {id}",
                resp.id
            )));
        }
        if let Some(e) = resp.error {
            return Err(e.into());
        }
        let result = resp.result.unwrap_or_default();
        serde_json::from_value(result).map_err(|e| CallError::Protocol(e.to_string()))
    }
}
