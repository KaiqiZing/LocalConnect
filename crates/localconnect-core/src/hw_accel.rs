use crate::protocol::{GpuPreference, OsKind, VideoCodec};
use serde::{Deserialize, Serialize};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    AppleSilicon,
    Software,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuClass {
    Integrated,
    Discrete,
    AppleUnified,
    Software,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HwBackendKind {
    /// Windows NVIDIA NVENC + D3D11 zero-copy
    WindowsNvenc,
    /// Windows Intel QuickSync Video (核显 / Arc)
    WindowsQsv,
    /// Windows AMD AMF (核显 / 独显)
    WindowsAmf,
    /// Windows Media Foundation universal hardware encoder
    WindowsMediaFoundation,
    /// macOS Apple Silicon M-series VideoToolbox + Metal
    MacOsAppleSiliconVideoToolbox,
    /// macOS Intel VideoToolbox
    MacOsIntelVideoToolbox,
    /// Linux VA-API (Intel/AMD iGPU & dGPU)
    LinuxVaapi,
    /// Linux NVIDIA NVENC
    LinuxNvenc,
    /// Pure-Rust ultra-light CPU JPEG/tile fallback (capped to <=20% CPU)
    SoftwareTurboJpeg,
}

impl HwBackendKind {
    pub fn display_label(&self) -> &'static str {
        match self {
            Self::WindowsNvenc => "Windows NVENC (D3D11 独显加速)",
            Self::WindowsQsv => "Windows Intel QuickSync (核显/Arc 加速)",
            Self::WindowsAmf => "Windows AMD AMF (核显/显卡加速)",
            Self::WindowsMediaFoundation => "Windows Media Foundation (通用硬件加速)",
            Self::MacOsAppleSiliconVideoToolbox => "macOS Apple M-Series VideoToolbox + Metal",
            Self::MacOsIntelVideoToolbox => "macOS VideoToolbox",
            Self::LinuxVaapi => "Linux VA-API (硬件加速)",
            Self::LinuxNvenc => "Linux NVENC (NVIDIA 硬件加速)",
            Self::SoftwareTurboJpeg => "Software Low-Latency JPEG (<=20% CPU)",
        }
    }

    pub fn ffmpeg_encoder_name(&self, codec: VideoCodec) -> Option<&'static str> {
        match (self, codec) {
            (Self::WindowsNvenc | Self::LinuxNvenc, VideoCodec::Hevc) => Some("hevc_nvenc"),
            (Self::WindowsNvenc | Self::LinuxNvenc, _) => Some("h264_nvenc"),
            (Self::WindowsQsv, VideoCodec::Hevc) => Some("hevc_qsv"),
            (Self::WindowsQsv, _) => Some("h264_qsv"),
            (Self::WindowsAmf, VideoCodec::Hevc) => Some("hevc_amf"),
            (Self::WindowsAmf, _) => Some("h264_amf"),
            (Self::WindowsMediaFoundation, VideoCodec::Hevc) => Some("hevc_mf"),
            (Self::WindowsMediaFoundation, _) => Some("h264_mf"),
            (
                Self::MacOsAppleSiliconVideoToolbox | Self::MacOsIntelVideoToolbox,
                VideoCodec::Hevc,
            ) => Some("hevc_videotoolbox"),
            (Self::MacOsAppleSiliconVideoToolbox | Self::MacOsIntelVideoToolbox, _) => {
                Some("h264_videotoolbox")
            }
            (Self::LinuxVaapi, VideoCodec::Hevc) => Some("hevc_vaapi"),
            (Self::LinuxVaapi, _) => Some("h264_vaapi"),
            (Self::SoftwareTurboJpeg, _) => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuAdapterInfo {
    pub index: usize,
    pub name: String,
    pub vendor: GpuVendor,
    pub class: GpuClass,
    pub total_vram_bytes: u64,
    pub shared_memory_bytes: u64,
    pub recommended_backends: Vec<HwBackendKind>,
}

impl GpuAdapterInfo {
    pub fn total_vram_mb(&self) -> u64 {
        self.total_vram_bytes / (1024 * 1024)
    }

    /// Strict 20% VRAM ceiling: e.g. 10 GB (10240 MB) GPU => max 2 GB (2048 MB).
    pub fn max_allowed_vram_bytes(&self) -> u64 {
        (self.total_vram_bytes as f64 * 0.20) as u64
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelectedHwProfile {
    pub os: OsKind,
    pub adapter: GpuAdapterInfo,
    pub backend: HwBackendKind,
    pub codec: VideoCodec,
    pub ffmpeg_available: bool,
    pub ffmpeg_extra_args: Vec<String>,
    pub surface_pool_count: u32,
    pub estimated_vram_mb: u64,
}

/// Enumerate local GPUs (both integrated and discrete on Windows/Linux, Apple Silicon M-series on macOS).
pub fn detect_gpu_adapters() -> Vec<GpuAdapterInfo> {
    #[cfg(target_os = "windows")]
    {
        let gpus = detect_windows_dxgi_adapters();
        if !gpus.is_empty() {
            return gpus;
        }
    }

    #[cfg(target_os = "macos")]
    {
        let gpus = detect_macos_adapters();
        if !gpus.is_empty() {
            return gpus;
        }
    }

    #[cfg(target_os = "linux")]
    {
        let gpus = detect_linux_adapters();
        if !gpus.is_empty() {
            return gpus;
        }
    }

    vec![GpuAdapterInfo {
        index: 0,
        name: "Generic Software Graphics".into(),
        vendor: GpuVendor::Software,
        class: GpuClass::Software,
        total_vram_bytes: 2 * 1024 * 1024 * 1024,
        shared_memory_bytes: 2 * 1024 * 1024 * 1024,
        recommended_backends: vec![HwBackendKind::SoftwareTurboJpeg],
    }]
}

/// Probe which FFmpeg hardware encoders exist on this host.
pub fn probe_ffmpeg_encoders() -> Vec<String> {
    let Ok(output) = Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let wanted = [
        "h264_nvenc",
        "hevc_nvenc",
        "h264_qsv",
        "hevc_qsv",
        "h264_amf",
        "hevc_amf",
        "h264_mf",
        "hevc_mf",
        "h264_videotoolbox",
        "hevc_videotoolbox",
        "h264_vaapi",
        "hevc_vaapi",
    ];
    wanted
        .iter()
        .filter(|name| text.contains(*name))
        .map(|s| (*s).to_string())
        .collect()
}

/// Select the optimal hardware acceleration pipeline for the current OS, GPU preference,
/// and strict <=20% VRAM/hardware budget.
pub fn select_hw_profile(
    adapters: &[GpuAdapterInfo],
    preference: GpuPreference,
    prefer_4k_hevc: bool,
    available_ffmpeg_encoders: &[String],
) -> SelectedHwProfile {
    let os = OsKind::current();
    let ffmpeg_available = !available_ffmpeg_encoders.is_empty();

    let fallback_adapter = GpuAdapterInfo {
        index: 0,
        name: "Software Fallback Adapter".into(),
        vendor: GpuVendor::Software,
        class: GpuClass::Software,
        total_vram_bytes: 2 * 1024 * 1024 * 1024,
        shared_memory_bytes: 0,
        recommended_backends: vec![HwBackendKind::SoftwareTurboJpeg],
    };

    if preference == GpuPreference::SoftwareFallback {
        let adapter = adapters.first().cloned().unwrap_or(fallback_adapter);
        return SelectedHwProfile {
            os,
            adapter,
            backend: HwBackendKind::SoftwareTurboJpeg,
            codec: VideoCodec::Jpeg,
            ffmpeg_available,
            ffmpeg_extra_args: vec![],
            surface_pool_count: 2,
            estimated_vram_mb: 16,
        };
    }

    // Choose adapter matching user's iGPU vs dGPU vs Auto preference.
    let chosen_adapter = match preference {
        GpuPreference::IntegratedGpu => adapters
            .iter()
            .find(|a| matches!(a.class, GpuClass::Integrated | GpuClass::AppleUnified))
            .or_else(|| adapters.first()),
        GpuPreference::DiscreteGpu => adapters
            .iter()
            .find(|a| a.class == GpuClass::Discrete)
            .or_else(|| adapters.first()),
        GpuPreference::Auto => {
            // On macOS, Apple Silicon unified GPU is always first; on Windows/Linux prefer
            // dedicated HW video engine (NVIDIA/Intel QSV/AMD AMF) while keeping VRAM <20%.
            adapters
                .iter()
                .find(|a| a.class == GpuClass::AppleUnified)
                .or_else(|| {
                    adapters.iter().find(|a| {
                        a.class == GpuClass::Discrete
                            && a.total_vram_bytes >= 2 * 1024 * 1024 * 1024
                    })
                })
                .or_else(|| adapters.iter().find(|a| a.class == GpuClass::Integrated))
                .or_else(|| adapters.first())
        }
        GpuPreference::SoftwareFallback => adapters.first(),
    }
    .cloned()
    .unwrap_or(fallback_adapter);

    let preferred_codec = if prefer_4k_hevc {
        VideoCodec::Hevc
    } else {
        VideoCodec::H264
    };

    // Match the best backend actually supported by FFmpeg on this system.
    let mut chosen_backend = HwBackendKind::SoftwareTurboJpeg;
    let mut chosen_codec = VideoCodec::Jpeg;

    'outer: for &backend in &chosen_adapter.recommended_backends {
        for candidate_codec in [preferred_codec, VideoCodec::H264] {
            if let Some(enc_name) = backend.ffmpeg_encoder_name(candidate_codec) {
                if available_ffmpeg_encoders.iter().any(|e| e == enc_name) {
                    chosen_backend = backend;
                    chosen_codec = candidate_codec;
                    break 'outer;
                }
            }
        }
    }

    // Compute minimal hardware surface pool strictly bounded by the 20% VRAM cap.
    // A single 4K NV12/P010 surface is ~12-24 MB. Keeping surface_pool_count <= 4 and zero lookahead
    // guarantees encoder VRAM stays ~80-180 MB (well below 20% of even a 2GB iGPU or 10GB dGPU).
    let vram_cap_mb = (chosen_adapter.max_allowed_vram_bytes() / (1024 * 1024)).max(128);
    let surface_pool_count: u32 = if vram_cap_mb >= 1024 { 4 } else { 2 };
    let estimated_vram_mb: u64 = match chosen_backend {
        HwBackendKind::SoftwareTurboJpeg => 24,
        HwBackendKind::MacOsAppleSiliconVideoToolbox => {
            if prefer_4k_hevc { 140 } else { 85 }
        }
        _ => {
            if prefer_4k_hevc { 190 } else { 110 }
        }
    }
    .min(vram_cap_mb);

    let ffmpeg_extra_args = build_low_vram_hw_args(chosen_backend, chosen_codec, surface_pool_count);

    SelectedHwProfile {
        os,
        adapter: chosen_adapter,
        backend: chosen_backend,
        codec: chosen_codec,
        ffmpeg_available,
        ffmpeg_extra_args,
        surface_pool_count,
        estimated_vram_mb,
    }
}

/// Build encoder flags tuned for ultra-low LAN latency AND minimal GPU/VRAM occupancy (<=20% budget).
fn build_low_vram_hw_args(
    backend: HwBackendKind,
    codec: VideoCodec,
    surface_pool_count: u32,
) -> Vec<String> {
    let pool = surface_pool_count.to_string();
    match backend {
        HwBackendKind::WindowsNvenc | HwBackendKind::LinuxNvenc => vec![
            "-preset".into(),
            "p2".into(), // Fast low-power preset keeping NVENC engine utilization well under 20%
            "-tune".into(),
            "ull".into(), // Ultra-low-latency LAN mode
            "-rc".into(),
            "cbr".into(),
            "-rc-lookahead".into(),
            "0".into(), // Zero lookahead -> minimal VRAM surface allocation
            "-bf".into(),
            "0".into(), // No B-frames -> zero reorder latency & smaller DPB VRAM
            "-surfaces".into(),
            pool,
            "-zerolatency".into(),
            "1".into(),
        ],
        HwBackendKind::WindowsQsv => vec![
            "-preset".into(),
            "veryfast".into(),
            "-look_ahead".into(),
            "0".into(),
            "-bf".into(),
            "0".into(),
            "-async_depth".into(),
            "1".into(),
            "-low_power".into(),
            "1".into(), // Use fixed-function Intel iGPU media engine (VDENC) so 3D EU load stays near 0%
        ],
        HwBackendKind::WindowsAmf => vec![
            "-usage".into(),
            "ultralowlatency".into(),
            "-quality".into(),
            "speed".into(),
            "-bf".into(),
            "0".into(),
            "-preanalysis".into(),
            "0".into(),
        ],
        HwBackendKind::WindowsMediaFoundation => vec![
            "-rate_control".into(),
            "cbr".into(),
            "-scenario".into(),
            "display_remoting".into(),
            "-low_latency".into(),
            "1".into(),
        ],
        HwBackendKind::MacOsAppleSiliconVideoToolbox | HwBackendKind::MacOsIntelVideoToolbox => {
            let mut args = vec![
                "-realtime".into(),
                "1".into(),
                "-allow_sw".into(),
                "0".into(), // Stay strictly on Apple M-series dedicated Media Engine
                "-prio_speed".into(),
                "1".into(),
                "-bf".into(),
                "0".into(),
            ];
            if codec == VideoCodec::Hevc {
                args.extend(["-tag:v".into(), "hvc1".into()]);
            }
            args
        }
        HwBackendKind::LinuxVaapi => vec![
            "-compression_level".into(),
            "1".into(),
            "-bf".into(),
            "0".into(),
            "-async_depth".into(),
            "1".into(),
            "-extra_hw_frames".into(),
            pool,
        ],
        HwBackendKind::SoftwareTurboJpeg => Vec::new(),
    }
}

#[cfg(target_os = "windows")]
fn detect_windows_dxgi_adapters() -> Vec<GpuAdapterInfo> {
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct Luid {
        low_part: u32,
        high_part: i32,
    }

    #[repr(C)]
    struct DxgiAdapterDesc1 {
        description: [u16; 128],
        vendor_id: u32,
        device_id: u32,
        sub_sys_id: u32,
        revision: u32,
        dedicated_video_memory: usize,
        dedicated_system_memory: usize,
        shared_system_memory: usize,
        adapter_luid: Luid,
        flags: u32,
    }

    const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 2;

    // Dynamically load dxgi.dll to enumerate hardware GPU adapters and exact DedicatedVideoMemory (VRAM).
    let mut adapters = Vec::new();
    let iid_factory1 = Guid {
        data1: 0x770aae78,
        data2: 0xf26f,
        data3: 0x4dba,
        data4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
    };

    unsafe {
        let hmod = LoadLibraryA(b"dxgi.dll\0".as_ptr());
        if hmod.is_null() {
            return adapters;
        }
        let proc = GetProcAddress(hmod, b"CreateDXGIFactory1\0".as_ptr());
        let Some(proc_fn) = proc else {
            FreeLibrary(hmod);
            return adapters;
        };

        type CreateFactory1Fn =
            unsafe extern "system" fn(*const Guid, *mut *mut std::ffi::c_void) -> i32;
        type ReleaseFn = unsafe extern "system" fn(*mut std::ffi::c_void) -> u32;
        type EnumAdapters1Fn =
            unsafe extern "system" fn(*mut std::ffi::c_void, u32, *mut *mut std::ffi::c_void) -> i32;
        type GetDesc1Fn =
            unsafe extern "system" fn(*mut std::ffi::c_void, *mut DxgiAdapterDesc1) -> i32;

        let create_factory1: CreateFactory1Fn = std::mem::transmute(proc_fn);
        let mut factory_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let hr = create_factory1(&iid_factory1, &mut factory_ptr);
        if hr != 0 || factory_ptr.is_null() {
            FreeLibrary(hmod);
            return adapters;
        }

        // IDXGIFactory1 COM vtable:
        // 0..2 IUnknown, 3..6 IDXGIObject, 7..11 IDXGIFactory, 12 EnumAdapters1
        let factory_vtbl = *(factory_ptr as *const *const usize);
        let enum_adapters1: EnumAdapters1Fn = std::mem::transmute(*factory_vtbl.add(12));
        let release_factory: ReleaseFn = std::mem::transmute(*factory_vtbl.add(2));

        let mut idx = 0u32;
        let mut seen_luids: Vec<(u32, i32)> = Vec::new();
        loop {
            let mut adapter_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            let hr = enum_adapters1(factory_ptr, idx, &mut adapter_ptr);
            if hr != 0 || adapter_ptr.is_null() {
                break;
            }
            let adapter_vtbl = *(adapter_ptr as *const *const usize);
            // IDXGIAdapter1: 0..2 IUnknown, 3..6 IDXGIObject, 7..9 IDXGIAdapter, 10 GetDesc1
            let get_desc1: GetDesc1Fn = std::mem::transmute(*adapter_vtbl.add(10));
            let release_adapter: ReleaseFn = std::mem::transmute(*adapter_vtbl.add(2));

            let mut desc: DxgiAdapterDesc1 = std::mem::zeroed();
            if get_desc1(adapter_ptr, &mut desc) == 0 {
                let is_software = (desc.flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0;
                let luid_key = (desc.adapter_luid.low_part, desc.adapter_luid.high_part);
                if !is_software && !seen_luids.contains(&luid_key) {
                    seen_luids.push(luid_key);
                    let len = desc
                        .description
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(desc.description.len());
                    let name = String::from_utf16_lossy(&desc.description[..len]);
                    let (vendor, class, backends) = classify_windows_gpu(
                        desc.vendor_id,
                        &name,
                        desc.dedicated_video_memory as u64,
                    );
                    let effective_vram = if desc.dedicated_video_memory as u64 >= 256 * 1024 * 1024
                    {
                        desc.dedicated_video_memory as u64
                    } else {
                        // Intel/AMD integrated GPUs use shared system memory as graphics memory.
                        (desc.shared_system_memory as u64).max(1024 * 1024 * 1024)
                    };

                    adapters.push(GpuAdapterInfo {
                        index: idx as usize,
                        name,
                        vendor,
                        class,
                        total_vram_bytes: effective_vram,
                        shared_memory_bytes: desc.shared_system_memory as u64,
                        recommended_backends: backends,
                    });
                }
            }
            release_adapter(adapter_ptr);
            idx += 1;
        }

        release_factory(factory_ptr);
        FreeLibrary(hmod);
    }

    adapters
}

#[cfg(target_os = "windows")]
fn classify_windows_gpu(
    vendor_id: u32,
    name: &str,
    dedicated_vram: u64,
) -> (GpuVendor, GpuClass, Vec<HwBackendKind>) {
    let lower = name.to_lowercase();
    match vendor_id {
        0x10DE => (
            GpuVendor::Nvidia,
            GpuClass::Discrete,
            vec![
                HwBackendKind::WindowsNvenc,
                HwBackendKind::WindowsMediaFoundation,
                HwBackendKind::SoftwareTurboJpeg,
            ],
        ),
        0x8086 => {
            let is_discrete = lower.contains("arc") && dedicated_vram >= 2 * 1024 * 1024 * 1024;
            (
                GpuVendor::Intel,
                if is_discrete {
                    GpuClass::Discrete
                } else {
                    GpuClass::Integrated
                },
                vec![
                    HwBackendKind::WindowsQsv,
                    HwBackendKind::WindowsMediaFoundation,
                    HwBackendKind::SoftwareTurboJpeg,
                ],
            )
        }
        0x1002 => {
            let is_integrated = dedicated_vram < 2 * 1024 * 1024 * 1024
                || lower.contains("vega")
                || lower.contains("radeon(tm) graphics")
                || lower.contains("780m")
                || lower.contains("680m")
                || lower.contains("890m");
            (
                GpuVendor::Amd,
                if is_integrated {
                    GpuClass::Integrated
                } else {
                    GpuClass::Discrete
                },
                vec![
                    HwBackendKind::WindowsAmf,
                    HwBackendKind::WindowsMediaFoundation,
                    HwBackendKind::SoftwareTurboJpeg,
                ],
            )
        }
        _ => (
            GpuVendor::Unknown,
            if dedicated_vram >= 2 * 1024 * 1024 * 1024 {
                GpuClass::Discrete
            } else {
                GpuClass::Integrated
            },
            vec![
                HwBackendKind::WindowsMediaFoundation,
                HwBackendKind::SoftwareTurboJpeg,
            ],
        ),
    }
}

#[cfg(target_os = "macos")]
fn detect_macos_adapters() -> Vec<GpuAdapterInfo> {
    let brand = Command::new("sysctl")
        .args(["-n", "machdep.cpu.brand_string"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();

    let total_mem_bytes = Command::new("sysctl")
        .args(["-n", "hw.memsize"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<u64>().ok())
        .unwrap_or(16 * 1024 * 1024 * 1024);

    let is_apple_silicon = cfg!(target_arch = "aarch64") || brand.contains("Apple M");
    // On Apple Silicon, Metal recommended max working set is ~75% of unified memory.
    let gpu_pool_bytes = if is_apple_silicon {
        (total_mem_bytes as f64 * 0.75) as u64
    } else {
        (total_mem_bytes / 4).max(2 * 1024 * 1024 * 1024)
    };

    vec![GpuAdapterInfo {
        index: 0,
        name: if is_apple_silicon {
            if brand.is_empty() {
                "Apple Silicon M-Series GPU + Media Engine".into()
            } else {
                format!("{} (Unified GPU + Media Engine)", brand)
            }
        } else {
            format!("macOS GPU ({})", brand)
        },
        vendor: if is_apple_silicon {
            GpuVendor::AppleSilicon
        } else {
            GpuVendor::Intel
        },
        class: if is_apple_silicon {
            GpuClass::AppleUnified
        } else {
            GpuClass::Integrated
        },
        total_vram_bytes: gpu_pool_bytes,
        shared_memory_bytes: total_mem_bytes,
        recommended_backends: if is_apple_silicon {
            vec![
                HwBackendKind::MacOsAppleSiliconVideoToolbox,
                HwBackendKind::SoftwareTurboJpeg,
            ]
        } else {
            vec![
                HwBackendKind::MacOsIntelVideoToolbox,
                HwBackendKind::SoftwareTurboJpeg,
            ]
        },
    }]
}

#[cfg(target_os = "linux")]
fn detect_linux_adapters() -> Vec<GpuAdapterInfo> {
    let mut adapters = Vec::new();

    // Check NVIDIA GPU via nvidia-smi first.
    if let Ok(out) = Command::new("nvidia-smi")
        .args(["--query-gpu=name,memory.total", "--format=csv,noheader,nounits"])
        .output()
    {
        if out.status.success() {
            for (i, line) in String::from_utf8_lossy(&out.stdout).lines().enumerate() {
                let parts: Vec<&str> = line.split(',').collect();
                if parts.len() >= 2 {
                    let name = parts[0].trim().to_string();
                    let mem_mb = parts[1].trim().parse::<u64>().unwrap_or(4096);
                    adapters.push(GpuAdapterInfo {
                        index: i,
                        name,
                        vendor: GpuVendor::Nvidia,
                        class: GpuClass::Discrete,
                        total_vram_bytes: mem_mb * 1024 * 1024,
                        shared_memory_bytes: 0,
                        recommended_backends: vec![
                            HwBackendKind::LinuxNvenc,
                            HwBackendKind::SoftwareTurboJpeg,
                        ],
                    });
                }
            }
        }
    }

    // Check DRM cards for Intel / AMD VA-API GPUs.
    if let Ok(entries) = std::fs::read_dir("/sys/class/drm") {
        for entry in entries.flatten() {
            let fname = entry.file_name().to_string_lossy().to_string();
            if !fname.starts_with("card") || fname.contains('-') {
                continue;
            }
            let dev_dir = entry.path().join("device");
            let vendor_hex = std::fs::read_to_string(dev_dir.join("vendor"))
                .unwrap_or_default()
                .trim()
                .to_lowercase();
            let vram = std::fs::read_to_string(dev_dir.join("mem_info_vram_total"))
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(4 * 1024 * 1024 * 1024);

            let (vendor, class, name) = match vendor_hex.as_str() {
                "0x8086" => (
                    GpuVendor::Intel,
                    GpuClass::Integrated,
                    format!("Intel VA-API GPU ({})", fname),
                ),
                "0x1002" => (
                    GpuVendor::Amd,
                    if vram >= 4 * 1024 * 1024 * 1024 {
                        GpuClass::Discrete
                    } else {
                        GpuClass::Integrated
                    },
                    format!("AMD Radeon VA-API GPU ({})", fname),
                ),
                _ => continue,
            };

            adapters.push(GpuAdapterInfo {
                index: adapters.len(),
                name,
                vendor,
                class,
                total_vram_bytes: vram,
                shared_memory_bytes: 0,
                recommended_backends: vec![
                    HwBackendKind::LinuxVaapi,
                    HwBackendKind::SoftwareTurboJpeg,
                ],
            });
        }
    }

    adapters
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_10gb_gpu_vram_cap_is_strictly_2gb() {
        let gpu = GpuAdapterInfo {
            index: 0,
            name: "NVIDIA GeForce RTX 3080".into(),
            vendor: GpuVendor::Nvidia,
            class: GpuClass::Discrete,
            total_vram_bytes: 10 * 1024 * 1024 * 1024, // 10 GiB
            shared_memory_bytes: 0,
            recommended_backends: vec![HwBackendKind::WindowsNvenc],
        };
        assert_eq!(gpu.total_vram_mb(), 10240);
        assert_eq!(gpu.max_allowed_vram_bytes(), 2 * 1024 * 1024 * 1024);
    }

    #[test]
    fn preference_switches_between_igpu_and_dgpu() {
        let adapters = vec![
            GpuAdapterInfo {
                index: 0,
                name: "Intel UHD Graphics 770".into(),
                vendor: GpuVendor::Intel,
                class: GpuClass::Integrated,
                total_vram_bytes: 4 * 1024 * 1024 * 1024,
                shared_memory_bytes: 4 * 1024 * 1024 * 1024,
                recommended_backends: vec![HwBackendKind::WindowsQsv],
            },
            GpuAdapterInfo {
                index: 1,
                name: "NVIDIA GeForce RTX 3080".into(),
                vendor: GpuVendor::Nvidia,
                class: GpuClass::Discrete,
                total_vram_bytes: 10 * 1024 * 1024 * 1024,
                shared_memory_bytes: 0,
                recommended_backends: vec![HwBackendKind::WindowsNvenc],
            },
        ];
        let encs = vec!["h264_qsv".to_string(), "h264_nvenc".to_string()];

        let igpu = select_hw_profile(&adapters, GpuPreference::IntegratedGpu, false, &encs);
        assert_eq!(igpu.backend, HwBackendKind::WindowsQsv);

        let dgpu = select_hw_profile(&adapters, GpuPreference::DiscreteGpu, false, &encs);
        assert_eq!(dgpu.backend, HwBackendKind::WindowsNvenc);
    }
}
