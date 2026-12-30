//! 健康工作工具私有配置：久坐提醒、连续使用提醒与护眼提醒。

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const SEDENTARY_MIN_MINUTES: u32 = 5;
pub const SEDENTARY_MAX_MINUTES: u32 = 240;
pub const SEDENTARY_DEFAULT_MINUTES: u32 = 45;
pub const CONTINUOUS_MIN_MINUTES: u32 = 1;
pub const CONTINUOUS_MAX_MINUTES: u32 = 480;
/// 连续使用提醒默认 15 分钟：避免与久坐（45 分钟）、护眼（20 分钟）叠加后高频打扰。
pub const CONTINUOUS_DEFAULT_MINUTES: u32 = 15;
pub const EYE_MIN_MINUTES: u32 = 5;
pub const EYE_MAX_MINUTES: u32 = 180;
pub const EYE_DEFAULT_MINUTES: u32 = 20;
/// 三类提醒的默认提示文案（用户可在设置中自定义）。
pub const DEFAULT_SEDENTARY_MESSAGE: &str = "起身活动一下，给身体松松绑吧～";
pub const DEFAULT_CONTINUOUS_MESSAGE: &str = "已经忙碌一阵子啦，休息片刻再继续吧～";
pub const DEFAULT_EYE_MESSAGE: &str = "看看远处，眨眨眼，让眼睛歇一歇～";

/// 连续使用判定的空闲中断阈值（秒）：无输入达到该时长视为一次休息。
pub const CONTINUOUS_IDLE_RESET_SECS: u64 = 120;
/// 连续使用计时暂停阈值（秒）：无输入超过该时长暂停累计，未达到休息阈值时保留已累计时长。
pub const CONTINUOUS_IDLE_PAUSE_SECS: u64 = 60;
/// 久坐累计的离开重置阈值（秒）：无输入达到 10 分钟视为一次起身活动。
pub const SEDENTARY_BREAK_RESET_SECS: u64 = 10 * 60;
/// 久坐计时暂停阈值（秒）：无输入超过该时长视为短暂离席，暂停累计但不清零。
pub const SEDENTARY_IDLE_PAUSE_SECS: u64 = 3 * 60;
/// 提醒小卡片自动关闭倒计时（秒）。
pub const REMINDER_AUTO_CLOSE_SECS: u32 = 30;

