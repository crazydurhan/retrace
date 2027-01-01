//! Finds running games, and decides when recording starts and stops with them.

use std::time::{Duration, Instant};

/// How often to look for a game.
pub const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Recording goes on this long after a game closes, because stopping discards the replay and the
/// end of the last round is often worth saving.
pub const LINGER: Duration = Duration::from_secs(60);

/// How often to look again at a program that was no game. Windows learns about a new game only
/// some time after it started.
const LOOK_AGAIN: Duration = Duration::from_secs(10);

/// Remembers the program that was looked at last, so that the same one costs nothing.
#[derive(Debug)]
pub struct LastLook<T> {
    last: Option<(T, Instant)>,
}

impl<T> Default for LastLook<T> {
    fn default() -> Self {
        Self { last: None }
    }
}

impl<T: PartialEq> LastLook<T> {
    /// Whether `program` has to be looked at now. If so, the next time counts from `now`.
    pub fn is_due(&mut self, program: T, now: Instant) -> bool {
        let due = !self.last.as_ref().is_some_and(|(last, at)| {
            *last == program && now.saturating_duration_since(*at) < LOOK_AGAIN
        });
        if due {
            self.last = Some((program, now));
        }
        due
    }
}

/// What to do after a [`GameWatch::update`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchAction {
    Start,
    Stop,
}

/// Decides when to record. The user's own start and stop always win: a recording they started is
/// not stopped, and one they stopped is not started again for the same game.
#[derive(Debug, Default)]
pub struct GameWatch {
    /// Whether the first update has happened.
    active: bool,
    /// Process of the current game.
    game: Option<u32>,
    /// Whether recording may be stopped when no game is left.
    ours: bool,
    /// When the last game closed.
    idle_since: Option<Instant>,
}

impl GameWatch {
    /// Takes in the running game's process ID and whether recording is on.
    pub fn update(
        &mut self,
        now: Instant,
        game: Option<u32>,
        recording: bool,
    ) -> Option<WatchAction> {
        if !self.active {
            // Recording may be on from before the setting was chosen.
            self.active = true;
            self.ours = recording;
        }
        if !recording {
            self.ours = false;
        }

        let Some(pid) = game else {
            self.game = None;
            let idle_since = *self.idle_since.get_or_insert(now);
            if self.ours && now.duration_since(idle_since) >= LINGER {
                self.ours = false;
                return Some(WatchAction::Stop);
            }
            return None;
        };

        self.idle_since = None;
        let is_new = self.game.replace(pid) != Some(pid);
        if is_new && !recording {
            self.ours = true;
            return Some(WatchAction::Start);
        }
        None
    }
}

/// A game that runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningGame {
    /// Process ID.
    pub pid: u32,
    /// Full path of its program.
    pub path: String,
}

impl RunningGame {
    /// Name of the program, as clips have it too.
    pub fn name(&self) -> &str {
        let file = self.path.rsplit(['\\', '/']).next().unwrap_or(&self.path);
        match file.rsplit_once('.') {
            Some((name, _)) if !name.is_empty() => name,
            _ => file,
        }
    }
}

/// Folders in which the shops install games, and nothing but games.
const GAME_FOLDERS: [&str; 8] = [
    "\\steamapps\\common\\",
    "\\epic games\\",
    "\\riot games\\",
    "\\xboxgames\\",
    "\\gog games\\",
    "\\gog galaxy\\games\\",
    "\\ea games\\",
    "\\ubisoft game launcher\\games\\",
];

/// Programs in those folders that are no games. The client of League of Legends runs before the game
/// and next to it, and Windows takes it for a game.
const NO_GAMES: [&str; 3] = [
    "\\epic games\\launcher\\",
    "\\riot games\\riot client\\",
    "\\league of legends\\leagueclient",
];

/// Whether a program belongs to a game, judging by where it is installed. `known_games` are the
/// programs that Windows itself recognized as games.
pub fn is_game_path(path: &str, known_games: &[String]) -> bool {
    let path = path.replace('/', "\\").to_lowercase();
    let is_in = |folders: &[&str]| folders.iter().any(|folder| path.contains(folder));
    let is_known = |known: &String| known.replace('/', "\\").to_lowercase() == path;
    !is_in(&NO_GAMES) && (is_in(&GAME_FOLDERS) || known_games.iter().any(is_known))
}

