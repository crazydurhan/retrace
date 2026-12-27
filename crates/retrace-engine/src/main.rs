//! `retrace-engine` background daemon executable.
//!
//! - On Windows (`#[cfg(windows)]`): acquires `Local\RetraceEngineSingleton` single-instance mutex,
//!   wires DXGI DDA1 / WGC monitor capture, NVENC / Media Foundation HMFT hardware video encoding,
//!   WASAPI multi-source audio + MF AAC encoding, global `RegisterHotKey` + `WM_INPUT` listener,
//!   anti-cheat-safe layered toast pill overlay, WASAPI chime player, and system tray icon into
//!   [`retrace_engine::EngineOrchestrator`].
//! - On Unix/Linux (`#[cfg(not(windows))]`): runs a headless IPC daemon over Unix Domain Socket
//!   handling `Ctrl-C` and `ShutdownEngine` gracefully.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::path::PathBuf;

use retrace_config::{RetraceConfig, default_config_path};
use retrace_core::{CodecExtradata, LOG_DIR_NAME, RetraceError, init_logging};
use retrace_ipc::default_endpoint;

#[cfg(not(windows))]
mod unix_main;
#[cfg(windows)]
mod win_main;

fn default_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA")
            && !appdata.is_empty()
        {
            return PathBuf::from(appdata).join("Retrace");
        }
        PathBuf::from("Retrace")
    }

    #[cfg(not(windows))]
    {
        if let Some(xdg_data) = std::env::var_os("XDG_DATA_HOME")
            && !xdg_data.is_empty()
        {
            return PathBuf::from(xdg_data).join("retrace");
        }
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("retrace");
        }
        PathBuf::from(".retrace")
    }
}

fn placeholder_video_extradata(cfg: &RetraceConfig) -> CodecExtradata {
    CodecExtradata::new(
        cfg.encoder.codec,
        cfg.video.output_width.unwrap_or(1920),
        cfg.video.output_height.unwrap_or(1080),
        cfg.video.fps.max(1),
        1,
        Vec::<u8>::new(),
    )
}

fn main() {
    init_logging("retrace-engine", &default_data_dir().join(LOG_DIR_NAME));

    #[cfg(windows)]
    let result = std::panic::catch_unwind(|| run_blocking(win_main::run())).unwrap_or_else(|_| {
        retrace_engine::crash_restart::ended_by_panic();
        std::process::exit(101);
    });
    #[cfg(not(windows))]
    let result = run_blocking(unix_main::run());

    if let Err(err) = result {
        tracing::error!(error = %err, "retrace-engine exited with error");
        std::process::exit(1);
    }
}

fn run_blocking(
    engine: impl Future<Output = Result<(), RetraceError>>,
) -> Result<(), RetraceError> {
    tokio::runtime::Runtime::new()?.block_on(engine)
}
