//! Saves clips without a key press when a game tells of something worth it, and tells the recording
//! of whole matches where they start and where the kills are.

mod cs2;
mod dota2;
mod integration;
mod lol;
mod moment;
mod playing;
mod receiver;
mod series;

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use retrace_config::RetraceConfig;
use retrace_core::{RetraceError, tr};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};

use self::integration::{GameState, Integration};
use self::moment::{Moment, Rules, Tracker};
use self::playing::MatchCounter;
pub use self::playing::Playing;
use self::series::SeriesTracker;
use crate::orchestrator::EngineHandle;

/// With this argument the program only takes its files out of the games. The uninstaller uses it.
pub const REMOVE_FILES_ARG: &str = "--remove-game-files";

/// A game that tells what happens in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Game {
    Cs2,
    Dota2,
    Lol,
}

impl Game {
    const ALL: [Self; 3] = [Self::Cs2, Self::Dota2, Self::Lol];

    fn name(self) -> &'static str {
        match self {
            Self::Cs2 => "CS2",
            Self::Dota2 => "Dota 2",
            Self::Lol => "League of Legends",
        }
    }

    /// Name of its program, by which its clips are listed.
    fn app_name(self) -> &'static str {
        match self {
            Self::Cs2 => cs2::APP_NAME,
            Self::Dota2 => dota2::APP_NAME,
            Self::Lol => lol::APP_NAME,
        }
    }

    /// The file that makes it talk, if it needs one. The others are asked.
    fn integration(self) -> Option<&'static Integration> {
        match self {
            Self::Cs2 => Some(&cs2::INTEGRATION),
            Self::Dota2 => Some(&dota2::INTEGRATION),
            Self::Lol => None,
        }
    }

    fn tracker(self) -> Box<dyn Tracker> {
        match self {
            Self::Cs2 => Box::<cs2::KillTracker>::default(),
            Self::Dota2 => Box::new(SeriesTracker::new(dota2::series_gap)),
            Self::Lol => Box::new(SeriesTracker::new(lol::series_gap)),
        }
    }

    /// Whether the user is in a match, as far as the message tells.
    fn playing(self, state: &GameState, matches: &mut MatchCounter) -> Playing {
        match self {
            Self::Cs2 => matches.update(cs2::current_match(state)),
            Self::Dota2 => matches.update(dota2::current_match(state)),
            // Its program only runs during a match.
            Self::Lol => Playing::Unknown,
        }
    }

    fn wants(self, config: &RetraceConfig) -> Wants {
        let matches = &config.match_recording;
        Wants {
            clips: match self {
                Self::Cs2 => config.auto_clips.cs2,
                Self::Dota2 => config.auto_clips.dota2,
                Self::Lol => config.auto_clips.lol,
            },
            marks: matches.enabled && matches.kill_marks,
        }
    }

    fn min_kills(self, config: &RetraceConfig) -> u32 {
        match self {
            Self::Cs2 => config.auto_clips.cs2_min_kills,
            Self::Dota2 => config.auto_clips.dota2_min_kills,
            Self::Lol => config.auto_clips.lol_min_kills,
        }
    }
}

/// What the user wants from a game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Wants {
    /// Clips of good moments.
    clips: bool,
    /// Matches of their own, with their kills marked.
    marks: bool,
}

impl Wants {
    fn anything(self) -> bool {
        self.clips || self.marks
    }
}

/// A moment waits no longer than this for more kills.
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
    fn rules(self, game: Game, config: &RetraceConfig) -> Rules {
        let replay = Duration::from_secs(config.replay.duration_secs.into());
        // A clip begins at a keyframe, so a little more than its length is needed.
        let spare = self.lead + Duration::from_secs(2);
        Rules {
            min_kills: game.min_kills(config),
            lead: self.lead,
            tail: self.tail,
            hold: replay.saturating_sub(spare).min(MAX_HOLD),
        }
    }
}

/// Follows the settings and the games until the engine quits. `steam` is where Steam is installed.
pub async fn run(handle: EngineHandle, steam: Option<PathBuf>, timing: Timing) {
    let [cs2, dota2, lol] =
        Game::ALL.map(|game| run_game(game, handle.clone(), steam.clone(), timing));
    tokio::join!(cs2, dota2, lol);
}

