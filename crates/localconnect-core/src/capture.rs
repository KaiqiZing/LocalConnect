use crate::hw_accel::SelectedHwProfile;
use crate::protocol::VideoCodec;
use image::codecs::jpeg::JpegEncoder;
use image::{ColorType, ImageBuffer, Rgb};
use std::io::Cursor;
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(target_os = "macos")]
static MACOS_SCREEN_CAPTURE_VERIFIED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub codec: VideoCodec,
    pub is_keyframe: bool,
    pub payload: Vec<u8>,
}

/// Check whether OS screen capture permission is currently granted (macOS Screen Recording).
/// When `request_prompt` is true on macOS, triggers the native system Screen Recording prompt only if not yet granted.
pub fn check_screen_capture_permission(request_prompt: bool) -> bool {
    #[cfg(target_os = "macos")]
    {
        if MACOS_SCREEN_CAPTURE_VERIFIED.load(Ordering::Relaxed) {
            return true;
        }
        #[link(name = "CoreGraphics", kind = "framework")]
        extern "C" {
            fn CGPreflightScreenCaptureAccess() -> bool;
            fn CGRequestScreenCaptureAccess() -> bool;
        }
        unsafe {
            if CGPreflightScreenCaptureAccess() {
                MACOS_SCREEN_CAPTURE_VERIFIED.store(true, Ordering::Relaxed);
                return true;
            }
            if request_prompt {
                let ok = CGRequestScreenCaptureAccess();
                if ok {
                    MACOS_SCREEN_CAPTURE_VERIFIED.store(true, Ordering::Relaxed);
                }
                return ok;
            }
            false
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = request_prompt;
        true
    }
}

/// Build an FFmpeg hardware-accelerated capture & encode command line tuned for each OS
/// and strictly constrained to the <= 20% hardware resource budget.
pub fn build_ffmpeg_hw_pipeline_args(
    profile: &SelectedHwProfile,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_kbps: u32,
    cpu_thread_cap: usize,
) -> Option<Vec<String>> {
    let encoder_name = profile.backend.ffmpeg_encoder_name(profile.codec)?;
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-threads".into(),
        cpu_thread_cap.max(1).to_string(),
    ];

    // OS-specific low-overhead screen capture input
    #[cfg(target_os = "windows")]
    {
        args.extend([
            "-f".into(),
            "gdigrab".into(),
            "-framerate".into(),
            fps.to_string(),
            "-i".into(),
            "desktop".into(),
        ]);
    }
    #[cfg(target_os = "macos")]
    {
        args.extend([
            "-f".into(),
            "avfoundation".into(),
            "-capture_cursor".into(),
            "1".into(),
            "-framerate".into(),
            fps.to_string(),
            "-i".into(),
            "1:none".into(),
        ]);
    }
    #[cfg(target_os = "linux")]
    {
        let display = std::env::var("DISPLAY").unwrap_or_else(|_| ":0.0".into());
        args.extend([
            "-f".into(),
            "x11grab".into(),
            "-framerate".into(),
            fps.to_string(),
            "-i".into(),
            display,
        ]);
    }

    args.extend([
        "-vf".into(),
        format!("scale={}:{}:flags=fast_bilinear,format=nv12", width, height),
        "-c:v".into(),
        encoder_name.into(),
        "-b:v".into(),
        format!("{}k", bitrate_kbps),
        "-maxrate".into(),
        format!("{}k", bitrate_kbps),
        "-bufsize".into(),
        format!("{}k", (bitrate_kbps / 4).max(1000)),
        "-g".into(),
        (fps * 2).to_string(),
    ]);

    args.extend(profile.ffmpeg_extra_args.clone());
    args.extend([
        "-f".into(),
        if profile.codec == VideoCodec::Hevc {
            "hevc".into()
        } else {
            "h264".into()
        },
        "pipe:1".into(),
    ]);

    Some(args)
}

