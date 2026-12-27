//! Windows DXGI monitor/adapter enumeration, HDR color-space detection, DisplayConfig SDR
//! white-level query, and high-resolution QPC clock helper.

use std::mem::size_of;

use retrace_core::{CaptureTarget, ClockUs, GpuAdapterInfo, GpuVendor, MonitorInfo, RetraceError};
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
    DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SDR_WHITE_LEVEL,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo,
    GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Foundation::{ERROR_SUCCESS, LUID};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
    DXGI_COLOR_SPACE_TYPE,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_DEVICE_REMOVED,
    DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_NOT_FOUND, DXGI_OUTPUT_DESC, IDXGIAdapter1, IDXGIFactory1,
    IDXGIOutput, IDXGIOutput6,
};
use windows::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetMonitorInfoW, HMONITOR, MONITORINFO,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, OpenInputDesktop,
};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CMONITORS};
use windows::core::{Error as WinError, Interface, PCWSTR};

use crate::hdr_tonemap::{SCRGB_REFERENCE_WHITE_NITS, sdr_white_level_nits_from_raw};
use crate::select_monitor;

/// Win32 `MONITORINFOF_PRIMARY` flag value (`0x00000001`).
const MONITORINFOF_PRIMARY_FLAG: u32 = 1;

/// Converts a Win32 `LUID` into Retrace's canonical 64-bit unsigned LUID representation.
#[inline]
pub const fn luid_to_u64(luid: LUID) -> u64 {
    ((luid.HighPart as u32 as u64) << 32) | (luid.LowPart as u64)
}

/// Returns `true` when `color_space` represents a Windows HDR / wide-gamut scRGB desktop output.
#[inline]
pub const fn is_hdr_color_space(color_space: DXGI_COLOR_SPACE_TYPE) -> bool {
    color_space.0 == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020.0
        || color_space.0 == DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709.0
}

/// Returns a monotonic timestamp in microseconds derived from `QueryPerformanceCounter`.
pub fn qpc_now_us() -> ClockUs {
    let mut freq = 0i64;
    let mut count = 0i64;
    unsafe {
        let _ = QueryPerformanceFrequency(&mut freq);
        let _ = QueryPerformanceCounter(&mut count);
    }
    if freq <= 0 {
        return ClockUs::ZERO;
    }
    let micros = (i128::from(count) * i128::from(ClockUs::MICROS_PER_SEC)) / i128::from(freq);
    ClockUs(micros.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64)
}

/// Returns the number of screens Windows shows its desktop on.
pub fn connected_screens() -> i32 {
    unsafe { GetSystemMetrics(SM_CMONITORS) }
}

/// Returns `true` while no program of the user may record the screen: Windows is locked, asks for
/// permission (UAC), or has no screen. Such a desktop cannot be opened by a normal process.
pub fn is_screen_withheld() -> bool {
    match unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) } {
        Ok(desktop) => {
            let _ = unsafe { CloseDesktop(desktop) };
            connected_screens() == 0
        }
        Err(_) => true,
    }
}

/// Enumerates all hardware DXGI graphics adapters on the system (excluding software/WARP).
pub fn enumerate_adapters() -> Result<Vec<GpuAdapterInfo>, RetraceError> {
    let factory: IDXGIFactory1 = unsafe {
        CreateDXGIFactory1()
            .map_err(|e| RetraceError::Capture(format!("CreateDXGIFactory1 failed: {e}")))?
    };

    let mut adapters = Vec::new();
    let mut index = 0u32;
    loop {
        let adapter = match unsafe { factory.EnumAdapters1(index) } {
            Ok(a) => a,
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(e) => {
                return Err(RetraceError::Capture(format!(
                    "IDXGIFactory1::EnumAdapters1({index}) failed: {e}"
                )));
            }
        };
        index = index.saturating_add(1);

        let desc = unsafe {
            adapter.GetDesc1().map_err(|e| {
                RetraceError::Capture(format!("IDXGIAdapter1::GetDesc1 failed: {e}"))
            })?
        };
        if is_software_adapter(&desc) {
            continue;
        }

        adapters.push(GpuAdapterInfo {
            luid: luid_to_u64(desc.AdapterLuid),
            name: utf16_z_to_string(&desc.Description),
            vendor: GpuVendor::from_pci_vendor_id(desc.VendorId),
            dedicated_vram_mb: (desc.DedicatedVideoMemory as u64) / (1024 * 1024),
        });
    }

    Ok(adapters)
}