async fn run_game(game: Game, handle: EngineHandle, steam: Option<PathBuf>, timing: Timing) {
    let mut shutdown = handle.subscribe_shutdown();
    let mut changes = handle.subscribe_config();
    // What the user has just turned on or off deserves an answer, but not every start.
    let mut just_changed = false;
    loop {
        changes.mark_unchanged();
        let wants = game.wants(&handle.get_config());
        if wants.anything() {
            let session = follow(
                game,
                &handle,
                steam.clone(),
                timing,
                &mut changes,
                just_changed,
            );
            tokio::select! {
                _ = shutdown.wait_for(|&quit| quit) => return,
                () = session => {}
            }
            handle.set_playing(game.app_name(), Playing::Unknown);
        } else {
            let steam = steam.clone();
            let _ = tokio::task::spawn_blocking(move || {
                remove_files(game, steam.as_deref());
            })
            .await;
            tokio::select! {
                _ = shutdown.wait_for(|&quit| quit) => return,
                () = until_changed(game, &handle, &mut changes, wants) => {}
            }
        }
        just_changed = true;
    }
}

/// Takes Retrace's files out of the games.
pub fn remove_game_files(steam: Option<&Path>) {
    for game in Game::ALL {
        remove_files(game, steam);
    }
}

fn remove_files(game: Game, steam: Option<&Path>) {
    if let (Some(steam), Some(files)) = (steam, game.integration()) {
        integration::remove_files(&integration::config_folders(steam, files), files);
    }
}

