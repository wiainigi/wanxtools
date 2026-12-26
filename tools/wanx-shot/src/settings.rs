//! 截图工具配置（保存在 config.json 的 `tools.screenshot_tool.settings`）。

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 取色颜色显示模式：HEX 或 RGB（在截图放大镜中按 Shift 切换并持久化）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ColorMode {
    #[default]
    Hex,
    Rgb,
}

impl ColorMode {
    pub fn label(self) -> &'static str {
        match self {
            ColorMode::Hex => "HEX",
            ColorMode::Rgb => "RGB",
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            ColorMode::Hex => ColorMode::Rgb,
            ColorMode::Rgb => ColorMode::Hex,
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
        }
    }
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ShotSettings {
    /// 屏幕截图功能开关：关闭后按快捷键不进入截图模式。
    pub capture_enabled: bool,
    /// 放大镜取色默认颜色模式（Shift 切换后自动保存）。
    pub color_mode: ColorMode,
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
}

impl Default for ShotSettings {
    fn default() -> Self {
        Self {
            capture_enabled: true,
            color_mode: ColorMode::Hex,
            gif_fps: 10,
            gif_quality: Quality::Medium,
            video_fps: 24,
            video_quality: Quality::Medium,
            record_system_audio: false,
            record_mic: false,
            show_video_toolbar: true,
        }
    }
}

impl ShotSettings {
    pub fn from_value(value: &Value) -> Self {
        serde_json::from_value(value.clone()).unwrap_or_default()
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    pub fn clamp(&mut self) {
        self.gif_fps = self.gif_fps.clamp(5, 30);
        self.video_fps = self.video_fps.clamp(10, 60);
    }
}
