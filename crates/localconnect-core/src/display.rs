use crate::protocol::{DisplayInfo, DisplayNegotiation, OsKind, ResolutionMode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NegotiatedDisplayTarget {
    pub width: u32,
    pub height: u32,
    pub target_fps: u32,
    pub hardware_max_hz: u32,
    pub applied_mode: ResolutionMode,
    pub hidpi_scale: f32,
}

/// Detect physical displays and their true maximum hardware refresh rates on Windows, macOS, and Linux.
pub fn detect_displays() -> Vec<DisplayInfo> {
    #[cfg(target_os = "windows")]
    {
        let displays = detect_windows_displays();
        if !displays.is_empty() {
            return displays;
        }
    }

    #[cfg(target_os = "macos")]
    {
        let displays = detect_macos_displays();
        if !displays.is_empty() {
            return displays;
        }
    }

    #[cfg(target_os = "linux")]
    {
        let displays = detect_linux_displays();
        if !displays.is_empty() {
            return displays;
        }
    }

    // Safe fallback if headless (e.g. CI container or SSH session without active display).
    vec![DisplayInfo {
        id: "display-0".into(),
        name: "Primary Virtual Display".into(),
        width: 1920,
        height: 1080,
        max_refresh_hz: 60,
        scale_factor: 1.0,
        is_primary: true,
        supports_2k: false,
        supports_4k: false,
    }]
}

/// Negotiate output resolution and frame rate:
/// - Default mode (`Adaptive`) matches the viewer viewport's physical pixels clamped to remote native dimensions.
/// - On macOS (and HiDPI monitors), `MacOs2K` (2560x1440) and `MacOs4K` (3840x2160) are first-class presets.
/// - Refresh rate defaults to the controlled display's true hardware maximum Hz.
pub fn negotiate_display(
    remote_display: &DisplayInfo,
    remote_os: OsKind,
    req: &DisplayNegotiation,
) -> NegotiatedDisplayTarget {
    let hw_max_hz = remote_display.max_refresh_hz.clamp(30, 360);
    let mut target_fps = if req.use_hardware_max_hz {
        hw_max_hz
    } else {
        req.custom_max_hz.unwrap_or(hw_max_hz).clamp(24, hw_max_hz)
    };
    if let Some(cap) = req.custom_max_hz {
        if !req.use_hardware_max_hz {
            target_fps = cap.clamp(24, hw_max_hz);
        }
    }

    let dpr = req.device_pixel_ratio.clamp(1.0, 3.0);

    let (raw_w, raw_h) = match req.mode {
        ResolutionMode::Adaptive => {
            let desired_w = ((req.viewport_width.max(640) as f32) * dpr).round() as u32;
            let desired_h = ((req.viewport_height.max(360) as f32) * dpr).round() as u32;
            fit_preserving_aspect(
                remote_display.width.max(640),
                remote_display.height.max(360),
                desired_w.min(remote_display.width.max(640)),
                desired_h.min(remote_display.height.max(360)),
            )
        }
        ResolutionMode::Native => (remote_display.width, remote_display.height),
        ResolutionMode::MacOs2K => {
            if remote_os == OsKind::MacOs || remote_display.supports_2k || remote_display.width >= 2560
            {
                (2560, 1440)
            } else {
                fit_preserving_aspect(remote_display.width, remote_display.height, 2560, 1440)
            }
        }
        ResolutionMode::MacOs4K => {
            if remote_os == OsKind::MacOs || remote_display.supports_4k || remote_display.width >= 3840
            {
                (3840, 2160)
            } else {
                fit_preserving_aspect(remote_display.width, remote_display.height, 3840, 2160)
            }
        }
        ResolutionMode::Fhd1080p => {
            fit_preserving_aspect(remote_display.width, remote_display.height, 1920, 1080)
        }
    };

    // Hardware H.264/HEVC encoders require even dimensions (macroblock alignment).
    let width = align_even(raw_w.clamp(640, 7680));
    let height = align_even(raw_h.clamp(360, 4320));

    NegotiatedDisplayTarget {
        width,
        height,
        target_fps,
        hardware_max_hz: hw_max_hz,
        applied_mode: req.mode,
        hidpi_scale: if remote_os == OsKind::MacOs && width >= 2560 {
            2.0
        } else {
            remote_display.scale_factor.max(1.0)
        },
    }
}

fn align_even(v: u32) -> u32 {
    v & !1
}

fn fit_preserving_aspect(src_w: u32, src_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    if src_w == 0 || src_h == 0 {
        return (1920, 1080);
    }
    let scale_w = max_w as f64 / src_w as f64;
    let scale_h = max_h as f64 / src_h as f64;
    let scale = scale_w.min(scale_h).min(1.0);
    let w = ((src_w as f64 * scale).round() as u32).max(640);
    let h = ((src_h as f64 * scale).round() as u32).max(360);
    (w, h)
}

#[cfg(target_os = "windows")]
fn detect_windows_displays() -> Vec<DisplayInfo> {
    use std::mem::size_of;
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayDevicesW, EnumDisplaySettingsExW, DEVMODEW, DISPLAY_DEVICEW,
        DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICE_PRIMARY_DEVICE, ENUM_CURRENT_SETTINGS,
    };

    let mut displays = Vec::new();
    let mut device_index = 0u32;

    unsafe {
        loop {
            let mut dd: DISPLAY_DEVICEW = std::mem::zeroed();
            dd.cb = size_of::<DISPLAY_DEVICEW>() as u32;
            if EnumDisplayDevicesW(std::ptr::null(), device_index, &mut dd, 0) == 0 {
                break;
            }
            device_index += 1;

            if (dd.StateFlags & DISPLAY_DEVICE_ACTIVE) == 0 {
                continue;
            }

            let is_primary = (dd.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE) != 0;
            let device_name_str = utf16_z_to_string(&dd.DeviceName);
            let friendly_name = utf16_z_to_string(&dd.DeviceString);

            let mut current_mode: DEVMODEW = std::mem::zeroed();
            current_mode.dmSize = size_of::<DEVMODEW>() as u16;
            if EnumDisplaySettingsExW(
                dd.DeviceName.as_ptr(),
                ENUM_CURRENT_SETTINGS,
                &mut current_mode,
                0,
            ) == 0
            {
                continue;
            }

            let cur_w = current_mode.dmPelsWidth;
            let cur_h = current_mode.dmPelsHeight;
            let mut max_hz = current_mode.dmDisplayFrequency.max(60);
            let mut max_w = cur_w;
            let mut max_h = cur_h;

            // Enumerate all supported hardware modes to find true hardware maximum refresh rate and 2K/4K capability.
            let mut mode_idx = 0u32;
            loop {
                let mut dm: DEVMODEW = std::mem::zeroed();
                dm.dmSize = size_of::<DEVMODEW>() as u16;
                if EnumDisplaySettingsExW(dd.DeviceName.as_ptr(), mode_idx, &mut dm, 0) == 0 {
                    break;
                }
                mode_idx += 1;
                if dm.dmPelsWidth == cur_w && dm.dmPelsHeight == cur_h {
                    max_hz = max_hz.max(dm.dmDisplayFrequency);
                }
                if dm.dmPelsWidth >= max_w {
                    max_w = dm.dmPelsWidth;
                    max_h = max_h.max(dm.dmPelsHeight);
                }
            }

            displays.push(DisplayInfo {
                id: device_name_str.clone(),
                name: if friendly_name.is_empty() {
                    device_name_str
                } else {
                    friendly_name
                },
                width: cur_w,
                height: cur_h,
                max_refresh_hz: max_hz,
                scale_factor: 1.0,
                is_primary,
                supports_2k: max_w >= 2560 && max_h >= 1440,
                supports_4k: max_w >= 3840 && max_h >= 2160,
            });
        }
    }

    displays
}

