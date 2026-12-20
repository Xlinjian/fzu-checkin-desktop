//! 原生 Win32 窗口外壳：窗口注册、消息循环、托盘与单实例。
//!
//! 仅依赖 `windows-sys`，不引入额外 GUI 框架；页面布局与交互在 `app` / `paint` 模块。
//! 窗口尺寸、位置与 DPI 处理与原 Tkinter 桌面端一致：720×540 逻辑像素，位于 (0,0)，
//! 最小 700×520。

pub mod app;
pub mod gfx;
pub mod icons;
pub mod paint;
pub mod theme;

use std::mem::size_of;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteObject, EndPaint,
    InvalidateRect, RedrawWindow, SelectObject, PAINTSTRUCT, RDW_FRAME, RDW_INVALIDATE,
    ScreenToClient, SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetKeyState, SetFocus};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use app::{CloseAction, GuiApp, Page};
use gfx::wide;

const CLASS_NAME: &str = "FzuCheckinGuiWindow";
const TRAY_ID: u32 = 1;
const TRAY_MESSAGE: u32 = WM_APP + 10;
const WINDOW_MIN_W: i32 = 700;
const WINDOW_MIN_H: i32 = 520;
const WINDOW_W: i32 = 720;
const WINDOW_H: i32 = 540;
/// 窗口可见时的刷新间隔（时钟、提示与后台消息）。
const TIMER_VISIBLE_MS: u32 = 100;
/// 隐藏到托盘或最小化后的刷新间隔：后台定时任务仍按秒检查，但唤醒频率降为 1/10。
const TIMER_HIDDEN_MS: u32 = 1000;

static mut APP_PTR: *mut GuiApp = null_mut();
static mut TIMER_INTERVAL: u32 = 0;
static mut HIDDEN_TRIM_TICKS: u32 = 0;

/// 按窗口可见状态调整定时器间隔（可见 100ms / 托盘常驻 1000ms）。
pub(super) unsafe fn sync_timer_rate(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    let active = IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0;
    let interval = if active {
        TIMER_VISIBLE_MS
    } else {
        TIMER_HIDDEN_MS
    };
    let current = &mut *std::ptr::addr_of_mut!(TIMER_INTERVAL);
    if *current != interval {
        SetTimer(hwnd, 1, interval, None);
        *current = interval;
    }
}

/// 回收进程工作集：隐藏到托盘后把不活跃的内存页交还系统，降低常驻内存占用。
pub(super) unsafe fn trim_working_set() {
    // 先压缩默认进程堆，把空闲页归还系统，再裁剪工作集。
    let heap = windows_sys::Win32::System::Memory::GetProcessHeap();
    if !heap.is_null() {
        let _ = windows_sys::Win32::System::Memory::HeapCompact(heap, 0);
    }
    let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
}

unsafe fn app() -> &'static mut GuiApp {
    &mut *APP_PTR
}

