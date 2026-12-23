//! 签到成功后的关机倒计时提示（原生 Win32 窗口，无额外依赖）。
//!
//! 计划任务入口 `--checkin-once` 在签到成功后调用本模块：
//! - 120 秒倒计时，实时刷新进度与剩余时间；
//! - 「取消关机」/关闭窗口（Esc、×）= 取消本次关机，电脑继续运行；
//! - 「立即关机」= 立即返回 Confirmed，由调用方执行 `shutdown /s /t 0`；
//! - 倒计时结束 = 返回 TimedOut，由调用方执行关机；
//! - 无法创建提示窗口 = 返回 Unavailable，调用方放弃本次关机（避免无提示直接关机）。

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownChoice {
    Cancelled,
    Confirmed,
    TimedOut,
    Unavailable,
}

#[cfg(not(windows))]
pub fn show_shutdown_prompt(_total_seconds: u32) -> ShutdownChoice {
    ShutdownChoice::Unavailable
}

#[cfg(windows)]
pub use win::show_shutdown_prompt;

#[cfg(windows)]
mod win {
    use super::ShutdownChoice;
    use std::cell::RefCell;
    use std::mem::size_of;
    use std::ptr::{null, null_mut};
    use std::time::Instant;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
        GetStockObject, InvalidateRect, SelectObject, SetBkMode, SetTextColor, UpdateWindow,
        CLEARTYPE_QUALITY, DEFAULT_CHARSET, DEFAULT_GUI_FONT, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE,
        DT_VCENTER, DT_WORDBREAK, HBRUSH, HFONT, HGDIOBJ, PAINTSTRUCT, TRANSPARENT,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::{
        GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AdjustWindowRectEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GetMessageW, GetSystemMetrics, IsDialogMessageW, LoadCursorW, LoadIconW, PostQuitMessage,
        RegisterClassExW, SendMessageW, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow,
        TranslateMessage, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, HWND_TOPMOST, IDC_ARROW,
        IDI_INFORMATION, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, SWP_NOMOVE, SWP_NOSIZE,
        SWP_SHOWWINDOW, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_ERASEBKGND, WM_PAINT, WM_SETFONT,
        WM_TIMER, WNDCLASSEXW, WS_CAPTION, WS_CHILD, WS_EX_APPWINDOW, WS_EX_TOPMOST,
        WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
    };

    const CLASS_NAME: &str = "FzuShutdownPromptV1";
    const WINDOW_TITLE: &str = "福大晚点名 · 关机提醒";
    const TIMER_ID: usize = 1;
    const ID_CANCEL: i32 = 101;
    const ID_SHUTDOWN_NOW: i32 = 102;

    const BG: u32 = rgb(255, 255, 255);
    const TRACK: u32 = rgb(226, 232, 240);
    const ACCENT: u32 = rgb(37, 99, 235);
    const INK: u32 = rgb(15, 23, 42);
    const MUTED: u32 = rgb(100, 116, 139);

    const fn rgb(r: u8, g: u8, b: u8) -> u32 {
        (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct PromptState {
        hwnd: HWND,
        started: Instant,
        total_ms: u64,
        scale: f32,
        width: i32,
        height: i32,
        fonts: [HFONT; 4],
        brushes: [HBRUSH; 3],
        outcome: Option<ShutdownChoice>,
    }

    impl PromptState {
        fn remaining_ms(&self) -> u64 {
            self.total_ms
                .saturating_sub(self.started.elapsed().as_millis() as u64)
        }
    }

    struct PaintSnapshot {
        scale: f32,
        width: i32,
        height: i32,
        remaining_ms: u64,
        total_ms: u64,
        fonts: [HFONT; 4],
        brushes: [HBRUSH; 3],
    }

    thread_local! {
        static PROMPT: RefCell<Option<PromptState>> = const { RefCell::new(None) };
    }

    fn make_font(height_px: f32, weight: i32) -> HFONT {
        let face = wide("Microsoft YaHei UI");
        let font = unsafe {
            CreateFontW(
                -(height_px.round() as i32),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                face.as_ptr(),
            )
        };
        if font.is_null() {
            unsafe { GetStockObject(DEFAULT_GUI_FONT) as HFONT }
        } else {
            font
        }
    }

    fn set_outcome(outcome: ShutdownChoice) {
        PROMPT.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut() {
                state.outcome = Some(outcome);
            }
        });
    }

    unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_TIMER => {
                let expired = PROMPT.with(|cell| {
                    cell.borrow()
                        .as_ref()
                        .map(|state| state.remaining_ms() == 0)
                        .unwrap_or(true)
                });
                if expired {
                    set_outcome(ShutdownChoice::TimedOut);
                    DestroyWindow(hwnd);
                } else {
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_PAINT => {
                paint(hwnd);
                0
            }
            WM_ERASEBKGND => 1,
            WM_COMMAND => {
                let id = (wparam & 0xFFFF) as i32;
                if id == ID_CANCEL || id == 2 {
                    set_outcome(ShutdownChoice::Cancelled);
                    DestroyWindow(hwnd);
                } else if id == ID_SHUTDOWN_NOW {
                    set_outcome(ShutdownChoice::Confirmed);
                    DestroyWindow(hwnd);
                }
                0
            }
            WM_CLOSE => {
                set_outcome(ShutdownChoice::Cancelled);
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    unsafe fn paint(hwnd: HWND) {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.is_null() {
            return;
        }
        let snapshot = PROMPT.with(|cell| {
            let borrowed = cell.borrow();
            let state = borrowed.as_ref()?;
            Some(PaintSnapshot {
                scale: state.scale,
                width: state.width,
                height: state.height,
                remaining_ms: state.remaining_ms(),
                total_ms: state.total_ms,
                fonts: state.fonts,
                brushes: state.brushes,
            })
        });
        if let Some(snap) = snapshot {
            let s = snap.scale;
            let full = RECT { left: 0, top: 0, right: snap.width, bottom: snap.height };
            FillRect(hdc, &full, snap.brushes[0]);
            SetBkMode(hdc, TRANSPARENT as i32);

            let pad = (26.0 * s).round() as i32;

            // 标题
            let title_font = SelectObject(hdc, snap.fonts[0] as HGDIOBJ);
            SetTextColor(hdc, INK);
            let title = wide("签到成功，即将关机");
            let mut title_rc = RECT {
                left: pad,
                top: (22.0 * s).round() as i32,
                right: snap.width - pad,
                bottom: (62.0 * s).round() as i32,
            };
            DrawTextW(hdc, title.as_ptr(), -1, &mut title_rc, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);

            // 倒计时正文
            let total_secs = (snap.remaining_ms + 999) / 1000;
            let countdown = format!("电脑将在 {:02}:{:02} 后自动关机", total_secs / 60, total_secs % 60);
            SelectObject(hdc, snap.fonts[1] as HGDIOBJ);
            SetTextColor(hdc, ACCENT);
            let body = wide(&countdown);
            let mut body_rc = RECT {
                left: pad,
                top: (64.0 * s).round() as i32,
                right: snap.width - pad,
                bottom: (96.0 * s).round() as i32,
            };
            DrawTextW(hdc, body.as_ptr(), -1, &mut body_rc, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);

            // 进度条
            let track_x = pad;
            let track_y = (108.0 * s).round() as i32;
            let track_w = snap.width - pad * 2;
            let track_h = (7.0 * s).round() as i32;
            let track = RECT { left: track_x, top: track_y, right: track_x + track_w, bottom: track_y + track_h };
            FillRect(hdc, &track, snap.brushes[1]);
            if snap.total_ms > 0 && snap.remaining_ms > 0 {
                let ratio = snap.remaining_ms as f64 / snap.total_ms as f64;
                let fill_w = ((track_w as f64) * ratio).round().max(1.0) as i32;
                let fill = RECT { left: track_x, top: track_y, right: track_x + fill_w.min(track_w), bottom: track_y + track_h };
                FillRect(hdc, &fill, snap.brushes[2]);
            }

            // 说明
            SelectObject(hdc, snap.fonts[2] as HGDIOBJ);
            SetTextColor(hdc, MUTED);
            let hint = wide("倒计时结束后将关闭所有程序并关机。\n点击「取消关机」可中止本次关机。");
            let mut hint_rc = RECT {
                left: pad,
                top: (126.0 * s).round() as i32,
                right: snap.width - pad,
                bottom: snap.height - (60.0 * s).round() as i32,
            };
            DrawTextW(hdc, hint.as_ptr(), -1, &mut hint_rc, DT_LEFT | DT_WORDBREAK | DT_NOPREFIX);

            SelectObject(hdc, title_font);
        }
        EndPaint(hwnd, &ps);
    }

    fn create_button(hwnd: HWND, instance: isize, id: i32, text: &str, x: i32, y: i32, w: i32, h: i32, default: bool, font: HFONT) -> HWND {
        let class = wide("BUTTON");
        let label = wide(text);
        let style = WS_CHILD
            | WS_VISIBLE
            | WS_TABSTOP
            | (if default { BS_DEFPUSHBUTTON } else { BS_PUSHBUTTON }) as u32;
        unsafe {
            let btn = CreateWindowExW(
                0,
                class.as_ptr(),
                label.as_ptr(),
                style,
                x,
                y,
                w,
                h,
                hwnd,
                id as usize as *mut core::ffi::c_void,
                instance as *mut core::ffi::c_void,
                null(),
            );
            if !btn.is_null() {
                SendMessageW(btn, WM_SETFONT, font as WPARAM, 1);
            }
            btn
        }
    }

    pub fn show_shutdown_prompt(total_seconds: u32) -> ShutdownChoice {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let dpi = GetDpiForSystem();
            let scale = if dpi == 0 { 1.0 } else { (dpi as f32 / 96.0).clamp(1.0, 3.0) };
            let width = (460.0 * scale).round() as i32;
            let height = (214.0 * scale).round() as i32;

            let fonts = [
                make_font(20.0 * scale, 700),
                make_font(14.5 * scale, 600),
                make_font(11.5 * scale, 400),
                make_font(13.0 * scale, 500),
            ];
            let brushes = [
                CreateSolidBrush(BG),
                CreateSolidBrush(TRACK),
                CreateSolidBrush(ACCENT),
            ];

            let instance = GetModuleHandleW(null());
            let class_name = wide(CLASS_NAME);
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance,
                hIcon: LoadIconW(null_mut(), IDI_INFORMATION),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: class_name.as_ptr(),
                hIconSm: LoadIconW(null_mut(), IDI_INFORMATION),
            };
            RegisterClassExW(&wc);

            PROMPT.with(|cell| {
                *cell.borrow_mut() = Some(PromptState {
                    hwnd: null_mut(),
                    started: Instant::now(),
                    total_ms: (total_seconds.max(1) as u64) * 1000,
                    scale,
                    width,
                    height,
                    fonts,
                    brushes,
                    outcome: None,
                });
            });

            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
            let ex_style = WS_EX_TOPMOST | WS_EX_APPWINDOW;
            let mut rc = RECT { left: 0, top: 0, right: width, bottom: height };
            AdjustWindowRectEx(&mut rc, style, 0, ex_style);
            let win_w = rc.right - rc.left;
            let win_h = rc.bottom - rc.top;
            let x = ((GetSystemMetrics(SM_CXSCREEN) - win_w) / 2).max(0);
            let y = ((GetSystemMetrics(SM_CYSCREEN) - win_h) / 2).max(0);
            let title = wide(WINDOW_TITLE);
            let hwnd = CreateWindowExW(
                ex_style,
                class_name.as_ptr(),
                title.as_ptr(),
                style,
                x,
                y,
                win_w,
                win_h,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() {
                cleanup();
                return ShutdownChoice::Unavailable;
            }
            PROMPT.with(|cell| {
                if let Some(state) = cell.borrow_mut().as_mut() {
                    state.hwnd = hwnd;
                }
            });

            // 按钮：右侧「立即关机」，左侧默认按钮「取消关机」。
            let pad = (26.0 * scale).round() as i32;
            let btn_w = (112.0 * scale).round() as i32;
            let btn_h = (34.0 * scale).round() as i32;
            let btn_y = height - (52.0 * scale).round() as i32;
            let btn_now_x = width - pad - btn_w;
            let btn_cancel_x = btn_now_x - (12.0 * scale).round() as i32 - btn_w;
            let btn_cancel = create_button(hwnd, instance as isize, ID_CANCEL, "取消关机", btn_cancel_x, btn_y, btn_w, btn_h, true, fonts[3]);
            let btn_now = create_button(hwnd, instance as isize, ID_SHUTDOWN_NOW, "立即关机", btn_now_x, btn_y, btn_w, btn_h, false, fonts[3]);

            ShowWindow(hwnd, SW_SHOW);
            UpdateWindow(hwnd);
            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
            SetForegroundWindow(hwnd);
            if !btn_cancel.is_null() {
                SetFocus(btn_cancel);
            }
            SetTimer(hwnd, TIMER_ID, 100, None);

            let mut msg = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                if IsDialogMessageW(hwnd, &msg) == 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            let _ = btn_now;

            let outcome = PROMPT.with(|cell| {
                cell.borrow_mut().as_ref().and_then(|state| state.outcome)
            });
            cleanup();
            outcome.unwrap_or(ShutdownChoice::Cancelled)
        }
    }

    fn cleanup() {
        let state = PROMPT.with(|cell| cell.borrow_mut().take());
        if let Some(state) = state {
            unsafe {
                for font in state.fonts {
                    if !font.is_null() {
                        DeleteObject(font as HGDIOBJ);
                    }
                }
                for brush in state.brushes {
                    if !brush.is_null() {
                        DeleteObject(brush as HGDIOBJ);
                    }
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::thread;
        use std::time::Duration;
        use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};

        fn send_after(delay_ms: u64, message: u32, wparam: WPARAM) {
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(delay_ms));
                let class = wide(CLASS_NAME);
                let hwnd = unsafe { FindWindowW(class.as_ptr(), null()) };
                assert!(!hwnd.is_null(), "shutdown prompt window not found");
                unsafe {
                    PostMessageW(hwnd, message, wparam, 0);
                }
            });
        }

        #[test]
        fn cancel_button_returns_cancelled() {
            send_after(500, WM_COMMAND, ID_CANCEL as WPARAM);
            assert_eq!(show_shutdown_prompt(10), ShutdownChoice::Cancelled);
        }

        #[test]
        fn shutdown_now_button_returns_confirmed() {
            send_after(500, WM_COMMAND, ID_SHUTDOWN_NOW as WPARAM);
            assert_eq!(show_shutdown_prompt(10), ShutdownChoice::Confirmed);
        }

        #[test]
        fn closing_window_is_cancelled() {
            send_after(500, WM_CLOSE, 0);
            assert_eq!(show_shutdown_prompt(10), ShutdownChoice::Cancelled);
        }

        #[test]
        fn timeout_returns_timed_out() {
            assert_eq!(show_shutdown_prompt(1), ShutdownChoice::TimedOut);
        }
    }

}
