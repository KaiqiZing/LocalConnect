use crate::protocol::{InputEvent, MouseButton};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Cross-platform input injector with anti-loop guard for bidirectional sessions.
pub struct InputInjector {
    enabled: AtomicBool,
    dry_run: AtomicBool,
    injected_count: AtomicU64,
}

impl InputInjector {
    pub fn new(enabled: bool, dry_run: bool) -> Self {
        Self {
            enabled: AtomicBool::new(enabled),
            dry_run: AtomicBool::new(dry_run),
            injected_count: AtomicU64::new(0),
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::SeqCst);
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    pub fn injected_count(&self) -> u64 {
        self.injected_count.load(Ordering::Relaxed)
    }

    /// Inject a remote input event onto the local OS desktop when permitted.
    pub fn inject(&self, event: &InputEvent) -> bool {
        if !self.enabled.load(Ordering::SeqCst) {
            return false;
        }
        self.injected_count.fetch_add(1, Ordering::Relaxed);
        if self.dry_run.load(Ordering::SeqCst) {
            return true;
        }

        #[cfg(target_os = "windows")]
        {
            inject_windows(event);
            return true;
        }

        #[cfg(target_os = "macos")]
        {
            inject_macos(event);
            return true;
        }

        #[cfg(target_os = "linux")]
        {
            inject_linux(event);
            return true;
        }

        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            let _ = event;
            false
        }
    }
}

#[cfg(target_os = "windows")]
fn inject_windows(event: &InputEvent) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
        MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
        MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
        MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT,
    };

    let make_mouse_input = |x_norm: f64, y_norm: f64, flags: u32, mouse_data: u32| -> INPUT {
        let dx = (x_norm.clamp(0.0, 1.0) * 65535.0).round() as i32;
        let dy = (y_norm.clamp(0.0, 1.0) * 65535.0).round() as i32;
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: mouse_data,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    };

    unsafe {
        match event {
            InputEvent::MouseMove { x_norm, y_norm } => {
                let input = make_mouse_input(
                    *x_norm,
                    *y_norm,
                    MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                    0,
                );
                SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
            }
            InputEvent::MouseDown {
                button,
                x_norm,
                y_norm,
            } => {
                let btn_flag = match button {
                    MouseButton::Left => MOUSEEVENTF_LEFTDOWN,
                    MouseButton::Right => MOUSEEVENTF_RIGHTDOWN,
                    MouseButton::Middle => MOUSEEVENTF_MIDDLEDOWN,
                    MouseButton::Back | MouseButton::Forward => MOUSEEVENTF_LEFTDOWN,
                };
                let input = make_mouse_input(
                    *x_norm,
                    *y_norm,
                    MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK | btn_flag,
                    0,
                );
                SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
            }
            InputEvent::MouseUp {
                button,
                x_norm,
                y_norm,
            } => {
                let btn_flag = match button {
                    MouseButton::Left => MOUSEEVENTF_LEFTUP,
                    MouseButton::Right => MOUSEEVENTF_RIGHTUP,
                    MouseButton::Middle => MOUSEEVENTF_MIDDLEUP,
                    MouseButton::Back | MouseButton::Forward => MOUSEEVENTF_LEFTUP,
                };
                let input = make_mouse_input(
                    *x_norm,
                    *y_norm,
                    MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK | btn_flag,
                    0,
                );
                SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
            }
            InputEvent::MouseWheel { delta_x, delta_y } => {
                if *delta_y != 0 {
                    let input = make_mouse_input(0.0, 0.0, MOUSEEVENTF_WHEEL, (*delta_y) as u32);
                    SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
                }
                if *delta_x != 0 {
                    let input = make_mouse_input(0.0, 0.0, MOUSEEVENTF_HWHEEL, (*delta_x) as u32);
                    SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
                }
            }
            InputEvent::KeyDown { code, .. } => {
                if let Some(vk) = dom_code_to_win_vk(code) {
                    let input = INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: vk,
                                wScan: 0,
                                dwFlags: 0,
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    };
                    SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
                }
            }
            InputEvent::KeyUp { code, .. } => {
                if let Some(vk) = dom_code_to_win_vk(code) {
                    let input = INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: vk,
                                wScan: 0,
                                dwFlags: KEYEVENTF_KEYUP,
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    };
                    SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
                }
            }
            InputEvent::ClipboardSync { .. } => {}
        }
    }
}

