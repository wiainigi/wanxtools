//! 截图工具配置（保存在 config.json 的 `tools.screenshot_tool.settings`）。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// 截图保存格式（界面按 JPG、PNG、WebP 顺序展示，默认 JPG）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SaveFormat {
    #[default]
    Jpg,
    Png,
    Webp,
}

impl SaveFormat {
    pub const ALL: [SaveFormat; 3] = [SaveFormat::Jpg, SaveFormat::Png, SaveFormat::Webp];

    pub fn label(self) -> &'static str {
        match self {
            SaveFormat::Png => "PNG",
            SaveFormat::Jpg => "JPG",
            SaveFormat::Webp => "WebP",
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            SaveFormat::Png => "png",
            SaveFormat::Jpg => "jpg",
            SaveFormat::Webp => "webp",
        }
    }
}

/// 取色颜色显示模式：HEX / RGB / HSL（在截图放大镜中按 Shift 循环切换并持久化）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ColorMode {
    #[default]
    Hex,
    Rgb,
    Hsl,
}

impl ColorMode {
    pub const ALL: [Self; 3] = [Self::Hex, Self::Rgb, Self::Hsl];

    pub fn label(self) -> &'static str {
        match self {
            ColorMode::Hex => "HEX",
            ColorMode::Rgb => "RGB",
            ColorMode::Hsl => "HSL",
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            ColorMode::Hex => ColorMode::Rgb,
            ColorMode::Rgb => ColorMode::Hsl,
            ColorMode::Hsl => ColorMode::Hex,
        }
    }

    /// 根据 RGB 值生成复制到剪贴板的文本。
    pub fn format(self, rgb: u32) -> String {
        let r = (rgb >> 16) & 0xff;
        let g = (rgb >> 8) & 0xff;
        let b = rgb & 0xff;
        match self {
            ColorMode::Hex => format!("#{r:02X}{g:02X}{b:02X}"),
            ColorMode::Rgb => format!("rgb({r}, {g}, {b})"),
            ColorMode::Hsl => {
                let (h, s, l) = rgb_to_hsl(r, g, b);
                format!("hsl({h:.0}, {s:.0}%, {l:.0}%)")
            }
        }
    }
}

/// 0..255 RGB 转 HSL：H 0..360、S/L 0..100。
pub fn rgb_to_hsl(r: u32, g: u32, b: u32) -> (f32, f32, f32) {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d <= 1e-6 {
        return (0.0, 0.0, l * 100.0);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if (max - rf).abs() < 1e-6 {
        (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
    } else if (max - gf).abs() < 1e-6 {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    };
    h *= 60.0;
    (h, s * 100.0, l * 100.0)
}

/// 画质档位（GIF / 视频录制共用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Quality {
    Low,
    #[default]
    Medium,
    High,
}

impl Quality {
    pub const ALL: [Quality; 3] = [Quality::Low, Quality::Medium, Quality::High];

    pub fn label(self) -> &'static str {
        match self {
            Quality::Low => "低",
            Quality::Medium => "中",
            Quality::High => "高",
        }
    }
}

/// 标注线条样式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum LineStyle {
    #[default]
    Solid,
    Double,
    Dashed,
    DoubleDashed,
    Wavy,
}

impl LineStyle {
    pub const ALL: [LineStyle; 5] = [
        LineStyle::Solid,
        LineStyle::Double,
        LineStyle::Dashed,
        LineStyle::DoubleDashed,
        LineStyle::Wavy,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LineStyle::Solid => "实线",
            LineStyle::Double => "双实线",
            LineStyle::Dashed => "虚线",
            LineStyle::DoubleDashed => "双虚线",
            LineStyle::Wavy => "波浪线",
        }
    }
}

/// 单个绘制工具的样式设置（按工具分别持久化）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DrawStyle {
    /// 线条粗细 / 文本字重档位。
    pub width: f32,
    /// 线条样式。
    pub style: LineStyle,
    /// 不透明度百分比（0–100）。
    pub opacity: u32,
    /// 颜色 0xRRGGBB；0 表示使用当前主题强调色。
    pub color: u32,
}

