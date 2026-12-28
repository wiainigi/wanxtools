//! 统一色板与 8px 圆角规范。
//!
//! 全局界面和元素均使用 [`RADIUS`]（8px）作为圆角值。

use gpui::rgb;
use std::sync::atomic::{AtomicU32, Ordering};
use wanx_core::ThemeMode;

pub const RADIUS: f32 = 8.0;

/// 当前生效的强调色（RGB），供无法直接访问 [`Palette`] 的通用控件读取。
static ACTIVE_ACCENT: AtomicU32 = AtomicU32::new(0x60a5fa);

pub fn active_accent() -> u32 {
    ACTIVE_ACCENT.load(Ordering::Relaxed)
}

/// 当前主题的正文文字颜色（RGB），供无法直接访问 [`Palette`] 的通用控件（如输入框）读取。
static ACTIVE_TEXT: AtomicU32 = AtomicU32::new(0xe6e8ee);

pub fn active_text() -> u32 {
    ACTIVE_TEXT.load(Ordering::Relaxed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub bg: u32,
    pub titlebar: u32,
    pub panel: u32,
    pub panel_2: u32,
    pub panel_3: u32,
    pub border: u32,
    pub border_hi: u32,
    pub text: u32,
    pub text_dim: u32,
    pub muted: u32,
    pub faint: u32,
    pub accent: u32,
    /// 强调色的极浅底色（随强调色动态计算，用于选中项 / 按钮底色）。
    pub accent_dim: u32,
    /// 强调色的浅色描边（随强调色动态计算）。
    pub accent_border: u32,
    pub green: u32,
    pub red: u32,
    pub close_hover: u32,
}

const DARK: Palette = Palette {
    bg: 0x0f1115,
    titlebar: 0x11141b,
    panel: 0x151821,
    panel_2: 0x1c2230,
    panel_3: 0x232a3a,
    border: 0x262c3a,
    border_hi: 0x33405a,
    text: 0xe6e8ee,
    text_dim: 0xc3c9d6,
    muted: 0x8b93a7,
    faint: 0x6b7389,
    accent: 0x60a5fa,
    accent_dim: 0x1e2c3e,
    accent_border: 0x33547c,
    green: 0x34d399,
    red: 0xf87171,
    close_hover: 0xc42b1c,
};

const LIGHT: Palette = Palette {
    bg: 0xf4f6fa,
    titlebar: 0xeceff5,
    panel: 0xffffff,
    panel_2: 0xf0f3f8,
    panel_3: 0xe4e9f2,
    border: 0xd7dde8,
    border_hi: 0xb8c3d6,
    text: 0x161b26,
    text_dim: 0x3a4356,
    muted: 0x69748a,
    faint: 0x98a2b5,
    accent: 0x2563eb,
    accent_dim: 0xe1e9fc,
    accent_border: 0xa8c1f7,
    green: 0x059669,
    red: 0xdc2626,
    close_hover: 0xdc2626,
};

fn parse_hex(hex: &str, fallback: u32) -> u32 {
    let s = hex.trim().trim_start_matches('#');
    if s.len() == 6 {
        u32::from_str_radix(s, 16).unwrap_or(fallback)
    } else {
        fallback
    }
}

/// 将颜色 `from` 向 `to` 混合 `amount`（0..=1，`amount` 为 `to` 的权重）。
fn blend(from: u32, to: u32, amount: f32) -> u32 {
    let t = amount.clamp(0.0, 1.0);
    let channel = |shift: u32| -> u32 {
        let a = ((from >> shift) & 0xff) as f32;
        let b = ((to >> shift) & 0xff) as f32;
        (a + (b - a) * t).round().clamp(0.0, 255.0) as u32
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

impl Palette {
    pub fn from_theme(mode: ThemeMode, accent_hex: &str) -> Self {
        let mut p = match mode {
            ThemeMode::Light => LIGHT,
            ThemeMode::Dark => DARK,
            ThemeMode::System => {
                if crate::win32::system_uses_light_theme() {
                    LIGHT
                } else {
                    DARK
                }
            }
        };
        let accent = parse_hex(accent_hex, p.accent);
        p.accent = accent;
        ACTIVE_ACCENT.store(accent, Ordering::Relaxed);
        ACTIVE_TEXT.store(p.text, Ordering::Relaxed);

        // 选中项 / 按钮底色与描边跟随所选强调色，而不是固定淡蓝色。
        let dark = p.bg < 0x800000;
        let base = if dark { p.bg } else { p.panel };
        // 更浅的强调色调：仅保留淡淡的主题倾向，避免选中底色过于明显。
        p.accent_dim = blend(accent, base, if dark { 0.89 } else { 0.92 });
        p.accent_border = blend(accent, base, if dark { 0.55 } else { 0.60 });
        p
    }

    pub fn accent_rgb(&self) -> gpui::Hsla {
        rgb(self.accent).into()
    }

    /// 强调色的浅色版本（偏亮），用于深色底上的小号标识文字。
    pub fn accent_soft(&self) -> u32 {
        blend(self.accent, 0xffffff, 0.38)
    }
}
