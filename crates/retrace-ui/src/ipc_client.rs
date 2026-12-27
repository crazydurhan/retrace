//! Background Tokio IPC client connecting `retrace-ui` to `retrace-engine`.
//!
//! Runs a dedicated worker thread with bounded reconnect backoff and correlated full-duplex
//! request/response tracking so the GPUI render loop never blocks on local pipe or socket I/O.

use std::collections::HashMap;
use std::io;
use std::thread;
use std::time::{Duration, Instant};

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

/// How long an engine that was just started gets to answer before it counts as off.
const START_TIME: Duration = Duration::from_secs(5);

/// Outgoing commands sent from the GPUI thread to the background IPC worker.
#[derive(Debug)]
enum UiIpcCommand {
    Request(Box<IpcRequest>),
    StartEngine,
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
    /// The connection was lost before the engine answered this request.
    RequestFailed { request: Box<IpcRequest> },
    /// The engine could not be started because its program is missing or was blocked.
    LaunchFailed,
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
    /// With `auto_launch_engine`, the worker starts the engine if it is not running yet. An engine
    /// that ends later stays off until [`Self::start_engine`], because the user may have quit it.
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
                        tracing::error!(error = %err, "failed to start the IPC runtime");
                        let _ = incoming_tx.try_send(IpcIncoming::Status(ConnectionStatus::Off));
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

    /// Starts the engine if it is not running.
    pub fn start_engine(&self) {
        let _ = self.cmd_tx.send(UiIpcCommand::StartEngine);
    }

    /// Ends the connection once the engine has everything it was sent, but waits no longer than
    /// `patience`.
    pub fn close(&mut self, patience: Duration) {
        let _ = self.cmd_tx.send(UiIpcCommand::Shutdown);
        let deadline = Instant::now() + patience;
        while self
            .worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
            && Instant::now() < deadline
        {
            // The worker must not wait for room for what it received.
            while self.try_recv().is_some() {}
            thread::sleep(Duration::from_millis(5));
        }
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

/// Starts the engine for a user who waits for it.
async fn launch_engine(tx: &mpsc::Sender<IpcIncoming>) -> bool {
    let error = match ensure_engine_running() {
        Ok(true) => return emit(tx, IpcIncoming::Status(ConnectionStatus::Connecting)).await,
        Ok(false) => "retrace-engine.exe is missing".to_string(),
        Err(err) => err.to_string(),
    };
    tracing::warn!(error, "the engine could not be started");
    emit(tx, IpcIncoming::LaunchFailed).await;
    false
}

async fn worker_loop(
    endpoint: IpcEndpoint,
    auto_launch_engine: bool,
    mut cmd_rx: mpsc::UnboundedReceiver<UiIpcCommand>,
    incoming_tx: mpsc::Sender<IpcIncoming>,
) {
    let mut backoff = INITIAL_BACKOFF;
    let mut launches = auto_launch_engine;
    // Until then, an engine that does not answer may still be starting.
    let mut starting_until = Some(Instant::now() + START_TIME);
    if !emit(
        &incoming_tx,
        IpcIncoming::Status(ConnectionStatus::Connecting),
    )
    .await
    {
        return;
    }

    loop {
        match IpcClient::connect(&endpoint).await {
            Ok(client) => {
                if !emit(
                    &incoming_tx,
                    IpcIncoming::Status(ConnectionStatus::Connected),
                )
                .await
                    || run_session(client, &mut cmd_rx, &incoming_tx).await
                    || !emit(&incoming_tx, IpcIncoming::Status(ConnectionStatus::Off)).await
                {
                    return;
                }
                backoff = INITIAL_BACKOFF;
                launches = false;
                starting_until = None;
            }
            Err(err) => {
                tracing::debug!(
                    endpoint = %endpoint,
                    error = %err,
                    retry_ms = backoff.as_millis() as u64,
                    "IPC connection failed; retrying"
                );
                if std::mem::take(&mut launches) {
                    match ensure_engine_running() {
                        Ok(true) => starting_until = Some(Instant::now() + START_TIME),
                        Ok(false) => starting_until = Some(Instant::now()),
                        Err(err) => {
                            tracing::warn!(error = %err, "failed to start the engine");
                            starting_until = Some(Instant::now());
                        }
                    }
                }
                if starting_until.is_some_and(|until| Instant::now() >= until) {
                    starting_until = None;
                    if !emit(&incoming_tx, IpcIncoming::Status(ConnectionStatus::Off)).await {
                        return;
                    }
                }
            }
        }

        let retry = tokio::time::sleep(backoff);
        tokio::pin!(retry);
        loop {
            tokio::select! {
                () = &mut retry => {
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                    break;
                }
                cmd = cmd_rx.recv() => match cmd {
                    Some(UiIpcCommand::Shutdown) | None => return,
                    Some(UiIpcCommand::StartEngine) => {
                        if launch_engine(&incoming_tx).await {
                            starting_until = Some(Instant::now() + START_TIME);
                            backoff = INITIAL_BACKOFF;
                            break;
                        }
                    }
                    Some(UiIpcCommand::Request(request)) => {
                        let _ = incoming_tx.try_send(IpcIncoming::RequestFailed { request });
                    }
                },
            }
        }
    }
}

/// Talks to the engine. Returns whether the window closed, rather than the connection.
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
            tracing::debug!(error = %err, "IPC session closed");
            return false;
        }
        pending.insert(id, initial_req);
    }

    let mut closing = false;
    loop {
        // Settings that were just changed must not get lost with the window.
        let saves = |request: &IpcRequest| matches!(request, IpcRequest::UpdateConfig(_));
        if closing && !pending.values().any(saves) {
            return true;
        }
        tokio::select! {
            cmd = cmd_rx.recv(), if !closing => {
                match cmd {
                    Some(UiIpcCommand::Shutdown) | None => closing = true,
                    Some(UiIpcCommand::StartEngine) => {}
                    Some(UiIpcCommand::Request(req)) => {
                        let id = next_id;
                        next_id = next_id.wrapping_add(1).max(1);
                        let msg = IpcMessage::Request {
                            id,
                            body: (*req).clone(),
                        };
                        if let Err(err) = writer.send(msg).await {
                            tracing::debug!(error = %err, "IPC session closed");
                            pending.insert(id, *req);
                            fail_pending(&mut pending, incoming_tx);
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
                        fail_pending(&mut pending, incoming_tx);
                        return false;
                    }
                }
            }
        }
    }
}

