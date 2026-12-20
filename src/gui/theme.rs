//! 界面配色：与原 `desktop/desktop_app.py` 的 LIGHT / DARK 完全一致。

use windows_sys::Win32::Foundation::COLORREF;

/// 0xRRGGBB -> Windows COLORREF (0x00BBGGRR)。
pub const fn rgb(hex: u32) -> COLORREF {
    ((hex & 0xff) << 16) | (hex & 0xff00) | ((hex >> 16) & 0xff)
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: COLORREF,
    pub surface: COLORREF,
    pub surface2: COLORREF,
    pub line: COLORREF,
    pub line2: COLORREF,
    pub fg: COLORREF,
    pub fg2: COLORREF,
    pub fg3: COLORREF,
    pub accent: COLORREF,
    pub accent_fg: COLORREF,
    pub accent_soft: COLORREF,
    pub ok: COLORREF,
    pub ok_soft: COLORREF,
    pub warn: COLORREF,
    pub warn_soft: COLORREF,
    pub err: COLORREF,
    pub err_soft: COLORREF,
    pub sidebar: COLORREF,
    pub input: COLORREF,
    pub text_bg: COLORREF,
    pub text_fg: COLORREF,
}

pub const LIGHT: Palette = Palette {
    bg: rgb(0xf4f6f9),
    surface: rgb(0xffffff),
    surface2: rgb(0xf7f8fa),
    line: rgb(0xd9e0e9),
    line2: rgb(0xeceef2),
    fg: rgb(0x171b21),
    fg2: rgb(0x5b6673),
    fg3: rgb(0x667588),
    accent: rgb(0x006ec7),
    accent_fg: rgb(0xffffff),
    accent_soft: rgb(0xe9f0fc),
    ok: rgb(0x1f7a4d),
    ok_soft: rgb(0xe8f5ee),
    warn: rgb(0x8a6516),
    warn_soft: rgb(0xfbf3df),
    err: rgb(0xc0392b),
    err_soft: rgb(0xfbecea),
    sidebar: rgb(0xfafbfd),
    input: rgb(0xffffff),
    text_bg: rgb(0xffffff),
    text_fg: rgb(0x171b21),
};

pub const DARK: Palette = Palette {
    bg: rgb(0x0d0f12),
    surface: rgb(0x14171c),
    surface2: rgb(0x1a1e24),
    line: rgb(0x262b33),
    line2: rgb(0x1e232a),
    fg: rgb(0xe7eaee),
    fg2: rgb(0x9aa4b0),
    fg3: rgb(0x8994a3),
    accent: rgb(0x7aa2f7),
    accent_fg: rgb(0x0d0f12),
    accent_soft: rgb(0x1b2942),
    ok: rgb(0x5fbf8a),
    ok_soft: rgb(0x172a21),
    warn: rgb(0xd9a960),
    warn_soft: rgb(0x2b2418),
    err: rgb(0xe06c75),
    err_soft: rgb(0x2c1b1e),
    sidebar: rgb(0x101318),
    input: rgb(0x171b21),
    text_bg: rgb(0x090b0d),
    text_fg: rgb(0xe7eaee),
};

impl Palette {
    pub fn of(dark: bool) -> Self {
        if dark {
            DARK
        } else {
            LIGHT
        }
    }
}
