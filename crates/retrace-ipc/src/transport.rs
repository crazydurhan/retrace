use std::borrow::Borrow;
use std::collections::VecDeque;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::codec::{FrameReadState, IpcError, write_frame};
use crate::protocol::{EngineEvent, IpcMessage, IpcRequest, IpcResponse};

/// Maximum number of unsolicited [`EngineEvent`]s buffered inside [`IpcClient`] while waiting
/// for a correlated [`IpcResponse`], preventing unbounded memory growth if a caller never drains events.
const MAX_BUFFERED_EVENTS: usize = 1024;

static ENDPOINT_SEQ: AtomicU64 = AtomicU64::new(0);

/// Cross-platform local IPC endpoint descriptor.
///
/// - On Windows: a Named Pipe path such as [`crate::WINDOWS_PIPE_NAME`] (`\\.\pipe\retrace-ipc`).
/// - On Unix: a Unix Domain Socket filesystem path.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum IpcEndpoint {
    /// Windows Named Pipe path (must start with `\\.\pipe\`).
    NamedPipe(String),
    /// Unix Domain Socket filesystem path.
    UnixSocket(PathBuf),
}

impl IpcEndpoint {
    /// Creates a Windows Named Pipe endpoint.
    pub fn named_pipe(name: impl Into<String>) -> Self {
        Self::NamedPipe(name.into())
    }

    /// Creates a Unix Domain Socket endpoint.
    pub fn unix_socket(path: impl Into<PathBuf>) -> Self {
        Self::UnixSocket(path.into())
    }

    /// Generates a process- and sequence-unique temporary endpoint suitable for isolated tests.
    ///
    /// On Unix, keeps the filename short under [`std::env::temp_dir`] to stay well below the
    /// OS `sun_path` length limit. On Windows, creates a unique `\\.\pipe\...` name.
    pub fn unique_temp(prefix: &str) -> Self {
        let pid = std::process::id();
        let seq = ENDPOINT_SEQ.fetch_add(1, Ordering::Relaxed);
        let safe_prefix: String = prefix
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .take(24)
            .collect();
        let label = if safe_prefix.is_empty() {
            "retrace"
        } else {
            &safe_prefix
        };

        #[cfg(windows)]
        {
            Self::NamedPipe(format!(r"\\.\pipe\{label}-{pid}-{seq}"))
        }

        #[cfg(unix)]
        {
            Self::UnixSocket(std::env::temp_dir().join(format!("{label}-{pid}-{seq}.sock")))
        }
    }
}

impl fmt::Display for IpcEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NamedPipe(name) => write!(f, "{name}"),
            Self::UnixSocket(path) => write!(f, "{}", path.display()),
        }
    }
}

/// Returns the default platform IPC endpoint for `retrace-engine` ↔ `retrace-ui`.
///
/// - Windows: `\\.\pipe\retrace-ipc-<session ID>`. Pipe names are shared by everyone signed in to
///   the computer, so each session needs its own.
/// - Unix: `$XDG_RUNTIME_DIR/retrace-ipc.sock` when available, otherwise a per-user socket
///   inside [`std::env::temp_dir`]
pub fn default_endpoint() -> IpcEndpoint {
    #[cfg(windows)]
    {
        use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;

        let base = crate::protocol::WINDOWS_PIPE_NAME;
        let mut session = 0u32;
        match unsafe { ProcessIdToSessionId(std::process::id(), &mut session) } {
            Ok(()) => IpcEndpoint::NamedPipe(format!("{base}-{session}")),
            Err(err) => {
                tracing::warn!(error = %err, "session ID unavailable; using the shared pipe name");
                IpcEndpoint::NamedPipe(base.to_string())
            }
        }
    }

    #[cfg(unix)]
    {
        if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR")
            && !runtime_dir.is_empty()
        {
            return IpcEndpoint::UnixSocket(PathBuf::from(runtime_dir).join("retrace-ipc.sock"));
        }

        let file_name = match std::env::var("USER") {
            Ok(user) if !user.is_empty() => {
                let sanitized: String = user
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                    .take(32)
                    .collect();
                if sanitized.is_empty() {
                    "retrace-ipc.sock".to_string()
                } else {
                    format!("retrace-ipc-{sanitized}.sock")
                }
            }
            _ => "retrace-ipc.sock".to_string(),
        };

        IpcEndpoint::UnixSocket(std::env::temp_dir().join(file_name))
    }
}

#[cfg(unix)]
mod imp {
    use std::fs;
    use std::io;
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    use std::path::{Path, PathBuf};

    use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
    use tokio::net::{UnixListener, UnixStream};