fn default_true() -> bool {
    true
}
fn default_sedentary() -> u32 {
    SEDENTARY_DEFAULT_MINUTES
}
fn default_continuous() -> u32 {
    CONTINUOUS_DEFAULT_MINUTES
}
fn default_eye() -> u32 {
    EYE_DEFAULT_MINUTES
}
fn default_sedentary_message() -> String {
    DEFAULT_SEDENTARY_MESSAGE.to_string()
}
fn default_continuous_message() -> String {
    DEFAULT_CONTINUOUS_MESSAGE.to_string()
}
fn default_eye_message() -> String {
    DEFAULT_EYE_MESSAGE.to_string()
}
fn default_theme_dark() -> bool {
    true
}
fn default_theme_accent() -> u32 {
    0x60a5fa
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthSettings {
    #[serde(default = "default_true")]
    pub sedentary_enabled: bool,
    #[serde(default = "default_sedentary")]
    pub sedentary_minutes: u32,
    #[serde(default = "default_true")]
    pub continuous_enabled: bool,
    #[serde(default = "default_continuous")]
    pub continuous_minutes: u32,
    #[serde(default = "default_true")]
    pub eye_enabled: bool,
    #[serde(default = "default_eye")]
    pub eye_minutes: u32,
    /// 久坐提醒自定义提示内容（留空回退默认文案）。
    #[serde(default = "default_sedentary_message")]
    pub sedentary_message: String,
    /// 连续使用提醒自定义提示内容（留空回退默认文案）。
    #[serde(default = "default_continuous_message")]
    pub continuous_message: String,
    /// 护眼提醒自定义提示内容（留空回退默认文案）。
    #[serde(default = "default_eye_message")]
    pub eye_message: String,
    /// 全屏程序运行期间不弹出提醒（默认开启）。
    #[serde(default = "default_true")]
    pub suppress_in_fullscreen: bool,
    /// 运行时主题信息（不写入配置）：提醒弹窗按主题切换深浅配色与强调色。
    #[serde(skip, default = "default_theme_dark")]
    pub theme_dark: bool,
    /// 运行时主题强调色（不写入配置，`RRGGBB`）。
    #[serde(skip, default = "default_theme_accent")]
    pub theme_accent: u32,
}

impl Default for HealthSettings {
    fn default() -> Self {
        Self {
            sedentary_enabled: true,
            sedentary_minutes: SEDENTARY_DEFAULT_MINUTES,
            continuous_enabled: true,
            continuous_minutes: CONTINUOUS_DEFAULT_MINUTES,
            eye_enabled: true,
            eye_minutes: EYE_DEFAULT_MINUTES,
            sedentary_message: default_sedentary_message(),
            continuous_message: default_continuous_message(),
            eye_message: default_eye_message(),
            suppress_in_fullscreen: true,
            theme_dark: default_theme_dark(),
            theme_accent: default_theme_accent(),
        }
    }
}

fn read_bool(obj: &Map<String, Value>, key: &str, dst: &mut bool) {
    if let Some(v) = obj.get(key).and_then(Value::as_bool) {
        *dst = v;
    }
}

fn read_u32(obj: &Map<String, Value>, key: &str, dst: &mut u32) {
    if let Some(v) = obj.get(key).and_then(Value::as_u64) {
        if v <= u32::MAX as u64 {
            *dst = v as u32;
        }
    }
}

fn read_string(obj: &Map<String, Value>, key: &str, dst: &mut String) {
    if let Some(v) = obj.get(key).and_then(Value::as_str) {
        *dst = v.to_string();
    }
}

impl HealthSettings {
    pub fn clamp(&mut self) {
        self.sedentary_minutes = self
            .sedentary_minutes
            .clamp(SEDENTARY_MIN_MINUTES, SEDENTARY_MAX_MINUTES);
        self.continuous_minutes = self
            .continuous_minutes
            .clamp(CONTINUOUS_MIN_MINUTES, CONTINUOUS_MAX_MINUTES);
        self.eye_minutes = self.eye_minutes.clamp(EYE_MIN_MINUTES, EYE_MAX_MINUTES);
    }

    /// 逐字段容错解析：单个字段损坏时仅回退该字段默认值，其余自定义设置不受影响。
    pub fn from_value(value: &Value) -> Self {
        let mut s = Self::default();
        let Some(obj) = value.as_object() else {
            return s;
        };
        read_bool(obj, "sedentary_enabled", &mut s.sedentary_enabled);
        read_u32(obj, "sedentary_minutes", &mut s.sedentary_minutes);
        read_bool(obj, "continuous_enabled", &mut s.continuous_enabled);
        read_u32(obj, "continuous_minutes", &mut s.continuous_minutes);
        read_bool(obj, "eye_enabled", &mut s.eye_enabled);
        read_u32(obj, "eye_minutes", &mut s.eye_minutes);
        read_string(obj, "sedentary_message", &mut s.sedentary_message);
        read_string(obj, "continuous_message", &mut s.continuous_message);
        read_string(obj, "eye_message", &mut s.eye_message);
        read_bool(obj, "suppress_in_fullscreen", &mut s.suppress_in_fullscreen);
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
        let mut s = HealthSettings::default();
        s.sedentary_minutes = 1;
        s.continuous_minutes = 9999;
        s.eye_minutes = 0;
        s.clamp();
        assert_eq!(s.sedentary_minutes, SEDENTARY_MIN_MINUTES);
        assert_eq!(s.continuous_minutes, CONTINUOUS_MAX_MINUTES);
        assert_eq!(s.eye_minutes, EYE_MIN_MINUTES);
        // 连续使用提醒默认 15 分钟、步进 1 分钟（下限 1 分钟）。
        assert_eq!(CONTINUOUS_DEFAULT_MINUTES, 15);
        assert_eq!(CONTINUOUS_MIN_MINUTES, 1);
        let back = HealthSettings::from_value(&s.to_value());
        assert_eq!(back, s);
        // 运行时主题字段不写入配置，读取时回退默认。
        assert!(back.theme_dark);
        assert_eq!(back.theme_accent, 0x60a5fa);
        assert_eq!(SEDENTARY_BREAK_RESET_SECS, 600);
        assert_eq!(SEDENTARY_IDLE_PAUSE_SECS, 180);
        assert_eq!(CONTINUOUS_IDLE_RESET_SECS, 120);
        assert_eq!(CONTINUOUS_IDLE_PAUSE_SECS, 60);
    }

    #[test]
    fn from_value_keeps_valid_fields_when_one_is_corrupt() {
        let mut obj = serde_json::Map::new();
        obj.insert("sedentary_minutes".into(), Value::from("not_a_number"));
        obj.insert("eye_minutes".into(), Value::from(35));
        obj.insert("eye_enabled".into(), Value::from(false));
        obj.insert("sedentary_message".into(), Value::from("自定义久坐文案"));
        obj.insert("suppress_in_fullscreen".into(), Value::from(false));
        let s = HealthSettings::from_value(&Value::Object(obj));
        assert_eq!(s.sedentary_minutes, SEDENTARY_DEFAULT_MINUTES);
        assert_eq!(s.eye_minutes, 35);
        assert!(!s.eye_enabled);
        assert_eq!(s.sedentary_message, "自定义久坐文案");
        assert!(!s.suppress_in_fullscreen);
    }
}
