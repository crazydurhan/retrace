//! Finds out which app or game is in front.

use std::path::Path;
use std::time::Instant;

use retrace_core::{ReplayState, tr};
use retrace_engine::filename::is_retrace_process;
use retrace_engine::game_watch::{self, GameFinder, GameWatch, WatchAction};
use retrace_engine::orchestrator::EngineHandle;
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GW_HWNDNEXT, GetForegroundWindow, GetShellWindow, GetWindow, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
};
use windows::core::PWSTR;

/// Names the app being recorded: the foreground one, or the next window below it when the
/// clip is saved from Retrace itself.
pub(super) fn query_foreground_app_name() -> String {
    /// Bounds the walk, since windows can be reordered while it runs.
    const MAX_WINDOWS: usize = 512;

    let foreground = unsafe { GetForegroundWindow() };
    if foreground.is_invalid() {
        return retrace_engine::FALLBACK_APP_NAME.to_string();
    }
    if let Some(name) = window_app_name(foreground).filter(|n| !is_retrace_process(n)) {
        return name;
    }

    let desktop = unsafe { GetShellWindow() };
    let mut hwnd = foreground;
    for _ in 0..MAX_WINDOWS {
        hwnd = match unsafe { GetWindow(hwnd, GW_HWNDNEXT) } {
            Ok(next) if !next.is_invalid() && next != desktop => next,
            _ => break,
        };
        if is_app_window(hwnd)
            && let Some(name) = window_app_name(hwnd).filter(|n| !is_retrace_process(n))
        {
            return name;
        }
    }
    retrace_engine::FALLBACK_APP_NAME.to_string()
}

/// Returns `true` for windows the user can see and would recognize as an app.
pub(super) fn is_app_window(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    unsafe {
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        );
        cloaked == 0
            && IsWindowVisible(hwnd).as_bool()
            && !IsIconic(hwnd).as_bool()
            && GetWindowTextLengthW(hwnd) > 0
    }
}

pub(super) fn window_app_name(hwnd: HWND) -> Option<String> {
    let mut pid = 0u32;
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }

    if pid != 0
        && let Ok(proc_handle) =
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
    {
        let mut buf = vec![0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(
                proc_handle,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut size,
            )
        };
        unsafe {
            let _ = CloseHandle(proc_handle);
        }
        if ok.is_ok() && size > 0 {
            let full_path = String::from_utf16_lossy(&buf[..size as usize]);
            if let Some(stem) = Path::new(&full_path)
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.trim().is_empty())
            {
                return Some(stem.to_string());
            }
        }
    }

    // Fallback to window title if process path query is restricted.
    let mut title_buf = vec![0u16; 256];
    let len = unsafe { GetWindowTextW(hwnd, &mut title_buf) };
    if len > 0 {
        let title = String::from_utf16_lossy(&title_buf[..len as usize]);
        let trimmed = title.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }

    None
}

/// Starts and stops recording with games, and records whole games, while the user wants that.
pub(super) async fn record_in_games(handle: EngineHandle) {
    let mut shutdown = handle.subscribe_shutdown();
    let mut ticks = tokio::time::interval(game_watch::POLL_INTERVAL);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut watch = GameWatch::default();
    let mut finder = Some(GameFinder::default());
    loop {
        tokio::select! {
            _ = shutdown.changed() => return,
            _ = ticks.tick() => {}
        }
        let (follows, records_matches) = {
            let config = handle.get_config();
            let matches = config.match_recording.enabled;
            (config.general.record_in_games, matches)
        };
        if !follows {
            watch = GameWatch::default();
        }
        if !records_matches {
            handle.set_running_game(None);
        }
        if !follows && !records_matches {
            continue;
        }
        let mut looking = finder.take().unwrap_or_default();
        let Ok((looked, running)) = tokio::task::spawn_blocking(move || {
            let running = looking.running_game();
            (looking, running)
        })
        .await
        else {
            continue;
        };
        finder = Some(looked);
        if records_matches {
            handle.set_running_game(running.as_ref().map(|game| game.name()));
        }
        if !follows {
            continue;
        }
        // Checked after the lookup, so a manual start or stop in the meantime counts.
        let recording = handle.get_status().state != ReplayState::Stopped;
        let result = match watch.update(Instant::now(), running.map(|game| game.pid), recording) {
            Some(WatchAction::Start) => {
                tracing::info!("a game started, recording");
                handle.start_buffer_async().await
            }
            Some(WatchAction::Stop) => {
                tracing::info!("no game is running, recording stopped");
                handle.stop_buffer_async().await
            }
            None => Ok(()),
        };
        if let Err(err) = result {
            tracing::warn!(error = %err, "could not follow the game");
            handle.notify_error(
                tr("Could not start recording", "Kayıt başlatılamadı"),
                &err.explain(),
            );
        }
    }
}
