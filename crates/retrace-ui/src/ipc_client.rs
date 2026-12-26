//! Background Tokio IPC client connecting `retrace-ui` to `retrace-engine`.
//!
//! Runs a dedicated worker thread with bounded reconnect backoff and correlated full-duplex
//! request/response tracking so the GPUI render loop never blocks on local pipe or socket I/O.

use std::collections::HashMap;
use std::io;
use std::thread;
use std::time::Duration;

use retrace_ipc::{
    EngineEvent, IpcClient, IpcEndpoint, IpcMessage, IpcRequest, IpcResponse, default_endpoint,
};
use tokio::sync::mpsc;

use crate::state::ConnectionStatus;

/// Bounded incoming event/response queue capacity protecting the UI against event storms.
const INCOMING_CHANNEL_CAPACITY: usize = 512;

/// Initial delay before retrying a failed IPC connection.
const INITIAL_BACKOFF: Duration = Duration::from_millis(250);

/// Maximum delay between consecutive IPC reconnect attempts.
const MAX_BACKOFF: Duration = Duration::from_secs(2);

/// Outgoing commands sent from the GPUI thread to the background IPC worker.
#[derive(Debug)]
enum UiIpcCommand {
    Request(Box<IpcRequest>),
    Shutdown,
}

/// Incoming updates pushed from the background IPC worker to the GPUI loop.
#[derive(Debug)]
pub enum IpcIncoming {
    /// Transport connectivity state changed.
    Status(ConnectionStatus),
    /// Asynchronous event broadcast from `retrace-engine`.
    Event(EngineEvent),
    /// Engine response paired with the originating [`IpcRequest`].
    Response {
        /// Original request that triggered this reply.
        request: Box<IpcRequest>,
        /// Payload returned by `retrace-engine`.
        response: Box<IpcResponse>,
    },
    /// Transport-level failure while sending or waiting for a request.
    RequestFailed {
        /// Original request that could not be completed.
        request: Box<IpcRequest>,
        /// Human-readable diagnostic error message.
        error: String,
    },
}

/// Handle to the background IPC worker thread owned by the GPUI root view.
///
/// Dropping this bridge signals graceful shutdown to the background worker.
pub struct IpcBridge {
    cmd_tx: mpsc::UnboundedSender<UiIpcCommand>,
    incoming_rx: mpsc::Receiver<IpcIncoming>,
    worker: Option<thread::JoinHandle<()>>,
}

impl IpcBridge {
    /// Spawns the background Tokio IPC worker targeting [`default_endpoint`].
    pub fn spawn_default() -> io::Result<Self> {
        Self::spawn(default_endpoint(), true)
    }

    /// Spawns the background Tokio IPC worker targeting an explicit `endpoint`.
    ///
    /// When `auto_launch_engine` is `true` on Windows, the worker attempts to spawn sibling
    /// `retrace-engine.exe` (`CREATE_NO_WINDOW`) once if the IPC pipe is not listening yet.
    pub fn spawn(endpoint: IpcEndpoint, auto_launch_engine: bool) -> io::Result<Self> {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (incoming_tx, incoming_rx) = mpsc::channel(INCOMING_CHANNEL_CAPACITY);

        let worker = thread::Builder::new()
            .name("retrace-ui-ipc".to_string())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        let _ = incoming_tx.try_send(IpcIncoming::Status(ConnectionStatus::Error(
                            format!("Failed to start the Tokio runtime: {err}"),
                        )));
                        return;
                    }
                };
                runtime.block_on(worker_loop(
                    endpoint,
                    auto_launch_engine,
                    cmd_rx,
                    incoming_tx,
                ));
            })?;

        Ok(Self {
            cmd_tx,
            incoming_rx,
            worker: Some(worker),
        })
    }

    /// Enqueues an [`IpcRequest`] to send to `retrace-engine`.
    ///
    /// Returns `false` if the background worker has already stopped.
    pub fn send_request(&self, request: IpcRequest) -> bool {
        self.cmd_tx
            .send(UiIpcCommand::Request(Box::new(request)))
            .is_ok()
    }

    /// Non-blockingly receives the next queued [`IpcIncoming`] message from the worker.
    pub fn try_recv(&mut self) -> Option<IpcIncoming> {
        self.incoming_rx.try_recv().ok()
    }
}