/// Enumerates all desktop-attached monitors across all hardware DXGI adapters, including
/// owning `adapter_luid`, resolution, active refresh rate, primary flag, and HDR status.
pub fn enumerate_monitors() -> Result<Vec<MonitorInfo>, RetraceError> {
    let factory: IDXGIFactory1 = unsafe {
        CreateDXGIFactory1()
            .map_err(|e| RetraceError::Capture(format!("CreateDXGIFactory1 failed: {e}")))?
    };

    let mut monitors = Vec::new();
    let mut adapter_idx = 0u32;
    loop {
        let adapter = match unsafe { factory.EnumAdapters1(adapter_idx) } {
            Ok(a) => a,
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(e) => {
                return Err(RetraceError::Capture(format!(
                    "IDXGIFactory1::EnumAdapters1({adapter_idx}) failed: {e}"
                )));
            }
        };
        adapter_idx = adapter_idx.saturating_add(1);

        let adapter_desc = unsafe {
            adapter.GetDesc1().map_err(|e| {
                RetraceError::Capture(format!("IDXGIAdapter1::GetDesc1 failed: {e}"))
            })?
        };
        if is_software_adapter(&adapter_desc) {
            continue;
        }
        let adapter_luid = luid_to_u64(adapter_desc.AdapterLuid);

        let mut output_idx = 0u32;
        loop {
            let output = match unsafe { adapter.EnumOutputs(output_idx) } {
                Ok(o) => o,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(e) => {
                    return Err(RetraceError::Capture(format!(
                        "IDXGIAdapter1::EnumOutputs({output_idx}) failed: {e}"
                    )));
                }
            };
            output_idx = output_idx.saturating_add(1);

            if let Some(info) = monitor_info_from_output(&output, adapter_luid)? {
                monitors.push(info);
            }
        }
    }

    Ok(monitors)
}

/// Queries the Windows HDR "SDR content brightness" white level (in nits) for the monitor
/// identified by GDI device name (e.g. `\\.\DISPLAY1`) via `DisplayConfigGetDeviceInfo`
/// (`DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL`).
///
/// Falls back cleanly to [`SCRGB_REFERENCE_WHITE_NITS`] (`80.0` nits) if DisplayConfig does
/// not report an SDR white level for the output.
pub fn query_sdr_white_level_nits(device_name: &str) -> f32 {
    let Some((adapter_id, target_id)) = find_displayconfig_target(device_name) else {
        return SCRGB_REFERENCE_WHITE_NITS;
    };

    let mut white_level = DISPLAYCONFIG_SDR_WHITE_LEVEL {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
            size: size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
            adapterId: adapter_id,
            id: target_id,
        },
        SDRWhiteLevel: 0,
    };

    let status = unsafe { DisplayConfigGetDeviceInfo(&mut white_level.header) };
    if status != ERROR_SUCCESS.0 as i32 {
        return SCRGB_REFERENCE_WHITE_NITS;
    }

    sdr_white_level_nits_from_raw(white_level.SDRWhiteLevel)
}

/// Queries the current HDR color-space status of an existing `IDXGIOutput`.
pub fn query_output_is_hdr(output: &IDXGIOutput) -> bool {
    let Ok(output6) = output.cast::<IDXGIOutput6>() else {
        return false;
    };
    let Ok(desc1) = (unsafe { output6.GetDesc1() }) else {
        return false;
    };
    is_hdr_color_space(desc1.ColorSpace)
}

/// Maps a Windows D3D11/DXGI error into [`RetraceError`], promoting
/// `DXGI_ERROR_DEVICE_REMOVED` and `DXGI_ERROR_DEVICE_RESET` to [`RetraceError::DeviceLost`].
pub(crate) fn map_d3d_err(op: &str, err: WinError) -> RetraceError {
    let code = err.code();
    if code == DXGI_ERROR_DEVICE_REMOVED || code == DXGI_ERROR_DEVICE_RESET {
        RetraceError::DeviceLost
    } else {
        RetraceError::Capture(format!("{op} failed: {err}"))
    }
}

/// Queries the live HDR status of `monitor_id` (e.g. `\\.\DISPLAY1`) using a freshly created
/// `IDXGIFactory1` so stale `IDXGIOutput6` descriptors after a mode/HDR switch are avoided.
pub fn query_monitor_is_hdr_fresh(monitor_id: &str) -> Option<bool> {
    query_monitor_is_hdr_with_factory(monitor_id).and_then(|(_, is_hdr)| is_hdr)
}

