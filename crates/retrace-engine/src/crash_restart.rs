//! Starts the engine again after a crash, for example one inside a graphics driver.
//!
//! The crashing process starts its own successor, so no second program has to watch it. Windows'
//! own restart is registered as well, for the crashes that Windows does not report to the process.
//! It only offers the restart to the user, which is why it is not enough on its own.

use std::time::Duration;

/// Time an engine must have run before a crash starts it again, so that one that crashes at once
/// does not keep doing so. Windows uses the same limit.
pub const MIN_UPTIME: Duration = Duration::from_secs(60);

const AFTER_CRASH: &str = "--after-crash";

/// Arguments for an engine that takes over from a crashed one.
pub fn restart_args(was_recording: bool) -> [&'static str; 2] {
    [
        AFTER_CRASH,
        if was_recording { "recording" } else { "idle" },
    ]
}

/// Returns whether the crashed engine was recording when this one takes over from it, and `None`
/// for a normal start.
pub fn started_after_crash<S: AsRef<str>>(args: impl IntoIterator<Item = S>) -> Option<bool> {
    let mut args = args.into_iter();
    args.find(|arg| arg.as_ref() == AFTER_CRASH)?;
    Some(args.next().is_some_and(|arg| arg.as_ref() == "recording"))
}

#[cfg(windows)]
mod win_impl {
    use std::ffi::c_void;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use retrace_core::RetraceError;
    use windows::Win32::Foundation::{HANDLE, HMODULE, WAIT_OBJECT_0};
    use windows::Win32::System::Diagnostics::Debug::{
        EXCEPTION_POINTERS, SetUnhandledExceptionFilter,
    };
    use windows::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW,
    };
    use windows::Win32::System::Recovery::{
        RESTART_NO_HANG, RESTART_NO_PATCH, RESTART_NO_REBOOT, RegisterApplicationRestart,
        UnregisterApplicationRestart,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, INFINITE, SetEvent, Sleep, WaitForSingleObject,
    };
    use windows::core::{HSTRING, PCWSTR};

    use super::restart_args;

    const EXCEPTION_EXECUTE_HANDLER: i32 = 1;
    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;

    /// How long a crashed thread waits for the helper, which may be stuck on a lock of that thread.
    const HELPER_TIMEOUT_MS: u32 = 5_000;

    const OFF: u8 = 0;
    const ARMED: u8 = 1;
    const CRASHED: u8 = 2;

    struct Guard {
        started: Instant,
        min_uptime: Duration,
        restart: Box<dyn Fn() + Send + Sync>,
        /// Events as plain numbers, because handles cannot be shared between threads.
        crashed: usize,
        handled: usize,
    }

    static GUARD: OnceLock<Guard> = OnceLock::new();
    static STATE: AtomicU8 = AtomicU8::new(OFF);
    static CODE: AtomicU32 = AtomicU32::new(0);
    static ADDRESS: AtomicUsize = AtomicUsize::new(0);
    static RECORDING: AtomicBool = AtomicBool::new(false);

    fn event(raw: usize) -> HANDLE {
        HANDLE(raw as *mut c_void)
    }

    impl Guard {
        fn restart_if_allowed(&self) {
            if self.started.elapsed() >= self.min_uptime {
                (self.restart)();
            }
        }
    }

    /// Runs `restart` when this process crashes after `min_uptime`, until [`disarm`] is called.
    ///
    /// The work is done by a thread that sleeps until then. The crashed one may have no stack left.
    pub fn arm(
        min_uptime: Duration,
        restart: impl Fn() + Send + Sync + 'static,
    ) -> Result<(), RetraceError> {
        let new_event = || {
            unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
                .map(|handle| handle.0 as usize)
                .map_err(|err| RetraceError::Unsupported(format!("CreateEventW failed: {err}")))
        };
        let guard = Guard {
            started: Instant::now(),
            min_uptime,
            restart: Box::new(restart),
            crashed: new_event()?,
            handled: new_event()?,
        };
        if GUARD.set(guard).is_err() {
            return Err(RetraceError::Unsupported("already armed".to_string()));
        }
        std::thread::Builder::new()
            .name("retrace-crash".to_string())
            .spawn(|| {
                let Some(guard) = GUARD.get() else { return };
                if unsafe { WaitForSingleObject(event(guard.crashed), INFINITE) } != WAIT_OBJECT_0 {
                    return;
                }
                // The restart comes first: the log may be locked by the crashed thread.
                guard.restart_if_allowed();
                let address = ADDRESS.load(Ordering::Acquire);
                tracing::error!(
                    code = format_args!("{:#010x}", CODE.load(Ordering::Acquire)),
                    place = %describe_address(address),
                    uptime_secs = guard.started.elapsed().as_secs(),
                    "retrace-engine crashed"
                );
                let _ = unsafe { SetEvent(event(guard.handled)) };
            })?;
        STATE.store(ARMED, Ordering::Release);
        unsafe { SetUnhandledExceptionFilter(Some(on_unhandled_exception)) };
        Ok(())
    }

    /// Leaves a crash alone from now on, because the engine is about to end anyway.
    pub fn disarm() {
        let _ = STATE.compare_exchange(ARMED, OFF, Ordering::AcqRel, Ordering::Acquire);
        let _ = unsafe { UnregisterApplicationRestart() };
    }

    /// Does the same as after a crash, for a panic that ends the engine.
    pub fn ended_by_panic() {
        if STATE.swap(OFF, Ordering::AcqRel) == ARMED
            && let Some(guard) = GUARD.get()
        {
            guard.restart_if_allowed();
        }
    }

    /// Remembers whether the user wants the engine to record, for the engine that takes over.
    pub fn set_recording(recording: bool) {
        RECORDING.store(recording, Ordering::Release);
        if STATE.load(Ordering::Acquire) != ARMED {
            return;
        }
        let args = HSTRING::from(restart_args(recording).join(" "));
        let flags = RESTART_NO_HANG | RESTART_NO_PATCH | RESTART_NO_REBOOT;
        if let Err(err) = unsafe { RegisterApplicationRestart(&args, flags) } {
            tracing::debug!(error = %err, "Windows will not offer a restart after a crash");
        }
    }

    /// Starts an engine that waits for this one to end and then takes over.
    pub fn start_successor() {
        let args = restart_args(RECORDING.load(Ordering::Acquire));
        let started = std::env::current_exe()
            .and_then(|exe| std::process::Command::new(exe).args(args).spawn());
        if let Err(err) = started {
            tracing::error!(error = %err, "could not start the engine again");
        }
    }

    /// Names the file that contains `address`, which tells a driver's crash from one of our own.
    fn describe_address(address: usize) -> String {
        let mut module = HMODULE::default();
        let flags =
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
        let found =
            unsafe { GetModuleHandleExW(flags, PCWSTR(address as *const u16), &mut module) };
        if found.is_err() {
            return format!("{address:#x}");
        }
        let mut path = [0u16; 1024];
        let len = unsafe { GetModuleFileNameW(Some(module), &mut path) } as usize;
        let path = String::from_utf16_lossy(&path[..len]);
        let file = path.rsplit('\\').next().unwrap_or_default();
        format!("{file}+{:#x}", address - module.0 as usize)
    }

    /// Only hands over to the helper. Nothing here may allocate or take a lock.
    unsafe extern "system" fn on_unhandled_exception(info: *const EXCEPTION_POINTERS) -> i32 {
        match STATE.compare_exchange(ARMED, CRASHED, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => {}
            Err(CRASHED) => {
                // Another thread crashed first. Ending the process now would cut its helper off.
                unsafe { Sleep(HELPER_TIMEOUT_MS) };
                return EXCEPTION_EXECUTE_HANDLER;
            }
            Err(_) => return EXCEPTION_CONTINUE_SEARCH,
        }
        let Some(guard) = GUARD.get() else {
            return EXCEPTION_CONTINUE_SEARCH;
        };
        if let Some(record) = unsafe { info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) } {
            CODE.store(record.ExceptionCode.0 as u32, Ordering::Release);
            ADDRESS.store(record.ExceptionAddress as usize, Ordering::Release);
        }
        let handled = unsafe {
            let _ = SetEvent(event(guard.crashed));
            WaitForSingleObject(event(guard.handled), HELPER_TIMEOUT_MS)
        };
        if handled == WAIT_OBJECT_0 {
            // Ends the process without a message box over the user's game.
            EXCEPTION_EXECUTE_HANDLER
        } else {
            EXCEPTION_CONTINUE_SEARCH
        }
    }
}

#[cfg(windows)]
pub use win_impl::{arm, disarm, ended_by_panic, set_recording, start_successor};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_engine_learns_whether_to_record() {
        assert_eq!(started_after_crash(restart_args(true)), Some(true));
        assert_eq!(started_after_crash(restart_args(false)), Some(false));
        assert_eq!(started_after_crash(["--after-crash"]), Some(false));
        assert_eq!(started_after_crash(Vec::<String>::new()), None);
    }
}
