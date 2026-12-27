//! Multi-vendor GPU adapter discovery and hardware video encoder capability probing.
//!
//! On Windows (`#[cfg(windows)]`), `probe_gpu_encoders` enumerates non-software DXGI
//! adapters, dynamically probes `nvEncodeAPI64.dll` via `libloading` for NVIDIA GPUs
//! (discovering H.264/HEVC/AV1 support, max dimensions, B-frames, and lookahead), and
//! enumerates hardware Windows Media Foundation encoder MFTs across NVIDIA, AMD, and Intel.
//!
//! Pure vendor-ID and MFT-to-adapter matching helpers compile on all platforms for native
//! Linux unit tests.

#[cfg(any(windows, test))]
use std::sync::Mutex;

#[cfg(any(windows, test))]
use retrace_core::EncoderCapability;
use retrace_core::{GpuAdapterInfo, GpuVendor};

/// GPUs and the encoders that were found on them.
#[cfg(any(windows, test))]
type KnownEncoders = (Vec<GpuAdapterInfo>, Vec<EncoderCapability>);

/// Returns the encoders found earlier on the same `adapters`, or those that `probe` finds.
///
/// Probing starts a device and an encoder on every GPU. A driver restart gives the GPUs new
/// LUIDs, so nothing outdated is returned. `probe` also returns whether it could ask every GPU;
/// if not, the result is not kept, since the best encoder may only be missing for the moment.
#[cfg(any(windows, test))]
fn known_or_probed(
    known: &Mutex<Option<KnownEncoders>>,
    adapters: &[GpuAdapterInfo],
    probe: impl FnOnce() -> (Vec<EncoderCapability>, bool),
) -> Vec<EncoderCapability> {
    if let Some((_, encoders)) = known
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .filter(|(seen, _)| seen == adapters)
    {
        return encoders.clone();
    }
    let (encoders, complete) = probe();
    if complete {
        *known.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((adapters.to_vec(), encoders.clone()));
    }
    encoders
}

/// Parses a Media Foundation `MFT_ENUM_HARDWARE_VENDOR_ID_Attribute` string (such as
/// `"VEN_10DE"`, `"VEN_1002"`, `"VEN_8086"`, or a PCI PnP ID containing `VEN_XXXX`) into a
/// [`GpuVendor`].
pub fn parse_hmft_vendor_id(vendor_attr: &str) -> GpuVendor {
    let upper = vendor_attr.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return GpuVendor::Unknown;
    }

    let hex_slice = if let Some(idx) = upper.find("VEN_") {
        let rest = &upper[idx + 4..];
        let hex_len = rest
            .bytes()
            .take_while(|b| b.is_ascii_hexdigit())
            .count()
            .min(8);
        &rest[..hex_len]
    } else if let Some(rest) = upper.strip_prefix("0X") {
        let hex_len = rest
            .bytes()
            .take_while(|b| b.is_ascii_hexdigit())
            .count()
            .min(8);
        &rest[..hex_len]
    } else if upper.len() <= 8 && upper.bytes().all(|b| b.is_ascii_hexdigit()) {
        upper.as_str()
    } else {
        return GpuVendor::Unknown;
    };

    u32::from_str_radix(hex_slice, 16)
        .map(GpuVendor::from_pci_vendor_id)
        .unwrap_or(GpuVendor::Unknown)
}

/// Infers a [`GpuVendor`] from an MFT friendly name when
/// `MFT_ENUM_HARDWARE_VENDOR_ID_Attribute` is absent or unrecognized.
pub fn infer_vendor_from_mft_name(friendly_name: &str) -> GpuVendor {
    let lower = friendly_name.to_ascii_lowercase();
    if lower.contains("nvidia") || lower.contains("nvenc") {
        GpuVendor::Nvidia
    } else if lower.contains("amd") || lower.contains("radeon") || lower.contains("amf") {
        GpuVendor::Amd
    } else if lower.contains("intel") || lower.contains("quick sync") || lower.contains("qsv") {
        GpuVendor::Intel
    } else {
        GpuVendor::Unknown
    }
}

