//! 统计工具私有配置。

use serde::{Deserialize, Serialize};
use serde_json::Value;

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsSettings {
    /// 统计鼠标：左 / 中 / 右键点击与滚轮滚动次数。
    #[serde(default = "default_true")]
    pub mouse_enabled: bool,
    /// 统计键盘：每个按键的按下次数。
    #[serde(default = "default_true")]
    pub keyboard_enabled: bool,
    /// 应用统计：统计前台应用使用时长与切换次数。
    #[serde(default = "default_true")]
    pub app_stats_enabled: bool,
}

impl Default for StatsSettings {
    fn default() -> Self {
        Self {
            mouse_enabled: true,
            keyboard_enabled: true,
            app_stats_enabled: true,
        }
    }
}

impl StatsSettings {
    pub fn from_value(value: &Value) -> Self {
        serde_json::from_value(value.clone()).unwrap_or_default()
    }

    pub fn clamp(&mut self) {}

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| Value::Object(Default::default()))
    }
}