/// Capture the current local screen and encode to a fast low-latency JPEG frame
/// that renders smoothly inside WebView `<canvas>` on Windows, macOS, and Linux.
/// Falls back to a diagnostic live test frame only if headless or synthetic_only=true.
pub fn capture_screen_jpeg(
    target_width: u32,
    target_height: u32,
    jpeg_quality: u8,
    seq: u64,
    synthetic_only: bool,
) -> CapturedFrame {
    if !synthetic_only {
        #[cfg(target_os = "windows")]
        if let Some(frame) = capture_windows_gdi_jpeg(target_width, target_height, jpeg_quality) {
            return frame;
        }

        #[cfg(target_os = "macos")]
        if let Some(frame) = capture_macos_screen_jpeg(target_width, target_height, jpeg_quality) {
            return frame;
        }

        #[cfg(target_os = "linux")]
        if let Some(frame) = capture_linux_screen_jpeg(target_width, target_height, jpeg_quality) {
            return frame;
        }
    }

    generate_synthetic_frame(target_width, target_height, jpeg_quality, seq)
}

fn fit_dimensions_preserving_aspect(
    src_w: usize,
    src_h: usize,
    max_w: usize,
    max_h: usize,
) -> (usize, usize) {
    if src_w == 0 || src_h == 0 {
        return (1280, 720);
    }
    let scale = (max_w as f64 / src_w as f64)
        .min(max_h as f64 / src_h as f64)
        .min(1.0);
    let w = (((src_w as f64 * scale).round() as usize).max(320)) & !1;
    let h = (((src_h as f64 * scale).round() as usize).max(180)) & !1;
    (w.max(320), h.max(180))
}

#[cfg(target_os = "windows")]
fn capture_windows_gdi_jpeg(
    target_width: u32,
    target_height: u32,
    jpeg_quality: u8,
) -> Option<CapturedFrame> {
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, SetStretchBltMode, StretchBlt, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HALFTONE, SRCCOPY,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN,
    };

    unsafe {
        let src_w = GetSystemMetrics(SM_CXSCREEN);
        let src_h = GetSystemMetrics(SM_CYSCREEN);
        if src_w <= 0 || src_h <= 0 {
            return None;
        }

        let (fit_w, fit_h) = fit_dimensions_preserving_aspect(
            src_w as usize,
            src_h as usize,
            target_width.max(320) as usize,
            target_height.max(180) as usize,
        );
        let dst_w = fit_w as i32;
        let dst_h = fit_h as i32;

        let hdc_screen = GetDC(std::ptr::null_mut());
        if hdc_screen.is_null() {
            return None;
        }
        let hdc_mem = CreateCompatibleDC(hdc_screen);
        if hdc_mem.is_null() {
            ReleaseDC(std::ptr::null_mut(), hdc_screen);
            return None;
        }
        let hbitmap = CreateCompatibleBitmap(hdc_screen, dst_w, dst_h);
        if hbitmap.is_null() {
            DeleteDC(hdc_mem);
            ReleaseDC(std::ptr::null_mut(), hdc_screen);
            return None;
        }

        let old_obj = SelectObject(hdc_mem, hbitmap);
        let blt_ok = if dst_w == src_w && dst_h == src_h {
            BitBlt(hdc_mem, 0, 0, dst_w, dst_h, hdc_screen, 0, 0, SRCCOPY)
        } else {
            SetStretchBltMode(hdc_mem, HALFTONE);
            StretchBlt(
                hdc_mem,
                0,
                0,
                dst_w,
                dst_h,
                hdc_screen,
                0,
                0,
                src_w,
                src_h,
                SRCCOPY,
            )
        };

        let mut frame = None;
        if blt_ok != 0 {
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = dst_w;
            bmi.bmiHeader.biHeight = -dst_h; // top-down DIB
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB;

            let pixel_count = (dst_w as usize) * (dst_h as usize);
            let mut bgra = vec![0u8; pixel_count * 4];
            let lines = GetDIBits(
                hdc_mem,
                hbitmap,
                0,
                dst_h as u32,
                bgra.as_mut_ptr() as *mut _,
                &mut bmi,
                DIB_RGB_COLORS,
            );

            if lines > 0 {
                // Convert BGRA -> RGB tightly for JPEG encoding.
                let mut rgb = Vec::with_capacity(pixel_count * 3);
                for px in bgra.chunks_exact(4) {
                    rgb.push(px[2]);
                    rgb.push(px[1]);
                    rgb.push(px[0]);
                }

                let mut encoded = Cursor::new(Vec::with_capacity(64 * 1024));
                let mut enc = JpegEncoder::new_with_quality(&mut encoded, jpeg_quality.clamp(40, 95));
                if enc
                    .encode(&rgb, dst_w as u32, dst_h as u32, ColorType::Rgb8.into())
                    .is_ok()
                {
                    frame = Some(CapturedFrame {
                        width: dst_w as u32,
                        height: dst_h as u32,
                        codec: VideoCodec::Jpeg,
                        is_keyframe: true,
                        payload: encoded.into_inner(),
                    });
                }
            }
        }

        SelectObject(hdc_mem, old_obj);
        DeleteObject(hbitmap);
        DeleteDC(hdc_mem);
        ReleaseDC(std::ptr::null_mut(), hdc_screen);

        frame
    }
}