/// Waits until the user wants something else than `before` from `game`.
async fn until_changed(
    game: Game,
    handle: &EngineHandle,
    changes: &mut watch::Receiver<()>,
    before: Wants,
) {
    while game.wants(&handle.get_config()) == before {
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

/// Runs until the settings for the game are turned off.
async fn follow(
    game: Game,
    handle: &EngineHandle,
    steam: Option<PathBuf>,
    timing: Timing,
    changes: &mut watch::Receiver<()>,
    mut just_changed: bool,
) {
    let mut wants = game.wants(&handle.get_config());
    let (source, is_new) = match prepare(game, steam).await {
        Ok(ready) => ready,
        Err(err) => {
            tracing::warn!(?err, ?game, "no automatic clips");
            let name = game.name();
            // Not everyone who records matches has all games.
            if just_changed && wants.clips {
                let text = match err {
                    SetupError::NoGame => tr!(
                        "{name} was not found on this computer. After installing it, turn this off and on again.",
                        "{name} bu bilgisayarda bulunamadı. Kurduktan sonra bu ayarı kapatıp yeniden aç.",
                    ),
                    SetupError::Io(err) => RetraceError::Io(err).explain(),
                };
                let title = tr("No automatic clips yet", "Otomatik klip açılamadı");
                handle.notify_error(title, &text);
            }
            return until_changed(game, handle, changes, wants).await;
        }
    };
    if just_changed && is_new && wants.clips {
        tell_to_restart(game, handle);
    }

    let (tx, mut messages) = mpsc::channel(16);
    let mut receiving = tokio::task::JoinSet::new();
    let token = match source {
        Source::Listen(listener, token) => {
            receiving.spawn(receiver::receive(listener, tx));
            Some(token)
        }
        Source::Ask => {
            receiving.spawn(lol::ask(tx));
            None
        }
    };
    let mut tracker = game.tracker();
    let mut matches = MatchCounter::default();
    let mut heard = false;
    loop {
        let config = handle.get_config();
        let before = std::mem::replace(&mut wants, game.wants(&config));
        if !wants.anything() {
            return;
        }
        if wants.clips && !before.clips {
            just_changed = true;
            if heard {
                tell_connected(game, handle);
            } else {
                tell_to_restart(game, handle);
            }
        }
        let rules = timing.rules(game, &config);
        let next = tracker.next_poll(&rules);
        let wake = tokio::time::sleep_until(next.unwrap_or_else(Instant::now).into());
        tokio::select! {
            Some(body) = messages.recv() => {
                let is_real = |state: &GameState| {
                    token.as_ref().is_none_or(|token| state.has_token(token))
                };
                let state = GameState::parse(&body).filter(is_real);
                if let Some(state) = state {
                    if !std::mem::replace(&mut heard, true) {
                        tracing::info!("{} is connected", game.name());
                        if just_changed && wants.clips {
                            tell_connected(game, handle);
                        }
                    }
                    let app = game.app_name();
                    handle.set_playing(app, game.playing(&state, &mut matches));
                    let kills = tracker.update(Instant::now(), &state);
                    if kills > 0 {
                        handle.mark_kills(app, kills);
                    }
                }
            }
            () = wake, if next.is_some() => {}
            changed = changes.changed() => if changed.is_err() { return },
        }
        while let Some(moment) = tracker.poll(Instant::now(), &rules) {
            if wants.clips {
                save(game, handle, moment, &rules);
            }
        }
    }
}

fn tell_to_restart(game: Game, handle: &EngineHandle) {
    handle.notify_info(
        tr("Automatic clips are on", "Otomatik klip açık"),
        match game {
            Game::Cs2 => tr(
                "If CS2 is running, start it again.",
                "CS2 açıksa kapatıp yeniden aç.",
            ),
            Game::Dota2 => tr(
                "Add the launch option in Steam, then start Dota 2 again.",
                "Steam'de başlatma seçeneğini ekle, sonra Dota 2'yi yeniden aç.",
            ),
            Game::Lol => tr(
                "It connects by itself when a match of League of Legends starts.",
                "League of Legends maçı başlayınca kendiliğinden bağlanır.",
            ),
        },
    );
}

fn tell_connected(game: Game, handle: &EngineHandle) {
    let name = game.name();
    handle.notify_info(
        &tr!("{name} is connected", "{name} bağlandı"),
        tr(
            "Good moments are saved by themselves.",
            "İyi anlar kendiliğinden kaydedilir.",
        ),
    );
}

/// Where the messages of a game come from.
enum Source {
    /// The game sends them here, with this token.
    Listen(TcpListener, String),
    /// The game answers questions.
    Ask,
}

/// Listens, and tells the game where. Returns whether the user has to do something or to wait.
async fn prepare(game: Game, steam: Option<PathBuf>) -> Result<(Source, bool), SetupError> {
    let Some(files) = game.integration() else {
        return Ok((Source::Ask, true));
    };
    let folders = tokio::task::spawn_blocking(move || {
        steam.map_or_else(Vec::new, |steam| integration::config_folders(&steam, files))
    })
    .await
    .unwrap_or_default();
    if folders.is_empty() {
        return Err(SetupError::NoGame);
    }
    let listener = listen(files.first_port).await.map_err(SetupError::Io)?;
    let port = listener.local_addr().map_err(SetupError::Io)?.port();
    let written = tokio::task::spawn_blocking(move || {
        let token = integration::read_token(&folders).unwrap_or_else(integration::new_token);
        integration::write_files(&folders, files, port, &token).map(|is_new| (token, is_new))
    })
    .await
    .unwrap_or_else(|err| Err(io::Error::other(err)));
    let (token, is_new) = written.map_err(SetupError::Io)?;
    Ok((Source::Listen(listener, token), is_new))
}

async fn listen(first_port: u16) -> io::Result<TcpListener> {
    let mut last = io::Error::from(io::ErrorKind::AddrInUse);
    for port in first_port..first_port + 10 {
        match TcpListener::bind(("127.0.0.1", port)).await {
            Ok(listener) => return Ok(listener),
            Err(err) => last = err,
        }
    }
    Err(last)
}

fn save(game: Game, handle: &EngineHandle, moment: Moment, rules: &Rules) {
    let (length, end) = moment.part(Instant::now(), rules);
    tracing::info!(kills = moment.kills, ?length, "saving a clip");
    let handle = handle.clone();
    tokio::spawn(async move {
        // A failed save has already been reported.
        let saved = handle.save_moment(game.app_name(), moment.kills, length, end);
        if let Err(err) = saved.await {
            tracing::warn!(error = %err, "no automatic clip");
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