fn fail_pending(pending: &mut HashMap<u64, IpcRequest>, incoming_tx: &mpsc::Sender<IpcIncoming>) {
    for (_, request) in pending.drain() {
        let request = Box::new(request);
        let _ = incoming_tx.try_send(IpcIncoming::RequestFailed { request });
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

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

    #[test]
    fn closing_the_window_keeps_settings_that_were_just_changed() {
        let endpoint = IpcEndpoint::unique_temp("retrace-ui-closing");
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
                loop {
                    if let IpcMessage::Request {
                        id,
                        body: IpcRequest::UpdateConfig(config),
                    } = conn.recv().await.expect("the settings arrive")
                    {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        let body = IpcResponse::Ok;
                        conn.send(IpcMessage::Response { id, body })
                            .await
                            .expect("the window still listens");
                        return config;
                    }
                }
            })
        });

        let mut bridge = IpcBridge::spawn(endpoint, false).expect("spawn IpcBridge");
        recv_until(&mut bridge, Duration::from_secs(3), |m| {
            matches!(m, IpcIncoming::Status(ConnectionStatus::Connected))
        })
        .expect("bridge should connect");
        let mut config = RetraceConfig::default();
        config.replay.duration_secs = 90;
        assert!(bridge.send_request(IpcRequest::UpdateConfig(config.clone())));
        bridge.close(Duration::from_secs(3));
        assert_eq!(server_thread.join().expect("server finished"), config);
    }

    #[test]
    fn an_engine_that_cannot_start_is_reported() {
        let endpoint = IpcEndpoint::unique_temp("retrace-ui-off");
        let mut bridge = IpcBridge::spawn(endpoint, true).expect("spawn IpcBridge");
        recv_until(&mut bridge, Duration::from_secs(3), |m| {
            matches!(m, IpcIncoming::Status(ConnectionStatus::Off))
        })
        .expect("there is no engine next to the tests");

        assert!(bridge.send_request(IpcRequest::StartBuffer));
        recv_until(&mut bridge, Duration::from_secs(3), |m| {
            matches!(m, IpcIncoming::RequestFailed { .. })
        })
        .expect("the request fails");
        bridge.start_engine();
        recv_until(&mut bridge, Duration::from_secs(3), |m| {
            matches!(m, IpcIncoming::LaunchFailed)
        })
        .expect("the window hears that nothing was started");
    }
}
