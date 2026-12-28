//! Saves clips without a key press when a game tells of something worth it.

pub mod cs2;
mod receiver;

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use retrace_config::RetraceConfig;
use retrace_core::{RetraceError, tr};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};

use self::cs2::{GameState, KillTracker, Moment, Rules};
use crate::orchestrator::EngineHandle;

/// With this argument the program only takes its files out of the games. The uninstaller uses it.
pub const REMOVE_FILES_ARG: &str = "--remove-game-files";

/// The first that is free is taken. The game learns it from its file.
const PORTS: std::ops::Range<u16> = 41_730..41_740;

/// A moment waits no longer than this for the end of its round.
const MAX_HOLD: Duration = Duration::from_secs(50);

/// What a clip has before the first and after the last kill.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub lead: Duration,
    pub tail: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            lead: Duration::from_secs(10),
            tail: Duration::from_secs(5),
        }
    }
}

impl Timing {
    fn rules(self, config: &RetraceConfig) -> Rules {
        let replay = Duration::from_secs(config.replay.duration_secs.into());
        // A clip begins at a keyframe, so a little more than its length is needed.
        let spare = self.lead + Duration::from_secs(2);
        Rules {
            min_kills: config.auto_clips.cs2_min_kills,
            lead: self.lead,
            tail: self.tail,
            hold: replay.saturating_sub(spare).min(MAX_HOLD),
        }
    }
}

/// Follows the setting and the game until the engine quits. `steam` is where Steam is installed.
pub async fn run(handle: EngineHandle, steam: Option<PathBuf>, timing: Timing) {
    let mut shutdown = handle.subscribe_shutdown();
    let mut changes = handle.subscribe_config();
    // What the user has just turned on or off deserves an answer, but not every start.
    let mut just_changed = false;
    loop {
        changes.mark_unchanged();
        if handle.get_config().auto_clips.cs2 {
            let session = follow_cs2(&handle, steam.clone(), timing, &mut changes, just_changed);
            tokio::select! {
                _ = shutdown.wait_for(|&quit| quit) => return,
                () = session => {}
            }
        } else {
            let steam = steam.clone();
            let _ = tokio::task::spawn_blocking(move || {
                remove_game_files(steam.as_deref());
            })
            .await;
            tokio::select! {
                _ = shutdown.wait_for(|&quit| quit) => return,
                () = until(&handle, &mut changes, true) => {}
            }
        }
        just_changed = true;
    }
}

/// Takes Retrace's files out of the games.
pub fn remove_game_files(steam: Option<&Path>) {
    if let Some(steam) = steam {
        cs2::remove_files(&cs2::config_folders(steam));
    }
}

