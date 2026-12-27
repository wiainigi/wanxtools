//! 剪贴板工具私有配置。

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_ITEMS_MIN: usize = 10;
pub const MAX_ITEMS_MAX: usize = 1000;
pub const MAX_ITEMS_DEFAULT: usize = 200;

fn default_max_items() -> usize {
    MAX_ITEMS_DEFAULT
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardSettings {
    /// 剪贴板面板中显示的最大条目数。
    #[serde(default = "default_max_items")]
    pub max_items: usize,
    /// 是否拦截 Win+V 并用自实现剪贴板面板替换系统剪贴板历史。
    #[serde(default)]
    pub replace_win_v: bool,
}

impl Default for ClipboardSettings {
    fn default() -> Self {
        Self {
            max_items: MAX_ITEMS_DEFAULT,
            replace_win_v: false,
        }
    }
}

impl ClipboardSettings {
    pub fn clamp(&mut self) {
        self.max_items = self.max_items.clamp(MAX_ITEMS_MIN, MAX_ITEMS_MAX);
    }

    pub fn from_value(value: &Value) -> Self {
        let mut s: Self = serde_json::from_value(value.clone()).unwrap_or_default();
        s.clamp();
        s
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| Value::Object(Default::default()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_clamp_and_roundtrip() {
        let mut s = ClipboardSettings {
            max_items: 1,
            replace_win_v: true,
        };
        s.clamp();
        assert_eq!(s.max_items, MAX_ITEMS_MIN);
        let back = ClipboardSettings::from_value(&s.to_value());
        assert_eq!(back, s);
        let mut s2 = ClipboardSettings::default();
        s2.max_items = 99999;
        s2.clamp();
        assert_eq!(s2.max_items, MAX_ITEMS_MAX);
    }
}