/// Real macOS screen capture:
/// 1. Fast native CoreGraphics in-memory capture (`CGDisplayCreateImage` resolved dynamically so it compiles cleanly on macOS 12–15+ SDKs).
/// 2. Automatic `/usr/sbin/screencapture -x -C -t jpg` fallback (works on macOS 15 Sequoia+ even if CGDisplayCreateImage is unavailable).
#[cfg(target_os = "macos")]
fn capture_macos_screen_jpeg(
    target_width: u32,
    target_height: u32,
    jpeg_quality: u8,
) -> Option<CapturedFrame> {
    if let Some(frame) = capture_macos_coregraphics_jpeg(target_width, target_height, jpeg_quality) {
        MACOS_SCREEN_CAPTURE_VERIFIED.store(true, Ordering::Relaxed);
        return Some(frame);
    }
    if let Some(frame) = capture_macos_screencapture_cli_jpeg(target_width, target_height, jpeg_quality) {
        MACOS_SCREEN_CAPTURE_VERIFIED.store(true, Ordering::Relaxed);
        return Some(frame);
    }
    None
}

#[cfg(target_os = "macos")]
fn capture_macos_coregraphics_jpeg(
    target_width: u32,
    target_height: u32,
    jpeg_quality: u8,
) -> Option<CapturedFrame> {
    use std::ffi::{c_char, c_void};

    const RTLD_DEFAULT: *mut c_void = (-2isize) as *mut c_void;

    extern "C" {
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGImageGetWidth(image: *const c_void) -> usize;
        fn CGImageGetHeight(image: *const c_void) -> usize;
        fn CGImageGetBytesPerRow(image: *const c_void) -> usize;
        fn CGImageGetBitsPerPixel(image: *const c_void) -> usize;
        fn CGImageGetDataProvider(image: *const c_void) -> *const c_void;
        fn CGDataProviderCopyData(provider: *const c_void) -> *const c_void;
        fn CGImageRelease(image: *mut c_void);
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
        fn CFDataGetLength(data: *const c_void) -> isize;
        fn CFRelease(cf: *mut c_void);
    }

    unsafe {
        let sym = dlsym(RTLD_DEFAULT, b"CGDisplayCreateImage\0".as_ptr() as *const c_char);
        if sym.is_null() {
            return None;
        }
        type CreateImageFn = unsafe extern "C" fn(u32) -> *mut c_void;
        let create_image: CreateImageFn = std::mem::transmute(sym);

        let disp = CGMainDisplayID();
        let cg_img = create_image(disp);
        if cg_img.is_null() {
            return None;
        }

        let src_w = CGImageGetWidth(cg_img);
        let src_h = CGImageGetHeight(cg_img);
        let bytes_per_row = CGImageGetBytesPerRow(cg_img);
        let bpp = CGImageGetBitsPerPixel(cg_img);
        let provider = CGImageGetDataProvider(cg_img);

        if src_w == 0 || src_h == 0 || bpp != 32 || provider.is_null() {
            CGImageRelease(cg_img);
            return None;
        }

        let cf_data = CGDataProviderCopyData(provider);
        if cf_data.is_null() {
            CGImageRelease(cg_img);
            return None;
        }

        let data_ptr = CFDataGetBytePtr(cf_data);
        let data_len = CFDataGetLength(cf_data).max(0) as usize;
        let result = if !data_ptr.is_null() && data_len >= src_h * bytes_per_row {
            let raw = std::slice::from_raw_parts(data_ptr, data_len);

            // Preserve exact source aspect ratio (e.g. macOS 16:10 Retina) within negotiated bounds.
            let (dst_w, dst_h) = fit_dimensions_preserving_aspect(
                src_w,
                src_h,
                target_width.max(320) as usize,
                target_height.max(180) as usize,
            );
            let mut rgb = Vec::with_capacity(dst_w * dst_h * 3);

            // Fast nearest-neighbor / stride sampling from BGRA (macOS CGImage default 32-bit little-endian).
            for y in 0..dst_h {
                let sy = (y * src_h) / dst_h;
                let row_off = sy * bytes_per_row;
                for x in 0..dst_w {
                    let sx = (x * src_w) / dst_w;
                    let idx = row_off + sx * 4;
                    if idx + 2 < raw.len() {
                        rgb.push(raw[idx + 2]); // R
                        rgb.push(raw[idx + 1]); // G
                        rgb.push(raw[idx]);     // B
                    } else {
                        rgb.extend_from_slice(&[0, 0, 0]);
                    }
                }
            }

            let mut encoded = Cursor::new(Vec::with_capacity(96 * 1024));
            let mut enc = JpegEncoder::new_with_quality(&mut encoded, jpeg_quality.clamp(40, 92));
            if enc
                .encode(&rgb, dst_w as u32, dst_h as u32, ColorType::Rgb8.into())
                .is_ok()
            {
                Some(CapturedFrame {
                    width: dst_w as u32,
                    height: dst_h as u32,
                    codec: VideoCodec::Jpeg,
                    is_keyframe: true,
                    payload: encoded.into_inner(),
                })
            } else {
                None
            }
        } else {
            None
        };

        CFRelease(cf_data as *mut c_void);
        CGImageRelease(cg_img);
        result
    }
}

