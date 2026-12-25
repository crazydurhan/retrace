//! WASAPI Process Loopback activation (`VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK`) and
//! process-name-to-PID resolution.
//!
//! Pure executable-name normalization and multi-process root-PID selection helpers compile
//! on all platforms for native Linux unit testing. Windows-specific `CreateToolhelp32Snapshot`
//! process enumeration and `ActivateAudioInterfaceAsync` process loopback activation are gated
//! behind `#[cfg(windows)]` and strictly enforced by [`crate::os_gate::supports_process_loopback`].

use std::collections::HashSet;

/// Selection mode for Windows 10 Build 20348+ WASAPI Process Loopback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProcessLoopbackMode {
    /// Captures audio rendered exclusively by the target process and its child process tree
    /// (`PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE`).
    IncludeTree,
    /// Captures all system audio EXCEPT the target process and its child process tree
    /// (`PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE`).
    ExcludeTree,
}

/// Normalizes a process name for case-insensitive `.exe` matching.
///
/// Trims surrounding whitespace, strips any leading directory components (`\` or `/`),
/// lowercases ASCII characters, and appends `.exe` if no `.exe` suffix is present.
pub fn normalize_process_name(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let basename = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed).trim();
    let lower = basename.to_ascii_lowercase();
    if lower.is_empty() {
        String::new()
    } else if lower.ends_with(".exe") {
        lower
    } else {
        format!("{lower}.exe")
    }
}

/// Returns `true` if a Windows process executable name `exe_name` matches `target`
/// case-insensitively (with or without `.exe`).
#[inline]
pub fn process_name_matches(exe_name: &str, target: &str) -> bool {
    let norm_target = normalize_process_name(target);
    if norm_target.is_empty() {
        return false;
    }
    normalize_process_name(exe_name) == norm_target
}

/// Selects the root process ID for `target` from a slice of `(pid, parent_pid, exe_name)`
/// snapshot tuples.
///
/// Multi-process applications (such as Electron/Chromium/Discord/browsers) spawn multiple
/// processes sharing the same executable name. Passing a child PID to
/// `PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE` or
/// `PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE` would miss sibling renderer/audio
/// processes. This function therefore prefers a matching process whose `parent_pid` is NOT
/// itself in the matching set (tie-breaking by lowest PID), falling back to the lowest
/// matching PID if no unambiguous root exists.
pub fn select_root_process_id(entries: &[(u32, u32, String)], target: &str) -> Option<u32> {
    let mut matching: Vec<(u32, u32)> = entries
        .iter()
        .filter(|(pid, _, exe)| *pid != 0 && process_name_matches(exe, target))
        .map(|(pid, ppid, _)| (*pid, *ppid))
        .collect();

    if matching.is_empty() {
        return None;
    }

    let matching_pids: HashSet<u32> = matching.iter().map(|(pid, _)| *pid).collect();
    matching.sort_by_key(|(pid, _)| *pid);

    // Prefer the lowest-PID matching process whose parent is not also a matching process.
    matching
        .iter()
        .find(|(_, ppid)| !matching_pids.contains(ppid))
        .map(|(pid, _)| *pid)
        .or_else(|| matching.first().map(|(pid, _)| *pid))
}

#[cfg(windows)]
mod win_impl {
    use std::mem::{ManuallyDrop, size_of};
    use std::ops::Deref;
    use std::pin::Pin;
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    use retrace_core::RetraceError;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows::Win32::Media::Audio::{
        AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
        AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
        ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
        IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
        IAudioClient, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    };
    use windows::Win32::System::Com::StructuredStorage::{
        PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
    };
    use windows::Win32::System::Com::{BLOB, IAgileObject, IAgileObject_Impl};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Variant::VT_BLOB;
    use windows::core::{HRESULT, IUnknown, Interface, Ref, implement};

    use crate::os_gate::require_process_loopback_support;
    use crate::process_loopback::{ProcessLoopbackMode, select_root_process_id};

    /// Maximum time to wait for `ActivateAudioInterfaceAsync` completion before failing cleanly.
    const ACTIVATION_TIMEOUT: Duration = Duration::from_secs(5);