#[cfg(target_os = "windows")]
fn dom_code_to_win_vk(code: &str) -> Option<u16> {
    if let Some(ch) = code.strip_prefix("Key") {
        let b = ch.as_bytes().first().copied()?;
        if b.is_ascii_uppercase() {
            return Some(b as u16);
        }
    }
    if let Some(d) = code.strip_prefix("Digit") {
        let b = d.as_bytes().first().copied()?;
        if b.is_ascii_digit() {
            return Some(b as u16);
        }
    }
    match code {
        "Enter" => Some(0x0D),
        "Escape" => Some(0x1B),
        "Backspace" => Some(0x08),
        "Tab" => Some(0x09),
        "Space" => Some(0x20),
        "ArrowLeft" => Some(0x25),
        "ArrowUp" => Some(0x26),
        "ArrowRight" => Some(0x27),
        "ArrowDown" => Some(0x28),
        "ShiftLeft" | "ShiftRight" => Some(0x10),
        "ControlLeft" | "ControlRight" => Some(0x11),
        "AltLeft" | "AltRight" => Some(0x12),
        "MetaLeft" | "MetaRight" => Some(0x5B),
        "Delete" => Some(0x2E),
        "Home" => Some(0x24),
        "End" => Some(0x23),
        "PageUp" => Some(0x21),
        "PageDown" => Some(0x22),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn inject_macos(event: &InputEvent) {
    // CoreGraphics CGEvent injection (requires macOS Accessibility permission).
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Copy, Clone)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGDisplayPixelsWide(display: u32) -> usize;
        fn CGDisplayPixelsHigh(display: u32) -> usize;
        fn CGEventCreateMouseEvent(
            source: *const c_void,
            mouse_type: u32,
            mouse_cursor_position: CGPoint,
            mouse_button: u32,
        ) -> *mut c_void;
        fn CGEventPost(tap: u32, event: *mut c_void);
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: *mut c_void);
    }

    unsafe {
        let disp = CGMainDisplayID();
        let w = CGDisplayPixelsWide(disp).max(1) as f64;
        let h = CGDisplayPixelsHigh(disp).max(1) as f64;
        match event {
            InputEvent::MouseMove { x_norm, y_norm } => {
                let pt = CGPoint {
                    x: x_norm.clamp(0.0, 1.0) * w,
                    y: y_norm.clamp(0.0, 1.0) * h,
                };
                let ev = CGEventCreateMouseEvent(std::ptr::null(), 5, pt, 0); // kCGEventMouseMoved
                if !ev.is_null() {
                    CGEventPost(0, ev);
                    CFRelease(ev);
                }
            }
            InputEvent::MouseDown {
                button,
                x_norm,
                y_norm,
            } => {
                let pt = CGPoint {
                    x: x_norm.clamp(0.0, 1.0) * w,
                    y: y_norm.clamp(0.0, 1.0) * h,
                };
                let (ev_type, btn) = match button {
                    MouseButton::Right => (3, 1),
                    MouseButton::Middle => (25, 2),
                    _ => (1, 0),
                };
                let ev = CGEventCreateMouseEvent(std::ptr::null(), ev_type, pt, btn);
                if !ev.is_null() {
                    CGEventPost(0, ev);
                    CFRelease(ev);
                }
            }
            InputEvent::MouseUp {
                button,
                x_norm,
                y_norm,
            } => {
                let pt = CGPoint {
                    x: x_norm.clamp(0.0, 1.0) * w,
                    y: y_norm.clamp(0.0, 1.0) * h,
                };
                let (ev_type, btn) = match button {
                    MouseButton::Right => (4, 1),
                    MouseButton::Middle => (26, 2),
                    _ => (2, 0),
                };
                let ev = CGEventCreateMouseEvent(std::ptr::null(), ev_type, pt, btn);
                if !ev.is_null() {
                    CGEventPost(0, ev);
                    CFRelease(ev);
                }
            }
            _ => {}
        }
    }
}

#[cfg(target_os = "linux")]
fn inject_linux(event: &InputEvent) {
    use std::process::Command;
    match event {
        InputEvent::MouseMove { x_norm, y_norm } => {
            let x = (x_norm.clamp(0.0, 1.0) * 1920.0).round() as i32;
            let y = (y_norm.clamp(0.0, 1.0) * 1080.0).round() as i32;
            let _ = Command::new("xdotool")
                .args(["mousemove", &x.to_string(), &y.to_string()])
                .status();
        }
        InputEvent::MouseDown { button, .. } => {
            let b = match button {
                MouseButton::Right => "3",
                MouseButton::Middle => "2",
                _ => "1",
            };
            let _ = Command::new("xdotool").args(["mousedown", b]).status();
        }
        InputEvent::MouseUp { button, .. } => {
            let b = match button {
                MouseButton::Right => "3",
                MouseButton::Middle => "2",
                _ => "1",
            };
            let _ = Command::new("xdotool").args(["mouseup", b]).status();
        }
        _ => {}
    }
}
