use crate::protocol::{InputEvent, MouseButton};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Check whether OS input injection / Accessibility permission is granted (required on macOS).
/// When `request_prompt` is true on macOS, opens the system Accessibility trust prompt.
pub fn check_accessibility_permission(request_prompt: bool) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::ffi::c_void;

        #[link(name = "ApplicationServices", kind = "framework")]
        extern "C" {
            fn AXIsProcessTrusted() -> bool;
            fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
            static kAXTrustedCheckOptionPrompt: *const c_void;
        }

        #[link(name = "CoreFoundation", kind = "framework")]
        extern "C" {
            static kCFBooleanTrue: *const c_void;
            static kCFTypeDictionaryKeyCallBacks: u8;
            static kCFTypeDictionaryValueCallBacks: u8;
            fn CFDictionaryCreate(
                allocator: *const c_void,
                keys: *const *const c_void,
                values: *const *const c_void,
                num_values: isize,
                key_callbacks: *const c_void,
                value_callbacks: *const c_void,
            ) -> *const c_void;
            fn CFRelease(cf: *const c_void);
        }

        unsafe {
            if AXIsProcessTrusted() {
                return true;
            }
            if !request_prompt {
                return false;
            }
            let keys = [kAXTrustedCheckOptionPrompt];
            let values = [kCFBooleanTrue];
            let dict = CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                1,
                &kCFTypeDictionaryKeyCallBacks as *const u8 as *const c_void,
                &kCFTypeDictionaryValueCallBacks as *const u8 as *const c_void,
            );
            let trusted = if !dict.is_null() {
                let res = AXIsProcessTrustedWithOptions(dict);
                CFRelease(dict);
                res
            } else {
                AXIsProcessTrusted()
            };
            trusted
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = request_prompt;
        true
    }
}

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
        MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SetCursorPos, SM_CXSCREEN, SM_CYSCREEN,
    };

    const XBUTTON1: u32 = 0x0001;
    const XBUTTON2: u32 = 0x0002;

    let make_mouse_input = |dx: i32, dy: i32, flags: u32, mouse_data: u32| -> INPUT {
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

    // Map normalized [0..1] directly onto the primary display captured by capture_windows_gdi_jpeg
    // (SM_CXSCREEN x SM_CYSCREEN). Using SetCursorPos + separate SendInput MOVE & BUTTON events
    // guarantees reliable cursor positioning, clicking, dragging, and double-clicking across DPI modes.
    let position_cursor = |x_norm: f64, y_norm: f64| -> INPUT {
        unsafe {
            let cx = GetSystemMetrics(SM_CXSCREEN).max(1);
            let cy = GetSystemMetrics(SM_CYSCREEN).max(1);
            let px = (x_norm.clamp(0.0, 1.0) * (cx - 1) as f64).round() as i32;
            let py = (y_norm.clamp(0.0, 1.0) * (cy - 1) as f64).round() as i32;
            SetCursorPos(px, py);

            let dx = ((px as f64 * 65535.0) / (cx - 1).max(1) as f64).round() as i32;
            let dy = ((py as f64 * 65535.0) / (cy - 1).max(1) as f64).round() as i32;
            make_mouse_input(dx, dy, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE, 0)
        }
    };

    unsafe {
        match event {
            InputEvent::MouseMove { x_norm, y_norm } => {
                let move_in = position_cursor(*x_norm, *y_norm);
                SendInput(1, &move_in, std::mem::size_of::<INPUT>() as i32);
            }
            InputEvent::MouseDown {
                button,
                x_norm,
                y_norm,
            } => {
                let move_in = position_cursor(*x_norm, *y_norm);
                let (btn_flag, btn_data) = match button {
                    MouseButton::Left => (MOUSEEVENTF_LEFTDOWN, 0),
                    MouseButton::Right => (MOUSEEVENTF_RIGHTDOWN, 0),
                    MouseButton::Middle => (MOUSEEVENTF_MIDDLEDOWN, 0),
                    MouseButton::Back => (MOUSEEVENTF_XDOWN, XBUTTON1),
                    MouseButton::Forward => (MOUSEEVENTF_XDOWN, XBUTTON2),
                };
                let btn_in = make_mouse_input(0, 0, btn_flag, btn_data);
                let inputs = [move_in, btn_in];
                SendInput(2, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
            }
            InputEvent::MouseUp {
                button,
                x_norm,
                y_norm,
            } => {
                let move_in = position_cursor(*x_norm, *y_norm);
                let (btn_flag, btn_data) = match button {
                    MouseButton::Left => (MOUSEEVENTF_LEFTUP, 0),
                    MouseButton::Right => (MOUSEEVENTF_RIGHTUP, 0),
                    MouseButton::Middle => (MOUSEEVENTF_MIDDLEUP, 0),
                    MouseButton::Back => (MOUSEEVENTF_XUP, XBUTTON1),
                    MouseButton::Forward => (MOUSEEVENTF_XUP, XBUTTON2),
                };
                let btn_in = make_mouse_input(0, 0, btn_flag, btn_data);
                let inputs = [move_in, btn_in];
                SendInput(2, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
            }
            InputEvent::MouseWheel { delta_x, delta_y } => {
                if *delta_y != 0 {
                    // Scale browser wheel pixels cleanly into Win32 WHEEL_DELTA (120) ticks.
                    let ticks = ((*delta_y as f64 / 100.0) * 120.0).round() as i32;
                    let step = if ticks == 0 {
                        if *delta_y > 0 { 120 } else { -120 }
                    } else {
                        ticks.clamp(-600, 600)
                    };
                    let input = make_mouse_input(0, 0, MOUSEEVENTF_WHEEL, step as u32);
                    SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
                }
                if *delta_x != 0 {
                    let ticks = ((*delta_x as f64 / 100.0) * 120.0).round() as i32;
                    let step = if ticks == 0 {
                        if *delta_x > 0 { 120 } else { -120 }
                    } else {
                        ticks.clamp(-600, 600)
                    };
                    let input = make_mouse_input(0, 0, MOUSEEVENTF_HWHEEL, step as u32);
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
        "Enter" | "NumpadEnter" => Some(0x0D),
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
        "Insert" => Some(0x2D),
        "Home" => Some(0x24),
        "End" => Some(0x23),
        "PageUp" => Some(0x21),
        "PageDown" => Some(0x22),
        "Minus" => Some(0xBD),
        "Equal" => Some(0xBB),
        "BracketLeft" => Some(0xDB),
        "BracketRight" => Some(0xDD),
        "Backslash" => Some(0xDC),
        "Semicolon" => Some(0xBA),
        "Quote" => Some(0xDE),
        "Comma" => Some(0xBC),
        "Period" => Some(0xBE),
        "Slash" => Some(0xBF),
        "Backquote" => Some(0xC0),
        "CapsLock" => Some(0x14),
        "F1" => Some(0x70),
        "F2" => Some(0x71),
        "F3" => Some(0x72),
        "F4" => Some(0x73),
        "F5" => Some(0x74),
        "F6" => Some(0x75),
        "F7" => Some(0x76),
        "F8" => Some(0x77),
        "F9" => Some(0x78),
        "F10" => Some(0x79),
        "F11" => Some(0x7A),
        "F12" => Some(0x7B),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
struct MacInputState {
    held_button: Option<MouseButton>,
    last_click_at: Option<std::time::Instant>,
    last_click_x: f64,
    last_click_y: f64,
    click_count: i64,
    event_seq: i64,
    modifier_flags: u64,
}

#[cfg(target_os = "macos")]
fn mac_input_state() -> &'static std::sync::Mutex<MacInputState> {
    use std::sync::{Mutex, OnceLock};
    static STATE: OnceLock<Mutex<MacInputState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(MacInputState {
            held_button: None,
            last_click_at: None,
            last_click_x: 0.0,
            last_click_y: 0.0,
            click_count: 1,
            event_seq: 1,
            modifier_flags: 0,
        })
    })
}

#[cfg(target_os = "macos")]
fn inject_macos(event: &InputEvent) {
    // Full macOS CoreGraphics CGEvent injection:
    // - Uses CGEventSourceCreate(kCGEventSourceStateCombinedSessionState) with 0.0s suppression interval
    // - Avoids CGWarpMouseCursorPosition before clicks (which triggers macOS's 250ms click suppression!)
    // - Uses CGDisplayBounds (logical points) for exact Retina 2K/4K mapping
    // - Emits kCGEventMouseMoved before MouseDown so cursor arrives prior to click
    // - Emits kCGEventLeftMouseDragged / RightMouseDragged when dragging
    // - Tracks kCGMouseEventNumber & kCGMouseEventClickState for reliable clicks & double-clicks
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Copy, Clone)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    struct CGSize {
        width: f64,
        height: f64,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    const K_CG_HID_EVENT_TAP: u32 = 0;
    const K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION: i32 = 0;
    const K_CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
    const K_CG_EVENT_LEFT_MOUSE_UP: u32 = 2;
    const K_CG_EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
    const K_CG_EVENT_RIGHT_MOUSE_UP: u32 = 4;
    const K_CG_EVENT_MOUSE_MOVED: u32 = 5;
    const K_CG_EVENT_LEFT_MOUSE_DRAGGED: u32 = 6;
    const K_CG_EVENT_RIGHT_MOUSE_DRAGGED: u32 = 7;
    const K_CG_EVENT_OTHER_MOUSE_DOWN: u32 = 25;
    const K_CG_EVENT_OTHER_MOUSE_UP: u32 = 26;
    const K_CG_EVENT_OTHER_MOUSE_DRAGGED: u32 = 27;
    const K_CG_MOUSE_EVENT_NUMBER: u32 = 0;
    const K_CG_MOUSE_EVENT_CLICK_STATE: u32 = 1;
    const K_CG_SCROLL_EVENT_UNIT_PIXEL: u32 = 0;

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGDisplayBounds(display: u32) -> CGRect;
        fn CGWarpMouseCursorPosition(new_cursor_position: CGPoint) -> i32;
        fn CGEventSourceCreate(state_id: i32) -> *mut c_void;
        fn CGEventSourceSetLocalEventsSuppressionInterval(source: *mut c_void, seconds: f64);
        fn CGEventCreateMouseEvent(
            source: *const c_void,
            mouse_type: u32,
            mouse_cursor_position: CGPoint,
            mouse_button: u32,
        ) -> *mut c_void;
        fn CGEventCreateScrollWheelEvent2(
            source: *const c_void,
            units: u32,
            wheel_count: u32,
            wheel1: i32,
            wheel2: i32,
            wheel3: i32,
        ) -> *mut c_void;
        fn CGEventCreateKeyboardEvent(
            source: *const c_void,
            virtual_key: u16,
            key_down: bool,
        ) -> *mut c_void;
        fn CGEventSetIntegerValueField(event: *mut c_void, field: u32, value: i64);
        fn CGEventSetFlags(event: *mut c_void, flags: u64);
        fn CGEventPost(tap: u32, event: *mut c_void);
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: *mut c_void);
    }

    unsafe {
        let disp = CGMainDisplayID();
        let bounds = CGDisplayBounds(disp);
        let w = bounds.size.width.max(1.0);
        let h = bounds.size.height.max(1.0);
        let to_point = |x_norm: f64, y_norm: f64| -> CGPoint {
            CGPoint {
                x: bounds.origin.x + x_norm.clamp(0.0, 1.0) * w,
                y: bounds.origin.y + y_norm.clamp(0.0, 1.0) * h,
            }
        };

        let source = CGEventSourceCreate(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION);
        if !source.is_null() {
            // Explicitly disable local event suppression so mouse clicks right after moves are never dropped.
            CGEventSourceSetLocalEventsSuppressionInterval(source, 0.0);
        }

        let trusted = check_accessibility_permission(false);

        match event {
            InputEvent::MouseMove { x_norm, y_norm } => {
                let pt = to_point(*x_norm, *y_norm);
                if !trusted {
                    let _ = CGWarpMouseCursorPosition(pt);
                    if !source.is_null() {
                        CFRelease(source);
                    }
                    return;
                }
                let held = mac_input_state().lock().ok().and_then(|s| s.held_button);
                let (ev_type, btn) = match held {
                    Some(MouseButton::Left) => (K_CG_EVENT_LEFT_MOUSE_DRAGGED, 0),
                    Some(MouseButton::Right) => (K_CG_EVENT_RIGHT_MOUSE_DRAGGED, 1),
                    Some(_) => (K_CG_EVENT_OTHER_MOUSE_DRAGGED, 2),
                    None => (K_CG_EVENT_MOUSE_MOVED, 0),
                };
                let ev = CGEventCreateMouseEvent(source as *const c_void, ev_type, pt, btn);
                if !ev.is_null() {
                    CGEventPost(K_CG_HID_EVENT_TAP, ev);
                    CFRelease(ev);
                }
            }
            InputEvent::MouseDown {
                button,
                x_norm,
                y_norm,
            } => {
                let pt = to_point(*x_norm, *y_norm);
                let (click_count, event_num) = if let Ok(mut st) = mac_input_state().lock() {
                    st.held_button = Some(*button);
                    let now = std::time::Instant::now();
                    let rapid = st
                        .last_click_at
                        .map(|t| now.duration_since(t).as_millis() <= 450)
                        .unwrap_or(false);
                    let close = (pt.x - st.last_click_x).hypot(pt.y - st.last_click_y) <= 8.0;
                    if rapid && close {
                        st.click_count = (st.click_count + 1).min(3);
                    } else {
                        st.click_count = 1;
                    }
                    st.event_seq = st.event_seq.wrapping_add(1);
                    st.last_click_at = Some(now);
                    st.last_click_x = pt.x;
                    st.last_click_y = pt.y;
                    (st.click_count, st.event_seq)
                } else {
                    (1, 1)
                };

                // Move pointer cleanly via MouseMoved first (zero suppression delay), then click!
                let move_ev = CGEventCreateMouseEvent(
                    source as *const c_void,
                    K_CG_EVENT_MOUSE_MOVED,
                    pt,
                    0,
                );
                if !move_ev.is_null() {
                    CGEventPost(K_CG_HID_EVENT_TAP, move_ev);
                    CFRelease(move_ev);
                }
                std::thread::sleep(std::time::Duration::from_millis(2));

                let (ev_type, btn) = match button {
                    MouseButton::Right => (K_CG_EVENT_RIGHT_MOUSE_DOWN, 1),
                    MouseButton::Middle => (K_CG_EVENT_OTHER_MOUSE_DOWN, 2),
                    _ => (K_CG_EVENT_LEFT_MOUSE_DOWN, 0),
                };
                let ev = CGEventCreateMouseEvent(source as *const c_void, ev_type, pt, btn);
                if !ev.is_null() {
                    CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_NUMBER, event_num);
                    CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_CLICK_STATE, click_count);
                    CGEventPost(K_CG_HID_EVENT_TAP, ev);
                    CFRelease(ev);
                }
            }
            InputEvent::MouseUp {
                button,
                x_norm,
                y_norm,
            } => {
                let pt = to_point(*x_norm, *y_norm);
                let (click_count, event_num) = if let Ok(mut st) = mac_input_state().lock() {
                    st.held_button = None;
                    (st.click_count, st.event_seq)
                } else {
                    (1, 1)
                };

                let (ev_type, btn) = match button {
                    MouseButton::Right => (K_CG_EVENT_RIGHT_MOUSE_UP, 1),
                    MouseButton::Middle => (K_CG_EVENT_OTHER_MOUSE_UP, 2),
                    _ => (K_CG_EVENT_LEFT_MOUSE_UP, 0),
                };
                let ev = CGEventCreateMouseEvent(source as *const c_void, ev_type, pt, btn);
                if !ev.is_null() {
                    CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_NUMBER, event_num);
                    CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_CLICK_STATE, click_count);
                    CGEventPost(K_CG_HID_EVENT_TAP, ev);
                    CFRelease(ev);
                }
            }
            InputEvent::MouseWheel { delta_x, delta_y } => {
                let dy = (*delta_y).clamp(-240, 240);
                let dx = (*delta_x).clamp(-240, 240);
                let ev = CGEventCreateScrollWheelEvent2(
                    source as *const c_void,
                    K_CG_SCROLL_EVENT_UNIT_PIXEL,
                    2,
                    dy,
                    dx,
                    0,
                );
                if !ev.is_null() {
                    CGEventPost(K_CG_HID_EVENT_TAP, ev);
                    CFRelease(ev);
                }
            }
            InputEvent::KeyDown { code, .. } => {
                if let Some(mask) = macos_modifier_mask(code) {
                    if let Ok(mut st) = mac_input_state().lock() {
                        st.modifier_flags |= mask;
                    }
                }
                if let Some(vk) = dom_code_to_macos_keycode(code) {
                    let flags = mac_input_state()
                        .lock()
                        .map(|s| s.modifier_flags)
                        .unwrap_or(0);
                    let ev = CGEventCreateKeyboardEvent(source as *const c_void, vk, true);
                    if !ev.is_null() {
                        if flags != 0 {
                            CGEventSetFlags(ev, flags);
                        }
                        CGEventPost(K_CG_HID_EVENT_TAP, ev);
                        CFRelease(ev);
                    }
                }
            }
            InputEvent::KeyUp { code, .. } => {
                if let Some(mask) = macos_modifier_mask(code) {
                    if let Ok(mut st) = mac_input_state().lock() {
                        st.modifier_flags &= !mask;
                    }
                }
                if let Some(vk) = dom_code_to_macos_keycode(code) {
                    let flags = mac_input_state()
                        .lock()
                        .map(|s| s.modifier_flags)
                        .unwrap_or(0);
                    let ev = CGEventCreateKeyboardEvent(source as *const c_void, vk, false);
                    if !ev.is_null() {
                        if flags != 0 {
                            CGEventSetFlags(ev, flags);
                        }
                        CGEventPost(K_CG_HID_EVENT_TAP, ev);
                        CFRelease(ev);
                    }
                }
            }
            InputEvent::ClipboardSync { .. } => {}
        }

        if !source.is_null() {
            CFRelease(source);
        }
    }
}