#[cfg(windows)]
mod win_impl {
    use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, STILL_ACTIVE};
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW,
        RegOpenKeyExW,
    };
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::Shell::{QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState};
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    use windows::core::{HSTRING, PWSTR, w};

    use std::time::Instant;

    use super::{LastLook, RunningGame, is_game_path};

    /// Finds the running game without opening it for more than its file name.
    #[derive(Debug, Default)]
    pub struct GameFinder {
        /// The game found last. It stays the current one in the background until it closes.
        game: Option<RunningGame>,
        /// Foreground program that turned out not to be a game.
        other: LastLook<(u32, String)>,
    }

    impl GameFinder {
        /// The running game, if there is one.
        pub fn running_game(&mut self) -> Option<RunningGame> {
            if let Some(game) = &self.game {
                // Comparing the path too notices when Windows gives the ID to another program.
                if running_path(game.pid).as_ref() == Some(&game.path) {
                    return Some(game.clone());
                }
                self.game = None;
            }

            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
            let found = (pid, running_path(pid)?);
            let due = self.other.is_due(found.clone(), Instant::now());
            if (due && is_game_path(&found.1, &windows_known_games())) || is_exclusive_fullscreen()
            {
                let (pid, path) = found;
                self.game = Some(RunningGame { pid, path });
                return self.game.clone();
            }
            None
        }
    }

    /// Full path of a process that has not ended.
    fn running_path(pid: u32) -> Option<String> {
        if pid == 0 {
            return None;
        }
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
        let path = path_if_running(process);
        unsafe {
            let _ = CloseHandle(process);
        }
        path
    }

    fn path_if_running(process: HANDLE) -> Option<String> {
        let mut code = 0;
        unsafe { GetExitCodeProcess(process, &mut code) }.ok()?;
        if code != STILL_ACTIVE.0 as u32 {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        unsafe {
            QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
        }
        .ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }

    fn is_exclusive_fullscreen() -> bool {
        unsafe { SHQueryUserNotificationState() }
            .is_ok_and(|state| state == QUNS_RUNNING_D3D_FULL_SCREEN)
    }

    /// Programs that the Windows game features recognized as games for this user.
    fn windows_known_games() -> Vec<String> {
        let mut games = Vec::new();
        let mut children = HKEY::default();
        let opened = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                w!(r"System\GameConfigStore\Children"),
                None,
                KEY_READ,
                &mut children,
            )
        };
        if opened != ERROR_SUCCESS {
            return games;
        }
        for index in 0.. {
            let mut name = [0u16; 256];
            let mut name_len = name.len() as u32;
            let next = unsafe {
                RegEnumKeyExW(
                    children,
                    index,
                    Some(PWSTR(name.as_mut_ptr())),
                    &mut name_len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if next != ERROR_SUCCESS {
                break;
            }
            let mut path = vec![0u16; 1024];
            let mut bytes = (path.len() * 2) as u32;
            let read = unsafe {
                RegGetValueW(
                    children,
                    &HSTRING::from_wide(&name[..name_len as usize]),
                    w!("MatchedExeFullPath"),
                    RRF_RT_REG_SZ,
                    None,
                    Some(path.as_mut_ptr().cast()),
                    Some(&mut bytes),
                )
            };
            if read == ERROR_SUCCESS {
                let text = String::from_utf16_lossy(&path[..bytes as usize / 2]);
                games.push(text.trim_end_matches('\0').to_string());
            }
        }
        unsafe {
            let _ = RegCloseKey(children);
        }
        games
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn sees_running_and_ended_processes() {
            let own = std::env::current_exe().unwrap();
            let path = running_path(std::process::id()).expect("own process");
            assert_eq!(
                std::path::Path::new(&path).file_name(),
                own.file_name(),
                "{path}"
            );

            let mut child = std::process::Command::new("cmd")
                .args(["/C", "exit"])
                .spawn()
                .unwrap();
            let pid = child.id();
            child.wait().unwrap();
            // `child` still holds the process open, so its ID is not used again yet.
            assert_eq!(running_path(pid), None);
            drop(child);

            // Whatever is in the foreground here, the lookup itself has to work.
            let _ = GameFinder::default().running_game();
            let _ = windows_known_games();
        }
    }
}