impl Drop for IpcBridge {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(UiIpcCommand::Shutdown);
        let _ = self.worker.take();
    }
}

/// Attempts to spawn sibling `retrace-engine.exe` on Windows without flashing a console window.
///
/// Returns `Ok(true)` if the process was spawned, `Ok(false)` on non-Windows platforms or if
/// `retrace-engine.exe` is absent next to the UI binary.
pub fn ensure_engine_running() -> io::Result<bool> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let exe = std::env::current_exe()?;
        let engine_path = exe.with_file_name("retrace-engine.exe");
        if !engine_path.exists() {
            tracing::debug!(
                path = %engine_path.display(),
                "sibling retrace-engine.exe not found; skipping auto-launch"
            );
            return Ok(false);
        }

        Command::new(&engine_path)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        tracing::info!(path = %engine_path.display(), "auto-launched retrace-engine.exe");
        Ok(true)
    }

    #[cfg(not(windows))]
    {
        Ok(false)
    }
}

async fn emit(tx: &mpsc::Sender<IpcIncoming>, msg: IpcIncoming) -> bool {
    tx.send(msg).await.is_ok()
}

fn drain_disconnected_commands(
    cmd_rx: &mut mpsc::UnboundedReceiver<UiIpcCommand>,
    incoming_tx: &mpsc::Sender<IpcIncoming>,
) -> bool {
    while let Ok(cmd) = cmd_rx.try_recv() {
        match cmd {
            UiIpcCommand::Shutdown => return true,
            UiIpcCommand::Request(req) => {
                let _ = incoming_tx.try_send(IpcIncoming::RequestFailed {
                    request: req,
                    error: "Could not connect to the engine".to_string(),
                });
            }
        }
    }
    false
}

async fn worker_loop(
    endpoint: IpcEndpoint,
    auto_launch_engine: bool,
    mut cmd_rx: mpsc::UnboundedReceiver<UiIpcCommand>,
    incoming_tx: mpsc::Sender<IpcIncoming>,
) {
    let mut backoff = INITIAL_BACKOFF;
    let mut tried_launch = false;

    loop {
        if drain_disconnected_commands(&mut cmd_rx, &incoming_tx) {
            break;
        }
        if !emit(
            &incoming_tx,
            IpcIncoming::Status(ConnectionStatus::Connecting),
        )
        .await
        {
            break;
        }

        match IpcClient::connect(&endpoint).await {
            Ok(client) => {
                backoff = INITIAL_BACKOFF;
                if !emit(
                    &incoming_tx,
                    IpcIncoming::Status(ConnectionStatus::Connected),
                )
                .await
                {
                    break;
                }

                let shutdown = run_session(client, &mut cmd_rx, &incoming_tx).await;
                if shutdown {
                    break;
                }

                let _ = emit(
                    &incoming_tx,
                    IpcIncoming::Status(ConnectionStatus::Disconnected),
                )
                .await;
            }
            Err(err) => {
                if auto_launch_engine && !tried_launch {
                    tried_launch = true;
                    match ensure_engine_running() {
                        Ok(true) => {
                            // Give the freshly launched engine a brief head start before retrying.
                            tokio::time::sleep(Duration::from_millis(300)).await;
                            continue;
                        }
                        Ok(false) => {}
                        Err(spawn_err) => {
                            tracing::warn!(
                                error = %spawn_err,
                                "failed to auto-launch retrace-engine.exe"
                            );
                        }
                    }
                }

                tracing::debug!(
                    endpoint = %endpoint,
                    error = %err,
                    retry_ms = backoff.as_millis() as u64,
                    "IPC connection failed; retrying"
                );
                if !emit(
                    &incoming_tx,
                    IpcIncoming::Status(ConnectionStatus::Error(err.to_string())),
                )
                .await
                {
                    break;
                }
            }
        }

        tokio::select! {
            _ = tokio::time::sleep(backoff) => {
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(UiIpcCommand::Shutdown) | None => break,
                    Some(UiIpcCommand::Request(req)) => {
                        let _ = incoming_tx.try_send(IpcIncoming::RequestFailed {
                            request: req,
                            error: "The engine is not connected yet".to_string(),
                        });
                    }
                }
            }
        }
    }
}