/// Creates a fresh `IDXGIFactory1` and queries the live HDR status of `monitor_id`
/// (e.g. `\\.\DISPLAY1`).
///
/// Returns `Some((factory, Some(is_hdr)))` when the monitor is attached, `Some((factory, None))`
/// when the factory was created but the monitor is no longer attached, or `None` if DXGI
/// factory creation failed.
pub fn query_monitor_is_hdr_with_factory(
    monitor_id: &str,
) -> Option<(IDXGIFactory1, Option<bool>)> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1().ok()? };
    let mut adapter_idx = 0u32;
    loop {
        let adapter = match unsafe { factory.EnumAdapters1(adapter_idx) } {
            Ok(a) => a,
            Err(_) => break,
        };
        adapter_idx = adapter_idx.saturating_add(1);

        let Ok(adapter_desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if is_software_adapter(&adapter_desc) {
            continue;
        }

        let mut output_idx = 0u32;
        loop {
            let output = match unsafe { adapter.EnumOutputs(output_idx) } {
                Ok(o) => o,
                Err(_) => break,
            };
            output_idx = output_idx.saturating_add(1);

            let Ok(desc) = (unsafe { output.GetDesc() }) else {
                continue;
            };
            if !desc.AttachedToDesktop.as_bool() {
                continue;
            }
            let device_name = utf16_z_to_string(&desc.DeviceName);
            if device_name.eq_ignore_ascii_case(monitor_id) {
                return Some((factory, Some(query_output_is_hdr(&output))));
            }
        }
    }
    Some((factory, None))
}

/// Resolved DXGI factory, adapter, and output bundle for initializing a single-monitor
/// capture backend.
pub struct ResolvedMonitorOutput {
    /// Canonical monitor metadata.
    pub info: MonitorInfo,
    /// Fresh DXGI factory used to resolve the output (supports `IsCurrent()` staleness checks).
    pub factory: IDXGIFactory1,
    /// Owning DXGI hardware adapter.
    pub adapter: IDXGIAdapter1,
    /// Target DXGI output interface.
    pub output: IDXGIOutput,
    /// Win32 `HMONITOR` handle (used by WGC fallback).
    pub hmonitor: HMONITOR,
}

/// Resolves a [`CaptureTarget`] to its owning DXGI adapter, output, `HMONITOR`, and [`MonitorInfo`].
pub fn resolve_dxgi_output(target: &CaptureTarget) -> Result<ResolvedMonitorOutput, RetraceError> {
    let factory: IDXGIFactory1 = unsafe {
        CreateDXGIFactory1()
            .map_err(|e| RetraceError::Capture(format!("CreateDXGIFactory1 failed: {e}")))?
    };

    let mut attached = Vec::new();
    let mut adapter_idx = 0u32;

    loop {
        let adapter = match unsafe { factory.EnumAdapters1(adapter_idx) } {
            Ok(a) => a,
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(e) => {
                return Err(RetraceError::Capture(format!(
                    "IDXGIFactory1::EnumAdapters1({adapter_idx}) failed: {e}"
                )));
            }
        };
        adapter_idx = adapter_idx.saturating_add(1);

        let adapter_desc = unsafe {
            adapter.GetDesc1().map_err(|e| {
                RetraceError::Capture(format!("IDXGIAdapter1::GetDesc1 failed: {e}"))
            })?
        };
        if is_software_adapter(&adapter_desc) {
            continue;
        }
        let adapter_luid = luid_to_u64(adapter_desc.AdapterLuid);

        let mut output_idx = 0u32;
        loop {
            let output = match unsafe { adapter.EnumOutputs(output_idx) } {
                Ok(o) => o,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(e) => {
                    return Err(RetraceError::Capture(format!(
                        "IDXGIAdapter1::EnumOutputs({output_idx}) failed: {e}"
                    )));
                }
            };
            output_idx = output_idx.saturating_add(1);

            let desc = unsafe {
                output.GetDesc().map_err(|e| {
                    RetraceError::Capture(format!("IDXGIOutput::GetDesc failed: {e}"))
                })?
            };
            if !desc.AttachedToDesktop.as_bool() {
                continue;
            }

            let Some(info) = monitor_info_from_desc(&output, &desc, adapter_luid) else {
                continue;
            };

            attached.push(ResolvedMonitorOutput {
                info,
                factory: factory.clone(),
                adapter: adapter.clone(),
                output,
                hmonitor: desc.Monitor,
            });
        }
    }

    let monitors: Vec<MonitorInfo> = attached.iter().map(|m| m.info.clone()).collect();
    let selected = select_monitor(&monitors, target)
        .and_then(|chosen| monitors.iter().position(|m| m.id == chosen.id));
    match selected {
        Some(index) => Ok(attached.swap_remove(index)),
        None => Err(RetraceError::Capture("no screen is connected".to_string())),
    }
}