impl Default for DrawStyle {
    fn default() -> Self {
        Self {
            width: 3.0,
            style: LineStyle::Solid,
            opacity: 100,
            color: 0,
        }
    }
}

impl DrawStyle {
    pub fn clamped(mut self) -> Self {
        self.width = self.width.clamp(1.0, 60.0);
        self.opacity = self.opacity.min(100);
        self.color &= 0x00ff_ffff;
        self
    }

    pub fn alpha(self) -> f32 {
        (self.opacity.min(100) as f32) / 100.0
    }
}

/// 预置的 7 个常用标注颜色。
pub const PRESET_COLORS: [u32; 7] = [
    0xff3b30, 0xff9500, 0xffd60a, 0x34c759, 0x0a84ff, 0xbf5af2, 0xffffff,
];

/// 某工具在未配置时的默认绘制样式。
pub fn default_draw_style(key: &str, accent: u32) -> DrawStyle {
    match key {
        "highlighter" => DrawStyle {
            width: 18.0,
            style: LineStyle::Solid,
            opacity: 60,
            color: accent & 0x00ff_ffff,
        },
        // 橡皮擦：宽度即擦除直径（像素）。
        "eraser" => DrawStyle {
            width: 24.0,
            style: LineStyle::Solid,
            opacity: 100,
            color: accent & 0x00ff_ffff,
        },
        _ => DrawStyle {
            width: 3.0,
            style: LineStyle::Solid,
            opacity: 100,
            color: accent & 0x00ff_ffff,
        },
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ShotSettings {
    /// 屏幕截图功能开关：关闭后按快捷键不进入截图模式。
    pub capture_enabled: bool,
    /// 放大镜取色默认颜色模式（Shift 切换后自动保存）。
    pub color_mode: ColorMode,
    /// 截图保存格式。
    pub save_format: SaveFormat,
    /// 截图保存质量（10–100，步进 10，默认 80），JPG / PNG / WebP 均按该值控制压缩。
    pub save_quality: u32,
    /// 截图标记边框粗细（选区 / 录制 / 钉图共同使用）。
    pub border_width: u32,
    /// 截图状态遮罩透明度百分比（20–100，步进 5）：值越大遮罩越透明，保留的画面亮度越高。
    pub mask_transparency: u32,
    /// GIF 录制帧率。
    pub gif_fps: u32,
    /// GIF 录制图像质量。
    pub gif_quality: Quality,
    /// 视频录制帧率。
    pub video_fps: u32,
    /// 视频录制画质。
    pub video_quality: Quality,
    /// 视频录制是否录制电脑音频（系统回放）。
    pub record_system_audio: bool,
    /// 视频录制是否录制麦克风。
    pub record_mic: bool,
    /// 视频录制时是否显示悬浮工具栏（关闭时可用 F9 或单击托盘图标停止）。
    pub show_video_toolbar: bool,
    /// 备份截图：每次截图与钉图图片额外保存一份到 `data/screenshot/{capture,pin}`。
    pub backup_shot: bool,
    /// 备份 GIF 录制：每次录制完成后额外保存一份到 `data/screenshot/gif`。
    pub backup_gif: bool,
    /// 备份视频录制：每次录制完成后额外保存一份到 `data/screenshot/video`。
    pub backup_video: bool,
    /// 备份屏幕标注：每次保存标注时额外保存一份到 `data/screenshot/annot`（默认开启）。
    pub backup_annot: bool,
    /// 屏幕标注工具栏位置（屏幕坐标，记住拖动后的位置）。
    #[serde(default)]
    pub annot_bar_pos: Option<(i32, i32)>,
    /// 翻译工具面板位置与尺寸（x, y, w, h；记住拖动与缩放后的几何）。
    #[serde(default)]
    pub translate_panel_geom: Option<(i32, i32, i32, i32)>,
    /// 各绘制工具的样式参数（键：rect / ellipse / line / highlighter / arrow / text / number）。
    pub draw_tools: BTreeMap<String, DrawStyle>,
}

impl Default for ShotSettings {
    fn default() -> Self {
        Self {
            capture_enabled: true,
            color_mode: ColorMode::Hex,
            save_format: SaveFormat::Jpg,
            save_quality: 80,
            border_width: 2,
            mask_transparency: 60,
            gif_fps: 10,
            gif_quality: Quality::Medium,
            video_fps: 24,
            video_quality: Quality::Medium,
            record_system_audio: false,
            record_mic: false,
            show_video_toolbar: true,
            backup_shot: false,
            backup_gif: false,
            backup_video: false,
            backup_annot: true,
            annot_bar_pos: None,
            translate_panel_geom: None,
            draw_tools: BTreeMap::new(),
        }
    }
}

impl ShotSettings {
    pub fn from_value(value: &Value) -> Self {
        let mut s: Self = serde_json::from_value(value.clone()).unwrap_or_default();
        s.clamp();
        s
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    pub fn clamp(&mut self) {
        self.gif_fps = self.gif_fps.clamp(5, 30);
        self.video_fps = self.video_fps.clamp(10, 60);
        self.save_quality = self.save_quality.clamp(10, 100);
        self.save_quality = ((self.save_quality + 5) / 10 * 10).clamp(10, 100);
        self.border_width = self.border_width.clamp(1, 8);
        self.mask_transparency =
            ((self.mask_transparency.clamp(20, 100) + 2) / 5 * 5).clamp(20, 100);
        for style in self.draw_tools.values_mut() {
            *style = (*style).clamped();
        }
    }

    /// 读取某绘制工具的样式（缺省时按主题色生成默认值）。
    pub fn draw_style(&self, key: &str, accent: u32) -> DrawStyle {
        match self.draw_tools.get(key) {
            Some(st) => {
                let mut st = st.clamped();
                if st.color == 0 {
                    st.color = accent & 0x00ff_ffff;
                }
                st
            }
            None => default_draw_style(key, accent),
        }
    }

    /// 写入某绘制工具样式（颜色 0 会被替换为实际主题色）。
    pub fn set_draw_style(&mut self, key: &str, style: DrawStyle, accent: u32) {
        let mut style = style.clamped();
        if style.color == 0 {
            style.color = accent & 0x00ff_ffff;
        }
        self.draw_tools.insert(key.to_string(), style);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_mode_cycles_and_formats_hsl() {
        let mut m = ColorMode::Hex;
        m = m.toggled();
        assert_eq!(m, ColorMode::Rgb);
        m = m.toggled();
        assert_eq!(m, ColorMode::Hsl);
        assert_eq!(m.toggled(), ColorMode::Hex);
        assert_eq!(ColorMode::Hsl.format(0xff0000), "hsl(0, 100%, 50%)");
        assert_eq!(ColorMode::Hsl.format(0x00ff00), "hsl(120, 100%, 50%)");
        assert_eq!(ColorMode::Hsl.format(0x0000ff), "hsl(240, 100%, 50%)");
        assert_eq!(ColorMode::Hsl.format(0x808080), "hsl(0, 0%, 50%)");
    }

    #[test]
    fn save_format_order_and_default_is_jpg() {
        assert_eq!(SaveFormat::default(), SaveFormat::Jpg);
        assert_eq!(
            SaveFormat::ALL,
            [SaveFormat::Jpg, SaveFormat::Png, SaveFormat::Webp]
        );
    }

    #[test]
    fn save_quality_is_ten_step_and_default_80() {
        let mut s = ShotSettings::default();
        assert_eq!(s.save_quality, 80);
        assert_eq!(s.save_format, SaveFormat::Jpg);
        for (input, expect) in [
            (10, 10),
            (14, 10),
            (15, 20),
            (84, 80),
            (99, 100),
            (100, 100),
        ] {
            s.save_quality = input;
            s.clamp();
            assert_eq!(s.save_quality, expect, "input {input}");
        }
        s.save_quality = 0;
        s.clamp();
        assert_eq!(s.save_quality, 10);
        s.save_quality = 200;
        s.clamp();
        assert_eq!(s.save_quality, 100);
        let parsed = ShotSettings::from_value(&serde_json::json!({"save_quality": 53}));
        assert_eq!(parsed.save_quality, 50);
        let old = ShotSettings::from_value(&serde_json::json!({"save_format": "png"}));
        assert_eq!(old.save_format, SaveFormat::Png);
    }
}