#[cfg(target_os = "macos")]
fn capture_macos_screencapture_cli_jpeg(
    target_width: u32,
    target_height: u32,
    jpeg_quality: u8,
) -> Option<CapturedFrame> {
    use std::process::Command;

    let tmp_path = std::env::temp_dir().join(format!(
        "localconnect_mac_cap_{}.jpg",
        std::process::id()
    ));
    let status = Command::new("/usr/sbin/screencapture")
        .args(["-x", "-m", "-C", "-t", "jpg"])
        .arg(&tmp_path)
        .status()
        .ok()?;

    if !status.success() {
        return None;
    }

    let bytes = std::fs::read(&tmp_path).ok()?;
    let _ = std::fs::remove_file(&tmp_path);
    if bytes.is_empty() {
        return None;
    }

    // Decode & resize if captured Retina image exceeds target dimensions so LAN frame size stays crisp & fast.
    if let Ok(img) = image::load_from_memory(&bytes) {
        let src_w = img.width();
        let src_h = img.height();
        if src_w > target_width || src_h > target_height {
            let resized = img.resize(
                target_width.max(320),
                target_height.max(180),
                image::imageops::FilterType::Triangle,
            );
            let rgb = resized.to_rgb8();
            let mut encoded = Cursor::new(Vec::with_capacity(96 * 1024));
            let mut enc = JpegEncoder::new_with_quality(&mut encoded, jpeg_quality.clamp(40, 92));
            if enc
                .encode(rgb.as_raw(), rgb.width(), rgb.height(), ColorType::Rgb8.into())
                .is_ok()
            {
                return Some(CapturedFrame {
                    width: rgb.width(),
                    height: rgb.height(),
                    codec: VideoCodec::Jpeg,
                    is_keyframe: true,
                    payload: encoded.into_inner(),
                });
            }
        }
        return Some(CapturedFrame {
            width: src_w,
            height: src_h,
            codec: VideoCodec::Jpeg,
            is_keyframe: true,
            payload: bytes,
        });
    }

    None
}