#[cfg(target_os = "macos")]
fn macos_modifier_mask(code: &str) -> Option<u64> {
    match code {
        "ShiftLeft" | "ShiftRight" => Some(0x0002_0000),      // kCGEventFlagMaskShift
        "ControlLeft" | "ControlRight" => Some(0x0004_0000),  // kCGEventFlagMaskControl
        "AltLeft" | "AltRight" => Some(0x0008_0000),          // kCGEventFlagMaskAlternate
        "MetaLeft" | "MetaRight" => Some(0x0010_0000),        // kCGEventFlagMaskCommand
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn dom_code_to_macos_keycode(code: &str) -> Option<u16> {
    match code {
        "KeyA" => Some(0x00),
        "KeyS" => Some(0x01),
        "KeyD" => Some(0x02),
        "KeyF" => Some(0x03),
        "KeyH" => Some(0x04),
        "KeyG" => Some(0x05),
        "KeyZ" => Some(0x06),
        "KeyX" => Some(0x07),
        "KeyC" => Some(0x08),
        "KeyV" => Some(0x09),
        "KeyB" => Some(0x0B),
        "KeyQ" => Some(0x0C),
        "KeyW" => Some(0x0D),
        "KeyE" => Some(0x0E),
        "KeyR" => Some(0x0F),
        "KeyY" => Some(0x10),
        "KeyT" => Some(0x11),
        "Digit1" => Some(0x12),
        "Digit2" => Some(0x13),
        "Digit3" => Some(0x14),
        "Digit4" => Some(0x15),
        "Digit6" => Some(0x16),
        "Digit5" => Some(0x17),
        "Equal" => Some(0x18),
        "Digit9" => Some(0x19),
        "Digit7" => Some(0x1A),
        "Minus" => Some(0x1B),
        "Digit8" => Some(0x1C),
        "Digit0" => Some(0x1D),
        "BracketRight" => Some(0x1E),
        "KeyO" => Some(0x1F),
        "KeyU" => Some(0x20),
        "BracketLeft" => Some(0x21),
        "KeyI" => Some(0x22),
        "KeyP" => Some(0x23),
        "Enter" | "NumpadEnter" => Some(0x24),
        "KeyL" => Some(0x25),
        "KeyJ" => Some(0x26),
        "Quote" => Some(0x27),
        "KeyK" => Some(0x28),
        "Semicolon" => Some(0x29),
        "Backslash" => Some(0x2A),
        "Comma" => Some(0x2B),
        "Slash" => Some(0x2C),
        "KeyN" => Some(0x2D),
        "KeyM" => Some(0x2E),
        "Period" => Some(0x2F),
        "Tab" => Some(0x30),
        "Space" => Some(0x31),
        "Backquote" => Some(0x32),
        "Backspace" => Some(0x33),
        "Escape" => Some(0x35),
        "MetaLeft" => Some(0x37),
        "MetaRight" => Some(0x36),
        "ShiftLeft" => Some(0x38),
        "CapsLock" => Some(0x39),
        "AltLeft" => Some(0x3A),
        "ControlLeft" => Some(0x3B),
        "ShiftRight" => Some(0x3C),
        "AltRight" => Some(0x3D),
        "ControlRight" => Some(0x3E),
        "Delete" => Some(0x75),
        "Home" => Some(0x73),
        "End" => Some(0x77),
        "PageUp" => Some(0x74),
        "PageDown" => Some(0x79),
        "ArrowLeft" => Some(0x7B),
        "ArrowRight" => Some(0x7C),
        "ArrowDown" => Some(0x7D),
        "ArrowUp" => Some(0x7E),
        _ => None,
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
        InputEvent::MouseDown { button, x_norm, y_norm } => {
            let x = (x_norm.clamp(0.0, 1.0) * 1920.0).round() as i32;
            let y = (y_norm.clamp(0.0, 1.0) * 1080.0).round() as i32;
            let b = match button {
                MouseButton::Right => "3",
                MouseButton::Middle => "2",
                _ => "1",
            };
            let _ = Command::new("xdotool")
                .args(["mousemove", &x.to_string(), &y.to_string(), "mousedown", b])
                .status();
        }
        InputEvent::MouseUp { button, x_norm, y_norm } => {
            let x = (x_norm.clamp(0.0, 1.0) * 1920.0).round() as i32;
            let y = (y_norm.clamp(0.0, 1.0) * 1080.0).round() as i32;
            let b = match button {
                MouseButton::Right => "3",
                MouseButton::Middle => "2",
                _ => "1",
            };
            let _ = Command::new("xdotool")
                .args(["mousemove", &x.to_string(), &y.to_string(), "mouseup", b])
                .status();
        }
        InputEvent::MouseWheel { delta_y, .. } => {
            let btn = if *delta_y > 0 { "4" } else { "5" };
            let _ = Command::new("xdotool").args(["click", btn]).status();
        }
        _ => {}
    }
}
