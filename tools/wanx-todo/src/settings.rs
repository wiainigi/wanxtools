//! 待办记事工具私有配置。

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 屏幕贴边方向：小胶囊贴靠屏幕左侧或右侧。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DockSide {
    Left,
    #[default]
    Right,
}

fn default_true() -> bool {
    true
}

/// 待办记事设置：通过 `HostEvent::SyncTodo` 即时同步到吸边胶囊与右键面板。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoSettings {
    /// 贴边方向：屏幕左侧或右侧。
    #[serde(default)]
    pub dock_side: DockSide,
    /// 全屏避让：检测到全屏程序运行时隐藏贴边胶囊（默认开启）。
    #[serde(default = "default_true")]
    pub hide_in_fullscreen: bool,
}

impl Default for TodoSettings {
    fn default() -> Self {
        Self {
            dock_side: DockSide::default(),
            hide_in_fullscreen: true,
        }
    }
}

impl TodoSettings {
    pub fn from_value(value: &Value) -> Self {
        serde_json::from_value(value.clone()).unwrap_or_default()
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| Value::Object(Default::default()))
    }
}