    use super::IpcEndpoint;
    use crate::codec::IpcError;

    pub type PlatformStream = UnixStream;
    pub type PlatformReadHalf = OwnedReadHalf;
    pub type PlatformWriteHalf = OwnedWriteHalf;

    pub struct PlatformServer {
        listener: UnixListener,
        socket_path: PathBuf,
    }

    impl PlatformServer {
        pub async fn bind(endpoint: &IpcEndpoint) -> Result<Self, IpcError> {
            let IpcEndpoint::UnixSocket(path) = endpoint else {
                return Err(IpcError::UnsupportedEndpoint(format!(
                    "Unix transport requires UnixSocket endpoint, got {endpoint}"
                )));
            };

            if path.as_os_str().is_empty() {
                return Err(IpcError::UnsupportedEndpoint(
                    "UnixSocket path must not be empty".to_string(),
                ));
            }

            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)?;
            }

            let listener = match UnixListener::bind(path) {
                Ok(listener) => listener,
                Err(bind_err) if bind_err.kind() == io::ErrorKind::AddrInUse => {
                    cleanup_stale_socket_if_dead(path, bind_err).await?;
                    UnixListener::bind(path)?
                }
                Err(err) => return Err(IpcError::Io(err)),
            };

            // Restrict socket access to the current user (best-effort on filesystems supporting chmod).
            if let Err(err) = fs::set_permissions(path, fs::Permissions::from_mode(0o600)) {
                tracing::debug!(
                    path = %path.display(),
                    error = %err,
                    "could not restrict Unix IPC socket permissions to 0600"
                );
            }

            tracing::debug!(path = %path.display(), "bound Unix IPC server");
            Ok(Self {
                listener,
                socket_path: path.clone(),
            })
        }

        pub async fn accept(&self) -> Result<PlatformStream, IpcError> {
            let (stream, _addr) = self.listener.accept().await?;
            Ok(stream)
        }
    }

    impl Drop for PlatformServer {
        fn drop(&mut self) {
            if let Err(err) = fs::remove_file(&self.socket_path)
                && err.kind() != io::ErrorKind::NotFound
            {
                tracing::debug!(
                    path = %self.socket_path.display(),
                    error = %err,
                    "failed to remove Unix IPC socket on server drop"
                );
            }
        }
    }

    async fn cleanup_stale_socket_if_dead(
        path: &Path,
        original_err: io::Error,
    ) -> Result<(), IpcError> {
        let metadata = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(IpcError::Io(original_err)),
        };

        // Never delete a regular file, directory, or symlink.
        if !metadata.file_type().is_socket() {
            return Err(IpcError::Io(original_err));
        }

        match UnixStream::connect(path).await {
            Ok(_live_stream) => {
                // Another live server owns this socket; refuse to clobber it.
                Err(IpcError::Io(original_err))
            }
            Err(connect_err)
                if matches!(
                    connect_err.kind(),
                    io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
                ) =>
            {
                tracing::debug!(
                    path = %path.display(),
                    "removing stale Unix IPC socket file left behind by a previous process"
                );
                if let Err(remove_err) = fs::remove_file(path)
                    && remove_err.kind() != io::ErrorKind::NotFound
                {
                    return Err(IpcError::Io(remove_err));
                }
                Ok(())
            }
            Err(connect_err) => Err(IpcError::Io(connect_err)),
        }
    }

    pub async fn connect_client(endpoint: &IpcEndpoint) -> Result<PlatformStream, IpcError> {
        let IpcEndpoint::UnixSocket(path) = endpoint else {
            return Err(IpcError::UnsupportedEndpoint(format!(
                "Unix transport requires UnixSocket endpoint, got {endpoint}"
            )));
        };

        let stream = UnixStream::connect(path).await?;
        Ok(stream)
    }

    pub fn split_stream(stream: PlatformStream) -> (PlatformReadHalf, PlatformWriteHalf) {
        stream.into_split()
    }
}