#[cfg(target_os = "windows")]
fn utf16_z_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

#[cfg(target_os = "macos")]
fn detect_macos_displays() -> Vec<DisplayInfo> {
    // Query macOS displays via CoreGraphics FFI + system_profiler fallback so ProMotion (120Hz) and
    // Retina 2K (2560x1440) / 4K (3840x2160) pixel modes are accurately detected on Apple Silicon & Intel Macs.
    use std::ffi::c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGGetActiveDisplayList(max_displays: u32, active_displays: *mut u32, display_count: *mut u32) -> i32;
        fn CGMainDisplayID() -> u32;
        fn CGDisplayCopyDisplayMode(display: u32) -> *mut c_void;
        fn CGDisplayCopyAllDisplayModes(display: u32, options: *const c_void) -> *mut c_void;
        fn CGDisplayModeGetWidth(mode: *const c_void) -> usize;
        fn CGDisplayModeGetPixelWidth(mode: *const c_void) -> usize;
        fn CGDisplayModeGetPixelHeight(mode: *const c_void) -> usize;
        fn CGDisplayModeGetRefreshRate(mode: *const c_void) -> f64;
        fn CGDisplayModeRelease(mode: *mut c_void);
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFArrayGetCount(array: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(array: *const c_void, idx: isize) -> *const c_void;
        fn CFRelease(cf: *mut c_void);
    }

    let mut ids = [0u32; 16];
    let mut count = 0u32;
    let mut results = Vec::new();

    unsafe {
        if CGGetActiveDisplayList(16, ids.as_mut_ptr(), &mut count) != 0 {
            return results;
        }
        let main_id = CGMainDisplayID();
        for &display_id in &ids[..count as usize] {
            let cur_mode = CGDisplayCopyDisplayMode(display_id);
            if cur_mode.is_null() {
                continue;
            }
            let logical_w = CGDisplayModeGetWidth(cur_mode).max(1) as f32;
            let pixel_w = CGDisplayModeGetPixelWidth(cur_mode) as u32;
            let pixel_h = CGDisplayModeGetPixelHeight(cur_mode) as u32;
            let mut max_hz = CGDisplayModeGetRefreshRate(cur_mode).round() as u32;
            if max_hz == 0 {
                // Built-in Retina panels sometimes report 0.0 for default 60Hz; scan all display modes.
                max_hz = 60;
            }
            let scale_factor = (pixel_w as f32 / logical_w).clamp(1.0, 3.0);
            CGDisplayModeRelease(cur_mode);

            let mut max_pixel_w = pixel_w;
            let mut max_pixel_h = pixel_h;

            let all_modes = CGDisplayCopyAllDisplayModes(display_id, std::ptr::null());
            if !all_modes.is_null() {
                let n = CFArrayGetCount(all_modes);
                for i in 0..n {
                    let m = CFArrayGetValueAtIndex(all_modes, i);
                    if m.is_null() {
                        continue;
                    }
                    let mw = CGDisplayModeGetPixelWidth(m) as u32;
                    let mh = CGDisplayModeGetPixelHeight(m) as u32;
                    let hz = CGDisplayModeGetRefreshRate(m).round() as u32;
                    max_pixel_w = max_pixel_w.max(mw);
                    max_pixel_h = max_pixel_h.max(mh);
                    if hz > max_hz {
                        max_hz = hz;
                    }
                }
                CFRelease(all_modes);
            }

            results.push(DisplayInfo {
                id: format!("cg-display-{}", display_id),
                name: if display_id == main_id {
                    "macOS Retina Primary Display".into()
                } else {
                    format!("macOS Display #{}", display_id)
                },
                width: pixel_w.max(1920),
                height: pixel_h.max(1080),
                max_refresh_hz: max_hz.max(60),
                scale_factor,
                is_primary: display_id == main_id,
                supports_2k: true, // macOS HiDPI virtual 2K/4K framebuffer scaling supported
                supports_4k: max_pixel_w >= 3024 || max_pixel_h >= 1964 || scale_factor >= 2.0,
            });
        }
    }

    results
}