#[cfg(windows)]
pub use win_impl::GameFinder;

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, secs: u64) -> Instant {
        start + Duration::from_secs(secs)
    }

    #[test]
    fn records_while_a_game_runs_and_a_little_longer() {
        let t = Instant::now();
        let mut watch = GameWatch::default();
        assert_eq!(watch.update(t, None, false), None);
        assert_eq!(
            watch.update(at(t, 2), Some(7), false),
            Some(WatchAction::Start)
        );
        assert_eq!(watch.update(at(t, 4), Some(7), true), None);
        assert_eq!(watch.update(at(t, 600), None, true), None);
        assert_eq!(watch.update(at(t, 659), None, true), None);
        assert_eq!(
            watch.update(at(t, 660), None, true),
            Some(WatchAction::Stop)
        );
        assert_eq!(watch.update(at(t, 662), None, false), None);
        assert_eq!(
            watch.update(at(t, 700), Some(8), false),
            Some(WatchAction::Start)
        );
    }

    #[test]
    fn starting_another_game_in_time_keeps_the_replay() {
        let t = Instant::now();
        let mut watch = GameWatch::default();
        watch.update(t, Some(7), false);
        watch.update(at(t, 10), None, true);
        assert_eq!(watch.update(at(t, 50), Some(8), true), None);
        assert_eq!(
            watch.update(at(t, 100), None, true),
            None,
            "the wait starts over"
        );
        assert_eq!(
            watch.update(at(t, 160), None, true),
            Some(WatchAction::Stop)
        );
    }

    #[test]
    fn the_users_own_start_and_stop_win() {
        let t = Instant::now();
        let mut watch = GameWatch::default();
        watch.update(t, Some(7), false);
        watch.update(at(t, 2), Some(7), true);
        assert_eq!(
            watch.update(at(t, 4), Some(7), false),
            None,
            "stopped by the user"
        );
        assert_eq!(
            watch.update(at(t, 6), Some(7), true),
            None,
            "started by the user"
        );
        assert_eq!(watch.update(at(t, 8), None, true), None);
        assert_eq!(watch.update(at(t, 500), None, true), None);
    }

    #[test]
    fn choosing_the_setting_while_recording_on_the_desktop_stops_after_the_wait() {
        let t = Instant::now();
        let mut watch = GameWatch::default();
        assert_eq!(watch.update(t, None, true), None);
        assert_eq!(watch.update(at(t, 60), None, true), Some(WatchAction::Stop));
    }

    #[test]
    fn a_program_that_was_no_game_is_looked_at_again() {
        let t = Instant::now();
        let mut look = LastLook::default();
        assert!(look.is_due("a", t));
        assert!(!look.is_due("a", at(t, 9)));
        assert!(look.is_due("a", at(t, 10)));
        assert!(!look.is_due("a", at(t, 12)));
        assert!(look.is_due("b", at(t, 14)));
        assert!(look.is_due("a", at(t, 16)));
    }

    #[test]
    fn games_of_every_shop_are_recognized_but_not_the_shops() {
        for game in [
            r"C:\Program Files\Epic Games\Fortnite\FortniteGame\Fortnite.exe",
            r"C:\Riot Games\VALORANT\live\VALORANT.exe",
            r"C:\Riot Games\League of Legends\Game\League of Legends.exe",
            r"D:\XboxGames\Forza Horizon 5\Content\ForzaHorizon5.exe",
            r"C:\GOG Games\Cyberpunk 2077\bin\x64\Cyberpunk2077.exe",
            r"C:\Program Files (x86)\GOG Galaxy\Games\Hades\Hades.exe",
            r"C:\Program Files\EA Games\Battlefield 2042\BF2042.exe",
            r"C:\Program Files (x86)\Ubisoft\Ubisoft Game Launcher\games\R6\R6.exe",
        ] {
            assert!(is_game_path(game, &[]), "{game}");
        }
        for other in [
            r"C:\Program Files (x86)\Epic Games\Launcher\Portal\Binaries\EpicGamesLauncher.exe",
            r"C:\Riot Games\Riot Client\RiotClientServices.exe",
            r"C:\Program Files (x86)\GOG Galaxy\GalaxyClient.exe",
            r"C:\Program Files (x86)\Ubisoft\Ubisoft Game Launcher\upc.exe",
            r"C:\Windows\explorer.exe",
        ] {
            assert!(!is_game_path(other, &[]), "{other}");
        }
    }

    #[test]
    fn the_client_of_league_of_legends_is_no_game_even_if_windows_says_so() {
        for program in ["LeagueClient.exe", "LeagueClientUx.exe"] {
            let path = format!(r"C:\Riot Games\League of Legends\{program}");
            assert!(!is_game_path(&path, std::slice::from_ref(&path)), "{path}");
        }
    }

    #[test]
    fn games_are_recognized_by_their_path() {
        let known = [r"D:\Games\Minecraft\javaw.exe".to_string()];
        assert!(is_game_path(
            r"C:\Steam\steamapps\common\Hades II\Hades2.exe",
            &[]
        ));
        assert!(is_game_path(r"e:/SteamApps/Common/x/x.exe", &[]));
        assert!(is_game_path(r"d:\games\minecraft\JAVAW.exe", &known));
        assert!(!is_game_path(r"C:\Java\javaw.exe", &known));
        assert!(!is_game_path(r"C:\Steam\steam.exe", &known));
    }

    #[test]
    fn a_game_is_named_after_its_program() {
        for (path, name) in [
            (
                r"D:\Epic Games\Fortnite\FortniteClient-Win64-Shipping.exe",
                "FortniteClient-Win64-Shipping",
            ),
            ("C:/games/dota 2.exe", "dota 2"),
            (r"C:\games\game.v2\play", "play"),
        ] {
            let path = path.to_string();
            assert_eq!(RunningGame { pid: 1, path }.name(), name);
        }
    }
}
