//! Win32 GDI 绘制辅助；坐标一律使用逻辑像素，内部按 DPI 缩放。
//! 字体与画刷缓存在单次绘制内复用，并在 `Gfx` 析构时统一释放。

use std::collections::HashMap;

use windows_sys::Win32::Foundation::{COLORREF, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;

use super::theme::Palette;

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub const DT_FLAGS_LEFT: u32 = DT_LEFT | DT_VCENTER | DT_SINGLELINE;
pub const DT_FLAGS_CENTER: u32 = DT_CENTER | DT_VCENTER | DT_SINGLELINE;
pub const DT_FLAGS_RIGHT: u32 = DT_RIGHT | DT_VCENTER | DT_SINGLELINE;
pub const DT_FLAGS_WRAP: u32 = DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL;
pub const DT_FLAGS_WRAP_TOP: u32 = DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX;
pub const DT_FLAGS_ELLIPSIS: u32 = DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX;

const FAM_UI: u8 = 0;
const FAM_MONO: u8 = 1;
const FAM_ICON: u8 = 2;

/// 原版 `_font(size)`：Tk 磅值 → 逻辑像素。
pub fn pt_px(pt: i32) -> i32 {
    ((pt as f64) * 4.0 / 3.0).round() as i32
}

pub struct Gfx {
    pub hdc: HDC,
    pub scale: f64,
    pub pal: Palette,
    fonts: HashMap<(i32, i32, u8), HFONT>,
    brushes: HashMap<COLORREF, HBRUSH>,
}

impl Gfx {
    pub fn new(hdc: HDC, scale: f64, pal: Palette) -> Self {
        Gfx {
            hdc,
            scale,
            pal,
            fonts: HashMap::new(),
            brushes: HashMap::new(),
        }
    }

    pub fn px(&self, v: i32) -> i32 {
        (v as f64 * self.scale).round() as i32
    }

    pub fn rect(&self, x: i32, y: i32, w: i32, h: i32) -> RECT {
        RECT {
            left: self.px(x),
            top: self.px(y),
            right: self.px(x + w),
            bottom: self.px(y + h),
        }
    }

    fn font(&mut self, size: i32, weight: i32, family: u8) -> HFONT {
        let height = -self.px(size.max(1));
        let key = (height, weight, family);
        if let Some(handle) = self.fonts.get(&key) {
            return *handle;
        }
        let face = wide(match family {
            FAM_MONO => "Consolas",
            FAM_ICON => "Segoe MDL2 Assets",
            _ => "Microsoft YaHei UI",
        });
        let handle = unsafe {
            CreateFontW(
                height,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                (DEFAULT_PITCH | FF_DONTCARE) as u32,
                face.as_ptr(),
            )
        };
        self.fonts.insert(key, handle);
        handle
    }

    fn brush(&mut self, color: COLORREF) -> HBRUSH {
        if let Some(handle) = self.brushes.get(&color) {
            return *handle;
        }
        let handle = unsafe { CreateSolidBrush(color) };
        self.brushes.insert(color, handle);
        handle
    }

    pub fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, color: COLORREF) {
        if w <= 0 || h <= 0 {
            return;
        }
        let rc = self.rect(x, y, w, h);
        let brush = self.brush(color);
        unsafe {
            FillRect(self.hdc, &rc, brush);
        }
    }

    pub fn fill_px(&mut self, rc: RECT, color: COLORREF) {
        let brush = self.brush(color);
        unsafe {
            FillRect(self.hdc, &rc, brush);
        }
    }

    /// 圆角矩形；fill / border 为 None 表示不填充 / 不描边。
    #[allow(clippy::too_many_arguments)]
    pub fn round(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        radius: i32,
        fill: Option<COLORREF>,
        border: Option<COLORREF>,
    ) {
        if w <= 0 || h <= 0 {
            return;
        }
        let rc = self.rect(x, y, w, h);
        let fill_brush = match fill {
            Some(c) => self.brush(c),
            None => unsafe { GetStockObject(NULL_BRUSH) as HBRUSH },
        };
        unsafe {
            let pen = match border {
                Some(c) => CreatePen(PS_SOLID, 1, c),
                None => GetStockObject(NULL_PEN) as HPEN,
            };
            let old_brush = SelectObject(self.hdc, fill_brush);
            let old_pen = SelectObject(self.hdc, pen);
            let d = self.px(radius * 2);
            RoundRect(self.hdc, rc.left, rc.top, rc.right, rc.bottom, d, d);
            SelectObject(self.hdc, old_brush);
            SelectObject(self.hdc, old_pen);
            if border.is_some() {
                DeleteObject(pen);
            }
        }
    }

    /// 绘制 RGBA 图像（如校徽），与给定背景色做 alpha 合成后双线性缩放。
    #[allow(clippy::too_many_arguments)]
    pub fn draw_rgba(
        &mut self,
        rgba: &[u8],
        iw: i32,
        ih: i32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        bg: COLORREF,
    ) {
        if iw <= 0 || ih <= 0 || w <= 0 || h <= 0 || rgba.len() < (iw * ih * 4) as usize {
            return;
        }
        let bg_r = (bg & 0xff) as u32;
        let bg_g = ((bg >> 8) & 0xff) as u32;
        let bg_b = ((bg >> 16) & 0xff) as u32;
        let mut bits = Vec::with_capacity((iw * ih * 4) as usize);
        for px in rgba.chunks_exact(4) {
            let a = px[3] as u32;
            let inv = 255 - a;
            let r = (px[0] as u32 * a + bg_r * inv + 127) / 255;
            let g = (px[1] as u32 * a + bg_g * inv + 127) / 255;
            let b = (px[2] as u32 * a + bg_b * inv + 127) / 255;
            bits.extend_from_slice(&[b as u8, g as u8, r as u8, 0]);
        }
        let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = iw;
        bmi.bmiHeader.biHeight = -ih;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;
        let rc = self.rect(x, y, w, h);
        unsafe {
            let old = SetStretchBltMode(self.hdc, HALFTONE as i32);
            SetBrushOrgEx(self.hdc, 0, 0, std::ptr::null_mut());
            StretchDIBits(
                self.hdc,
                rc.left,
                rc.top,
                rc.right - rc.left,
                rc.bottom - rc.top,
                0,
                0,
                iw,
                ih,
                bits.as_ptr() as *const _,
                &bmi,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            SetStretchBltMode(self.hdc, old);
        }
    }

    /// 圆角卡片：表面色 + 细边框（原版 RoundedCard）。
    pub fn card(&mut self, x: i32, y: i32, w: i32, h: i32, radius: i32) {
        let pal = self.pal;
        self.round(x, y, w, h, radius, Some(pal.surface), Some(pal.line));
    }

    pub fn line(&mut self, x1: i32, y1: i32, x2: i32, y2: i32, color: COLORREF) {
        unsafe {
            let pen = CreatePen(PS_SOLID, 1, color);
            let old = SelectObject(self.hdc, pen);
            MoveToEx(self.hdc, self.px(x1), self.px(y1), std::ptr::null_mut());
            LineTo(self.hdc, self.px(x2), self.px(y2));
            SelectObject(self.hdc, old);
            DeleteObject(pen);
        }
    }

    pub fn save(&self) -> i32 {
        unsafe { SaveDC(self.hdc) }
    }

    pub fn restore(&self, saved: i32) {
        unsafe {
            RestoreDC(self.hdc, saved);
        }
    }

    /// 设置裁剪区（逻辑坐标）。
    pub fn clip(&self, x: i32, y: i32, w: i32, h: i32) {
        let rc = self.rect(x, y, w, h);
        unsafe {
            IntersectClipRect(self.hdc, rc.left, rc.top, rc.right, rc.bottom);
        }
    }

    fn draw_text_raw(
        &mut self,
        text: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        size: i32,
        weight: i32,
        color: COLORREF,
        flags: u32,
        family: u8,
    ) {
        if text.is_empty() || w <= 0 || h <= 0 {
            return;
        }
        let font = self.font(size, weight, family);
        let mut buf = wide(text);
        let count = (buf.len() - 1) as i32;
        let mut rc = self.rect(x, y, w, h);
        unsafe {
            let old = SelectObject(self.hdc, font);
            SetTextColor(self.hdc, color);
            SetBkMode(self.hdc, TRANSPARENT as i32);
            DrawTextW(self.hdc, buf.as_mut_ptr(), count, &mut rc, flags);
            SelectObject(self.hdc, old);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text(
        &mut self,
        text: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        size: i32,
        weight: i32,
        color: COLORREF,
        flags: u32,
    ) {
        self.draw_text_raw(text, x, y, w, h, size, weight, color, flags, FAM_UI);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn mono_text(
        &mut self,
        text: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        size: i32,
        weight: i32,
        color: COLORREF,
        flags: u32,
    ) {
        self.draw_text_raw(text, x, y, w, h, size, weight, color, flags, FAM_MONO);
    }

    /// Segoe MDL2 Assets 图标（侧栏导航）。
    #[allow(clippy::too_many_arguments)]
    pub fn glyph(
        &mut self,
        text: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        size: i32,
        color: COLORREF,
        flags: u32,
    ) {
        self.draw_text_raw(text, x, y, w, h, size, 400, color, flags, FAM_ICON);
    }

    /// 文本宽度（逻辑像素），用于按钮自适应。
    pub fn measure(&mut self, text: &str, size: i32, weight: i32) -> i32 {
        let font = self.font(size, weight, FAM_UI);
        let buf = wide(text);
        let mut sz = SIZE { cx: 0, cy: 0 };
        unsafe {
            let old = SelectObject(self.hdc, font);
            GetTextExtentPoint32W(self.hdc, buf.as_ptr(), (buf.len() - 1) as i32, &mut sz);
            SelectObject(self.hdc, old);
        }
        ((sz.cx as f64) / self.scale).ceil() as i32
    }

    /// 返回每个字符边界相对文本起点的 x 偏移（逻辑像素），长度 = 字符数 + 1。
    /// 用于光标定位、点击命中与选区绘制；`mono` 为 true 时使用等宽字体（YAML 编辑器）。
    pub fn char_positions(&mut self, text: &str, size: i32, weight: i32, mono: bool) -> Vec<i32> {
        let chars: Vec<char> = text.chars().collect();
        let mut out = Vec::with_capacity(chars.len() + 1);
        out.push(0);
        if chars.is_empty() {
            return out;
        }
        let family = if mono { FAM_MONO } else { FAM_UI };
        let font = self.font(size, weight, family);
        let mut acc: i32 = 0;
        unsafe {
            let old = SelectObject(self.hdc, font);
            for ch in chars {
                let mut buf = [0u16; 2];
                let encoded = ch.encode_utf16(&mut buf);
                let mut sz = SIZE { cx: 0, cy: 0 };
                GetTextExtentPoint32W(self.hdc, encoded.as_ptr(), encoded.len() as i32, &mut sz);
                acc += sz.cx;
                out.push(((acc as f64) / self.scale).round() as i32);
            }
            SelectObject(self.hdc, old);
        }
        out
    }

    /// 测量文本在指定宽度下的折行高度（逻辑像素）。
    pub fn measure_wrapped(&mut self, text: &str, width: i32, size: i32, weight: i32) -> i32 {
        if text.is_empty() || width <= 0 {
            return 0;
        }
        let font = self.font(size, weight, FAM_UI);
        let mut buf = wide(text);
        let count = (buf.len() - 1) as i32;
        let mut rc = self.rect(0, 0, width, 0);
        unsafe {
            let old = SelectObject(self.hdc, font);
            DrawTextW(
                self.hdc,
                buf.as_mut_ptr(),
                count,
                &mut rc,
                DT_CALCRECT | DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX,
            );
            SelectObject(self.hdc, old);
            let h = rc.bottom - rc.top;
            ((h as f64) / self.scale).ceil() as i32
        }
    }
}

impl Drop for Gfx {
    fn drop(&mut self) {
        unsafe {
            for handle in self.fonts.values() {
                DeleteObject(*handle);
            }
            for handle in self.brushes.values() {
                DeleteObject(*handle);
            }
        }
    }
}
