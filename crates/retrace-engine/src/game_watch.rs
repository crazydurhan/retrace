//! Finds running games, and decides when recording starts and stops with them.

use std::time::{Duration, Instant};

/// How often to look for a game.
pub const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Recording goes on this long after a game closes, because stopping discards the replay and the
/// end of the last round is often worth saving.
pub const LINGER: Duration = Duration::from_secs(60);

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

/// Whether a program belongs to a game, judging by where it is installed. `known_games` are the
/// programs that Windows itself recognized as games.
pub fn is_game_path(path: &str, known_games: &[String]) -> bool {
    let path = path.replace('/', "\\").to_lowercase();
    path.contains("\\steamapps\\common\\")
        || known_games
            .iter()
            .any(|known| known.replace('/', "\\").to_lowercase() == path)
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

    use super::is_game_path;

    /// Finds the running game without opening it for more than its file name.
    #[derive(Debug, Default)]
    pub struct GameFinder {
        /// The game found last. It stays the current one in the background until it closes.
        game: Option<(u32, String)>,
        /// Foreground program that turned out not to be a game.
        other: Option<(u32, String)>,
    }

    impl GameFinder {
        /// Process ID of the running game.
        pub fn running_game(&mut self) -> Option<u32> {
            if let Some((pid, path)) = &self.game {
                // Comparing the path too notices when Windows gives the ID to another program.
                if running_path(*pid).as_ref() == Some(path) {
                    return Some(*pid);
                }
                self.game = None;
            }

            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
            let found = (pid, running_path(pid)?);
            let known_other = self.other.as_ref() == Some(&found);
            if (!known_other && is_game_path(&found.1, &windows_known_games()))
                || is_exclusive_fullscreen()
            {
                self.game = Some(found);
                return Some(pid);
            }
            self.other = Some(found);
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
}