/// 启动图形界面；`force_visible` 对应 `--show`。
pub fn run(force_visible: bool) -> i32 {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let root = crate::desktop::config_store::project_root();
    let config_path = crate::desktop::config_store::default_config_path(Some(&root));
    let _ = crate::desktop::config_store::seed_config_if_missing(&config_path, None);

    // 单实例：已有窗口时唤醒并退出。
    let mut lock = crate::desktop::single_instance::SingleInstance::new(None);
    match lock.acquire() {
        Ok(true) => {}
        Ok(false) => return 0,
        Err(_) => {}
    }

    unsafe {
        let instance = GetModuleHandleW(null());
        let class = wide(CLASS_NAME);
        let cursor = LoadCursorW(null_mut(), IDC_ARROW);
        let (icon_big, icon_small) = icons::window_icons(&root);
        let icon_big = if icon_big.is_null() {
            LoadIconW(null_mut(), IDI_APPLICATION)
        } else {
            icon_big
        };
        let icon_small = if icon_small.is_null() {
            LoadIconW(null_mut(), IDI_APPLICATION)
        } else {
            icon_small
        };
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: icon_big,
            hCursor: cursor,
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class.as_ptr(),
            hIconSm: icon_small,
        };
        RegisterClassExW(&wc);

        let state = Box::into_raw(Box::new(GuiApp::new(root.clone(), force_visible)));
        APP_PTR = state;
        let title = wide(crate::desktop::single_instance::APP_WINDOW_TITLE);
        let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
        let ex_style = WS_EX_APPWINDOW;
        let hwnd = CreateWindowExW(
            ex_style,
            class.as_ptr(),
            title.as_ptr(),
            style,
            0,
            0,
            WINDOW_W,
            WINDOW_H,
            null_mut(),
            null_mut(),
            instance,
            null_mut(),
        );
        if hwnd.is_null() {
            drop(Box::from_raw(state));
            APP_PTR = null_mut();
            return 1;
        }
        app().attach(hwnd);
        // 标题栏/任务栏图标使用原版 logo（app.ico），并让原生标题栏跟随当前主题。
        SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, icon_big as isize);
        SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, icon_small as isize);
        apply_title_bar_theme(hwnd, app().dark);

        // 按 DPI 折算客户区目标尺寸，放在屏幕左上角 (0,0)（与原版 +0+0 一致）。
        let scale = app().scale;
        let client_w = (WINDOW_W as f64 * scale).round() as i32;
        let client_h = (WINDOW_H as f64 * scale).round() as i32;
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: client_w,
            bottom: client_h,
        };
        AdjustWindowRectEx(&mut rc, style, 0, ex_style);
        let win_w = rc.right - rc.left;
        let win_h = rc.bottom - rc.top;
        SetWindowPos(hwnd, null_mut(), 0, 0, win_w, win_h, SWP_NOZORDER | SWP_NOACTIVATE);

        let tray_ok = tray_add(hwnd, &root);
        app().set_tray_available(tray_ok);

        let silent = !force_visible && app().start_hidden();
        if silent && tray_ok {
            ShowWindow(hwnd, SW_HIDE);
        } else {
            ShowWindow(hwnd, SW_SHOW);
            app().apply_window_preferences();
            SetForegroundWindow(hwnd);
        }
        app().on_startup();

        SetTimer(hwnd, 1, TIMER_VISIBLE_MS, None);
        TIMER_INTERVAL = TIMER_VISIBLE_MS;
        sync_timer_rate(hwnd);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        tray_remove(hwnd);
        app().on_destroy();
        let _ = Box::from_raw(APP_PTR);
        APP_PTR = null_mut();
        lock.release();
        msg.wParam as i32
    }
}

/// 托盘提示：与原版 `_update_tray_tooltip` 一致，`福大晚点名 v2.6.3 · {状态栏文案}`。
fn tray_tooltip_text() -> String {
    let status = unsafe { app().status.trim() };
    if status.is_empty() {
        format!("福大晚点名 v{}", app::DESKTOP_VERSION)
    } else {
        format!("福大晚点名 v{} · {}", app::DESKTOP_VERSION, status)
    }
}

unsafe fn tray_add(hwnd: HWND, root: &std::path::Path) -> bool {
    let mut data: NOTIFYICONDATAW = std::mem::zeroed();
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = TRAY_ID;
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = TRAY_MESSAGE;
    // 原版托盘图标：优先 desktop/assets/app.ico，按窗口 DPI 的小图标尺寸加载。
    let icon = icons::tray_icon(root, hwnd);
    data.hIcon = if icon.is_null() {
        LoadIconW(null_mut(), IDI_APPLICATION)
    } else {
        icon
    };
    let tip = wide(&tray_tooltip_text());
    for (i, ch) in tip.iter().take(127).enumerate() {
        data.szTip[i] = *ch;
    }
    let ok = Shell_NotifyIconW(NIM_ADD, &data) != 0;
    if ok {
        *std::ptr::addr_of_mut!(LAST_TRAY_TIP) = Some(tray_tooltip_text());
    }
    ok
}

static mut LAST_TRAY_TIP: Option<String> = None;

/// 状态栏文案变化时同步托盘提示（原版通过 `status_text.trace_add` 实现）。
unsafe fn tray_sync_tooltip(hwnd: HWND) {
    if hwnd.is_null() || APP_PTR.is_null() {
        return;
    }
    let tip = tray_tooltip_text();
    let last = &mut *std::ptr::addr_of_mut!(LAST_TRAY_TIP);
    if last.as_deref() == Some(tip.as_str()) {
        return;
    }
    let mut data: NOTIFYICONDATAW = std::mem::zeroed();
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = TRAY_ID;
    data.uFlags = NIF_TIP;
    let text = wide(&tip);
    for (i, ch) in text.iter().take(127).enumerate() {
        data.szTip[i] = *ch;
    }
    if Shell_NotifyIconW(NIM_MODIFY, &data) != 0 {
        *last = Some(tip);
    }
}