#[cfg(windows)]
mod imp {
    use std::io;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use std::time::Duration;

    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf, ReadHalf, WriteHalf};
    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };
    use tokio::sync::Mutex;

    use super::IpcEndpoint;
    use crate::codec::IpcError;

    const PIPE_PREFIX: &str = r"\\.\pipe\";
    const ERROR_PIPE_BUSY: i32 = 231;
    const MAX_BUSY_RETRIES: usize = 50;
    const BUSY_RETRY_DELAY: Duration = Duration::from_millis(20);

    pub enum PlatformStream {
        Server(NamedPipeServer),
        Client(NamedPipeClient),
    }

    impl AsyncRead for PlatformStream {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            match self.get_mut() {
                Self::Server(pipe) => Pin::new(pipe).poll_read(cx, buf),
                Self::Client(pipe) => Pin::new(pipe).poll_read(cx, buf),
            }
        }
    }

    impl AsyncWrite for PlatformStream {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            match self.get_mut() {
                Self::Server(pipe) => Pin::new(pipe).poll_write(cx, buf),
                Self::Client(pipe) => Pin::new(pipe).poll_write(cx, buf),
            }
        }

        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.get_mut() {
                Self::Server(pipe) => Pin::new(pipe).poll_flush(cx),
                Self::Client(pipe) => Pin::new(pipe).poll_flush(cx),
            }
        }

        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.get_mut() {
                Self::Server(pipe) => Pin::new(pipe).poll_shutdown(cx),
                Self::Client(pipe) => Pin::new(pipe).poll_shutdown(cx),
            }
        }
    }

    pub type PlatformReadHalf = ReadHalf<PlatformStream>;
    pub type PlatformWriteHalf = WriteHalf<PlatformStream>;

    pub struct PlatformServer {
        pipe_name: String,
        next_instance: Mutex<Option<NamedPipeServer>>,
    }

    fn validate_pipe_name(endpoint: &IpcEndpoint) -> Result<&str, IpcError> {
        let IpcEndpoint::NamedPipe(name) = endpoint else {
            return Err(IpcError::UnsupportedEndpoint(format!(
                "Windows transport requires NamedPipe endpoint, got {endpoint}"
            )));
        };

        if !name.starts_with(PIPE_PREFIX) || name.len() <= PIPE_PREFIX.len() {
            return Err(IpcError::UnsupportedEndpoint(format!(
                "Windows NamedPipe must start with '{PIPE_PREFIX}' followed by a pipe name, got '{name}'"
            )));
        }

        Ok(name.as_str())
    }

    fn create_pipe_instance(
        pipe_name: &str,
        first_instance: bool,
    ) -> Result<NamedPipeServer, IpcError> {
        ServerOptions::new()
            .first_pipe_instance(first_instance)
            .reject_remote_clients(true)
            .create(pipe_name)
            .map_err(IpcError::Io)
    }

    impl PlatformServer {
        pub async fn bind(endpoint: &IpcEndpoint) -> Result<Self, IpcError> {
            let pipe_name = validate_pipe_name(endpoint)?;
            let first = create_pipe_instance(pipe_name, true)?;
            tracing::debug!(pipe = pipe_name, "bound Windows Named Pipe IPC server");
            Ok(Self {
                pipe_name: pipe_name.to_string(),
                next_instance: Mutex::new(Some(first)),
            })
        }

        pub async fn accept(&self) -> Result<PlatformStream, IpcError> {
            let mut guard = self.next_instance.lock().await;
            if guard.is_none() {
                *guard = Some(create_pipe_instance(&self.pipe_name, false)?);
            }

            if let Some(server) = guard.as_mut()
                && let Err(err) = server.connect().await
            {
                // Discard the failed pipe instance and attempt to replace it so future
                // accepts do not reuse a broken handle.
                guard.take();
                if let Ok(next) = create_pipe_instance(&self.pipe_name, false) {
                    *guard = Some(next);
                }
                return Err(IpcError::Io(err));
            }

            let connected = guard
                .take()
                .expect("named pipe server instance must exist after connect");

            // Immediately create the next listening pipe instance before returning so
            // subsequent clients can connect concurrently without hitting NotFound.
            match create_pipe_instance(&self.pipe_name, false) {
                Ok(next) => {
                    *guard = Some(next);
                }
                Err(err) => {
                    tracing::warn!(
                        pipe = %self.pipe_name,
                        error = %err,
                        "failed to pre-allocate next Windows Named Pipe instance"
                    );
                }
            }

            Ok(PlatformStream::Server(connected))
        }
    }

    pub async fn connect_client(endpoint: &IpcEndpoint) -> Result<PlatformStream, IpcError> {
        let pipe_name = validate_pipe_name(endpoint)?;
        let mut retries = 0usize;

        loop {
            match ClientOptions::new().open(pipe_name) {
                Ok(client) => return Ok(PlatformStream::Client(client)),
                Err(err)
                    if err.raw_os_error() == Some(ERROR_PIPE_BUSY)
                        && retries < MAX_BUSY_RETRIES =>
                {
                    retries += 1;
                    tokio::time::sleep(BUSY_RETRY_DELAY).await;
                }
                Err(err) => return Err(IpcError::Io(err)),
            }
        }
    }

    pub fn split_stream(stream: PlatformStream) -> (PlatformReadHalf, PlatformWriteHalf) {
        tokio::io::split(stream)
    }
}