async fn run_session(
    client: IpcClient,
    cmd_rx: &mut mpsc::UnboundedReceiver<UiIpcCommand>,
    incoming_tx: &mpsc::Sender<IpcIncoming>,
) -> bool {
    let (mut reader, mut writer) = client.into_split();
    let mut next_id: u64 = 1;
    let mut pending: HashMap<u64, IpcRequest> = HashMap::new();

    // Hydrate initial config and telemetry immediately on connect.
    for initial_req in [IpcRequest::GetConfig, IpcRequest::GetStatus] {
        let id = next_id;
        next_id = next_id.wrapping_add(1).max(1);
        let msg = IpcMessage::Request {
            id,
            body: initial_req.clone(),
        };
        if let Err(err) = writer.send(msg).await {
            let _ = incoming_tx.try_send(IpcIncoming::RequestFailed {
                request: Box::new(initial_req),
                error: err.to_string(),
            });
            return false;
        }
        pending.insert(id, initial_req);
    }

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(UiIpcCommand::Shutdown) | None => return true,
                    Some(UiIpcCommand::Request(req)) => {
                        let id = next_id;
                        next_id = next_id.wrapping_add(1).max(1);
                        let msg = IpcMessage::Request {
                            id,
                            body: (*req).clone(),
                        };
                        if let Err(err) = writer.send(msg).await {
                            let _ = incoming_tx.try_send(IpcIncoming::RequestFailed {
                                request: req,
                                error: err.to_string(),
                            });
                            fail_pending(&mut pending, incoming_tx, "Connection lost");
                            return false;
                        }
                        pending.insert(id, *req);
                    }
                }
            }
            frame = reader.recv() => {
                match frame {
                    Ok(IpcMessage::Event(event)) => {
                        if !emit(incoming_tx, IpcIncoming::Event(event)).await {
                            return true;
                        }
                    }
                    Ok(IpcMessage::Response { id, body }) => {
                        if let Some(request) = pending.remove(&id)
                            && !emit(
                                incoming_tx,
                                IpcIncoming::Response {
                                    request: Box::new(request),
                                    response: Box::new(body),
                                },
                            )
                            .await
                        {
                            return true;
                        }
                    }
                    Ok(IpcMessage::Request { id, .. }) => {
                        tracing::debug!(id, "ignoring unexpected server-initiated IPC request");
                    }
                    Err(err) => {
                        tracing::debug!(error = %err, "IPC session closed");
                        fail_pending(&mut pending, incoming_tx, &err.to_string());
                        return false;
                    }
                }
            }
        }
    }
}

