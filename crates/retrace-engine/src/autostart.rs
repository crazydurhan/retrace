//! Per-user "start with Windows" registration.
//!
//! The registry is the source of truth: the installer writes the same value, and Windows lets
//! users turn startup apps off in Task Manager.

/// Returns whether a `StartupApproved` entry leaves the app enabled. Windows sets the lowest bit
/// of the first byte when the user disables it.
pub fn startup_approved(entry: &[u8]) -> bool {
    entry.first().is_none_or(|flags| flags & 1 == 0)
}

/// Quotes an executable path for the `Run` key, where an unquoted path breaks at spaces.
pub fn run_command(exe: &std::path::Path) -> String {
    format!("\"{}\"", exe.display())
}

#[cfg(windows)]
mod win_impl {
    use std::io;

    use retrace_core::RetraceError;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, WIN32_ERROR};
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, REG_VALUE_TYPE, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
        RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
    };
    use windows::core::{HSTRING, PCWSTR, w};

    use super::{run_command, startup_approved};

    const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
    const APPROVED_KEY: PCWSTR =
        w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run");
    /// Shared with `AppName` in `installer/retrace.iss`.
    const VALUE_NAME: &str = "Retrace";

    fn check(result: WIN32_ERROR) -> Result<(), RetraceError> {
        result
            .ok()
            .map_err(|err| RetraceError::Io(io::Error::other(format!("startup setting: {err}"))))
    }

    fn delete(key: PCWSTR, name: &HSTRING) -> Result<(), RetraceError> {
        match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key, name) } {
            ERROR_FILE_NOT_FOUND => Ok(()),
            result => check(result),
        }
    }

    pub(super) fn is_enabled_as(name: &str) -> bool {
        let name = HSTRING::from(name);
        let registered = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                &name,
                RRF_RT_REG_SZ,
                None,
                None,
                None,
            )
        }
        .is_ok();
        if !registered {
            return false;
        }

        let mut entry = [0u8; 32];
        let mut len = entry.len() as u32;
        let mut kind = REG_VALUE_TYPE::default();
        let found = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                APPROVED_KEY,
                &name,
                RRF_RT_REG_BINARY,
                Some(&mut kind),
                Some(entry.as_mut_ptr().cast()),
                Some(&mut len),
            )
        }
        .is_ok();
        !found || startup_approved(&entry[..len as usize])
    }

    pub(super) fn set_enabled_as(name: &str, enabled: bool) -> Result<(), RetraceError> {
        if is_enabled_as(name) == enabled {
            return Ok(());
        }
        let name = HSTRING::from(name);
        if enabled {
            let command: Vec<u16> = run_command(&std::env::current_exe()?)
                .encode_utf16()
                .chain([0])
                .collect();
            check(unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    RUN_KEY,
                    &name,
                    REG_SZ.0,
                    Some(command.as_ptr().cast()),
                    (command.len() * 2) as u32,
                )
            })?;
        } else {
            delete(RUN_KEY, &name)?;
        }
        // Drop a leftover Task Manager choice, which would otherwise override this one.
        delete(APPROVED_KEY, &name)
    }

    /// Returns whether Windows starts Retrace for the current user.
    pub fn is_enabled() -> bool {
        is_enabled_as(VALUE_NAME)
    }

    /// Turns starting with Windows on or off for the current user.
    pub fn set_enabled(enabled: bool) -> Result<(), RetraceError> {
        set_enabled_as(VALUE_NAME, enabled)
    }
}

#[cfg(windows)]
pub use win_impl::{is_enabled, set_enabled};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_manager_choice_is_respected() {
        assert!(startup_approved(&[2, 0, 0, 0]));
        assert!(startup_approved(&[]));
        assert!(!startup_approved(&[3, 0, 0, 0]));
    }

    #[test]
    fn paths_with_spaces_are_quoted() {
        let exe = std::path::Path::new("C:/Program Files/Retrace/retrace-engine.exe");
        assert_eq!(
            run_command(exe),
            "\"C:/Program Files/Retrace/retrace-engine.exe\""
        );
    }

    #[cfg(windows)]
    #[test]
    fn registration_can_be_turned_on_and_off() {
        let name = format!("RetraceTest{}", std::process::id());
        assert!(!win_impl::is_enabled_as(&name));
        win_impl::set_enabled_as(&name, true).unwrap();
        assert!(win_impl::is_enabled_as(&name));
        win_impl::set_enabled_as(&name, false).unwrap();
        assert!(!win_impl::is_enabled_as(&name));
        win_impl::set_enabled_as(&name, false).unwrap();
    }
}
