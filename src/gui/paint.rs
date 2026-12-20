//! 页面绘制：严格按原 `desktop/desktop_app.py` 的 Tk 布局、字号（磅→像素）与配色还原。

use windows_sys::Win32::Foundation::COLORREF;
use windows_sys::Win32::Graphics::Gdi::{
    DT_CENTER, DT_EDITCONTROL, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE,
    DT_VCENTER, DT_WORDBREAK,
};

use chrono::Datelike;

use super::app::{
    notify_label, Action, DateCol, Field, GuiApp, LocCol, Page, Picker, RawMetrics, Rect,
    TimeField, VacCol, CONFIG_LABEL_WIDTH, CONTENT_PAD_X, CONTENT_PAD_Y, DESKTOP_VERSION,
    FMAA_TIMING_IDLE, HEADER_H, REPO_URL, SIDEBAR_W, STATUS_H,
};
use super::gfx::{pt_px, Gfx};
use super::theme::Palette;

const DT_SINGLE_LEFT: u32 = DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX;
const DT_FIELD_TEXT: u32 = DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX;
const DT_WRAP: u32 = DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX;
const DT_CENTER_SINGLE: u32 = DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX;
const DT_RIGHT_SINGLE: u32 = DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX;

const NORMAL: i32 = 400;
const BOLD: i32 = 700;

fn fp(pt: i32) -> i32 {
    pt_px(pt)
}

const TIME_PICKER_H: i32 = 152;

fn time_picker_height() -> i32 {
    TIME_PICKER_H
}

fn month_first(year: i32, month: u32) -> Option<chrono::NaiveDate> {
    chrono::NaiveDate::from_ymd_opt(year, month, 1)
}

fn date_rows(year: i32, month: u32) -> i32 {
    let Some(first) = month_first(year, month) else {
        return 6;
    };
    let offset = first.weekday().num_days_from_monday() as i32;
    let mut days = 0i32;
    let mut d = 1u32;
    while chrono::NaiveDate::from_ymd_opt(year, month, d).is_some() {
        days += 1;
        d += 1;
    }
    ((offset + days + 6) / 7).max(4)
}

fn date_picker_height(year: i32, month: u32) -> i32 {
    56 + date_rows(year, month) * 20
}

fn holiday_picker_height(count: usize) -> i32 {
    82 + count as i32 * 30
}

fn color_by_key(pal: &Palette, key: &str) -> COLORREF {
    match key {
        "ok_soft" => pal.ok_soft,
        "ok" => pal.ok,
        "warn_soft" => pal.warn_soft,
        "warn" => pal.warn,
        "err_soft" => pal.err_soft,
        "err" => pal.err,
        "accent_soft" => pal.accent_soft,
        "accent" => pal.accent,
        "surface2" => pal.surface2,
        "surface" => pal.surface,
        "fg3" => pal.fg3,
        "fg2" => pal.fg2,
        "line" => pal.line,
        _ => pal.fg,
    }
}

struct Pen<'a> {
    g: &'a mut Gfx,
    ox: i32,
    oy: i32,
    clip: (i32, i32, i32, i32),
}

impl<'a> Pen<'a> {
    fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, color: COLORREF) {
        self.g.fill(x + self.ox, y + self.oy, w, h, color);
    }
    fn round(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        radius: i32,
        fill: Option<COLORREF>,
        border: Option<COLORREF>,
    ) {
        self.g.round(x + self.ox, y + self.oy, w, h, radius, fill, border);
    }
    fn line(&mut self, x1: i32, y1: i32, x2: i32, y2: i32, color: COLORREF) {
        self.g
            .line(x1 + self.ox, y1 + self.oy, x2 + self.ox, y2 + self.oy, color);
    }
    #[allow(clippy::too_many_arguments)]
    fn rgba(
        &mut self,
        data: &[u8],
        iw: i32,
        ih: i32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        bg: COLORREF,
    ) {
        self.g
            .draw_rgba(data, iw, ih, x + self.ox, y + self.oy, w, h, bg);
    }
    #[allow(clippy::too_many_arguments)]
    fn text(
        &mut self,
        s: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        size: i32,
        weight: i32,
        color: COLORREF,
        flags: u32,
    ) {
        self.g
            .text(s, x + self.ox, y + self.oy, w, h, size, weight, color, flags);
    }
    #[allow(clippy::too_many_arguments)]
    fn mono(
        &mut self,
        s: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        size: i32,
        weight: i32,
        color: COLORREF,
        flags: u32,
    ) {
        self.g
            .mono_text(s, x + self.ox, y + self.oy, w, h, size, weight, color, flags);
    }
    #[allow(clippy::too_many_arguments)]
    fn glyph(&mut self, s: &str, x: i32, y: i32, w: i32, h: i32, size: i32, color: COLORREF, flags: u32) {
        self.g
            .glyph(s, x + self.ox, y + self.oy, w, h, size, color, flags);
    }
    fn measure(&mut self, s: &str, size: i32, weight: i32) -> i32 {
        self.g.measure(s, size, weight)
    }
    fn wrap_h(&mut self, s: &str, w: i32, size: i32, weight: i32) -> i32 {
        self.g.measure_wrapped(s, w, size, weight)
    }
    fn sub<'b>(&'b mut self, ox: i32, oy: i32, clip: (i32, i32, i32, i32)) -> Pen<'b> {
        Pen {
            g: &mut *self.g,
            ox: self.ox + ox,
            oy: self.oy + oy,
            clip,
        }
    }
}

pub fn paint_all(app: &mut GuiApp, g: &mut Gfx, lw: i32, lh: i32) {
    let pal = app.palette();
    g.fill(0, 0, lw, lh, pal.bg);
    let mut pen = Pen {
        g,
        ox: 0,
        oy: 0,
        clip: (0, 0, lw, lh),
    };
    app.paint_shell(&mut pen, lw, lh);
}

impl GuiApp {
    // ------------------------------------------------------------------ 命中
    fn hit(&mut self, p: &Pen, x: i32, y: i32, w: i32, h: i32, action: Action) {
        let sx = x + p.ox;
        let sy = y + p.oy;
        let (cx, cy, cw, ch) = p.clip;
        let x1 = sx.max(cx);
        let y1 = sy.max(cy);
        let x2 = (sx + w).min(cx + cw);
        let y2 = (sy + h).min(cy + ch);
        if x2 > x1 && y2 > y1 {
            self.hits.push(super::app::Hit {
                rect: Rect::new(x1, y1, x2 - x1, y2 - y1),
                action,
            });
        }
    }