fn fail_pending(
    pending: &mut HashMap<u64, IpcRequest>,
    incoming_tx: &mpsc::Sender<IpcIncoming>,
    error: &str,
) {
    for (_, request) in pending.drain() {
        let _ = incoming_tx.try_send(IpcIncoming::RequestFailed {
            request: Box::new(request),
            error: error.to_string(),
        });
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use retrace_config::RetraceConfig;
    use retrace_ipc::{EngineTelemetry, IpcServer};

    use super::*;

    fn recv_until(
        bridge: &mut IpcBridge,
        timeout: Duration,
        mut pred: impl FnMut(&IpcIncoming) -> bool,
    ) -> Option<IpcIncoming> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(msg) = bridge.try_recv()
                && pred(&msg)
            {
                return Some(msg);
            }
            thread::sleep(Duration::from_millis(10));
        }
        None
    }

    #[test]
    fn ipc_bridge_hydrates_config_status_and_forwards_requests_and_events() {
        let endpoint = IpcEndpoint::unique_temp("retrace-ui-bridge");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build tokio runtime");

        let server = rt
            .block_on(IpcServer::bind(&endpoint))
            .expect("bind mock IPC server");

        let server_thread = thread::spawn(move || {
            rt.block_on(async move {
                let mut conn = server.accept().await.expect("accept client");
                for _ in 0..2 {
                    match conn.recv().await.expect("recv initial request") {
                        IpcMessage::Request {
                            id,
                            body: IpcRequest::GetConfig,
                        } => {
                            conn.send(IpcMessage::Response {
                                id,
                                body: IpcResponse::Config(RetraceConfig::default()),
                            })
                            .await
                            .expect("send config");
                        }
                        IpcMessage::Request {
                            id,
                            body: IpcRequest::GetStatus,
                        } => {
                            conn.send(IpcMessage::Response {
                                id,
                                body: IpcResponse::Status(EngineTelemetry::default()),
                            })
                            .await
                            .expect("send status");
                        }
                        other => panic!("unexpected initial frame: {other:?}"),
                    }
                }

                conn.send(IpcMessage::Event(EngineEvent::ClipSaved {
                    path: PathBuf::from("/clips/test.mp4"),
                    app_name: "CS2".to_string(),
                    duration_ms: 60_000,
                    size_bytes: 1_048_576,
                }))
                .await
                .expect("send event");

                match conn.recv().await.expect("recv save request") {
                    IpcMessage::Request {
                        id,
                        body: IpcRequest::SaveReplay { .. },
                    } => {
                        conn.send(IpcMessage::Response {
                            id,
                            body: IpcResponse::ReplaySaved {
                                path: PathBuf::from("/clips/test.mp4"),
                                duration_ms: 60_000,
                                size_bytes: 1_048_576,
                            },
                        })
                        .await
                        .expect("send replay saved");
                    }
                    other => panic!("unexpected frame: {other:?}"),
                }
            });
        });

        let mut bridge = IpcBridge::spawn(endpoint, false).expect("spawn IpcBridge");
        assert!(
            recv_until(&mut bridge, Duration::from_secs(3), |m| {
                matches!(m, IpcIncoming::Status(ConnectionStatus::Connected))
            })
            .is_some(),
            "bridge should connect"
        );
        assert!(
            recv_until(&mut bridge, Duration::from_secs(3), |m| {
                matches!(
                    m,
                    IpcIncoming::Response { request, response }
                        if matches!(request.as_ref(), IpcRequest::GetConfig)
                            && matches!(response.as_ref(), IpcResponse::Config(_))
                )
            })
            .is_some(),
            "bridge should hydrate config"
        );
        assert!(
            recv_until(&mut bridge, Duration::from_secs(3), |m| {
                matches!(
                    m,
                    IpcIncoming::Response { request, response }
                        if matches!(request.as_ref(), IpcRequest::GetStatus)
                            && matches!(response.as_ref(), IpcResponse::Status(_))
                )
            })
            .is_some(),
            "bridge should hydrate status"
        );
        assert!(
            recv_until(&mut bridge, Duration::from_secs(3), |m| {
                matches!(
                    m,
                    IpcIncoming::Event(EngineEvent::ClipSaved { app_name, .. }) if app_name == "CS2"
                )
            })
            .is_some(),
            "bridge should forward EngineEvent::ClipSaved"
        );
        assert!(bridge.send_request(IpcRequest::SaveReplay {
            duration_override_secs: Some(30),
        }));
        assert!(
            recv_until(&mut bridge, Duration::from_secs(3), |m| {
                matches!(
                    m,
                    IpcIncoming::Response { request, response }
                        if matches!(request.as_ref(), IpcRequest::SaveReplay { .. })
                            && matches!(response.as_ref(), IpcResponse::ReplaySaved { .. })
                )
            })
            .is_some(),
            "bridge should correlate SaveReplay response"
        );

        drop(bridge);
        server_thread.join().expect("server thread finished");
    }
}