/// Matches a hardware MFT's [`GpuVendor`] against the enumerated hardware [`GpuAdapterInfo`]
/// list, returning the target adapter LUIDs that expose this HMFT.
///
/// When `mft_vendor` is [`GpuVendor::Unknown`] (generic driver without vendor metadata),
/// attaches to the first enumerated hardware adapter if present.
pub fn match_mft_to_adapters(mft_vendor: GpuVendor, adapters: &[GpuAdapterInfo]) -> Vec<u64> {
    if mft_vendor == GpuVendor::Unknown {
        return adapters.first().map(|a| vec![a.luid]).unwrap_or_default();
    }
    adapters
        .iter()
        .filter(|a| a.vendor == mft_vendor)
        .map(|a| a.luid)
        .collect()
}

#[cfg(windows)]
mod win_impl {
    use std::collections::HashSet;
    use std::sync::Mutex;

    use retrace_core::{
        EncoderBackendKind, EncoderCapability, GpuAdapterInfo, GpuVendor, RetraceError, VideoCodec,
    };
    use windows::Win32::Foundation::{HMODULE, LUID, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
        D3D11CreateDevice, ID3D11Device,
    };
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND,
        IDXGIAdapter1, IDXGIDevice, IDXGIFactory1,
    };
    use windows::Win32::Media::MediaFoundation::{
        IMFAttributes, MFT_ENUM_HARDWARE_VENDOR_ID_Attribute, MFT_FRIENDLY_NAME_Attribute,
    };
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    use windows::core::Interface;

    use crate::hmft::{EnumeratedMfts, MfStartupGuard, read_mf_string_attr};
    use crate::nvenc::{RawNvencSession, codec_to_nvenc_guid};
    use crate::nvenc_ffi::{
        NV_ENC_CAPS_HEIGHT_MAX, NV_ENC_CAPS_NUM_MAX_BFRAMES, NV_ENC_CAPS_SUPPORT_LOOKAHEAD,
        NV_ENC_CAPS_WIDTH_MAX, NvencApi,
    };
    use crate::probe::{
        KnownEncoders, infer_vendor_from_mft_name, known_or_probed, match_mft_to_adapters,
        parse_hmft_vendor_id,
    };

    const ALL_CODECS: [VideoCodec; 3] = [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1];

    /// Queries the DXGI adapter LUID backing an `ID3D11Device`, returning `None` if unavailable.
    pub(crate) fn query_d3d11_device_luid(device: &ID3D11Device) -> Option<u64> {
        let dxgi_dev: IDXGIDevice = device.cast().ok()?;
        let adapter = unsafe { dxgi_dev.GetAdapter().ok()? };
        let desc = unsafe { adapter.GetDesc().ok()? };
        Some(luid_to_u64(desc.AdapterLuid))
    }

    /// RAII COM initializer that balances `CoInitializeEx` with `CoUninitialize` only when
    /// COM was initialized in this apartment (`S_OK` / `S_FALSE`).
    struct ComInitGuard {
        should_uninit: bool,
    }

    impl ComInitGuard {
        fn init_mta() -> Result<Self, RetraceError> {
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if hr == S_OK || hr == S_FALSE {
                Ok(Self {
                    should_uninit: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                // Thread already initialized COM in STA; safe to continue without uninitializing.
                Ok(Self {
                    should_uninit: false,
                })
            } else {
                Err(RetraceError::Encoder(format!(
                    "CoInitializeEx(COINIT_MULTITHREADED) failed: HRESULT 0x{:08x}",
                    hr.0 as u32
                )))
            }
        }
    }

    impl Drop for ComInitGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    /// Enumerates all hardware DXGI GPU adapters and probes all available V1 hardware video
    /// encoder capabilities (native NVENC via `nvEncodeAPI64.dll` + universal Media Foundation
    /// HMFT across NVIDIA, AMD, and Intel for H.264, HEVC, and AV1).
    pub fn probe_gpu_encoders_with_adapters()
    -> Result<(Vec<GpuAdapterInfo>, Vec<EncoderCapability>), RetraceError> {
        static KNOWN: Mutex<Option<KnownEncoders>> = Mutex::new(None);

        let _com = ComInitGuard::init_mta()?;
        let hw_adapters = enumerate_dxgi_hardware_adapters()?;
        let adapter_infos: Vec<GpuAdapterInfo> =
            hw_adapters.iter().map(|(info, _)| info.clone()).collect();
        let mut failure = None;
        let capabilities = known_or_probed(&KNOWN, &adapter_infos, || {
            probe_adapters(&hw_adapters, &adapter_infos).unwrap_or_else(|err| {
                failure = Some(err);
                (Vec::new(), false)
            })
        });
        match failure {
            Some(err) => Err(err),
            None => Ok((adapter_infos, capabilities)),
        }
    }

    /// Asks every GPU for its encoders, and returns whether all of them answered.
    fn probe_adapters(
        hw_adapters: &[(GpuAdapterInfo, IDXGIAdapter1)],
        adapter_infos: &[GpuAdapterInfo],
    ) -> Result<(Vec<EncoderCapability>, bool), RetraceError> {
        let _mf = MfStartupGuard::new()?;
        let mut complete = true;
        let mut capabilities = Vec::new();
        let mut seen: HashSet<(u64, EncoderBackendKind, VideoCodec)> = HashSet::new();

        // Tier 1: Probe native NVIDIA NVENC via nvEncodeAPI64.dll on every NVIDIA adapter.
        if hw_adapters
            .iter()
            .any(|(info, _)| info.vendor == GpuVendor::Nvidia)
        {
            match NvencApi::load() {
                Ok(api) => {
                    for (info, dxgi_adapter) in hw_adapters {
                        if info.vendor != GpuVendor::Nvidia {
                            continue;
                        }
                        complete &= probe_nvenc_for_adapter(
                            &api,
                            info,
                            dxgi_adapter,
                            &mut capabilities,
                            &mut seen,
                        );
                    }
                }
                Err(err) => {
                    complete = false;
                    tracing::debug!(%err, "nvEncodeAPI64.dll unavailable during GPU probe; relying on HMFT");
                }
            }
        }

        // Tier 2: Enumerate strictly hardware Media Foundation encoder MFTs across H.264,
        // HEVC, and AV1 (`MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER`).
        for codec in ALL_CODECS {
            match EnumeratedMfts::enumerate_hardware_encoders(codec) {
                Ok(mfts) => {
                    for activate in mfts.as_slice() {
                        let mft_vendor = activate
                            .cast::<IMFAttributes>()
                            .ok()
                            .map(|attrs| {
                                let by_id = read_mf_string_attr(
                                    &attrs,
                                    &MFT_ENUM_HARDWARE_VENDOR_ID_Attribute,
                                )
                                .map(|s| parse_hmft_vendor_id(&s))
                                .unwrap_or(GpuVendor::Unknown);
                                if by_id != GpuVendor::Unknown {
                                    by_id
                                } else {
                                    read_mf_string_attr(&attrs, &MFT_FRIENDLY_NAME_Attribute)
                                        .map(|s| infer_vendor_from_mft_name(&s))
                                        .unwrap_or(GpuVendor::Unknown)
                                }
                            })
                            .unwrap_or(GpuVendor::Unknown);

                        let target_luids = match_mft_to_adapters(mft_vendor, adapter_infos);
                        let (max_width, max_height) = match codec {
                            VideoCodec::H264 => (4096, 2160),
                            VideoCodec::Hevc | VideoCodec::Av1 => (7680, 4320),
                        };

                        for luid in target_luids {
                            let key = (luid, EncoderBackendKind::MediaFoundationHmft, codec);
                            if seen.insert(key) {
                                capabilities.push(EncoderCapability {
                                    adapter_luid: luid,
                                    backend: EncoderBackendKind::MediaFoundationHmft,
                                    codec,
                                    max_width,
                                    max_height,
                                    supports_b_frames: codec != VideoCodec::Av1,
                                    supports_lookahead: false,
                                });
                            }
                        }
                    }
                }
                Err(err) => {
                    complete = false;
                    tracing::debug!(%codec, %err, "MFTEnumEx hardware enumeration skipped for codec");
                }
            }
        }

        Ok((capabilities, complete))
    }

    /// Probes all available V1 hardware video encoder capabilities across hardware DXGI
    /// adapters (native NVENC via `nvEncodeAPI64.dll` + universal Media Foundation HMFT for
    /// NVIDIA, AMD, and Intel).
    pub fn probe_gpu_encoders() -> Result<Vec<EncoderCapability>, RetraceError> {
        probe_gpu_encoders_with_adapters().map(|(_, caps)| caps)
    }

    /// Backwards-compatible alias for [`probe_gpu_encoders`].
    pub fn probe_encoder_capabilities() -> Result<Vec<EncoderCapability>, RetraceError> {
        probe_gpu_encoders()
    }

    /// Adds the NVENC encoders of one GPU, and returns whether it answered.
    fn probe_nvenc_for_adapter(
        api: &NvencApi,
        info: &GpuAdapterInfo,
        adapter: &IDXGIAdapter1,
        capabilities: &mut Vec<EncoderCapability>,
        seen: &mut HashSet<(u64, EncoderBackendKind, VideoCodec)>,
    ) -> bool {
        let d3d_device = match create_probe_d3d11_device(adapter) {
            Ok(dev) => dev,
            Err(err) => {
                tracing::warn!(adapter = %info.name, %err, "failed to create D3D11 device for NVENC probe");
                return false;
            }
        };

        let session = match RawNvencSession::open_directx(api, &d3d_device) {
            Ok(sess) => sess,
            Err(err) => {
                tracing::warn!(adapter = %info.name, %err, "failed to open NVENC probe session");
                return false;
            }
        };

        let guids = match session.query_supported_guids() {
            Ok(g) => g,
            Err(err) => {
                tracing::warn!(adapter = %info.name, %err, "failed to query NVENC encode GUIDs");
                return false;
            }
        };

        for codec in ALL_CODECS {
            let guid = codec_to_nvenc_guid(codec);
            if !guids.contains(&guid) {
                continue;
            }
            let max_width = session
                .query_cap(guid, NV_ENC_CAPS_WIDTH_MAX)
                .unwrap_or(4096)
                .max(1) as u32;
            let max_height = session
                .query_cap(guid, NV_ENC_CAPS_HEIGHT_MAX)
                .unwrap_or(4096)
                .max(1) as u32;
            let supports_b_frames = session
                .query_cap(guid, NV_ENC_CAPS_NUM_MAX_BFRAMES)
                .unwrap_or(0)
                > 0;
            let supports_lookahead = session
                .query_cap(guid, NV_ENC_CAPS_SUPPORT_LOOKAHEAD)
                .unwrap_or(0)
                > 0;

            let key = (info.luid, EncoderBackendKind::NvencNative, codec);
            if seen.insert(key) {
                capabilities.push(EncoderCapability {
                    adapter_luid: info.luid,
                    backend: EncoderBackendKind::NvencNative,
                    codec,
                    max_width,
                    max_height,
                    supports_b_frames,
                    supports_lookahead,
                });
            }
        }
        true
    }

    fn enumerate_dxgi_hardware_adapters()
    -> Result<Vec<(GpuAdapterInfo, IDXGIAdapter1)>, RetraceError> {
        let factory: IDXGIFactory1 = unsafe {
            CreateDXGIFactory1().map_err(|e| {
                RetraceError::Encoder(format!("CreateDXGIFactory1 failed during GPU probe: {e}"))
            })?
        };

        let mut results = Vec::new();
        let mut idx = 0u32;
        loop {
            let adapter = match unsafe { factory.EnumAdapters1(idx) } {
                Ok(a) => a,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(e) => {
                    return Err(RetraceError::Encoder(format!(
                        "IDXGIFactory1::EnumAdapters1({idx}) failed: {e}"
                    )));
                }
            };
            idx = idx.saturating_add(1);

            let desc = unsafe {
                adapter.GetDesc1().map_err(|e| {
                    RetraceError::Encoder(format!("IDXGIAdapter1::GetDesc1 failed: {e}"))
                })?
            };
            if is_software_adapter(&desc) {
                continue;
            }

            let info = GpuAdapterInfo {
                luid: luid_to_u64(desc.AdapterLuid),
                name: utf16_z_to_string(&desc.Description),
                vendor: GpuVendor::from_pci_vendor_id(desc.VendorId),
                dedicated_vram_mb: (desc.DedicatedVideoMemory as u64) / (1024 * 1024),
            };
            results.push((info, adapter));
        }

        Ok(results)
    }

    fn create_probe_d3d11_device(adapter: &IDXGIAdapter1) -> Result<ID3D11Device, RetraceError> {
        let levels: [D3D_FEATURE_LEVEL; 2] = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
        let mut device: Option<ID3D11Device> = None;

        let res = unsafe {
            D3D11CreateDevice(
                adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                flags,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
        };
        if let Err(err) = res {
            // Retry without D3D11_CREATE_DEVICE_VIDEO_SUPPORT if a minimal adapter rejects it.
            unsafe {
                D3D11CreateDevice(
                    adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    None,
                )
                .map_err(|e2| {
                    RetraceError::Encoder(format!(
                        "D3D11CreateDevice for NVENC probe failed ({err}; retry: {e2})"
                    ))
                })?;
            }
        }
        device.ok_or_else(|| RetraceError::Encoder("D3D11CreateDevice returned null".into()))
    }

    #[inline]
    const fn is_software_adapter(desc: &DXGI_ADAPTER_DESC1) -> bool {
        (desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32)) != 0
            || (desc.VendorId == 0x1414 && desc.DeviceId == 0x008C)
    }

    #[inline]
    const fn luid_to_u64(luid: LUID) -> u64 {
        ((luid.HighPart as u32 as u64) << 32) | (luid.LowPart as u64)
    }

    fn utf16_z_to_string(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }
}

#[cfg(windows)]
pub(crate) use win_impl::query_d3d11_device_luid;
#[cfg(windows)]
pub use win_impl::{
    probe_encoder_capabilities, probe_gpu_encoders, probe_gpu_encoders_with_adapters,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendor_parsing_handles_all_formats_and_unknown_fallback() {
        assert_eq!(parse_hmft_vendor_id("VEN_10DE"), GpuVendor::Nvidia);
        assert_eq!(parse_hmft_vendor_id("0x1002"), GpuVendor::Amd);
        assert_eq!(parse_hmft_vendor_id("1022"), GpuVendor::Amd);
        assert_eq!(parse_hmft_vendor_id("8086"), GpuVendor::Intel);
        assert_eq!(parse_hmft_vendor_id(""), GpuVendor::Unknown);
        assert_eq!(parse_hmft_vendor_id("not-a-vendor"), GpuVendor::Unknown);

        assert_eq!(
            infer_vendor_from_mft_name("Generic Hardware MFT"),
            GpuVendor::Unknown
        );

        let adapters = vec![GpuAdapterInfo {
            luid: 42,
            name: "Primary GPU".into(),
            vendor: GpuVendor::Amd,
            dedicated_vram_mb: 8192,
        }];
        assert_eq!(
            match_mft_to_adapters(GpuVendor::Unknown, &adapters),
            vec![42]
        );
        assert_eq!(
            match_mft_to_adapters(GpuVendor::Unknown, &[]),
            Vec::<u64>::new()
        );
    }

    #[test]
    fn encoders_are_probed_once_per_set_of_gpus() {
        let gpu = |luid| GpuAdapterInfo {
            luid,
            name: "GPU".into(),
            vendor: GpuVendor::Nvidia,
            dedicated_vram_mb: 8192,
        };
        let found = |luid| EncoderCapability {
            adapter_luid: luid,
            backend: retrace_core::EncoderBackendKind::NvencNative,
            codec: retrace_core::VideoCodec::H264,
            max_width: 4096,
            max_height: 4096,
            supports_b_frames: true,
            supports_lookahead: true,
        };
        let known = Mutex::new(None);
        let ask = |luid: u64, complete: bool| {
            let mut probed = false;
            let caps = known_or_probed(&known, &[gpu(luid)], || {
                probed = true;
                (vec![found(luid)], complete)
            });
            assert_eq!(caps, [found(luid)]);
            probed
        };

        assert!(ask(1, false), "nothing is known yet");
        assert!(ask(1, true), "an incomplete result must not be kept");
        assert!(!ask(1, true));
        assert!(
            ask(2, true),
            "another GPU, or the same after a driver restart"
        );
        assert!(!ask(2, true));
    }
}
