//! 应用图标与侧栏徽标资源。
//!
//! 窗口/托盘图标优先读取原版 `desktop/assets/app.ico`（与 Tkinter 版 `tray.LocateIcon` 一致：
//! 有 `app.ico` 用 `app.ico`，否则回退到内嵌的同一份图标）；保证删掉资源文件也能正常显示。

use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, GetSystemMetrics, LoadIconW, LoadImageW, HICON, IDI_APPLICATION,
    IMAGE_ICON, LR_LOADFROMFILE, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON,
};

/// 原版多分辨率图标（16/32/48/64/128/256）。
pub const APP_ICO: &[u8] = include_bytes!("../../desktop/assets/app.ico");
/// 原版 28×28 福州大学校徽（由 `desktop/assets/fzu_emblem.png` 预解码为 RGBA）。
pub const EMBLEM_RGBA: &[u8] = include_bytes!("emblem_28.rgba");
pub const EMBLEM_SIZE: i32 = 28;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn icon_path(root: &Path) -> PathBuf {
    root.join("desktop").join("assets").join("app.ico")
}

/// 从内嵌的 ICO 中按目标尺寸挑选最接近的一帧，创建带缩放的 HICON。
fn icon_from_embedded(cx: i32, cy: i32) -> HICON {
    let data = APP_ICO;
    if data.len() < 6 {
        return null_mut();
    }
    let count = u16::from_le_bytes([data[4], data[5]]) as usize;
    let want = cx.max(cy);
    let mut best: Option<(i32, usize, usize)> = None;
    for i in 0..count {
        let off = 6 + i * 16;
        if off + 16 > data.len() {
            break;
        }
        let w = if data[off] == 0 { 256 } else { data[off] as i32 };
        let h = if data[off + 1] == 0 { 256 } else { data[off + 1] as i32 };
        let size = u32::from_le_bytes([
            data[off + 8],
            data[off + 9],
            data[off + 10],
            data[off + 11],
        ]) as usize;
        let image = u32::from_le_bytes([
            data[off + 12],
            data[off + 13],
            data[off + 14],
            data[off + 15],
        ]) as usize;
        if image + size > data.len() {
            continue;
        }
        let diff = (w.max(h) - want).abs();
        if best.map(|b| diff < b.0).unwrap_or(true) {
            best = Some((diff, image, size));
        }
    }
    if let Some((_, image, size)) = best {
        // dwVer=0x00030000（Vista+ 资源格式），fIcon=TRUE；PNG 帧由系统解码。
        let h = unsafe {
            CreateIconFromResourceEx(
                data[image..].as_ptr(),
                size as u32,
                1,
                0x0003_0000,
                cx,
                cy,
                0,
            )
        };
        if !h.is_null() {
            return h;
        }
    }
    unsafe { LoadIconW(null_mut(), IDI_APPLICATION) }
}

/// 按尺寸加载应用图标；优先项目资源文件，缺失/失败时退回内嵌 ICO。
pub fn load_icon(root: &Path, cx: i32, cy: i32) -> HICON {
    let path = icon_path(root);
    if path.is_file() {
        let w = wide(&path.to_string_lossy());
        let h = unsafe { LoadImageW(null_mut(), w.as_ptr(), IMAGE_ICON, cx, cy, LR_LOADFROMFILE) };
        if !h.is_null() {
            return h as HICON;
        }
    }
    icon_from_embedded(cx, cy)
}

/// 窗口大/小图标（标题栏、任务栏、Alt+Tab 使用）。
pub fn window_icons(root: &Path) -> (HICON, HICON) {
    let (bw, bh, sw, sh) = unsafe {
        let m = |idx: i32| GetSystemMetrics(idx).max(16);
        (m(SM_CXICON), m(SM_CYICON), m(SM_CXSMICON), m(SM_CYSMICON))
    };
    (load_icon(root, bw, bh), load_icon(root, sw, sh))
}

/// 托盘图标：与原版 `TrayIcon._icon_size` 一致，按窗口 DPI 的 SM_CXSMICON/CYSMICON 加载。
pub fn tray_icon(root: &Path, hwnd: HWND) -> HICON {
    let (cx, cy) = unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        let cx = GetSystemMetricsForDpi(SM_CXSMICON, dpi).max(16);
        let cy = GetSystemMetricsForDpi(SM_CYSMICON, dpi).max(16);
        (cx, cy)
    };
    load_icon(root, cx, cy)
}