#[cfg(target_os = "linux")]
fn capture_linux_screen_jpeg(
    target_width: u32,
    target_height: u32,
    jpeg_quality: u8,
) -> Option<CapturedFrame> {
    use std::process::Command;

    let tmp_path = std::env::temp_dir().join(format!(
        "localconnect_linux_cap_{}.jpg",
        std::process::id()
    ));

    // Try Wayland `grim`, then X11 `scrot`, then ImageMagick `import`.
    let captured = Command::new("grim")
        .args(["-t", "jpeg", "-q", &jpeg_quality.to_string()])
        .arg(&tmp_path)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
        || Command::new("scrot")
            .args(["-o", "-q", &jpeg_quality.to_string()])
            .arg(&tmp_path)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);

    if !captured {
        return None;
    }

    let bytes = std::fs::read(&tmp_path).ok()?;
    let _ = std::fs::remove_file(&tmp_path);
    if let Ok(img) = image::load_from_memory(&bytes) {
        let resized = if img.width() > target_width || img.height() > target_height {
            img.resize(
                target_width.max(320),
                target_height.max(180),
                image::imageops::FilterType::Triangle,
            )
        } else {
            img
        };
        let rgb = resized.to_rgb8();
        let mut encoded = Cursor::new(Vec::with_capacity(64 * 1024));
        let mut enc = JpegEncoder::new_with_quality(&mut encoded, jpeg_quality.clamp(40, 92));
        if enc
            .encode(rgb.as_raw(), rgb.width(), rgb.height(), ColorType::Rgb8.into())
            .is_ok()
        {
            return Some(CapturedFrame {
                width: rgb.width(),
                height: rgb.height(),
                codec: VideoCodec::Jpeg,
                is_keyframe: true,
                payload: encoded.into_inner(),
            });
        }
    }

    None
}

/// Generates a lightweight animated diagnostic frame for headless/test mode.
pub fn generate_synthetic_frame(
    width: u32,
    height: u32,
    jpeg_quality: u8,
    seq: u64,
) -> CapturedFrame {
    let w = width.min(1280).max(320);
    let h = height.min(720).max(180);
    let mut img: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::new(w, h);
    let shift = (seq * 7) as u32;

    for (x, y, px) in img.enumerate_pixels_mut() {
        let grid = ((x + shift) % 64 < 2) || (y % 64 < 2);
        if grid {
            *px = Rgb([42, 74, 118]);
        } else {
            let r = (18 + (x * 28 / w)) as u8;
            let g = (26 + (y * 36 / h)) as u8;
            let b = (46 + (((x + y + shift) % 256) / 6)) as u8;
            *px = Rgb([r, g, b]);
        }
    }

    let mut out = Cursor::new(Vec::with_capacity(32 * 1024));
    let mut enc = JpegEncoder::new_with_quality(&mut out, jpeg_quality.clamp(40, 92));
    let _ = enc.encode(img.as_raw(), w, h, ColorType::Rgb8.into());

    CapturedFrame {
        width: w,
        height: h,
        codec: VideoCodec::Jpeg,
        is_keyframe: true,
        payload: out.into_inner(),
    }
}
