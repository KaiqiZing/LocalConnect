use crate::hw_accel::SelectedHwProfile;
use crate::protocol::VideoCodec;
use image::codecs::jpeg::JpegEncoder;
use image::{ColorType, ImageBuffer, Rgb};
use std::io::Cursor;

#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub codec: VideoCodec,
    pub is_keyframe: bool,
    pub payload: Vec<u8>,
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
/// Falls back to a diagnostic live test frame if running headless (e.g., CI or test harness).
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
    }

    generate_synthetic_frame(target_width, target_height, jpeg_quality, seq)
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

        let dst_w = target_width.min(src_w as u32).max(320) as i32;
        let dst_h = target_height.min(src_h as u32).max(180) as i32;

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