    struct HandleGuard(HANDLE);

    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() && self.0 != INVALID_HANDLE_VALUE {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    #[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
    struct ActivationCompletionHandler {
        state: Arc<(Mutex<bool>, Condvar)>,
    }

    impl IAgileObject_Impl for ActivationCompletionHandler_Impl {}

    impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationCompletionHandler_Impl {
        fn ActivateCompleted(
            &self,
            _activate_operation: Ref<'_, IActivateAudioInterfaceAsyncOperation>,
        ) -> windows::core::Result<()> {
            let (lock, cvar) = &*self.state;
            let mut completed = lock.lock().unwrap_or_else(|e| e.into_inner());
            *completed = true;
            drop(completed);
            cvar.notify_all();
            Ok(())
        }
    }

    /// Resolves a target process executable name (e.g. `"Discord.exe"` or `"Spotify"`) to its
    /// root Windows PID using `CreateToolhelp32Snapshot` / `Process32FirstW` / `Process32NextW`.
    ///
    /// Performs case-insensitive `.exe` matching and returns `Ok(None)` when no matching
    /// process is currently running.
    pub fn find_process_id_by_name(process_name: &str) -> Result<Option<u32>, RetraceError> {
        if process_name.trim().is_empty() {
            return Ok(None);
        }

        let snapshot = unsafe {
            CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map_err(|e| {
                RetraceError::Audio(format!("CreateToolhelp32Snapshot(SNAPPROCESS) failed: {e}"))
            })?
        };
        let _guard = HandleGuard(snapshot);

        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        let mut entries = Vec::new();
        if unsafe { Process32FirstW(snapshot, &mut entry) }.is_ok() {
            loop {
                let nul_pos = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe_name = String::from_utf16_lossy(&entry.szExeFile[..nul_pos]);
                entries.push((entry.th32ProcessID, entry.th32ParentProcessID, exe_name));

                if unsafe { Process32NextW(snapshot, &mut entry) }.is_err() {
                    break;
                }
            }
        }

        Ok(select_root_process_id(&entries, process_name))
    }

    /// Activates a raw WASAPI `IAudioClient` targeting `pid` via `ActivateAudioInterfaceAsync`
    /// with `VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK` and
    /// `AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK`.
    ///
    /// Strictly gated behind [`crate::os_gate::supports_process_loopback`] (Windows 10 Build
    /// 20348+ / Windows 11). Supports both
    /// `PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE` ([`ProcessLoopbackMode::IncludeTree`])
    /// and `PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE`
    /// ([`ProcessLoopbackMode::ExcludeTree`]).
    pub fn activate_process_loopback_iaudioclient(
        pid: u32,
        mode: ProcessLoopbackMode,
    ) -> Result<IAudioClient, RetraceError> {
        require_process_loopback_support()?;

        if pid == 0 {
            return Err(RetraceError::InvalidArgument(
                "process loopback target PID must be non-zero".into(),
            ));
        }

        let loopback_mode = match mode {
            ProcessLoopbackMode::IncludeTree => PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            ProcessLoopbackMode::ExcludeTree => PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
        };

        let mut activation_params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: pid,
                    ProcessLoopbackMode: loopback_mode,
                },
            },
        };
        let mut pinned_params = Pin::new(&mut activation_params);

        // Wrap PROPVARIANT in ManuallyDrop so Drop never calls PropVariantClear / CoTaskMemFree
        // on our stack-borrowed AUDIOCLIENT_ACTIVATION_PARAMS pointer.
        let raw_prop = PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_BLOB,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: PROPVARIANT_0_0_0 {
                        blob: BLOB {
                            cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                            pBlobData: std::ptr::from_mut(pinned_params.as_mut().get_mut()).cast(),
                        },
                    },
                }),
            },
        };
        let prop_no_drop = ManuallyDrop::new(raw_prop);
        let pinned_prop = Pin::new(prop_no_drop.deref());

        let state = Arc::new((Mutex::new(false), Condvar::new()));
        let handler: IActivateAudioInterfaceCompletionHandler = ActivationCompletionHandler {
            state: Arc::clone(&state),
        }
        .into();

        let operation = unsafe {
            ActivateAudioInterfaceAsync(
                VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                &IAudioClient::IID,
                Some(std::ptr::from_ref(pinned_prop.get_ref())),
                &handler,
            )
            .map_err(|e| {
                RetraceError::Audio(format!(
                    "ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, pid={pid}, mode={mode:?}) failed: {e}"
                ))
            })?
        };

        let (lock, cvar) = &*state;
        let mut completed = lock.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = std::time::Instant::now() + ACTIVATION_TIMEOUT;
        while !*completed {
            let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
                return Err(RetraceError::Audio(format!(
                    "timed out waiting for WASAPI process loopback activation (pid={pid}, mode={mode:?})"
                )));
            };
            let (guard, timeout_res) = cvar
                .wait_timeout(completed, remaining)
                .unwrap_or_else(|e| e.into_inner());
            completed = guard;
            if timeout_res.timed_out() && !*completed {
                return Err(RetraceError::Audio(format!(
                    "timed out waiting for WASAPI process loopback activation (pid={pid}, mode={mode:?})"
                )));
            }
        }
        drop(completed);

        let mut activate_hr = HRESULT(0);
        let mut activated_unknown: Option<IUnknown> = None;
        unsafe {
            operation
                .GetActivateResult(&mut activate_hr, &mut activated_unknown)
                .map_err(|e| {
                    RetraceError::Audio(format!(
                        "IActivateAudioInterfaceAsyncOperation::GetActivateResult failed: {e}"
                    ))
                })?;
        }
        activate_hr.ok().map_err(|e| {
            RetraceError::Audio(format!(
                "WASAPI process loopback activation failed for pid={pid} ({mode:?}): {e}"
            ))
        })?;

        let unk = activated_unknown.ok_or_else(|| {
            RetraceError::Audio(format!(
                "WASAPI process loopback activation returned null interface for pid={pid}"
            ))
        })?;
        unk.cast::<IAudioClient>().map_err(|e| {
            RetraceError::Audio(format!(
                "failed to cast activated process loopback object to IAudioClient: {e}"
            ))
        })
    }

    /// Activates a [`wasapi::AudioClient`] for process loopback (`IncludeTree` or `ExcludeTree`),
    /// strictly gated behind [`crate::os_gate::supports_process_loopback`].
    pub fn activate_process_loopback_client(
        pid: u32,
        mode: ProcessLoopbackMode,
    ) -> Result<wasapi::AudioClient, RetraceError> {
        let raw_client = activate_process_loopback_iaudioclient(pid, mode)?;
        Ok(wasapi::AudioClient::from_iaudioclient(
            raw_client,
            wasapi::Direction::Render,
        ))
    }
}

#[cfg(windows)]
pub use win_impl::{
    activate_process_loopback_client, activate_process_loopback_iaudioclient,
    find_process_id_by_name,
};