    // ------------------------------------------------------------------ 控件
    fn btn_w(&mut self, p: &mut Pen, label: &str, primary: bool) -> i32 {
        let weight = if primary { BOLD } else { NORMAL };
        p.measure(label, fp(9), weight) + 24
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_button(
        &mut self,
        p: &mut Pen,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        label: &str,
        primary: bool,
        enabled: bool,
        action: Action,
    ) {
        let pal = self.palette();
        let (bg, border, fg) = if !enabled {
            (pal.surface2, pal.line, pal.fg3)
        } else if primary {
            (pal.accent, pal.accent, pal.accent_fg)
        } else {
            (pal.surface, pal.line, pal.fg)
        };
        p.round(x, y, w, h, 5, Some(bg), Some(border));
        let weight = if primary { BOLD } else { NORMAL };
        p.text(label, x, y, w, h, fp(9), weight, fg, DT_CENTER_SINGLE);
        if enabled {
            self.hit(p, x, y, w, h, action);
        }
    }

    fn link_w(&mut self, p: &mut Pen, label: &str) -> i32 {
        p.measure(label, fp(9), NORMAL) + 10
    }

    fn draw_link(&mut self, p: &mut Pen, x: i32, y: i32, label: &str, enabled: bool, action: Action) -> i32 {
        let pal = self.palette();
        let color = if enabled { pal.accent } else { pal.fg3 };
        let w = p.measure(label, fp(9), NORMAL) + 10;
        p.text(label, x + 2, y, w, 22, fp(9), NORMAL, color, DT_SINGLE_LEFT);
        if enabled {
            self.hit(p, x, y, w, 22, action);
        }
        w
    }

    fn draw_check(
        &mut self,
        p: &mut Pen,
        x: i32,
        y: i32,
        label: &str,
        checked: bool,
        enabled: bool,
        action: Action,
    ) -> i32 {
        let pal = self.palette();
        let (box_fill, border) = if checked && enabled {
            (pal.accent, pal.accent)
        } else if checked {
            (pal.fg3, pal.fg3)
        } else {
            (pal.input, pal.line)
        };
        p.round(x, y + 2, 14, 14, 3, Some(box_fill), Some(border));
        if checked {
            let mark = if enabled { pal.accent_fg } else { pal.surface };
            p.text("✓", x + 1, y + 1, 12, 14, fp(8), BOLD, mark, DT_CENTER_SINGLE);
        }
        let color = if enabled { pal.fg } else { pal.fg3 };
        let lw = p.measure(label, fp(9), NORMAL);
        p.text(label, x + 20, y, lw + 6, 18, fp(9), NORMAL, color, DT_SINGLE_LEFT);
        let total = 20 + lw + 2;
        if enabled {
            self.hit(p, x - 2, y, total + 4, 18, action);
        }
        total
    }

    fn draw_radio(
        &mut self,
        p: &mut Pen,
        x: i32,
        y: i32,
        label: &str,
        selected: bool,
        enabled: bool,
        action: Action,
    ) -> i32 {
        let pal = self.palette();
        let border = if selected && enabled {
            pal.accent
        } else if enabled {
            pal.line
        } else {
            pal.line2
        };
        p.round(x, y + 2, 14, 14, 7, Some(pal.input), Some(border));
        if selected {
            let dot = if enabled { pal.accent } else { pal.fg3 };
            p.round(x + 4, y + 6, 6, 6, 3, Some(dot), None);
        }
        let color = if enabled { pal.fg } else { pal.fg3 };
        let lw = p.measure(label, fp(9), NORMAL);
        p.text(label, x + 20, y, lw + 6, 18, fp(9), NORMAL, color, DT_SINGLE_LEFT);
        let total = 20 + lw + 2;
        if enabled {
            self.hit(p, x - 2, y, total + 4, 18, action);
        }
        total
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_field_rect(
        &mut self,
        p: &mut Pen,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        field: Field,
        enabled: bool,
        force_focus: bool,
    ) {
        let pal = self.palette();
        let sms_field = matches!(field, Field::SmsPhone | Field::SmsCode);
        let focused = force_focus
            || (self.focus == Some(field)
                && enabled
                && if self.sms.is_some() { sms_field } else { field != Field::Raw || self.sms.is_none() });
        let bg = if enabled { pal.input } else { pal.surface2 };
        let border = if focused { pal.accent } else { pal.line };
        p.round(x, y, w, h, 4, Some(bg), Some(border));
        let text = self.field_text(field).unwrap_or("").to_string();
        let display: String = if field.secret() {
            "•".repeat(text.chars().count())
        } else {
            text.clone()
        };
        let color = if enabled { pal.fg } else { pal.fg3 };
        let size = fp(9);
        let chars: Vec<char> = display.chars().collect();
        let len = chars.len();
        let offsets = p.g.char_positions(&display, size, NORMAL, false);
        let iw = (w - 12).max(1);
        let is_real_focus = self.focus == Some(field)
            && enabled
            && if self.sms.is_some() { sms_field } else { true };
        let mut scroll = 0i32;
        if is_real_focus {
            let caret = self.caret.min(len);
            let caret_x = offsets.get(caret).copied().unwrap_or(0);
            let mut s = self.field_scroll;
            if caret_x - s > iw - 2 {
                s = caret_x - (iw - 2);
            }
            if caret_x - s < 0 {
                s = caret_x;
            }
            s = s.max(0);
            self.field_scroll = s;
            scroll = s;
        }
        self.field_metrics.push((
            field,
            Rect::new(x + p.ox, y + p.oy, w, h),
            offsets.clone(),
        ));
        let sel = if is_real_focus {
            self.selection_range(field)
        } else {
            None
        };
        if is_real_focus && (sel.is_some() || scroll > 0) {
            let saved = p.g.save();
            p.g.clip(x + p.ox + 6, y + p.oy + 2, iw, h - 4);
            if let Some((a, b)) = sel {
                let x1 = (x + 6 + offsets[a.min(len)] - scroll).max(x + 6);
                let x2 = (x + 6 + offsets[b.min(len)] - scroll).min(x + w - 6);
                if x2 > x1 {
                    p.fill(x1, y + 3, x2 - x1, h - 6, pal.accent_soft);
                }
            }
            p.text(
                &display,
                x + 6 - scroll,
                y + 2,
                iw + scroll,
                h - 4,
                size,
                NORMAL,
                color,
                DT_FIELD_TEXT,
            );
            p.g.restore(saved);
        } else {
            p.text(&display, x + 6, y + 2, iw, h - 4, size, NORMAL, color, DT_FIELD_TEXT);
        }
        if focused {
            let caret = self.caret.min(len);
            let cx = (x + 6 + offsets.get(caret).copied().unwrap_or(0) - scroll)
                .clamp(x + 6, x + w - 6);
            p.fill(cx, y + 4, 1, h - 8, pal.fg);
        }
        if enabled {
            self.hit(p, x, y, w, h, Action::Focus(field));
        }
    }

    fn draw_field(&mut self, p: &mut Pen, x: i32, y: i32, w: i32, h: i32, field: Field) {
        let enabled = self.field_enabled(field);
        self.draw_field_rect(p, x, y, w, h, field, enabled, false);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_combo(
        &mut self,
        p: &mut Pen,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        label: &str,
        enabled: bool,
        action: Action,
    ) {
        let pal = self.palette();
        let (bg, border, fg, arrow_bg, arrow_fg) = if enabled {
            (pal.input, pal.line, pal.fg, pal.accent_soft, pal.accent)
        } else {
            (pal.surface2, pal.line2, pal.fg3, pal.surface2, pal.fg3)
        };
        p.round(x, y, w, h, 4, Some(bg), Some(border));
        let aw = 24;
        p.round(x + w - aw - 2, y + 2, aw, h - 4, 3, Some(arrow_bg), None);
        p.text(label, x + 8, y + 2, w - aw - 12, h - 4, fp(9), NORMAL, fg, DT_FIELD_TEXT);
        p.text("▾", x + w - aw - 2, y + 2, aw, h - 4, fp(9), BOLD, arrow_fg, DT_CENTER_SINGLE);
        if enabled {
            self.hit(p, x, y, w, h, action);
        }
        self.combo_anchors
            .push((action, Rect::new(x + p.ox, y + p.oy, w, h)));
    }

    #[allow(dead_code)]
    fn draw_label(&mut self, p: &mut Pen, text: &str, x: i32, y: i32, w: i32, h: i32, size_pt: i32, weight: i32, color: COLORREF) {
        p.text(text, x, y, w, h, fp(size_pt), weight, color, DT_SINGLE_LEFT);
    }

    fn draw_hint(&mut self, p: &mut Pen, text: &str, x: i32, y: i32, w: i32, size_pt: i32, color: COLORREF) -> i32 {
        let h = p.wrap_h(text, w, fp(size_pt), NORMAL).max(fp(size_pt) + 4);
        p.text(text, x, y, w, h, fp(size_pt), NORMAL, color, DT_WRAP);
        h
    }

    fn draw_card(&mut self, p: &mut Pen, x: i32, y: i32, w: i32, h: i32) {
        let pal = self.palette();
        p.round(x, y, w, h, 7, Some(pal.surface), Some(pal.line));
    }

    // ------------------------------------------------------------------ 内联选择器
    fn draw_time_picker(&mut self, p: &mut Pen, x: i32, y: i32, w: i32) -> i32 {
        let pal = self.palette();
        let (hour_sel, minute_sel) = match self.picker {
            Some(Picker::Time { hour, minute, .. }) => (hour, minute),
            _ => (21, 35),
        };
        let h = TIME_PICKER_H;
        p.round(x, y, w, h, 5, Some(pal.surface), Some(pal.line));
        let px = x + 8;
        let inner_w = w - 16;
        let gap = 8;
        let hour_w = ((inner_w - gap) * 3 / 8).max(60);
        let min_x = px + hour_w + gap;
        let min_w = (inner_w - gap - hour_w).max(80);
        p.text("小时", px, y + 8, hour_w, 16, fp(8), BOLD, pal.fg2, DT_SINGLE_LEFT);
        p.text("分钟", min_x, y + 8, min_w, 16, fp(8), BOLD, pal.fg2, DT_SINGLE_LEFT);
        let gy = y + 26;
        let cell_h = 18;
        let cell_gap = 2;
        let hcw = ((hour_w - 5 * cell_gap) / 6).max(16);
        for val in 0u8..24 {
            let r = (val / 6) as i32;
            let c = (val % 6) as i32;
            let bx = px + c * (hcw + cell_gap);
            let by = gy + r * (cell_h + cell_gap);
            let selected = val == hour_sel;
            if selected {
                p.round(bx, by, hcw, cell_h, 3, Some(pal.accent_soft), None);
            }
            let label = format!("{}{:02}", if selected { "●" } else { "○" }, val);
            let color = if selected { pal.accent } else { pal.fg3 };
            p.text(
                &label,
                bx,
                by,
                hcw,
                cell_h,
                fp(7),
                if selected { BOLD } else { NORMAL },
                color,
                DT_CENTER_SINGLE,
            );
            self.hit(p, bx, by, hcw, cell_h, Action::PickTimeHour(val));
        }
        let mcw = ((min_w - 9 * cell_gap) / 10).max(16);
        for val in 0u8..60 {
            let r = (val / 10) as i32;
            let c = (val % 10) as i32;
            let bx = min_x + c * (mcw + cell_gap);
            let by = gy + r * (cell_h + cell_gap);
            let selected = val == minute_sel;
            if selected {
                p.round(bx, by, mcw, cell_h, 3, Some(pal.accent_soft), None);
            }
            let label = format!("{}{:02}", if selected { "●" } else { "○" }, val);
            let color = if selected { pal.accent } else { pal.fg3 };
            p.text(
                &label,
                bx,
                by,
                mcw,
                cell_h,
                fp(7),
                if selected { BOLD } else { NORMAL },
                color,
                DT_CENTER_SINGLE,
            );
            self.hit(p, bx, by, mcw, cell_h, Action::PickTimeMinute(val));
        }
        h
    }

    fn draw_date_picker(
        &mut self,
        p: &mut Pen,
        x: i32,
        y: i32,
        w: i32,
        year: i32,
        month: u32,
    ) -> i32 {
        let pal = self.palette();
        let rows = date_rows(year, month);
        let h = 56 + rows * 20;
        p.round(x, y, w, h, 4, Some(pal.surface), Some(pal.line));
        let px = x + 8;
        let inner_w = w - 16;
        let title = format!("{year} 年 {month:02} 月");
        p.text(&title, px, y + 8, inner_w - 44, 20, fp(8), BOLD, pal.fg, DT_SINGLE_LEFT);
        let prev_x = x + w - 8 - 38;
        let next_x = x + w - 8 - 18;
        p.round(prev_x, y + 8, 18, 18, 3, Some(pal.surface2), None);
        p.text("‹", prev_x, y + 8, 18, 18, fp(8), NORMAL, pal.accent, DT_CENTER_SINGLE);
        self.hit(p, prev_x, y + 8, 18, 18, Action::DateShift(-1));
        p.round(next_x, y + 8, 18, 18, 3, Some(pal.surface2), None);
        p.text("›", next_x, y + 8, 18, 18, fp(8), NORMAL, pal.accent, DT_CENTER_SINGLE);
        self.hit(p, next_x, y + 8, 18, 18, Action::DateShift(1));
        let cell_w = inner_w / 7;
        let wy = y + 32;
        let names = ["一", "二", "三", "四", "五", "六", "日"];
        for (i, n) in names.iter().enumerate() {
            p.text(n, px + i as i32 * cell_w, wy, cell_w, 14, fp(7), NORMAL, pal.fg3, DT_CENTER_SINGLE);
        }
        let Some(first) = month_first(year, month) else {
            return h;
        };
        let offset = first.weekday().num_days_from_monday() as i64;
        let start = first - chrono::Duration::days(offset);
        let today = chrono::Local::now().date_naive();
        let gy = y + 48;
        for idx in 0..rows * 7 {
            let date = start + chrono::Duration::days(idx as i64);
            if date.month() != month {
                continue;
            }
            let r = idx / 7;
            let c = idx % 7;
            let cx = px + c * cell_w;
            let cy = gy + r * 20;
            let selected = date == today;
            if selected {
                p.round(cx, cy, cell_w, 20, 3, Some(pal.accent), None);
            }
            let color = if selected { pal.accent_fg } else { pal.fg };
            p.text(
                &date.day().to_string(),
                cx,
                cy,
                cell_w,
                20,
                fp(7),
                if selected { BOLD } else { NORMAL },
                color,
                DT_CENTER_SINGLE,
            );
            self.hit(p, cx, cy, cell_w, 20, Action::DateChoose(date.day() as i32));
        }
        h
    }

    fn draw_holiday_picker(
        &mut self,
        p: &mut Pen,
        x: i32,
        y: i32,
        w: i32,
        title: &str,
        holidays: &[(String, String, String)],
        selected: &[bool],
    ) -> i32 {
        let pal = self.palette();
        let h = holiday_picker_height(holidays.len());
        p.round(x, y, w, h, 4, Some(pal.surface2), Some(pal.line));
        let px = x + 10;
        let pw = w - 20;
        p.text(title, px, y + 10, pw, 18, fp(9), BOLD, pal.fg, DT_SINGLE_LEFT);
        p.text("点击圆点选择，可添加多个假期", px, y + 28, pw, 16, fp(7), NORMAL, pal.fg2, DT_SINGLE_LEFT);
        let mut ry = y + 44;
        for (i, ((name, start, end), sel)) in holidays.iter().zip(selected.iter()).enumerate() {
            p.round(px, ry, pw, 26, 2, Some(pal.surface), Some(pal.line));
            let mark = if *sel { "●" } else { "○" };
            let mcolor = if *sel { pal.accent } else { pal.fg3 };
            p.text(mark, px + 4, ry, 18, 26, fp(10), NORMAL, mcolor, DT_CENTER_SINGLE);
            self.hit(p, px + 2, ry, 22, 26, Action::HolidayToggle(i));
            let text = format!("{name}  {start} 至 {end}");
            p.text(&text, px + 26, ry, pw - 32, 26, fp(8), NORMAL, pal.fg, DT_SINGLE_LEFT);
            ry += 30;
        }
        let ay = ry + 6;
        let src = "查看原文";
        let sw = p.measure(src, fp(7), NORMAL) + 8;
        p.text(src, px, ay + 2, sw, 18, fp(7), NORMAL, pal.accent, DT_SINGLE_LEFT);
        self.hit(p, px, ay, sw, 22, Action::HolidayOpenSource);
        let add = "添加所选";
        let aw = p.measure(add, fp(7), BOLD) + 16;
        let ax = x + w - 10 - aw;
        p.round(ax, ay, aw, 22, 4, Some(pal.accent), None);
        p.text(add, ax, ay, aw, 22, fp(7), BOLD, pal.accent_fg, DT_CENTER_SINGLE);
        self.hit(p, ax, ay, aw, 22, Action::HolidayAdd);
        let canc = "收起";
        let cw = p.measure(canc, fp(7), NORMAL) + 16;
        let cx = ax - 5 - cw;
        p.round(cx, ay, cw, 22, 4, Some(pal.surface), Some(pal.line));
        p.text(canc, cx, ay, cw, 22, fp(7), NORMAL, pal.fg2, DT_CENTER_SINGLE);
        self.hit(p, cx, ay, cw, 22, Action::HolidayCancel);
        h
    }

    // ------------------------------------------------------------------ 外壳
    fn paint_shell(&mut self, p: &mut Pen, lw: i32, lh: i32) {
        let pal = self.palette();
        // 侧栏
        p.fill(0, 0, SIDEBAR_W, lh, pal.sidebar);
        p.fill(SIDEBAR_W - 1, 0, 1, lh, pal.line);
        // 状态栏
        let sy = lh - STATUS_H;
        p.fill(0, sy, lw, STATUS_H, pal.surface);
        p.fill(0, sy, lw, 1, pal.line);
        p.text(&self.status, SIDEBAR_W + 12, sy + 3, lw - SIDEBAR_W - 24, STATUS_H - 6, fp(8), NORMAL, pal.fg2, DT_FIELD_TEXT);

        self.paint_sidebar(p, lh);

        // 内容区
        let cx = SIDEBAR_W + CONTENT_PAD_X;
        let cw = lw - cx - CONTENT_PAD_X;
        p.text(self.page.title(), cx, CONTENT_PAD_Y, cw, 32, fp(16), BOLD, pal.fg, DT_SINGLE_LEFT);
        let page_rect = Rect::new(cx, CONTENT_PAD_Y + 30 + 10, cw, lh - (CONTENT_PAD_Y + 40) - STATUS_H);
        match self.page {
            Page::Overview => self.paint_overview(p, page_rect),
            Page::Config => self.paint_config(p, page_rect),
            Page::Fmaa => self.paint_fmaa(p, page_rect),
            Page::Logs => self.paint_logs(p, page_rect),
            Page::About => self.paint_about(p, page_rect),
        }
        // Toast
        if let Some((text, level, _)) = self.toast.clone() {
            let color = match level {
                super::app::Level::Ok => pal.ok,
                super::app::Level::Warn => pal.warn,
                super::app::Level::Error => pal.err,
                super::app::Level::Info => pal.accent,
            };
            let tw = p.measure(&text, fp(9), NORMAL) + 28;
            let th = 32;
            let tx = (lw - 16 - tw).max(SIDEBAR_W + 8);
            let ty = lh - STATUS_H - th - 10;
            p.round(tx, ty, tw, th, 7, Some(pal.surface), Some(color));
            p.text(&text, tx + 12, ty, tw - 24, th, fp(9), NORMAL, pal.fg, DT_SINGLE_LEFT);
        }
        // 短信验证弹窗
        if self.sms.is_some() {
            self.paint_sms_modal(p, lw, lh);
        }
        // 自绘下拉菜单（最顶层）
        if self.dropdown.is_some() {
            self.paint_dropdown(p, lw, lh);
        }
    }

    fn paint_dropdown(&mut self, p: &mut Pen, lw: i32, lh: i32) {
        let Some(menu) = self.dropdown.clone() else {
            return;
        };
        let pal = self.palette();
        let item_h = 28;
        let pad = 4;
        let n = menu.items.len() as i32;
        let h = n * item_h + pad * 2;
        let mut w = menu.anchor.w.max(120);
        for item in &menu.items {
            let tw = p.measure(item, fp(9), NORMAL) + 46;
            if tw > w {
                w = tw;
            }
        }
        w = w.min(lw - 16).max(80);
        let mut x = if menu.anchor.w > 0 {
            menu.anchor.x
        } else {
            SIDEBAR_W + CONTENT_PAD_X
        };
        let max_x = lw - 8 - w;
        if x > max_x {
            x = max_x.max(8);
        }
        let mut y = if menu.anchor.h > 0 {
            menu.anchor.y + menu.anchor.h + 2
        } else {
            80
        };
        if y + h > lh - 8 {
            y = (menu.anchor.y - h - 2).max(8);
        }
        let rect = Rect::new(x, y, w, h);
        self.dropdown_rect = Some(rect);
        // 轻微阴影 + 面板
        p.round(x + 1, y + 2, w, h, 7, Some(pal.line), None);
        p.round(x, y, w, h, 7, Some(pal.surface), Some(pal.line));
        let hover = self.hover;
        for (i, item) in menu.items.iter().enumerate() {
            let iy = y + pad + i as i32 * item_h;
            let ix = x + 4;
            let iw = w - 8;
            let selected = menu.current == Some(i);
            let hovered = hover
                .map(|(mx, my)| mx >= ix && mx < ix + iw && my >= iy && my < iy + item_h)
                .unwrap_or(false);
            if selected {
                p.round(ix, iy, iw, item_h, 4, Some(pal.accent_soft), None);
            } else if hovered {
                p.round(ix, iy, iw, item_h, 4, Some(pal.surface2), None);
            }
            let color = if selected { pal.accent } else { pal.fg };
            let weight = if selected { BOLD } else { NORMAL };
            if selected {
                p.text("✓", ix + 6, iy, 18, item_h, fp(9), BOLD, pal.accent, DT_CENTER_SINGLE);
            }
            p.text(item, ix + 26, iy, iw - 32, item_h, fp(9), weight, color, DT_SINGLE_LEFT);
            self.hit(p, ix, iy, iw, item_h, Action::DropdownPick(i));
        }
    }

    fn paint_sidebar(&mut self, p: &mut Pen, lh: i32) {
        let pal = self.palette();
        // 品牌区：原版使用 desktop/assets/fzu_emblem.png（28×28 福州大学校徽）
        let bx = 11;
        let by = 12;
        p.rgba(
            super::icons::EMBLEM_RGBA,
            super::icons::EMBLEM_SIZE,
            super::icons::EMBLEM_SIZE,
            bx,
            by,
            28,
            28,
            pal.sidebar,
        );
        p.text("福大晚点名", bx + 28 + 7, by, 100, 28, fp(10), BOLD, pal.fg, DT_SINGLE_LEFT);

        // 导航
        let mut y = by + 28 + 13;
        let mouse = self.hover;
        for page in Page::ALL {
            let row = Rect::new(7, y, SIDEBAR_W - 14, 30);
            let selected = self.page == page;
            let hovered = !selected && mouse.map(|(mx, my)| row.contains(mx, my)).unwrap_or(false);
            let bg = if selected {
                pal.accent_soft
            } else if hovered {
                pal.surface2
            } else {
                pal.sidebar
            };
            if selected || hovered {
                p.round(7, y, SIDEBAR_W - 14, 30, 5, Some(bg), None);
            }
            // 左侧 3px 标记条
            if selected {
                p.fill(7, y, 3, 30, pal.accent);
            }
            let fg = if selected { pal.accent } else { pal.fg2 };
            p.glyph(page.nav_icon(), 18, y + 3, 20, 24, fp(11), fg, DT_CENTER_SINGLE);
            p.text(
                page.title(),
                40,
                y + 3,
                SIDEBAR_W - 48,
                24,
                fp(10),
                if selected { BOLD } else { NORMAL },
                fg,
                DT_SINGLE_LEFT,
            );
            self.hit(p, 7, y, SIDEBAR_W - 14, 30, Action::Nav(page));
            y += 34;
        }

        // 底部主题按钮与版本
        let bottom = lh - STATUS_H;
        let version_text = format!("项目 v{} · 桌面 v{}", self.project_version, DESKTOP_VERSION);
        let vy = bottom - 8 - 16;
        p.text(&version_text, 12, vy, SIDEBAR_W - 24, 16, fp(7), NORMAL, pal.fg3, DT_SINGLE_LEFT);
        let ty = vy - 1 - 22;
        let theme_label = if self.dark { "切换浅色" } else { "切换深色" };
        let hovered = mouse
            .map(|(mx, my)| mx >= 0 && mx < SIDEBAR_W && my >= ty && my < ty + 22)
            .unwrap_or(false);
        if hovered {
            p.round(4, ty, SIDEBAR_W - 8, 22, 4, Some(pal.surface2), None);
        }
        p.text(theme_label, 12, ty + 2, SIDEBAR_W - 20, 18, fp(8), NORMAL, pal.fg2, DT_SINGLE_LEFT);
        self.hit(p, 0, ty, SIDEBAR_W, 22, Action::Theme);
    }

    // ------------------------------------------------------------------ 概览
    fn paint_overview(&mut self, p: &mut Pen, r: Rect) {
        let pal = self.palette();
        let hero_h = 180;
        let (x, y, w) = (r.x, r.y, r.w);
        self.draw_card(p, x, y, w, hero_h);
        p.text("今日状态", x + 12, y + 12, 200, 22, fp(11), BOLD, pal.fg, DT_SINGLE_LEFT);
        let note = "北京时间";
        let nw = p.measure(note, fp(8), NORMAL);
        p.text(note, x + w - 12 - nw, y + 12, nw + 4, 22, fp(8), NORMAL, pal.fg3, DT_RIGHT_SINGLE);

        // 左侧时钟与日期
        p.text(&self.clock_text, x + 12, y + 56, 260, 54, fp(30), BOLD, pal.fg, DT_SINGLE_LEFT);
        p.text(&self.date_text, x + 12, y + 114, 320, 22, fp(9), NORMAL, pal.fg2, DT_SINGLE_LEFT);

        // 右侧徽标与主按钮
        let (badge_text, soft_key, color_key, _) = self.today_badge();
        let badge_bg = color_by_key(&pal, soft_key);
        let badge_fg = color_by_key(&pal, color_key);
        let bw = p.measure(&badge_text, fp(9), BOLD) + 24;
        let bh = 30;
        let bx = x + w - 12 - bw;
        let by = y + 58;
        p.round(bx, by, bw, bh, 4, Some(badge_bg), None);
        p.text(&badge_text, bx, by, bw, bh, fp(9), BOLD, badge_fg, DT_CENTER_SINGLE);

        let btn_label = "立即签到";
        let btn_w = p.measure(btn_label, fp(12), BOLD) + 32;
        let btn_h = 40;
        let btn_x = x + w - 12 - btn_w;
        let btn_y = by + bh + 12;
        self.draw_button(p, btn_x, btn_y, btn_w, btn_h, btn_label, true, true, Action::CheckinNow);
        // 主按钮使用 12pt 字号重绘文字
        p.round(btn_x, btn_y, btn_w, btn_h, 10, Some(pal.accent), None);
        p.text(btn_label, btn_x, btn_y, btn_w, btn_h, fp(12), BOLD, pal.accent_fg, DT_CENTER_SINGLE);

        // 2×2 统计卡
        let stats_y = y + hero_h + 14;
        let avail_h = r.h - hero_h - 14;
        if avail_h < 40 {
            return;
        }
        let gap = 7;
        let card_w = (w - gap) / 2;
        let card_h = (avail_h - gap) / 2;
        let titles = ["登录方式", "签到窗口", "计划时间", "结果推送"];
        let values = self.stat_values();
        for i in 0..4 {
            let col = (i % 2) as i32;
            let row = (i / 2) as i32;
            let cx = x + col * (card_w + gap);
            let cy = stats_y + row * (card_h + gap);
            self.draw_card(p, cx, cy, card_w, card_h);
            p.text(titles[i], cx + 12, cy + 12, card_w - 24, 22, fp(11), BOLD, pal.fg, DT_SINGLE_LEFT);
            let val_h = (card_h - 46).max(24);
            p.text(&values[i], cx + 12, cy + 40, card_w - 24, val_h, fp(12), BOLD, pal.fg, DT_WRAP);
        }
    }

    // ------------------------------------------------------------------ 配置页
    fn paint_config(&mut self, p: &mut Pen, r: Rect) {
        let pal = self.palette();
        let (px, py, pw, ph) = (r.x, r.y, r.w, r.h);
        // 工具栏
        let toolbar_h = 40;
        p.text(&self.config_state, px, py + 8, 260, 24, fp(9), NORMAL, pal.fg2, DT_SINGLE_LEFT);
        let mut bx = px + pw;
        let save_label = "保存配置";
        let bw = self.btn_w(p, save_label, true);
        bx -= bw;
        self.draw_button(p, bx, py + 4, bw, 28, save_label, true, true, Action::SaveConfig);
        let restore_label = "恢复备份";
        let bw = self.btn_w(p, restore_label, false);
        bx -= 6 + bw;
        self.draw_button(p, bx, py + 4, bw, 28, restore_label, false, true, Action::RestoreBackup);
        let reload_label = "重新读取";
        let bw = self.btn_w(p, reload_label, false);
        bx -= 6 + bw;
        self.draw_button(p, bx, py + 4, bw, 28, reload_label, false, true, Action::ReloadConfig);

        let vx = px;
        let vy = py + toolbar_h + 6;
        let vw = pw;
        let vh = ph - toolbar_h - 6;
        if vh < 40 {
            return;
        }
        let scroll = self.scroll[Page::Config.index()];
        let saved = p.g.save();
        p.g.clip(vx, vy, vw, vh);
        let content_end = {
            let mut sp = p.sub(0, -scroll, (vx, vy, vw, vh));
            self.config_content(&mut sp, px, vy, pw)
        };
        p.g.restore(saved);
        let content_h = content_end - vy;
        let max_scroll = (content_h - vh).max(0);
        self.scroll_max[Page::Config.index()] = max_scroll;
        if self.scroll[Page::Config.index()] > max_scroll {
            self.scroll[Page::Config.index()] = max_scroll;
        }
        // 简单滚动条
        if max_scroll > 0 {
            let track_x = px + pw - 5;
            let track_h = vh;
            p.round(track_x, vy, 4, track_h, 2, Some(pal.surface2), None);
            let thumb_h = ((vh as f64 * vh as f64) / content_h.max(1) as f64).max(24.0) as i32;
            let tt = ((scroll as f64) / max_scroll as f64 * (vh - thumb_h) as f64).round() as i32;
            p.round(track_x, vy + tt, 4, thumb_h, 2, Some(pal.fg3), None);
        }
    }

    /// 绘制配置页全部表单（内容坐标，y 起始为视口顶部），返回内容底部 y。
    fn config_content(&mut self, p: &mut Pen, x: i32, y: i32, w: i32) -> i32 {
        let pal = self.palette();
        let inner_x = x + 12;
        let inner_w = w - 24;
        let label_w = CONFIG_LABEL_WIDTH;
        let field_h = 26;
        let row_step = 34;
        let mut cy = y;

        // ---- 账号
        {
            let body_h = 4 * row_step + 24;
            let card_h = 42 + body_h + 12;
            self.draw_card(p, x, cy, w, card_h);
            p.text("账号", inner_x, cy + 12, 200, 22, fp(11), BOLD, pal.fg, DT_SINGLE_LEFT);
            let by = cy + 42;
            let rows: [(&str, Field); 4] = [
                ("免登 Token", Field::Token),
                ("学号", Field::Username),
                ("密码", Field::Password),
                ("手机号", Field::Phone),
            ];
            for (i, (label, field)) in rows.iter().enumerate() {
                let ry = by + i as i32 * row_step;
                p.text(label, inner_x, ry + 2, label_w - 8, field_h, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
                let fx = inner_x + label_w;
                let mut fw = inner_w - label_w;
                if *field == Field::Token {
                    let label = self.token_button_text.clone();
                    let bw = self.btn_w(p, &label, false);
                    fw -= bw + 8;
                    let enabled = !self.token_busy;
                    self.draw_button(p, inner_x + inner_w - bw, ry, bw, field_h, &label, false, enabled, Action::FetchToken);
                }
                self.draw_field(p, fx, ry, fw, field_h, *field);
            }
            // 网址快捷链接
            let uy = by + 4 * row_step + 2;
            let mut lx = inner_x + label_w;
            let links: [(&str, &str, &str); 3] = [
                ("SSO 登录", "user.login_url", "SSO 登录"),
                ("登录回调", "user.service_url", "登录回调"),
                ("晚点名页面", "user.attn_url", "晚点名页面"),
            ];
            for (i, (label, key, _)) in links.iter().enumerate() {
                if i > 0 {
                    p.text("·", lx + 2, uy, 10, 22, fp(9), NORMAL, pal.fg3, DT_CENTER_SINGLE);
                    lx += 12;
                }
                let lw = self.draw_link(p, lx, uy, label, true, Action::OpenUrl(key));
                lx += lw;
            }
            cy += card_h + 8;
        }

        // ---- 签到位置
        {
            let loc_count = self.form.locs.len();
            let body_h = 48 + row_step + row_step + 26 + loc_count as i32 * 84 + 4;
            let card_h = 42 + body_h + 12;
            self.draw_card(p, x, cy, w, card_h);
            p.text("签到位置", inner_x, cy + 12, 200, 22, fp(11), BOLD, pal.fg, DT_SINGLE_LEFT);
            let by = cy + 42;
            // 坐标块：左标签“坐标”，右侧经度/纬度两列
            p.text("坐标", inner_x, by + 2, label_w - 8, 20, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            let lx = inner_x + label_w;
            let lw = (inner_w - label_w - 8) / 2;
            p.text("经度", lx, by, lw, 16, fp(8), NORMAL, pal.fg2, DT_SINGLE_LEFT);
            self.draw_field(p, lx, by + 16, lw, field_h, Field::Longitude);
            p.text("纬度", lx + lw + 8, by, lw, 16, fp(8), NORMAL, pal.fg2, DT_SINGLE_LEFT);
            self.draw_field(p, lx + lw + 8, by + 16, lw, field_h, Field::Latitude);
            let mut ry = by + 48;
            // 上报地点 + 高德选点
            p.text("上报地点", inner_x, ry + 2, label_w - 8, field_h, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            let amap_label = "高德选点";
            let aw = self.link_w(p, amap_label);
            let amap_enabled = self.locs_enabled;
            let fw = inner_w - label_w - aw - 4;
            self.draw_field(p, inner_x + label_w, ry, fw, field_h, Field::ActualLocation);
            self.draw_link(p, inner_x + inner_w - aw, ry + 2, amap_label, amap_enabled, Action::OpenUrl("amap"));
            ry += row_step;
            // 位置抖动（米）
            p.text("位置抖动（米）", inner_x, ry + 2, label_w - 8, field_h, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            self.draw_field(p, inner_x + label_w, ry, inner_w - label_w, field_h, Field::JitterM);
            ry += row_step;
            // 备选位置
            p.text("备选位置", inner_x, ry, label_w, 22, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            let add_label = "添加位置";
            let aw = self.link_w(p, add_label);
            self.draw_link(p, inner_x + inner_w - aw, ry, add_label, true, Action::AddLocationRow);
            ry += 26;
            // 动态行
            for i in 0..loc_count {
                let ly = ry + i as i32 * 84;
                let remove_w = 26;
                let col_gap = 8;
                let cols_w = (inner_w - remove_w - col_gap * 3) / 3;
                let specs: [(LocCol, &str); 3] = [
                    (LocCol::Long, "经度"),
                    (LocCol::Lat, "纬度"),
                    (LocCol::Weight, "权重"),
                ];
                for (ci, (col, label)) in specs.iter().enumerate() {
                    let cx = inner_x + ci as i32 * (cols_w + col_gap);
                    p.text(label, cx, ly, cols_w, 16, fp(8), NORMAL, pal.fg2, DT_SINGLE_LEFT);
                    self.draw_field(p, cx, ly + 16, cols_w, field_h, Field::Loc(i, *col));
                }
                let rx = inner_x + inner_w - remove_w;
                p.text("−", rx, ly + 18, remove_w, 22, fp(11), BOLD, pal.accent, DT_CENTER_SINGLE);
                self.hit(p, rx, ly + 14, remove_w, 26, Action::RemoveLocationRow(i));
                // 第二行：上报地点
                let py2 = ly + 46;
                p.text("上报地点", inner_x, py2 + 3, 70, 20, fp(8), NORMAL, pal.fg2, DT_SINGLE_LEFT);
                self.draw_field(p, inner_x + 70, py2, inner_w - 70, field_h, Field::Loc(i, LocCol::Place));
            }
            cy += card_h + 8;
        }

        // ---- 签到时间
        {
            let right_w = inner_w - label_w;
            let fx = inner_x + label_w;
            let list_rows = self.form.times.len().max(2).min(5) as i32;
            let list_h = list_rows * 20 + 4;
            let panel_h = time_picker_height();
            let pick_ws = matches!(self.picker, Some(Picker::Time { field: TimeField::WindowStart, .. }));
            let pick_we = matches!(self.picker, Some(Picker::Time { field: TimeField::WindowEnd, .. }));
            let pick_sc = matches!(self.picker, Some(Picker::Time { field: TimeField::Schedule, .. }));
            let h_ws = if pick_ws { field_h + 6 + panel_h + 6 } else { 34 };
            let h_we = if pick_we { field_h + 6 + panel_h + 6 } else { 34 };
            let h_sched = field_h + 6 + list_h + 4 + 20 + if pick_sc { 4 + panel_h + 2 } else { 0 };
            let content_h = h_ws + h_we + h_sched + 8 + 16 + field_h;
            let card_h = 42 + content_h + 12;
            self.draw_card(p, x, cy, w, card_h);
            p.text("签到时间", inner_x, cy + 12, 200, 22, fp(11), BOLD, pal.fg, DT_SINGLE_LEFT);
            let by = cy + 42;
            let mut ry = by;
            // 窗口开始
            p.text("窗口开始", inner_x, ry + 2, label_w - 8, field_h, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            let ws = self.form.window_start.clone();
            self.draw_button(p, fx, ry, 120, field_h, &ws, false, true, Action::PickTime(TimeField::WindowStart));
            if pick_ws {
                let py = ry + field_h + 6;
                self.draw_time_picker(p, fx, py, right_w);
            }
            ry += h_ws;
            // 窗口结束
            p.text("窗口结束", inner_x, ry + 2, label_w - 8, field_h, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            let we = self.form.window_end.clone();
            self.draw_button(p, fx, ry, 120, field_h, &we, false, true, Action::PickTime(TimeField::WindowEnd));
            if pick_we {
                let py = ry + field_h + 6;
                self.draw_time_picker(p, fx, py, right_w);
            }
            ry += h_we;
            // 签到时刻
            p.text("签到时刻", inner_x, ry + 2, label_w - 8, field_h, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            let add_label = "添加";
            let aw = self.link_w(p, add_label);
            let btn_w = (right_w - aw - 8).max(80);
            let nt = self.form.new_time.clone();
            self.draw_button(p, fx, ry, btn_w, field_h, &nt, false, true, Action::PickTime(TimeField::Schedule));
            self.draw_link(p, fx + right_w - aw, ry + 2, add_label, true, Action::PickTime(TimeField::Schedule));
            let list_y = ry + field_h + 6;
            p.round(fx, list_y, right_w, list_h, 3, Some(pal.input), Some(pal.line));
            for i in 0..self.form.times.len() {
                let t = self.form.times[i].clone();
                let iy = list_y + 2 + i as i32 * 20;
                let selected = self.selected_time == Some(i);
                if selected {
                    p.fill(fx + 1, iy, right_w - 2, 20, pal.accent);
                }
                let fg = if selected { pal.accent_fg } else { pal.fg };
                p.text(&t, fx + 6, iy, right_w - 12, 20, fp(9), NORMAL, fg, DT_SINGLE_LEFT);
                self.hit(p, fx, iy, right_w, 20, Action::SelectTime(i));
            }
            let rm_label = "删除所选";
            let rw = self.link_w(p, rm_label);
            let rm_y = list_y + list_h + 4;
            self.draw_link(p, fx + right_w - rw, rm_y, rm_label, self.selected_time.is_some(), Action::RemoveScheduleTime);
            let mut ny = rm_y + 20;
            if pick_sc {
                let py = ny + 4;
                self.draw_time_picker(p, fx, py, right_w);
                ny = py + panel_h + 2;
            }
            ny += 8;
            let col_w = (inner_w - 16) / 3;
            let specs = [
                ("时间抖动（分钟）", Field::TimeJitter),
                ("提前等待（分钟）", Field::MaxWait),
                ("迟到容忍（分钟）", Field::Tolerance),
            ];
            for (ci, (label, field)) in specs.iter().enumerate() {
                let cx = inner_x + ci as i32 * (col_w + 8);
                p.text(label, cx, ny, col_w, 16, fp(8), NORMAL, pal.fg2, DT_SINGLE_LEFT);
                self.draw_field(p, cx, ny + 16, col_w, field_h, *field);
            }
            cy += card_h + 8;
        }

        // ---- 假期免签
        {
            let vac_enabled = self.vacation_enabled;
            let vac_count = self.form.vacs.len();
            let hol = match &self.picker {
                Some(Picker::Holiday {
                    title,
                    holidays,
                    selected,
                    ..
                }) => Some((title.clone(), holidays.clone(), selected.clone())),
                _ => None,
            };
            let hol_h = hol
                .as_ref()
                .map(|(_, h, _)| holiday_picker_height(h.len()) + 8)
                .unwrap_or(0);
            fn date_open(picker: &Option<Picker>, i: usize) -> Option<(i32, u32)> {
                match picker {
                    Some(Picker::Date {
                        row, year, month, ..
                    }) if *row == i => Some((*year, *month)),
                    _ => None,
                }
            }
            let rows_h: i32 = (0..vac_count)
                .map(|i| {
                    field_h
                        + 10
                        + match date_open(&self.picker, i) {
                            Some((yy, mm)) => 6 + date_picker_height(yy, mm),
                            None => 0,
                        }
                })
                .sum();
            let body_h = 30 + hol_h + rows_h + 4 + 22;
            let card_h = 42 + body_h + 12;
            self.draw_card(p, x, cy, w, card_h);
            p.text("假期免签", inner_x, cy + 12, 200, 22, fp(11), BOLD, pal.fg, DT_SINGLE_LEFT);
            let by = cy + 42;
            self.draw_check(p, inner_x, by + 2, "启用假期免签", self.vacation_enabled, true, Action::ToggleVacationEnabled);
            let cal_label = if self.calendar_busy { "正在获取…" } else { "获取校历寒暑假" };
            let cw = p.measure(cal_label, fp(9), NORMAL) + 10;
            self.draw_link(
                p,
                inner_x + inner_w - cw,
                by + 2,
                cal_label,
                vac_enabled && !self.calendar_busy,
                Action::FetchCalendar,
            );
            let mut ry = by + 30;
            if let Some((title, holidays, selected)) = &hol {
                let hh = self.draw_holiday_picker(p, inner_x, ry, inner_w, title, holidays, selected);
                ry += hh + 8;
            }
            for i in 0..vac_count {
                let row_y = ry;
                let remove_w = 30;
                let gap = 6;
                let avail = inner_w - remove_w - gap * 3;
                let name_w = avail * 3 / 7;
                let date_w = avail * 2 / 7;
                let start_x = inner_x + name_w + gap;
                let end_x = start_x + date_w + gap;
                self.draw_field(p, inner_x, row_y, name_w, field_h, Field::Vac(i, VacCol::Name));
                let start_text = self.form.vacs.get(i).map(|r| r.start.clone()).unwrap_or_default();
                self.draw_button(
                    p,
                    start_x,
                    row_y,
                    date_w,
                    field_h,
                    &start_text,
                    false,
                    vac_enabled,
                    Action::PickDate(i, DateCol::Start),
                );
                let end_text = self.form.vacs.get(i).map(|r| r.end.clone()).unwrap_or_default();
                self.draw_button(
                    p,
                    end_x,
                    row_y,
                    date_w,
                    field_h,
                    &end_text,
                    false,
                    vac_enabled,
                    Action::PickDate(i, DateCol::End),
                );
                let rx = inner_x + inner_w - remove_w;
                let color = if vac_enabled { pal.accent } else { pal.fg3 };
                p.text("−", rx, row_y + 2, remove_w, field_h, fp(11), BOLD, color, DT_CENTER_SINGLE);
                if vac_enabled {
                    self.hit(p, rx, row_y, remove_w, field_h, Action::RemoveVacationRow(i));
                }
                ry += field_h;
                if let Some((yy, mm)) = date_open(&self.picker, i) {
                    ry += 6;
                    let hh = self.draw_date_picker(p, inner_x, ry, inner_w, yy, mm);
                    ry += hh;
                }
                ry += 10;
            }
            let ay = ry + 4;
            self.draw_check(
                p,
                inner_x,
                ay,
                "假期中推送提醒",
                self.vacation_notify && vac_enabled,
                vac_enabled,
                Action::ToggleVacationNotify,
            );
            let add_label = "添加假期";
            let aw = p.measure(add_label, fp(9), NORMAL) + 10;
            self.draw_link(p, inner_x + inner_w - aw, ay, add_label, vac_enabled, Action::AddVacationRow);
            cy += card_h + 8;
        }

        // ---- 结果推送
        {
            let show_key = self.notify_type == "serverchan";
            let body_h = 30 + 34 + if show_key { 34 } else { 0 };
            let card_h = 42 + body_h + 12;
            self.draw_card(p, x, cy, w, card_h);
            p.text("结果推送", inner_x, cy + 12, 200, 22, fp(11), BOLD, pal.fg, DT_SINGLE_LEFT);
            let by = cy + 42;
            self.draw_check(p, inner_x, by + 2, "启用结果推送", self.notify_enabled, true, Action::ToggleNotifyEnabled);
            let ty = by + 30;
            p.text("推送类型", inner_x, ty + 2, label_w - 8, field_h, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            let label = notify_label(&self.notify_type).to_string();
            self.draw_combo(
                p,
                inner_x + label_w,
                ty,
                200,
                field_h,
                &label,
                self.notify_enabled,
                Action::PickNotifyType,
            );
            if show_key {
                let ky = ty + 34;
                p.text("推送凭据", inner_x, ky + 2, label_w - 8, field_h, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
                let enabled = self.notify_enabled;
                self.draw_field_rect(
                    p,
                    inner_x + label_w,
                    ky,
                    inner_w - label_w,
                    field_h,
                    Field::NotifyKey,
                    enabled,
                    false,
                );
            }
            cy += card_h + 8;
        }

        // ---- YAML 编辑器
        {
            let line_h = fp(self.raw_font_size) + 5;
            let editor_h = self.raw_lines * line_h + 12;
            let editor_total = 8 + editor_h + 4 + 18 + 8;
            let card_h = 42 + 32 + editor_total + 12;
            self.draw_card(p, x, cy, w, card_h);
            p.text("YAML 编辑器", inner_x, cy + 12, 200, 22, fp(11), BOLD, pal.fg, DT_SINGLE_LEFT);
            let by = cy + 42;
            let reveal_label = if self.reveal { "隐藏敏感值" } else { "显示原值" };
            let lw = self.draw_link(p, inner_x, by, reveal_label, true, Action::ToggleReveal);
            let _ = lw;
            // 右侧缩放按钮
            let zoom_pct = (self.raw_font_size as f64 / 10.0 * 100.0).round() as i32;
            let pct_label = format!("{zoom_pct}%");
            let mut rx = inner_x + inner_w;
            let w_plus = p.measure("A+", fp(9), NORMAL) + 10;
            rx -= w_plus;
            self.draw_link(p, rx, by, "A+", true, Action::ZoomRaw(1));
            let w_reset = p.measure(&pct_label, fp(9), NORMAL) + 10;
            rx -= w_reset + 2;
            self.draw_link(p, rx, by, &pct_label, true, Action::ZoomRaw(0));
            let w_minus = p.measure("A−", fp(9), NORMAL) + 10;
            rx -= w_minus + 2;
            self.draw_link(p, rx, by, "A−", true, Action::ZoomRaw(-1));

            let card_x = inner_x;
            let card_y = by + 32;
            let card_w = inner_w;
            p.round(card_x, card_y, card_w, editor_total, 10, Some(pal.surface), Some(pal.line));
            let ex = card_x + 8;
            let ey = card_y + 8;
            let scrollbar_w = 12;
            let ew = card_w - 16 - scrollbar_w - 8;
            let eh = editor_h;
            p.round(ex, ey, ew, eh, 6, Some(pal.text_bg), Some(pal.line));
            self.hit(p, ex, ey, ew, eh, Action::Focus(Field::Raw));
            // 编辑区文本
            let total_lines = self.raw_text.split('\n').count().max(1) as i32;
            let visible = ((eh - 8) / line_h).max(1);
            self.raw_scroll = self.raw_scroll.clamp(0, (total_lines - visible).max(0));
            let saved = p.g.save();
            p.g.clip(ex + p.ox, ey + p.oy, ew, eh);
            let lines: Vec<&str> = self.raw_text.split('\n').collect();
            let mono_size = fp(self.raw_font_size);
            let mut line_metrics: Vec<(usize, Vec<i32>)> = Vec::with_capacity(lines.len());
            let mut char_start = 0usize;
            for line in &lines {
                let offs = p.g.char_positions(line, mono_size, NORMAL, true);
                line_metrics.push((char_start, offs));
                char_start += line.chars().count() + 1;
            }
            let start = self.raw_scroll.min(lines.len() as i32) as usize;
            // 选区高亮
            if self.focus == Some(Field::Raw) {
                if let Some((a, b)) = self.selection_range(Field::Raw) {
                    for row in 0..visible as usize {
                        let line_idx = start + row;
                        if line_idx >= lines.len() {
                            break;
                        }
                        let (line_start, ref offs) = line_metrics[line_idx];
                        let line_len = lines[line_idx].chars().count();
                        let line_end = line_start + line_len;
                        if b <= line_start || a >= line_end {
                            continue;
                        }
                        let c0 = a.saturating_sub(line_start).min(line_len);
                        let c1 = b.saturating_sub(line_start).min(line_len);
                        if c1 > c0 {
                            let x1 = ex + 6 + offs[c0];
                            let x2 = ex + 6 + offs[c1];
                            let ly = ey + 4 + row as i32 * line_h;
                            p.fill(x1, ly, (x2 - x1).max(1), line_h - 2, pal.accent_soft);
                        }
                    }
                }
            }
            for (row, line) in lines.iter().skip(start).take(visible as usize).enumerate() {
                let ly = ey + 4 + row as i32 * line_h;
                p.mono(
                    line,
                    ex + 6,
                    ly,
                    ew - 12,
                    line_h,
                    mono_size,
                    NORMAL,
                    pal.text_fg,
                    DT_SINGLE_LEFT,
                );
            }
            // 光标
            if self.focus == Some(Field::Raw) {
                let chars: Vec<char> = self.raw_text.chars().collect();
                let caret = self.caret.min(chars.len());
                let mut line_idx = 0i32;
                let mut col_start = 0usize;
                for (idx, ch) in chars.iter().take(caret).enumerate() {
                    if *ch == '\n' {
                        line_idx += 1;
                        col_start = idx + 1;
                    }
                }
                if line_idx >= self.raw_scroll && line_idx < self.raw_scroll + visible {
                    let row = (line_idx - self.raw_scroll) as usize;
                    let col = caret - col_start;
                    let offs = line_metrics
                        .get(line_idx as usize)
                        .map(|(_, o)| o.as_slice())
                        .unwrap_or(&[][..]);
                    let cx = ex + 6 + offs.get(col).copied().unwrap_or(0);
                    let cy = ey + 4 + row as i32 * line_h;
                    p.fill(cx.min(ex + ew - 4), cy, 1, line_h - 2, pal.fg);
                }
            }
            p.g.restore(saved);
            // 滚动条
            let sbx = ex + ew + 4;
            p.round(sbx, ey, 6, eh, 3, Some(pal.surface2), None);
            if total_lines > visible {
                let thumb_h = ((eh as f64 * visible as f64) / total_lines as f64).max(20.0) as i32;
                let max_scroll = (total_lines - visible).max(1);
                let tt = ((self.raw_scroll as f64) / max_scroll as f64 * (eh - thumb_h) as f64).round() as i32;
                p.round(sbx, ey + tt, 6, thumb_h, 3, Some(pal.fg3), None);
            }
            // 右下角缩放手柄
            let gx = card_x + card_w - 20;
            let gy = card_y + editor_total - 20;
            for k in 0..3 {
                let off = k * 4;
                p.line(gx + 12 - off, gy + 16, gx + 16, gy + 12 - off, pal.fg3);
            }
            self.hit(p, gx - 4, gy - 4, 24, 24, Action::RawGrip);
            self.raw_view = Rect::new(ex + p.ox, ey + p.oy, ew, eh);
            self.raw_metrics = Some(RawMetrics {
                rect: self.raw_view,
                line_h,
                scroll: self.raw_scroll,
                lines: line_metrics,
            });
            cy += card_h + 8;
        }
        cy
    }

    // ------------------------------------------------------------------ FMAA 页
    fn paint_fmaa(&mut self, p: &mut Pen, r: Rect) {
        let pal = self.palette();
        let (px, py, pw, ph) = (r.x, r.y, r.w, r.h);
        // 工具栏
        p.text(&self.config_state, px, py + 8, 240, 24, fp(9), NORMAL, pal.fg2, DT_SINGLE_LEFT);
        let mut bx = px + pw;
        let save_label = "保存配置";
        let bw = self.btn_w(p, save_label, true);
        bx -= bw;
        self.draw_button(p, bx, py + 4, bw, 28, save_label, true, true, Action::FmaaSave);
        let prev_label = "预演签到";
        let bw = self.btn_w(p, prev_label, false);
        bx -= 8 + bw;
        self.draw_button(p, bx, py + 4, bw, 28, prev_label, false, !self.run_running, Action::FmaaPreview);

        let vx = px;
        let vy = py + 46;
        let vw = pw;
        let vh = ph - 46;
        if vh < 40 {
            return;
        }
        let scroll = self.scroll[Page::Fmaa.index()];
        let saved = p.g.save();
        p.g.clip(vx, vy, vw, vh);
        let content_end = {
            let mut sp = p.sub(0, -scroll, (vx, vy, vw, vh));
            self.fmaa_content(&mut sp, px, vy, pw)
        };
        p.g.restore(saved);
        let content_h = content_end - vy;
        let max_scroll = (content_h - vh).max(0);
        self.scroll_max[Page::Fmaa.index()] = max_scroll;
        if self.scroll[Page::Fmaa.index()] > max_scroll {
            self.scroll[Page::Fmaa.index()] = max_scroll;
        }
        if max_scroll > 0 {
            let track_x = px + pw - 5;
            p.round(track_x, vy, 4, vh, 2, Some(pal.surface2), None);
            let thumb_h = ((vh as f64 * vh as f64) / content_h.max(1) as f64).max(24.0) as i32;
            let tt = ((scroll as f64) / max_scroll as f64 * (vh - thumb_h) as f64).round() as i32;
            p.round(track_x, vy + tt, 4, thumb_h, 2, Some(pal.fg3), None);
        }
    }

    fn fmaa_content(&mut self, p: &mut Pen, x: i32, y: i32, w: i32) -> i32 {
        let pal = self.palette();
        let inner_x = x + 12;
        let inner_w = w - 24;
        let label_w = CONFIG_LABEL_WIDTH;
        let field_h = 26;
        let mut cy = y;

        // 运行模式
        {
            let body_h = 3 * 28;
            let card_h = 42 + body_h + 12;
            self.draw_card(p, x, cy, w, card_h);
            p.text("运行模式", inner_x, cy + 12, 160, 22, fp(11), BOLD, pal.fg, DT_SINGLE_LEFT);
            let note = "沿用配置页的计划和假期设置";
            let nw = p.measure(note, fp(8), NORMAL);
            p.text(note, inner_x + inner_w - nw, cy + 12, nw + 4, 22, fp(8), NORMAL, pal.fg3, DT_RIGHT_SINGLE);
            let by = cy + 42;
            let modes = [
                ("disabled", "关闭", "仅使用常规签到"),
                ("fallback", "失败时兜底", "常规签到失败后改用 MuMu"),
                ("takeover", "完全接管", "直接通过 MuMu 签到"),
            ];
            for (i, (key, label, note)) in modes.iter().enumerate() {
                let ry = by + i as i32 * 28;
                let sel = self.fmaa_mode == *key;
                let rw = self.draw_radio(p, inner_x, ry + 3, label, sel, true, Action::FmaaMode(key));
                p.text(note, inner_x + rw + 10, ry + 3, inner_w - rw - 12, 20, fp(9), NORMAL, pal.fg2, DT_SINGLE_LEFT);
            }
            cy += card_h + 8;
        }

        // 连接设置
        {
            let body_h = 28 + 5 * 34 + 20 + 12 + 34 + 30;
            let card_h = 42 + body_h + 12;
            self.draw_card(p, x, cy, w, card_h);
            p.text("连接设置", inner_x, cy + 12, 160, 22, fp(11), BOLD, pal.fg, DT_SINGLE_LEFT);
            let note = "MuMu 12 · ADB";
            let nw = p.measure(note, fp(8), NORMAL);
            p.text(note, inner_x + inner_w - nw, cy + 12, nw + 4, 22, fp(8), NORMAL, pal.fg3, DT_RIGHT_SINGLE);
            let by = cy + 42;
            self.draw_check(p, inner_x, by + 4, "自动检测连接", self.fmaa_auto_detect, true, Action::ToggleAutoDetect);
            let mut ry = by + 28;
            let cx = inner_x + label_w;
            let cw = inner_w - label_w;
            // 连接配置
            p.text("连接配置", inner_x, ry + 2, label_w - 8, field_h, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            self.draw_combo(p, cx, ry, 150, field_h, "MuMu 模拟器", false, Action::Focus(Field::FmaaAddress));
            ry += 34;
            // 连接地址
            p.text("连接地址", inner_x, ry + 2, label_w - 8, field_h, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            let enabled_addr = !self.fmaa_auto_detect;
            if enabled_addr {
                self.draw_field(p, cx, ry, 150, field_h, Field::FmaaAddress);
                self.hit(p, cx, ry, 150, field_h, Action::PickFmaaAddress);
            } else {
                // 自动检测：显示检测到的具体地址（无实例时提示）
                let (addr_text, fg, bg) = if let Some(first) = self.fmaa_addresses.first() {
                    (first.clone(), pal.fg, pal.input)
                } else if !self.form.fmaa_address.trim().is_empty() {
                    (self.form.fmaa_address.trim().to_string(), pal.fg, pal.input)
                } else if self.fmaa_detect_pending {
                    ("正在检测…".to_string(), pal.fg3, pal.surface2)
                } else {
                    ("未检测到 MuMu 实例".to_string(), pal.fg3, pal.surface2)
                };
                p.round(cx, ry, 150, field_h, 4, Some(bg), Some(pal.line));
                p.text(
                    &addr_text,
                    cx + 6,
                    ry + 2,
                    138,
                    field_h - 4,
                    fp(9),
                    NORMAL,
                    fg,
                    DT_FIELD_TEXT,
                );
            }
            let addr_hint = if enabled_addr {
                "关闭自动检测后可编辑"
            } else {
                "自动检测到的实例地址"
            };
            p.text(addr_hint, cx + 158, ry + 3, 170, 20, fp(9), NORMAL, pal.fg2, DT_SINGLE_LEFT);
            ry += 34;
            // 实例编号
            p.text("实例编号", inner_x, ry + 2, label_w - 8, field_h, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            self.draw_field(p, cx, ry, 64, field_h, Field::FmaaInstance);
            p.text("用于检测和启动 MuMu", cx + 72, ry + 3, 180, 20, fp(9), NORMAL, pal.fg2, DT_SINGLE_LEFT);
            ry += 34;
            // ADB 路径
            p.text("ADB 路径", inner_x, ry + 2, label_w - 8, field_h, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            let browse_label = "选择";
            let bw = self.btn_w(p, browse_label, false);
            self.draw_field(p, cx, ry, cw - bw - 8, field_h, Field::FmaaAdb);
            self.draw_button(p, cx + cw - bw, ry, bw, field_h, browse_label, false, true, Action::FmaaBrowseAdb);
            ry += 34;
            // MuMu 安装路径
            p.text("MuMu 安装路径", inner_x, ry + 2, label_w - 8, field_h, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            self.draw_field(p, cx, ry, cw - bw - 8, field_h, Field::FmaaMumu);
            self.draw_button(p, cx + cw - bw, ry, bw, field_h, browse_label, false, true, Action::FmaaBrowseMumu);
            ry += 34;
            let hint_h = self.draw_hint(p, "路径留空时自动查找。", inner_x, ry, inner_w, 8, pal.fg2);
            ry += hint_h.max(16) + 4;
            // 分隔线
            p.fill(inner_x, ry, inner_w, 1, pal.line);
            ry += 6;
            // 连接测试
            p.text("连接测试", inner_x, ry + 2, label_w - 8, field_h, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            let test_label = if self.fmaa_testing { "正在测试…" } else { "截图测试" };
            let tw = self.btn_w(p, test_label, false);
            self.draw_button(p, cx, ry, tw, field_h, test_label, false, !self.fmaa_testing, Action::FmaaTest);
            let status = self.fmaa_status.clone();
            p.text(&status, cx + tw + 8, ry + 2, inner_w - label_w - tw - 12, field_h, fp(9), NORMAL, pal.fg2, DT_FIELD_TEXT);
            ry += 34;
            // 截图耗时
            p.text("截图耗时", inner_x, ry + 2, label_w - 8, field_h, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            let timing = self.fmaa_timing.clone();
            p.text(&timing, cx, ry + 2, cw, field_h, fp(9), NORMAL, pal.fg, DT_FIELD_TEXT);
            cy += card_h + 8;
        }

        // 连接失败时
        {
            let hint = "重启 ADB 进程可能中断其他程序的 ADB 连接。";
            let hint_h = p.wrap_h(hint, inner_w, fp(8), NORMAL).max(16);
            let body_h = 3 * 26 + hint_h + 4;
            let card_h = 42 + body_h + 12;
            self.draw_card(p, x, cy, w, card_h);
            p.text("连接失败时", inner_x, cy + 12, 200, 22, fp(11), BOLD, pal.fg, DT_SINGLE_LEFT);
            let by = cy + 42;
            let items: [(&str, bool, Action); 3] = [
                ("尝试启动 MuMu", self.fmaa_launch_on_failure, Action::ToggleLaunchOnFailure),
                ("尝试重启 ADB 服务", self.fmaa_restart_server, Action::ToggleRestartServer),
                ("尝试结束并重启 ADB 进程", self.fmaa_restart_process, Action::ToggleRestartProcess),
            ];
            for (i, (label, checked, action)) in items.iter().enumerate() {
                self.draw_check(p, inner_x, by + i as i32 * 26 + 3, label, *checked, true, action.clone());
            }
            let hy = by + 3 * 26;
            self.draw_hint(p, hint, inner_x, hy, inner_w, 8, pal.fg2);
            cy += card_h + 8;
        }

        // 模拟器控制
        {
            let hint = "最小化仅隐藏 MuMu 窗口，不影响签到；无论成败，流程结束后都会恢复显示。自动关闭会退出模拟器实例，下次签到需重新启动（需启用「尝试启动 MuMu」）。";
            let hint_h = p.wrap_h(hint, inner_w, fp(8), NORMAL).max(16);
            let body_h = 2 * 26 + hint_h + 4;
            let card_h = 42 + body_h + 12;
            self.draw_card(p, x, cy, w, card_h);
            p.text("模拟器控制", inner_x, cy + 12, 200, 22, fp(11), BOLD, pal.fg, DT_SINGLE_LEFT);
            let note = "仅在 FMAA 接管签到流程时生效";
            let nw = p.measure(note, fp(8), NORMAL);
            p.text(note, inner_x + inner_w - nw, cy + 12, nw + 4, 22, fp(8), NORMAL, pal.fg3, DT_RIGHT_SINGLE);
            let by = cy + 42;
            self.draw_check(p, inner_x, by + 3, "签到过程中最小化模拟器窗口", self.fmaa_minimize, true, Action::ToggleFmaaMinimize);
            self.draw_check(p, inner_x, by + 26 + 3, "签到完成后自动关闭模拟器", self.fmaa_shutdown, true, Action::ToggleFmaaShutdown);
            self.draw_hint(p, hint, inner_x, by + 2 * 26, inner_w, 8, pal.fg2);
            cy += card_h + 8;
        }

        // 智汇福大登录
        {
            let hints = [
                "请在 MuMu 中确认账号、定位和定位权限。首次授权或短信验证需在智汇福大内完成。",
                "预演在提交签到前停止，进度显示在运行日志。",
            ];
            let h1 = p.wrap_h(hints[0], inner_w, fp(8), NORMAL).max(16);
            let h2 = p.wrap_h(hints[1], inner_w, fp(8), NORMAL).max(16);
            let body_h = 2 * 28 + h1 + h2 + 8;
            let card_h = 42 + body_h + 12;
            self.draw_card(p, x, cy, w, card_h);
            p.text("智汇福大登录", inner_x, cy + 12, 180, 22, fp(11), BOLD, pal.fg, DT_SINGLE_LEFT);
            let note = "已登录时使用当前账号";
            let nw = p.measure(note, fp(8), NORMAL);
            p.text(note, inner_x + inner_w - nw, cy + 12, nw + 4, 22, fp(8), NORMAL, pal.fg3, DT_RIGHT_SINGLE);
            let by = cy + 42;
            let r1 = self.draw_radio(p, inner_x, by + 4, "优先用上次账号一键登录", self.fmaa_login == "quick", true, Action::FmaaLogin("quick"));
            let _ = r1;
            self.draw_radio(p, inner_x, by + 32, "使用配置页的学号和密码", self.fmaa_login == "password", true, Action::FmaaLogin("password"));
            let mut hy = by + 56;
            hy += self.draw_hint(p, hints[0], inner_x, hy, inner_w, 8, pal.fg2);
            let _ = self.draw_hint(p, hints[1], inner_x, hy, inner_w, 8, pal.fg2);
            cy += card_h + 8;
        }
        cy
    }

    // ------------------------------------------------------------------ 运行日志页
    fn paint_logs(&mut self, p: &mut Pen, r: Rect) {
        let pal = self.palette();
        let (px, py, pw, ph) = (r.x, r.y, r.w, r.h);
        let toolbar_h = 38;
        p.text(&self.run_state, px, py + 8, (pw - 345).max(80), 24, fp(9), NORMAL, pal.fg2, DT_FIELD_TEXT);
        // 右侧按钮（从右向左：清空、停止、按计划运行、立即签到、复制）
        let mut bx = px + pw;
        let specs: [(&str, bool, Action); 5] = [
            ("清空", false, Action::ClearLog),
            ("停止", false, Action::StopRun),
            ("按计划运行", false, Action::StartPlanned),
            ("立即签到", true, Action::StartNow),
            ("复制", false, Action::CopyLogs),
        ];
        for (label, primary, action) in specs {
            let bw = self.btn_w(p, label, primary);
            bx -= bw;
            let enabled = match action {
                Action::StopRun => self.run_running,
                Action::StartNow | Action::StartPlanned => !self.run_running,
                Action::CopyLogs => !self.logs.is_empty(),
                _ => true,
            };
            self.draw_button(p, bx, py + 4, bw, 28, label, primary, enabled, action);
            bx -= 8;
        }

        let cy = py + toolbar_h + 8;
        let ch = ph - toolbar_h - 8;
        if ch < 40 {
            return;
        }
        self.draw_card(p, px, cy, pw, ch);
        let tx = px + 10;
        let ty = cy + 8;
        let tw = pw - 20 - 12 - 8;
        let hbar_h = 12;
        let th = (ch - 16 - hbar_h).max(20);
        self.log_view = Rect::new(tx, ty, tw, th);
        self.hit(p, tx, ty, tw, th, Action::FocusLogs);
        self.log_metrics = None;
        if self.logs.is_empty() {
            let line2 = "启动签到或 FMAA 预演后，进度会显示在这里。";
            let h2 = p.wrap_h(line2, tw - 40, fp(9), NORMAL).max(20);
            let h = 20 + 4 + h2;
            let yy = (ty + (th as f64 * 0.4).round() as i32 - h / 2).max(ty);
            p.text("暂无日志", tx + 20, yy, tw - 40, 20, fp(9), NORMAL, pal.fg2, DT_CENTER_SINGLE);
            p.text(
                line2,
                tx + 20,
                yy + 24,
                tw - 40,
                h2,
                fp(9),
                NORMAL,
                pal.fg2,
                DT_CENTER | DT_WORDBREAK | DT_NOPREFIX,
            );
            return;
        }
        let line_h = 18;
        let visible = (th / line_h).max(1);
        let total = self.logs.len() as i32;
        let max_back = (total - visible).max(0);
        if self.log_scroll_back > max_back {
            self.log_scroll_back = max_back;
        }
        let end = total - self.log_scroll_back;
        let start = (end - visible).max(0);
        // 最长行宽缓存（日志只在尾部追加或清空/裁剪，按数量判断失效）
        if self.log_width_count != self.logs.len() {
            let mut max_w = 0i32;
            for line in &self.logs {
                let time_w = if line.time.is_empty() {
                    0
                } else {
                    p.measure(&line.time, fp(9), NORMAL) + 4
                };
                let text_w = p.measure(&line.text, fp(9), NORMAL);
                max_w = max_w.max(time_w + text_w);
            }
            self.log_max_w = max_w;
            self.log_width_count = self.logs.len();
        }
        let max_x = (self.log_max_w - tw).max(0);
        self.log_max_x = max_x;
        if self.log_scroll_x > max_x {
            self.log_scroll_x = max_x;
        }
        if self.log_scroll_x < 0 {
            self.log_scroll_x = 0;
        }
        let scroll_x = self.log_scroll_x;
        let mono_size = fp(9);
        // 每行字符边界（时间用等宽字体，正文用界面字体）
        let mut line_metrics: Vec<super::app::LogLineMetric> = Vec::new();
        for idx in start..end {
            let line = &self.logs[idx as usize];
            let time_chars = line.time.chars().count();
            let time_offs = p.g.char_positions(&line.time, mono_size, NORMAL, true);
            let time_w = if time_chars == 0 {
                0
            } else {
                time_offs.last().copied().unwrap_or(0) + 4
            };
            let text_offs = p.g.char_positions(&line.text, mono_size, NORMAL, false);
            let mut offsets = Vec::with_capacity(time_chars + line.text.chars().count() + 1);
            offsets.extend_from_slice(&time_offs);
            for &off in text_offs.iter().skip(1) {
                offsets.push(time_w + off);
            }
            line_metrics.push(super::app::LogLineMetric {
                idx: idx as usize,
                offsets,
            });
        }
        let saved = p.g.save();
        p.g.clip(tx + p.ox, ty + p.oy, tw, th);
        // 选区高亮
        if let Some((a, b)) = self.log_selection_order() {
            for (row, metric) in line_metrics.iter().enumerate() {
                let idx = metric.idx;
                if idx < a.line || idx > b.line {
                    continue;
                }
                let total_chars = metric.offsets.len().saturating_sub(1);
                let c0 = if idx == a.line { a.col } else { 0 }.min(total_chars);
                let c1 = if idx == b.line { b.col } else { total_chars }.min(total_chars);
                if c1 > c0 {
                    let x1 = (tx + metric.offsets[c0] - scroll_x).max(tx);
                    let x2 = (tx + metric.offsets[c1] - scroll_x).min(tx + tw);
                    if x2 > x1 {
                        let ly = ty + row as i32 * line_h;
                        p.fill(x1, ly + 1, x2 - x1, line_h - 2, pal.accent_soft);
                    }
                }
            }
        }
        for (row, metric) in line_metrics.iter().enumerate() {
            let idx = metric.idx;
            let line = &self.logs[idx];
            let ly = ty + row as i32 * line_h;
            let time = line.time.clone();
            let text = line.text.clone();
            let time_chars = time.chars().count();
            let time_w = if time_chars == 0 {
                0
            } else {
                metric.offsets.get(time_chars).copied().unwrap_or(0) + 4
            };
            if !time.is_empty() {
                p.mono(
                    &time,
                    tx - scroll_x,
                    ly,
                    time_w.max(70),
                    line_h,
                    mono_size,
                    NORMAL,
                    pal.fg3,
                    DT_SINGLE_LEFT,
                );
            }
            let color = if text.contains("失败")
                || text.contains("Error")
                || text.contains("Traceback")
                || text.contains("错误")
            {
                pal.err
            } else if text.contains("警告") || text.contains("Warning") {
                pal.warn
            } else if text.contains("成功") || text.contains("已签到") {
                pal.ok
            } else {
                pal.text_fg
            };
            if !text.is_empty() {
                p.text(
                    &text,
                    tx + time_w - scroll_x,
                    ly,
                    tw - time_w + scroll_x + 4,
                    line_h,
                    mono_size,
                    NORMAL,
                    color,
                    DT_SINGLE_LEFT,
                );
            }
        }
        p.g.restore(saved);
        self.log_metrics = Some(super::app::LogMetrics {
            rect: self.log_view,
            line_h,
            scroll_x,
            lines: line_metrics,
        });
        // 纵向滚动条
        if total > visible {
            let sbx = tx + tw + 4;
            p.round(sbx, ty, 6, th, 3, Some(pal.surface2), None);
            let thumb_h = ((th as f64 * visible as f64) / total as f64).max(20.0) as i32;
            let pos = ((start as f64) / max_back.max(1) as f64 * (th - thumb_h) as f64).round() as i32;
            p.round(sbx, ty + pos, 6, thumb_h, 3, Some(pal.fg3), None);
        }
        // 横向滚动条
        let hbar_y = ty + th + 4;
        self.log_hbar = Rect::new(tx, hbar_y, tw, 6);
        if max_x > 0 {
            p.round(tx, hbar_y + 1, tw, 4, 2, Some(pal.surface2), None);
            let thumb_w = ((tw as f64 * tw as f64) / self.log_max_w.max(1) as f64)
                .max(24.0)
                .min(tw as f64) as i32;
            let pos = ((scroll_x as f64) / max_x as f64 * (tw - thumb_w) as f64).round() as i32;
            p.round(tx + pos, hbar_y + 1, thumb_w, 4, 2, Some(pal.fg3), None);
        }
        self.hit(p, tx, hbar_y - 2, tw, 10, Action::LogHGrip);
    }

    // ------------------------------------------------------------------ 关于页
    fn paint_about(&mut self, p: &mut Pen, r: Rect) {
        let pal = self.palette();
        let (px, py, pw, ph) = (r.x, r.y, r.w, r.h);
        let vx = px;
        let vy = py;
        let vw = pw;
        let vh = ph;
        if vh < 40 {
            return;
        }
        let scroll = self.scroll[Page::About.index()];
        let saved = p.g.save();
        p.g.clip(vx, vy, vw, vh);
        let content_end = {
            let mut sp = p.sub(0, -scroll, (vx, vy, vw, vh));
            self.about_content(&mut sp, px, vy, pw)
        };
        p.g.restore(saved);
        let content_h = content_end - vy;
        let max_scroll = (content_h - vh).max(0);
        self.scroll_max[Page::About.index()] = max_scroll;
        if self.scroll[Page::About.index()] > max_scroll {
            self.scroll[Page::About.index()] = max_scroll;
        }
        if max_scroll > 0 {
            let track_x = px + pw - 5;
            p.round(track_x, vy, 4, vh, 2, Some(pal.surface2), None);
            let thumb_h = ((vh as f64 * vh as f64) / content_h.max(1) as f64).max(24.0) as i32;
            let tt = ((scroll as f64) / max_scroll as f64 * (vh - thumb_h) as f64).round() as i32;
            p.round(track_x, vy + tt, 4, thumb_h, 2, Some(pal.fg3), None);
        }
    }

    fn about_content(&mut self, p: &mut Pen, x: i32, y: i32, w: i32) -> i32 {
        let pal = self.palette();
        let inner_x = x + 12;
        let inner_w = w - 24;
        let field_h = 26;
        let mut cy = y;

        // 1. 福大晚点名
        {
            let card_h = 42 + 24 + 26 + 34 + 12;
            self.draw_card(p, x, cy, w, card_h);
            p.text("福大晚点名", inner_x, cy + 12, 200, 22, fp(11), BOLD, pal.fg, DT_SINGLE_LEFT);
            let by = cy + 42;
            let ver = format!("桌面版本 v{}    项目版本 v{}", DESKTOP_VERSION, self.project_version);
            p.text(&ver, inner_x, by + 2, inner_w, 22, fp(9), BOLD, pal.fg, DT_SINGLE_LEFT);
            let rw = p.measure(REPO_URL, fp(9), NORMAL);
            p.text(REPO_URL, inner_x, by + 28, rw + 4, 22, fp(9), NORMAL, pal.accent, DT_SINGLE_LEFT);
            self.hit(p, inner_x, by + 28, rw + 4, 22, Action::OpenProject);
            let b1 = "打开项目主页";
            let b2 = "复制地址";
            let w1 = self.btn_w(p, b1, false);
            let w2 = self.btn_w(p, b2, false);
            self.draw_button(p, inner_x, by + 56, w1, 26, b1, false, true, Action::OpenProject);
            self.draw_button(p, inner_x + w1 + 8, by + 56, w2, 26, b2, false, true, Action::CopyRepo);
            cy += card_h + 12;
        }

        // 2. Windows 计划任务
        {
            let state = self.scheduled_state_text(true);
            let note = "安装后，Windows 在每个计划时刻执行一次签到，即使已关闭本程序。关闭 FMAA 时遇到短信验证会打开验证窗口；FMAA 兜底模式不打开窗口，直接改用 FMAA。";
            let note_h = p.wrap_h(note, inner_w, fp(8), NORMAL).max(16);
            let body_h = 22 + 4 + note_h + 8 + 28;
            let card_h = 42 + body_h + 12;
            self.draw_card(p, x, cy, w, card_h);
            p.text("Windows 计划任务", inner_x, cy + 12, 240, 22, fp(11), BOLD, pal.fg, DT_SINGLE_LEFT);
            let by = cy + 42;
            p.text(&state, inner_x, by, inner_w, 22, fp(9), NORMAL, pal.fg, DT_SINGLE_LEFT);
            let ny = by + 26;
            p.text(note, inner_x, ny, inner_w, note_h, fp(8), NORMAL, pal.fg3, DT_WRAP);
            let by2 = ny + note_h + 8;
            let b1 = "安装 / 更新";
            let b2 = "移除";
            let w1 = self.btn_w(p, b1, false);
            let w2 = self.btn_w(p, b2, false);
            self.draw_button(p, inner_x, by2, w1, 26, b1, false, true, Action::InstallTasks);
            self.draw_button(p, inner_x + w1 + 8, by2, w2, 26, b2, false, true, Action::RemoveTasks);
            cy += card_h + 12;
        }

        // 3. 程序设置
        {
            let check_h = 24;
            let note_row = 18;
            let combo_row = 32;
            // 计算高度
            let mut body_h = 20; // 标题“启动与关闭”
            body_h += 4 * check_h + check_h + check_h + note_row + check_h; // 4 普通 + 自启 + 时限 + 说明 + 启动检查
            body_h += combo_row * 2;
            body_h += check_h + note_row;
            body_h += 26 + 30; // 窗口与外观标题 + 主题行
            let card_h = 42 + body_h + 16;
            self.draw_card(p, x, cy, w, card_h);
            p.text("程序设置", inner_x, cy + 12, 160, 22, fp(11), BOLD, pal.fg, DT_SINGLE_LEFT);
            let note = "自动保存";
            let nw = p.measure(note, fp(8), NORMAL);
            p.text(note, inner_x + inner_w - nw, cy + 12, nw + 4, 22, fp(8), NORMAL, pal.fg3, DT_RIGHT_SINGLE);
            let mut by = cy + 42;
            p.text("启动与关闭", inner_x, by, inner_w, 20, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            by += 20 + 2;
            let items: [(&str, bool, Action); 4] = [
                ("静默启动（仅显示托盘图标）", self.set_silent_start, Action::ToggleSetting("silent_start")),
                ("关闭窗口时最小化到托盘", self.set_minimize_to_tray, Action::ToggleSetting("minimize_to_tray")),
                ("退出前显示确认", self.set_confirm_exit, Action::ToggleSetting("confirm_exit")),
                ("最小化到托盘时显示提示", self.set_tray_notifications, Action::ToggleSetting("tray_notifications")),
            ];
            for (label, checked, action) in items {
                self.draw_check(p, inner_x, by, label, checked, true, action);
                by += check_h;
            }
            self.draw_check(p, inner_x, by, "开机自启（登录 Windows 后静默运行）", self.set_autostart, true, Action::ToggleAutostart);
            by += check_h;
            self.draw_check(
                p,
                inner_x,
                by,
                "仅在 18:00–23:00 保持开机自启",
                self.set_autostart_time_limit,
                true,
                Action::ToggleSetting("autostart_time_limit"),
            );
            by += check_h;
            p.text(
                "其他时段自启后会自动退出。仍可手动打开。",
                inner_x + 22,
                by,
                inner_w - 22,
                note_row,
                fp(8),
                NORMAL,
                pal.fg3,
                DT_SINGLE_LEFT,
            );
            by += note_row;
            self.draw_check(
                p,
                inner_x,
                by,
                "启动时自动检查更新",
                self.set_check_updates_on_start,
                true,
                Action::ToggleSetting("check_updates_on_start"),
            );
            by += check_h + 4;
            // 打开窗口时显示
            let page_labels = [("overview", "概览"), ("config", "配置"), ("fmaa", "FMAA"), ("logs", "运行日志"), ("about", "关于")];
            let startup_label = page_labels
                .iter()
                .find(|(k, _)| *k == self.startup_page)
                .map(|(_, l)| *l)
                .unwrap_or("概览");
            p.text("打开窗口时显示", inner_x, by + 4, 120, 22, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            self.draw_combo(p, inner_x + 120, by + 2, 130, field_h, startup_label, true, Action::PickStartupPage);
            by += combo_row;
            let quit_labels = [("never", "不自动退出"), ("auto", "仅自动签到后"), ("always", "每次签到后")];
            let quit_label = quit_labels
                .iter()
                .find(|(k, _)| *k == self.quit_after)
                .map(|(_, l)| *l)
                .unwrap_or("仅自动签到后");
            p.text("签到完成后", inner_x, by + 4, 120, 22, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            self.draw_combo(p, inner_x + 120, by + 2, 130, field_h, quit_label, true, Action::PickQuitAfter);
            by += combo_row;
            self.draw_check(
                p,
                inner_x,
                by,
                "签到成功后关机（仅自动签到/计划任务）",
                self.set_shutdown_after_checkin,
                true,
                Action::ToggleSetting("shutdown_after_checkin"),
            );
            by += check_h;
            p.text(
                "成功后 120 秒关机。可在命令行运行 shutdown /a 取消。",
                inner_x + 22,
                by,
                inner_w - 22,
                note_row,
                fp(8),
                NORMAL,
                pal.fg3,
                DT_SINGLE_LEFT,
            );
            by += note_row + 8;
            p.text("窗口与外观", inner_x, by, inner_w, 20, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            by += 26;
            let mut ax = inner_x;
            p.text("界面主题", ax, by + 2, 64, 22, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            ax += 64 + 4;
            ax += self.draw_radio(p, ax, by + 3, "浅色", !self.dark, true, Action::SetTheme(false)) + 6;
            ax += self.draw_radio(p, ax, by + 3, "深色", self.dark, true, Action::SetTheme(true)) + 16;
            p.text("透明度", ax, by + 2, 52, 22, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
            ax += 52;
            self.draw_field(p, ax, by, 64, field_h, Field::Opacity);
            cy += card_h + 12;
        }

        // 4. 版本状态
        {
            let detail = self.update_detail.clone();
            let detail_h = p.wrap_h(&detail, inner_w, fp(9), NORMAL).max(20);
            let body_h = 30 + 6 + detail_h + 12 + 8 + 12 + 28;
            let card_h = 42 + body_h + 12;
            self.draw_card(p, x, cy, w, card_h);
            p.text("版本状态", inner_x, cy + 12, 200, 22, fp(11), BOLD, pal.fg, DT_SINGLE_LEFT);
            let note = "GitHub · Mahiroa/fzu-auto-checkin";
            let nw = p.measure(note, fp(8), NORMAL);
            p.text(note, inner_x + inner_w - nw, cy + 12, nw + 4, 22, fp(8), NORMAL, pal.fg3, DT_RIGHT_SINGLE);
            let mut by = cy + 42;
            let state = self.update_state.clone();
            p.text(&state, inner_x, by, inner_w, 30, fp(13), BOLD, pal.fg, DT_SINGLE_LEFT);
            by += 30 + 6;
            p.text(&detail, inner_x, by, inner_w, detail_h, fp(9), NORMAL, pal.fg2, DT_WRAP);
            by += detail_h + 12;
            // 进度条
            let bar_w = 260.max((inner_w / 2).min(320));
            p.round(inner_x, by, bar_w, 8, 4, Some(pal.line2), None);
            let progress = if self.update_busy {
                let t = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                let cycle = (t % 1600) as f64 / 1600.0;
                ((cycle * 0.5) as f32, 0.35f32)
            } else {
                (0.0, (self.update_progress).clamp(0.0, 1.0))
            };
            let fill_w = ((bar_w as f32) * progress.1).round() as i32;
            if fill_w > 0 {
                p.round(inner_x, by, fill_w.max(8), 8, 4, Some(pal.accent), None);
            }
            let _ = progress.0;
            by += 12 + 8;
            let b1 = "检查更新";
            let b2 = "下载并更新";
            let w1 = self.btn_w(p, b1, false);
            let w2 = self.btn_w(p, b2, true);
            self.draw_button(p, inner_x, by, w1, 28, b1, false, !self.update_busy, Action::CheckUpdates);
            self.draw_button(
                p,
                inner_x + w1 + 8,
                by,
                w2,
                28,
                b2,
                true,
                self.apply_enabled && !self.update_busy,
                Action::ApplyUpdates,
            );
            cy += card_h + 12;
        }

        // 5. 更新时保留的文件
        {
            let items = [
                "config.yaml 及 backups/ 备份",
                "desktop/ 桌面程序与本地偏好 .fzu-desktop-settings.json",
                "src/config.py 桌面配置路径适配",
                "server/data/、data/、logs/ 及日志文件",
                "上一次更新未管理的本地额外文件",
            ];
            let note = "更新前会生成代码备份；失败会自动恢复。建议先关闭其他运行中的签到程序。";
            let note_h = p.wrap_h(note, inner_w, fp(8), NORMAL).max(16);
            let body_h = items.len() as i32 * 24 + 10 + note_h;
            let card_h = 42 + body_h + 12;
            self.draw_card(p, x, cy, w, card_h);
            p.text("更新时保留的文件", inner_x, cy + 12, 240, 22, fp(11), BOLD, pal.fg, DT_SINGLE_LEFT);
            let mut by = cy + 42;
            for item in items {
                p.text(&format!("—  {item}"), inner_x, by + 2, inner_w, 22, fp(9), NORMAL, pal.fg2, DT_SINGLE_LEFT);
                by += 24;
            }
            by += 10;
            p.text(note, inner_x, by, inner_w, note_h, fp(8), NORMAL, pal.fg3, DT_WRAP);
            cy += card_h;
        }
        cy
    }

    // ------------------------------------------------------------------ 短信验证弹窗
    fn paint_sms_modal(&mut self, p: &mut Pen, lw: i32, lh: i32) {
        let pal = self.palette();
        let (tip_raw, status, error, sent, sent_at, interval, sending, verifying, trust) = {
            let sms = self.sms.as_ref().unwrap();
            (
                sms.tip.clone(),
                sms.status.clone(),
                sms.error,
                sms.sent,
                sms.sent_at,
                sms.interval,
                sms.sending,
                sms.verifying,
                sms.trust,
            )
        };
        let w = 400;
        let h = 364;
        let x = (lw - w) / 2;
        let y = (lh - h) / 2;
        // 背景压暗
        p.fill(0, 0, lw, lh, pal.bg);
        p.round(x, y, w, h, 8, Some(pal.surface), Some(pal.line));
        p.text("短信验证", x + 16, y + 12, w - 32, 26, fp(11), BOLD, pal.fg, DT_SINGLE_LEFT);
        p.text("学校要求短信二次验证", x + 16, y + 42, w - 32, 20, fp(9), NORMAL, pal.fg, DT_SINGLE_LEFT);
        if !tip_raw.is_empty() {
            let tip = format!("提示：{}", tip_raw);
            let tip = if tip.chars().count() > 46 {
                let mut s: String = tip.chars().take(45).collect();
                s.push('…');
                s
            } else {
                tip
            };
            p.text(&tip, x + 16, y + 64, w - 32, 20, fp(8), NORMAL, pal.fg2, DT_SINGLE_LEFT);
        }
        // 手机号行
        let field_w = 160;
        let mut ry = y + 92;
        p.text("手机号", x + 16, ry + 3, 60, 20, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
        self.draw_field_rect(p, x + 80, ry, field_w, 26, Field::SmsPhone, true, false);
        // 发送按钮
        let remaining = match (sent, sent_at, interval) {
            (true, Some(at), int) if int > 0 => {
                let elapsed = at.elapsed().as_secs() as i64;
                (int - elapsed).max(0)
            }
            _ => 0,
        };
        let busy = sending || verifying;
        let send_label = if sending {
            "发送中…".to_string()
        } else if verifying {
            "校验中…".to_string()
        } else if remaining > 0 {
            format!("重新发送（{remaining}s）")
        } else if sent {
            "重新发送".to_string()
        } else {
            "发送验证码".to_string()
        };
        let bw = self.btn_w(p, &send_label, false);
        self.draw_button(
            p,
            x + w - 16 - bw,
            ry,
            bw,
            26,
            &send_label,
            false,
            !busy && remaining == 0,
            Action::SmsSend,
        );
        ry += 36;
        // 验证码行
        p.text("验证码", x + 16, ry + 3, 60, 20, fp(9), BOLD, pal.fg2, DT_SINGLE_LEFT);
        self.draw_field_rect(p, x + 80, ry, field_w, 26, Field::SmsCode, true, false);
        ry += 34;
        // 信任此设备（下次免二次验证）
        self.draw_check(
            p,
            x + 16,
            ry + 2,
            "信任此设备（下次免二次验证）",
            trust,
            true,
            Action::ToggleSmsTrust,
        );
        ry += 28;
        // 状态文本（错误/进行中提示，自动换行）
        if !status.is_empty() {
            let color = if error { pal.err } else { pal.fg2 };
            p.text(&status, x + 16, ry, w - 32, 32, fp(8), NORMAL, color, DT_WRAP);
        }
        // 说明/排障提示
        let tip_lower = tip_raw.to_lowercase();
        let hint = if tip_lower.contains("非校内") || tip_lower.contains("校外") || tip_lower.contains("非校园") {
            "若已连接校园网仍弹出此窗口，通常是代理/VPN 把访问 SSO 的出口改成了校外 IP：可关闭代理后重试，或直接完成短信验证。\n勾选「信任此设备」并完成验证后，学校会记住本机，下次通常无需再次输入验证码（约 30 天）。"
        } else if sent {
            "手机号修改后需重新发送验证码；验证码通常几分钟内有效。\n勾选「信任此设备」并完成验证后，下次通常无需再次输入验证码（约 30 天）。"
        } else {
            "请确认手机号可正常接收短信，点击「发送验证码」并填写验证码。\n勾选「信任此设备」并完成验证后，学校会记住本机，下次通常无需再次输入验证码（约 30 天）。"
        };
        p.text(hint, x + 16, y + 224, w - 32, 66, fp(8), NORMAL, pal.fg3, DT_WRAP);
        // 按钮
        ry = y + h - 44;
        let cancel = "取消";
        let verify = if verifying { "校验中…" } else { "确认验证码" };
        let wc = self.btn_w(p, cancel, false);
        let wv = self.btn_w(p, verify, true);
        self.draw_button(p, x + 16, ry, wc, 28, cancel, false, !verifying, Action::SmsCancel);
        self.draw_button(
            p,
            x + w - 16 - wv,
            ry,
            wv,
            28,
            verify,
            true,
            !busy,
            Action::SmsVerify,
        );
    }
}

// 避免未使用常量告警（与 app 侧保持一致的引用）
#[allow(dead_code)]
const _REF: (&str, i32) = (FMAA_TIMING_IDLE, HEADER_H);