/// Async local IPC server accepting client connections on an [`IpcEndpoint`].
///
/// Uses Windows Named Pipes (`\\.\pipe\...`) on Windows and Unix Domain Sockets on Unix.
pub struct IpcServer {
    endpoint: IpcEndpoint,
    inner: imp::PlatformServer,
}

impl fmt::Debug for IpcServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IpcServer")
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

impl IpcServer {
    /// Binds and begins listening on `endpoint`.
    ///
    /// On Unix, stale socket files left behind by crashed processes are safely removed,
    /// while active servers and non-socket files are preserved and cause an error.
    /// On Windows, creates the initial pipe instance with `first_pipe_instance(true)`.
    pub async fn bind(endpoint: &IpcEndpoint) -> Result<Self, IpcError> {
        let inner = imp::PlatformServer::bind(endpoint).await?;
        Ok(Self {
            endpoint: endpoint.clone(),
            inner,
        })
    }

    /// Returns the bound [`IpcEndpoint`].
    pub fn endpoint(&self) -> &IpcEndpoint {
        &self.endpoint
    }

    /// Waits for and accepts the next client connection.
    pub async fn accept(&self) -> Result<IpcConnection, IpcError> {
        let stream = self.inner.accept().await?;
        Ok(IpcConnection {
            stream,
            read_state: FrameReadState::new(),
        })
    }
}

/// Server-side framed IPC connection with a single connected client.
pub struct IpcConnection {
    stream: imp::PlatformStream,
    read_state: FrameReadState,
}

impl fmt::Debug for IpcConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IpcConnection").finish_non_exhaustive()
    }
}

impl IpcConnection {
    /// Sends one framed [`IpcMessage`] to the connected client.
    ///
    /// # Cancel safety
    ///
    /// This method is **not** cancel-safe: dropping the future before completion may leave
    /// a partially written frame on the stream.
    pub async fn send(&mut self, message: impl Borrow<IpcMessage>) -> Result<(), IpcError> {
        write_frame(&mut self.stream, message.borrow()).await
    }

    /// Receives the next framed [`IpcMessage`] from the connected client.
    ///
    /// # Cancel safety
    ///
    /// This method is cancel-safe and may be polled inside `tokio::select!` without losing
    /// already-read bytes or desynchronizing the length-prefixed framing.
    pub async fn recv(&mut self) -> Result<IpcMessage, IpcError> {
        self.read_state.read_next(&mut self.stream).await
    }

    /// Splits this connection into independent read and write halves for full-duplex tasks,
    /// transferring any partially read frame state to [`IpcReader`].
    pub fn into_split(self) -> (IpcReader, IpcWriter) {
        let (reader, writer) = imp::split_stream(self.stream);
        (
            IpcReader {
                reader,
                read_state: self.read_state,
                pending_events: VecDeque::new(),
            },
            IpcWriter { writer },
        )
    }
}

/// Client-side framed IPC connection to a running `retrace-engine` [`IpcServer`].
pub struct IpcClient {
    stream: imp::PlatformStream,
    read_state: FrameReadState,
    next_request_id: u64,
    pending_events: VecDeque<EngineEvent>,
}

impl fmt::Debug for IpcClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IpcClient")
            .field("next_request_id", &self.next_request_id)
            .field("pending_events", &self.pending_events.len())
            .finish_non_exhaustive()
    }
}

impl IpcClient {
    /// Connects to a listening [`IpcServer`] at `endpoint`.
    ///
    /// On Windows, automatically retries briefly on `ERROR_PIPE_BUSY` while the server
    /// spins up the next pipe instance.
    pub async fn connect(endpoint: &IpcEndpoint) -> Result<Self, IpcError> {
        let stream = imp::connect_client(endpoint).await?;
        Ok(Self {
            stream,
            read_state: FrameReadState::new(),
            next_request_id: 1,
            pending_events: VecDeque::new(),
        })
    }

    /// Sends a raw framed [`IpcMessage`] to the server.
    ///
    /// # Cancel safety
    ///
    /// This method is **not** cancel-safe: dropping the future before completion may leave
    /// a partially written frame on the stream.
    pub async fn send(&mut self, message: impl Borrow<IpcMessage>) -> Result<(), IpcError> {
        write_frame(&mut self.stream, message.borrow()).await
    }