/// Waits until the setting for CS2 is `wanted`.
async fn until(handle: &EngineHandle, changes: &mut watch::Receiver<()>, wanted: bool) {
    while handle.get_config().auto_clips.cs2 != wanted {
        if changes.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Why nothing comes from the game.
#[derive(Debug)]
enum SetupError {
    NoGame,
    Io(io::Error),
}

/// Runs until the setting is turned off.
async fn follow_cs2(
    handle: &EngineHandle,
    steam: Option<PathBuf>,
    timing: Timing,
    changes: &mut watch::Receiver<()>,
    just_changed: bool,
) {
    let (listener, is_new) = match prepare(steam).await {
        Ok(ready) => ready,
        Err(err) => {
            tracing::warn!(?err, "no automatic clips from CS2");
            if just_changed {
                let text = match err {
                    SetupError::NoGame => tr(
                        "CS2 was not found on this computer. After installing it, turn this off and on again.",
                        "CS2 bu bilgisayarda bulunamadı. Kurduktan sonra bu ayarı kapatıp yeniden aç.",
                    )
                    .to_string(),
                    SetupError::Io(err) => RetraceError::Io(err).explain(),
                };
                let title = tr("No automatic clips yet", "Otomatik klip açılamadı");
                handle.notify_error(title, &text);
            }
            return until(handle, changes, false).await;
        }
    };
    if just_changed && is_new {
        handle.notify_info(
            tr("Automatic clips are on", "Otomatik klip açık"),
            tr(
                "If CS2 is running, start it again.",
                "CS2 açıksa kapatıp yeniden aç.",
            ),
        );
    }

    let (listener, token) = listener;
    let (tx, mut messages) = mpsc::channel(16);
    let mut receiving = tokio::task::JoinSet::new();
    receiving.spawn(receiver::receive(listener, tx));
    let mut tracker = KillTracker::default();
    let mut heard = false;
    loop {
        let config = handle.get_config();
        if !config.auto_clips.cs2 {
            return;
        }
        let rules = timing.rules(&config);
        let next = tracker.next_poll(&rules);
        let wake = tokio::time::sleep_until(next.unwrap_or_else(Instant::now).into());
        tokio::select! {
            Some(body) = messages.recv() => {
                let state = GameState::parse(&body).filter(|state| state.has_token(&token));
                if let Some(state) = state {
                    if !std::mem::replace(&mut heard, true) {
                        tracing::info!("CS2 is connected");
                    }
                    tracker.update(Instant::now(), &state);
                }
            }
            () = wake, if next.is_some() => {}
            changed = changes.changed() => if changed.is_err() { return },
        }
        while let Some(moment) = tracker.poll(Instant::now(), &rules) {
            save(handle, moment, &rules);
        }
    }
}

/// Listens, and tells the game where. Returns whether the game has to be started again.
async fn prepare(steam: Option<PathBuf>) -> Result<((TcpListener, String), bool), SetupError> {
    let folders = tokio::task::spawn_blocking(move || {
        steam.map_or_else(Vec::new, |steam| cs2::config_folders(&steam))
    })
    .await
    .unwrap_or_default();
    if folders.is_empty() {
        return Err(SetupError::NoGame);
    }
    let listener = listen().await.map_err(SetupError::Io)?;
    let port = listener.local_addr().map_err(SetupError::Io)?.port();
    let written = tokio::task::spawn_blocking(move || {
        let token = cs2::read_token(&folders).unwrap_or_else(cs2::new_token);
        cs2::write_files(&folders, port, &token).map(|is_new| (token, is_new))
    })
    .await
    .unwrap_or_else(|err| Err(io::Error::other(err)));
    let (token, is_new) = written.map_err(SetupError::Io)?;
    Ok(((listener, token), is_new))
}

async fn listen() -> io::Result<TcpListener> {
    let mut last = io::Error::from(io::ErrorKind::AddrInUse);
    for port in PORTS {
        match TcpListener::bind(("127.0.0.1", port)).await {
            Ok(listener) => return Ok(listener),
            Err(err) => last = err,
        }
    }
    Err(last)
}

fn save(handle: &EngineHandle, moment: Moment, rules: &Rules) {
    let (length, end) = moment.part(Instant::now(), rules);
    tracing::info!(kills = moment.kills, ?length, "saving a clip of this round");
    let handle = handle.clone();
    tokio::spawn(async move {
        // A failed save has already been reported.
        let saved = handle.save_moment(cs2::APP_NAME, moment.kills, length, end);
        if let Err(err) = saved.await {
            tracing::warn!(error = %err, "no clip of this round");
        }
    });
}

/// Where Steam is installed for this user.
#[cfg(windows)]
pub fn steam_folder() -> Option<PathBuf> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::w;

    let mut path = [0u16; 1024];
    let mut bytes = size_of_val(&path) as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Valve\Steam"),
            w!("SteamPath"),
            RRF_RT_REG_SZ,
            None,
            Some(path.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    }
    .ok()
    .ok()?;
    let text = String::from_utf16_lossy(&path[..bytes as usize / 2]);
    let text = text.trim_end_matches('\0');
    (!text.is_empty()).then(|| PathBuf::from(text))
}