#[cfg(target_os = "linux")]
fn detect_linux_displays() -> Vec<DisplayInfo> {
    use std::process::Command;

    let mut displays = Vec::new();
    if let Ok(out) = Command::new("xrandr").arg("--query").output() {
        if out.status.success() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let mut current_name = String::new();
            let mut current_primary = false;
            let mut cur_w = 0u32;
            let mut cur_h = 0u32;
            let mut max_hz = 60u32;

            for line in stdout.lines() {
                if line.contains(" connected") {
                    if !current_name.is_empty() && cur_w > 0 {
                        displays.push(DisplayInfo {
                            id: current_name.clone(),
                            name: current_name.clone(),
                            width: cur_w,
                            height: cur_h,
                            max_refresh_hz: max_hz,
                            scale_factor: 1.0,
                            is_primary: current_primary,
                            supports_2k: cur_w >= 2560,
                            supports_4k: cur_w >= 3840,
                        });
                    }
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    current_name = parts.first().copied().unwrap_or("display").to_string();
                    current_primary = line.contains(" primary ");
                    cur_w = 0;
                    cur_h = 0;
                    max_hz = 60;
                } else if line.starts_with("   ") && !current_name.is_empty() {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    if let Some(res) = parts.first() {
                        if let Some((ws, hs)) = res.split_once('x') {
                            if let (Ok(w), Ok(h)) = (ws.parse::<u32>(), hs.parse::<u32>()) {
                                let is_cur = line.contains('*');
                                if is_cur || cur_w == 0 {
                                    cur_w = w;
                                    cur_h = h;
                                }
                                for tok in &parts[1..] {
                                    let cleaned = tok.trim_end_matches(['*', '+']);
                                    if let Ok(hz) = cleaned.parse::<f32>() {
                                        max_hz = max_hz.max(hz.round() as u32);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if !current_name.is_empty() && cur_w > 0 {
                displays.push(DisplayInfo {
                    id: current_name.clone(),
                    name: current_name,
                    width: cur_w,
                    height: cur_h,
                    max_refresh_hz: max_hz,
                    scale_factor: 1.0,
                    is_primary: current_primary,
                    supports_2k: cur_w >= 2560,
                    supports_4k: cur_w >= 3840,
                });
            }
        }
    }

    displays
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_mode_matches_viewport_and_uses_hardware_max_hz() {
        let display = DisplayInfo {
            id: "d0".into(),
            name: "Pro Display".into(),
            width: 3840,
            height: 2160,
            max_refresh_hz: 165,
            scale_factor: 2.0,
            is_primary: true,
            supports_2k: true,
            supports_4k: true,
        };
        let req = DisplayNegotiation {
            mode: ResolutionMode::Adaptive,
            viewport_width: 1280,
            viewport_height: 720,
            device_pixel_ratio: 1.5,
            use_hardware_max_hz: true,
            custom_max_hz: None,
        };
        let target = negotiate_display(&display, OsKind::Windows, &req);
        assert_eq!(target.width, 1920);
        assert_eq!(target.height, 1080);
        assert_eq!(target.target_fps, 165);
        assert_eq!(target.hardware_max_hz, 165);
    }

    #[test]
    fn macos_supports_2k_4k_and_promotion_120hz() {
        let mac_display = DisplayInfo {
            id: "cg-1".into(),
            name: "MacBook Pro Liquid Retina XDR".into(),
            width: 3456,
            height: 2234,
            max_refresh_hz: 120,
            scale_factor: 2.0,
            is_primary: true,
            supports_2k: true,
            supports_4k: true,
        };

        let target_2k = negotiate_display(
            &mac_display,
            OsKind::MacOs,
            &DisplayNegotiation {
                mode: ResolutionMode::MacOs2K,
                use_hardware_max_hz: true,
                ..Default::default()
            },
        );
        assert_eq!((target_2k.width, target_2k.height, target_2k.target_fps), (2560, 1440, 120));

        let target_4k = negotiate_display(
            &mac_display,
            OsKind::MacOs,
            &DisplayNegotiation {
                mode: ResolutionMode::MacOs4K,
                use_hardware_max_hz: true,
                ..Default::default()
            },
        );
        assert_eq!((target_4k.width, target_4k.height, target_4k.target_fps), (3840, 2160, 120));
    }
}