    /// Receives the next [`IpcMessage`] from the server.
    ///
    /// Any unsolicited [`EngineEvent`]s that arrived while a prior [`IpcClient::request`]
    /// was awaiting its response are returned first in FIFO order before reading new frames.
    ///
    /// # Cancel safety
    ///
    /// This method is cancel-safe and may be polled inside `tokio::select!` without losing
    /// already-read bytes or desynchronizing the length-prefixed framing.
    pub async fn recv(&mut self) -> Result<IpcMessage, IpcError> {
        if let Some(event) = self.pending_events.pop_front() {
            return Ok(IpcMessage::Event(event));
        }
        self.read_state.read_next(&mut self.stream).await
    }

    /// Sends an [`IpcRequest`] with an auto-incrementing correlation ID and awaits its
    /// matching [`IpcResponse`].
    ///
    /// Any unsolicited [`EngineEvent`] frames received while waiting are queued internally
    /// and yielded by subsequent [`IpcClient::recv`] or [`IpcClient::take_pending_events`] calls.
    ///
    /// # Cancel safety
    ///
    /// This method is **not** cancel-safe: dropping it mid-write can corrupt framing, and
    /// dropping it while waiting for the reply leaves an unconsumed response in flight.
    pub async fn request(&mut self, body: IpcRequest) -> Result<IpcResponse, IpcError> {
        let id = self.next_request_id;
        self.next_request_id = self.next_request_id.wrapping_add(1).max(1);

        let req = IpcMessage::Request { id, body };
        write_frame(&mut self.stream, &req).await?;

        loop {
            match self.read_state.read_next(&mut self.stream).await? {
                IpcMessage::Response {
                    id: resp_id,
                    body: resp_body,
                } if resp_id == id => return Ok(resp_body),
                IpcMessage::Event(event) => {
                    if self.pending_events.len() >= MAX_BUFFERED_EVENTS {
                        self.pending_events.pop_front();
                        tracing::warn!(
                            limit = MAX_BUFFERED_EVENTS,
                            "IPC client event queue full; dropping oldest queued engine event"
                        );
                    }
                    self.pending_events.push_back(event);
                }
                IpcMessage::Response { id: other_id, .. } => {
                    return Err(IpcError::UnexpectedMessage {
                        expected_request_id: id,
                        detail: format!("received response for mismatched id {other_id}"),
                    });
                }
                IpcMessage::Request { id: req_id, .. } => {
                    return Err(IpcError::UnexpectedMessage {
                        expected_request_id: id,
                        detail: format!("received server-initiated request id {req_id}"),
                    });
                }
            }
        }
    }

    /// Drains and returns all [`EngineEvent`]s buffered during prior [`IpcClient::request`] calls.
    pub fn take_pending_events(&mut self) -> Vec<EngineEvent> {
        self.pending_events.drain(..).collect()
    }

    /// Splits this client into independent read and write halves, preserving any buffered
    /// events and partially read frame state.
    pub fn into_split(self) -> (IpcReader, IpcWriter) {
        let (reader, writer) = imp::split_stream(self.stream);
        (
            IpcReader {
                reader,
                read_state: self.read_state,
                pending_events: self.pending_events,
            },
            IpcWriter { writer },
        )
    }
}

/// Owned read half of a split [`IpcConnection`] or [`IpcClient`].
pub struct IpcReader {
    reader: imp::PlatformReadHalf,
    read_state: FrameReadState,
    pending_events: VecDeque<EngineEvent>,
}

impl fmt::Debug for IpcReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IpcReader")
            .field("pending_events", &self.pending_events.len())
            .finish_non_exhaustive()
    }
}

impl IpcReader {
    /// Receives the next [`IpcMessage`] from the stream (draining any previously buffered events first).
    ///
    /// # Cancel safety
    ///
    /// This method is cancel-safe and may be polled inside `tokio::select!` without losing
    /// already-read bytes or desynchronizing the length-prefixed framing.
    pub async fn recv(&mut self) -> Result<IpcMessage, IpcError> {
        if let Some(event) = self.pending_events.pop_front() {
            return Ok(IpcMessage::Event(event));
        }
        self.read_state.read_next(&mut self.reader).await
    }
}

/// Owned write half of a split [`IpcConnection`] or [`IpcClient`].
pub struct IpcWriter {
    writer: imp::PlatformWriteHalf,
}

impl fmt::Debug for IpcWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IpcWriter").finish_non_exhaustive()
    }
}

impl IpcWriter {
    /// Sends one framed [`IpcMessage`] over the write half.
    ///
    /// # Cancel safety
    ///
    /// This method is **not** cancel-safe: dropping the future before completion may leave
    /// a partially written frame on the stream.
    pub async fn send(&mut self, message: impl Borrow<IpcMessage>) -> Result<(), IpcError> {
        write_frame(&mut self.writer, message.borrow()).await
    }
}