/// 原生标题栏跟随主题：Dwm 属性 20/19（同原版 `_apply_title_bar_theme`），
/// Win11 上再用 35/36/34 把标题栏底色、文字与边框对齐应用配色。
pub(super) fn apply_title_bar_theme(hwnd: HWND, dark: bool) {
    if hwnd.is_null() {
        return;
    }
    let pal = if dark { theme::DARK } else { theme::LIGHT };
    let flag: i32 = if dark { 1 } else { 0 };
    unsafe {
        let p = &flag as *const i32 as *const std::ffi::c_void;
        if DwmSetWindowAttribute(hwnd, 20, p, 4) != 0 {
            let _ = DwmSetWindowAttribute(hwnd, 19, p, 4);
        }
        let caption: u32 = pal.sidebar;
        let text: u32 = pal.fg;
        let border: u32 = pal.line;
        let _ = DwmSetWindowAttribute(hwnd, 35, &caption as *const u32 as *const _, 4);
        let _ = DwmSetWindowAttribute(hwnd, 36, &text as *const u32 as *const _, 4);
        let _ = DwmSetWindowAttribute(hwnd, 34, &border as *const u32 as *const _, 4);
        SetWindowPos(
            hwnd,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        RedrawWindow(hwnd, null(), null_mut(), RDW_FRAME | RDW_INVALIDATE);
        // Win10 上 DWM 只在窗口显示前（或重新显示时）消费标题栏属性；
        // 已显示的窗口切换主题时做一次无感隐藏/显示，强制 DWM 重算标题栏。
        if IsWindowVisible(hwnd) != 0 {
            let was_active = GetForegroundWindow() == hwnd;
            ShowWindow(hwnd, SW_HIDE);
            ShowWindow(hwnd, if was_active { SW_SHOW } else { SW_SHOWNA });
            if was_active {
                SetForegroundWindow(hwnd);
            }
        }
    }
}

unsafe fn tray_remove(hwnd: HWND) {
    let mut data: NOTIFYICONDATAW = std::mem::zeroed();
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = TRAY_ID;
    Shell_NotifyIconW(NIM_DELETE, &data);
}

/// 托盘气泡提示（Toast 的桌面可见形式）。
pub fn tray_notify(hwnd: HWND, title: &str, text: &str, warn: bool) {
    if hwnd.is_null() || unsafe { APP_PTR.is_null() } {
        return;
    }
    unsafe {
        let mut data: NOTIFYICONDATAW = std::mem::zeroed();
        data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = hwnd;
        data.uID = TRAY_ID;
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = if warn { NIIF_WARNING } else { NIIF_INFO };
        let t = wide(title);
        let m = wide(text);
        for (i, ch) in t.iter().take(63).enumerate() {
            data.szInfoTitle[i] = *ch;
        }
        for (i, ch) in m.iter().take(255).enumerate() {
            data.szInfo[i] = *ch;
        }
        Shell_NotifyIconW(NIM_MODIFY, &data);
    }
}

unsafe fn tray_menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    // 与原版 `_show_tray_menu` 一致：概览 / 配置 / FMAA / 运行日志 / 关于 + 退出。
    let labels = ["概览", "配置", "FMAA", "运行日志", "关于"];
    let wide_labels: Vec<Vec<u16>> = labels.iter().map(|s| wide(s)).collect();
    for (i, item) in wide_labels.iter().enumerate() {
        AppendMenuW(menu, MF_STRING, i + 1, item.as_ptr());
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    let exit = wide("退出");
    AppendMenuW(menu, MF_STRING, 6, exit.as_ptr());
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenuEx(
        menu,
        TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
        pt.x,
        pt.y,
        hwnd,
        null(),
    );
    DestroyMenu(menu);
    PostMessageW(hwnd, WM_NULL, 0, 0);
    match cmd {
        1 => open_page_from_tray(Page::Overview),
        2 => open_page_from_tray(Page::Config),
        3 => open_page_from_tray(Page::Fmaa),
        4 => open_page_from_tray(Page::Logs),
        5 => open_page_from_tray(Page::About),
        6 => {
            app().request_exit();
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
        _ => {}
    }
}

unsafe fn open_page_from_tray(page: Page) {
    app().show_from_tray();
    app().show_page(page);
}

unsafe fn paint_window(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w > 0 && h > 0 {
        let mem_dc = CreateCompatibleDC(hdc);
        let bitmap = CreateCompatibleBitmap(hdc, w, h);
        let old = SelectObject(mem_dc, bitmap);
        app().on_paint(mem_dc, w, h);
        BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
        SelectObject(mem_dc, old);
        DeleteObject(bitmap);
        DeleteObject(mem_dc);
    }
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if APP_PTR.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    match msg {
        WM_PAINT => {
            paint_window(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SIZE => {
            let w = (lparam & 0xffff) as i16 as i32;
            let h = ((lparam >> 16) & 0xffff) as i16 as i32;
            if wparam == SIZE_MINIMIZED as usize {
                app().on_window_hidden();
            }
            app().on_resize(w, h);
            0
        }
        WM_GETMINMAXINFO => {
            let info = &mut *(lparam as *mut MINMAXINFO);
            let scale = app().scale;
            info.ptMinTrackSize.x = (WINDOW_MIN_W as f64 * scale).round() as i32;
            info.ptMinTrackSize.y = (WINDOW_MIN_H as f64 * scale).round() as i32;
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xffff) as i16 as i32;
            let y = ((lparam >> 16) & 0xffff) as i16 as i32;
            app().on_mouse_move(x, y);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xffff) as i16 as i32;
            let y = ((lparam >> 16) & 0xffff) as i16 as i32;
            SetFocus(hwnd);
            app().on_click(x, y);
            0
        }
        WM_LBUTTONUP => {
            let x = (lparam & 0xffff) as i16 as i32;
            let y = ((lparam >> 16) & 0xffff) as i16 as i32;
            app().on_mouse_up(x, y);
            0
        }
        WM_MOUSEWHEEL => {
            let delta = (((wparam >> 16) & 0xffff) as i16) as i32;
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            ScreenToClient(hwnd, &mut pt);
            app().on_wheel(delta, pt.x, pt.y);
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_MOUSEHWHEEL => {
            let delta = (((wparam >> 16) & 0xffff) as i16) as i32;
            app().on_hwheel(delta);
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_KEYDOWN => {
            let down = |vk: i32| {
                ((GetKeyState(vk) as u16) & 0x8000) != 0
                    || ((GetAsyncKeyState(vk) as u16) & 0x8000) != 0
            };
            let ctrl = down(0x11) || down(0xA2) || down(0xA3);
            let shift = down(0x10) || down(0xA0) || down(0xA1);
            app().on_key(wparam as u32, ctrl, shift);
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_CHAR => {
            app().on_char(wparam as u32);
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_TIMER => {
            if wparam == 1 {
                sync_timer_rate(hwnd);
                let repaint = app().on_timer();
                tray_sync_tooltip(hwnd);
                if IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 {
                    HIDDEN_TRIM_TICKS = 0;
                    if repaint {
                        InvalidateRect(hwnd, null(), 0);
                    }
                } else {
                    // 托盘常驻时每分钟回收一次工作集，避免后台定时任务把页面重新换入。
                    HIDDEN_TRIM_TICKS += 1;
                    if HIDDEN_TRIM_TICKS >= 60 {
                        HIDDEN_TRIM_TICKS = 0;
                        trim_working_set();
                    }
                }
            }
            0
        }
        WM_CLOSE => {
            match app().on_close_request() {
                CloseAction::Hide => {
                    if app().tray_available() {
                        ShowWindow(hwnd, SW_HIDE);
                        app().on_window_hidden();
                    } else {
                        DestroyWindow(hwnd);
                    }
                }
                CloseAction::Destroy => {
                    DestroyWindow(hwnd);
                }
                CloseAction::Ignore => {}
            }
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, 1);
            tray_remove(hwnd);
            *std::ptr::addr_of_mut!(LAST_TRAY_TIP) = None;
            app().on_destroy();
            PostQuitMessage(0);
            0
        }
        TRAY_MESSAGE => {
            match (lparam as usize & 0xffff) as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => app().show_from_tray(),
                WM_RBUTTONUP => tray_menu(hwnd),
                _ => {}
            }
            0
        }
        m if m == crate::desktop::single_instance::SHOW_WINDOW_MESSAGE => {
            app().show_from_tray();
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 供 GUI 二进制与 `main.rs --gui` 使用：直接进入 GUI 主循环。
pub fn run_cli() -> i32 {
    let args: Vec<String> = std::env::args().collect();
    let force_visible = args.iter().any(|a| a == "--show");
    run(force_visible)
}

/// 供隐藏参数 `--engine-main` 复用：转交命令行分派，执行嵌套上游项目。
pub fn maybe_run_engine_cli(args: &[String]) -> Option<i32> {
    if !args.iter().any(|a| a == "--engine-main") {
        return None;
    }
    Some(crate::cli::run_args(args))
}