fn monitor_info_from_output(
    output: &IDXGIOutput,
    adapter_luid: u64,
) -> Result<Option<MonitorInfo>, RetraceError> {
    let desc = unsafe {
        output
            .GetDesc()
            .map_err(|e| RetraceError::Capture(format!("IDXGIOutput::GetDesc failed: {e}")))?
    };
    if !desc.AttachedToDesktop.as_bool() {
        return Ok(None);
    }
    Ok(monitor_info_from_desc(output, &desc, adapter_luid))
}

fn monitor_info_from_desc(
    output: &IDXGIOutput,
    desc: &DXGI_OUTPUT_DESC,
    adapter_luid: u64,
) -> Option<MonitorInfo> {
    let device_name = utf16_z_to_string(&desc.DeviceName);
    if device_name.is_empty() {
        return None;
    }

    let rect = desc.DesktopCoordinates;
    let width = rect.right.saturating_sub(rect.left).unsigned_abs();
    let height = rect.bottom.saturating_sub(rect.top).unsigned_abs();
    if width == 0 || height == 0 {
        return None;
    }

    let is_primary = is_primary_monitor(desc.Monitor, rect.left, rect.top);
    let refresh_hz = query_refresh_rate_hz(&desc.DeviceName);
    let is_hdr = query_output_is_hdr(output);
    let friendly_name = query_friendly_monitor_name(&device_name).unwrap_or_else(|| {
        device_name
            .strip_prefix(r"\\.\")
            .unwrap_or(&device_name)
            .to_string()
    });

    Some(MonitorInfo {
        id: device_name,
        name: friendly_name,
        adapter_luid,
        width,
        height,
        refresh_hz,
        is_primary,
        is_hdr,
    })
}

fn is_software_adapter(desc: &DXGI_ADAPTER_DESC1) -> bool {
    (desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32)) != 0
}

fn is_primary_monitor(hmonitor: HMONITOR, left: i32, top: i32) -> bool {
    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(hmonitor, &mut mi).as_bool() } {
        return (mi.dwFlags & MONITORINFOF_PRIMARY_FLAG) != 0;
    }
    left == 0 && top == 0
}

fn query_refresh_rate_hz(device_name_utf16: &[u16]) -> u32 {
    let mut dm = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    let ok = unsafe {
        EnumDisplaySettingsW(
            PCWSTR(device_name_utf16.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &mut dm,
        )
        .as_bool()
    };
    if ok && dm.dmDisplayFrequency > 1 {
        dm.dmDisplayFrequency
    } else {
        60
    }
}

fn query_friendly_monitor_name(device_name: &str) -> Option<String> {
    let (adapter_id, target_id) = find_displayconfig_target(device_name)?;
    let mut target_name = DISPLAYCONFIG_TARGET_DEVICE_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
            adapterId: adapter_id,
            id: target_id,
        },
        ..Default::default()
    };
    let status = unsafe { DisplayConfigGetDeviceInfo(&mut target_name.header) };
    if status != ERROR_SUCCESS.0 as i32 {
        return None;
    }
    let name = utf16_z_to_string(&target_name.monitorFriendlyDeviceName);
    if name.trim().is_empty() {
        None
    } else {
        Some(name)
    }
}

fn find_displayconfig_target(device_name: &str) -> Option<(LUID, u32)> {
    const MAX_ATTEMPTS: usize = 3;
    let mut paths = Vec::new();
    let mut modes = Vec::new();

    for _ in 0..MAX_ATTEMPTS {
        let mut path_count = 0u32;
        let mut mode_count = 0u32;
        let size_err = unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
        };
        if size_err != ERROR_SUCCESS || path_count == 0 {
            return None;
        }

        paths.resize(path_count as usize, DISPLAYCONFIG_PATH_INFO::default());
        modes.resize(mode_count as usize, DISPLAYCONFIG_MODE_INFO::default());

        let query_err = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            )
        };
        if query_err == ERROR_SUCCESS {
            paths.truncate(path_count as usize);
            break;
        }
        if query_err != windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER {
            return None;
        }
        paths.clear();
    }

    if paths.is_empty() {
        return None;
    }

    for path in &paths {
        let mut src_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            },
            ..Default::default()
        };

        let status = unsafe { DisplayConfigGetDeviceInfo(&mut src_name.header) };
        if status == ERROR_SUCCESS.0 as i32 {
            let gdi_name = utf16_z_to_string(&src_name.viewGdiDeviceName);
            if gdi_name.eq_ignore_ascii_case(device_name) {
                return Some((path.targetInfo.adapterId, path.targetInfo.id));
            }
        }
    }

    None
}

fn utf16_z_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}
