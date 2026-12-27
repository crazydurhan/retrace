//! The engine without recording, for development on other systems.

use std::sync::Arc;
use std::time::Duration;

use retrace_core::{RetraceError, TracingNotifier};
use retrace_engine::{
    EngineOrchestrator, EngineOrchestratorOptions, NullHardwareProvider, startup_settings,
};

use super::{default_config_path, default_data_dir, default_endpoint, placeholder_video_extradata};

pub async fn run() -> Result<(), RetraceError> {
    let config_path = default_config_path();
    let (config, _) = startup_settings::load(&config_path);
    let data_dir = default_data_dir();
    let gallery_db_path = data_dir.join("gallery.db");
    let thumb_cache_dir = data_dir.join("thumbs");
    let endpoint = default_endpoint();

    let orchestrator = EngineOrchestrator::bind(EngineOrchestratorOptions {
        initial_video_extradata: placeholder_video_extradata(&config),
        initial_audio_tracks: Vec::new(),
        config,
        config_path,
        ipc_endpoint: endpoint.clone(),
        gallery_db_path,
        thumb_cache_dir,
        fallback_dirs: retrace_config::fallback_output_dirs(),
        notifier: Arc::new(TracingNotifier),
        hardware: Arc::new(NullHardwareProvider::new()),
        telemetry_tick_interval: Duration::from_secs(1),
    })
    .await?;

    let handle = orchestrator.handle();
    let sync_handle = handle.clone();
    tokio::task::spawn_blocking(move || {
        if let Err(err) = sync_handle.sync_gallery() {
            tracing::debug!(error = %err, "initial gallery sync skipped");
        }
    });

    let ctrl_c_handle = handle.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            tracing::info!("received Ctrl-C; shutting down retrace-engine");
            ctrl_c_handle.request_shutdown();
        }
    });

    tracing::info!(endpoint = %endpoint, "retrace-engine headless daemon listening");
    orchestrator.run().await
}
