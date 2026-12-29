//! 标注工具栏、二级设置栏与翻译面板共用的浅色 / 深色色板。
//!
//! 色值与主程序 `wanx_ui::theme::Palette` 的深色 / 浅色方案保持一致，
//! 保证独立 Win32 窗口（标注工具栏、悬停浮窗、翻译面板）在浅色主题下同样可读。

/// 独立工具窗口使用的主题色板（不透明 ARGB，GDI 绘制时忽略 alpha 字节）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ShotPalette {
    /// 是否为深色主题。
    pub dark: bool,
    /// 面板窗口底色（翻译面板 / 结果卡片外侧）。
    pub window_bg: u32,
    /// 工具栏 / 面板卡片底色。
    pub panel: u32,
    /// 输入框底色。
    pub edit_bg: u32,
    /// 按钮 / 标签底色。
    pub chip: u32,
    /// 按钮悬停底色。
    pub chip_hover: u32,
    /// 面板 / 卡片描边。
    pub border: u32,
    /// 按钮 / 输入框描边。
    pub chip_border: u32,
    /// 正文文字。
    pub text: u32,
    /// 次要 / 弱化文字。
    pub text_dim: u32,
    /// 默认图标颜色。
    pub icon: u32,
    /// 缩放手柄 / 拖动把手颜色。
    pub grip: u32,
    /// 面板投影颜色（浅色主题使用浅灰投影，避免出现黑边）。
    pub shadow: u32,
    /// 悬停名称浮窗底色。
    pub tip_bg: u32,
    /// 数值输入框处于编辑态时的底色。
    pub edit_focus_bg: u32,
}

const DARK: ShotPalette = ShotPalette {
    dark: true,
    window_bg: 0xFF16_1C28,
    panel: 0xFF16_1C28,
    edit_bg: 0xFF0F_1522,
    chip: 0xFF22_2B3C,
    chip_hover: 0xFF2C_374D,
    border: 0xFF2F_3C54,
    chip_border: 0xFF3A_4863,
    text: 0xFFE8_EBF2,
    text_dim: 0xFF8E_9BB3,
    icon: 0xFFD5_DBE7,
    grip: 0xFF8B_93A7,
    shadow: 0xFF05_070C,
    tip_bg: 0xFF0F_1420,
    edit_focus_bg: 0xFF0F_1726,
};

const LIGHT: ShotPalette = ShotPalette {
    dark: false,
    window_bg: 0xFFF4_F6FA,
    panel: 0xFFFF_FFFF,
    edit_bg: 0xFFF7_F9FC,
    chip: 0xFFF0_F3F8,
    chip_hover: 0xFFE4_E9F2,
    border: 0xFFD7_DDE8,
    chip_border: 0xFFC9_D2E0,
    text: 0xFF16_1B26,
    text_dim: 0xFF69_748A,
    icon: 0xFF3A_4356,
    grip: 0xFF98_A2B5,
    shadow: 0xFFDD_E3EC,
    tip_bg: 0xFFFF_FFFF,
    edit_focus_bg: 0xFFF0_F6FF,
};

impl ShotPalette {
    pub fn for_dark(dark: bool) -> Self {
        if dark { DARK } else { LIGHT }
    }

    /// 结果卡片底色：深色主题比窗口底色略亮，浅色主题与面板同为白色。
    pub fn card(&self) -> u32 {
        if self.dark { 0xFF1E_2636 } else { 0xFFFF_FFFF }
    }

    /// 强调色填充上的前景色（图标 / 文字）：强调色偏亮时用深色，偏暗时用白色。
    pub fn on_accent(accent: u32) -> u32 {
        let (r, g, b) = crate::gdi::channels(accent);
        let lum = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
        if lum > 150.0 {
            0xFF0B_0E14
        } else {
            0xFFFF_FFFF
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_and_dark_palettes_are_distinct_and_contrasting() {
        let dark = ShotPalette::for_dark(true);
        let light = ShotPalette::for_dark(false);
        assert!(dark.dark && !light.dark);
        assert_ne!(dark.panel, light.panel);
        assert_ne!(dark.text, light.text);
        // 深色主题：深底浅字；浅色主题：浅底深字。
        let lum = |c: u32| {
            let (r, g, b) = crate::gdi::channels(c);
            0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32
        };
        assert!(lum(dark.panel) < 80.0 && lum(dark.text) > 180.0);
        assert!(lum(light.panel) > 220.0 && lum(light.text) < 80.0);
        assert!(lum(light.edit_bg) > 200.0, "浅色主题输入框应为浅底");
        assert_ne!(dark.card(), light.card());
        // 强调色上的前景色按亮度自动取反。
        assert_eq!(ShotPalette::on_accent(0x60A5FA), 0xFF0B_0E14);
        assert_eq!(ShotPalette::on_accent(0x2563EB), 0xFFFF_FFFF);
    }
}
