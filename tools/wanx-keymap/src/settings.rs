//! 按键映射私有配置：单键映射（一个按键 → 另一个按键）与多键映射
//! （多个按键组合 → 单个或多个按键组合）。

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 按键回显停留时长（毫秒）范围与步进。
pub const KEY_ECHO_DURATION_MIN_MS: u32 = 1000;
pub const KEY_ECHO_DURATION_MAX_MS: u32 = 5000;
pub const KEY_ECHO_DURATION_STEP_MS: u32 = 100;
pub const KEY_ECHO_DURATION_DEFAULT_MS: u32 = 2000;
/// 按键回显键帽高度（像素）。
pub const KEY_ECHO_SIZE_MIN: u32 = 32;
pub const KEY_ECHO_SIZE_MAX: u32 = 96;
pub const KEY_ECHO_SIZE_STEP: u32 = 4;
pub const KEY_ECHO_SIZE_DEFAULT: u32 = 56;
/// 按键回显透明度百分比：0% 为完全不透明，90% 为最透明，步进 10%，默认 20%。
pub const KEY_ECHO_TRANSPARENCY_MIN: u32 = 0;
pub const KEY_ECHO_TRANSPARENCY_MAX: u32 = 90;
pub const KEY_ECHO_TRANSPARENCY_STEP: u32 = 10;
pub const KEY_ECHO_TRANSPARENCY_DEFAULT: u32 = 20;

/// 按键回显位置（屏幕八方向）。
pub const KEY_ECHO_POSITIONS: [(&str, &str); 8] = [
    ("tl", "左上"),
    ("tc", "上中"),
    ("tr", "右上"),
    ("ml", "左中"),
    ("mr", "右中"),
    ("bl", "左下"),
    ("bc", "下中"),
    ("br", "右下"),
];

fn default_true() -> bool {
    true
}
fn default_device() -> String {
    DEVICE_ALL.into()
}
fn default_key_echo_pos() -> String {
    "tr".into()
}
fn default_key_echo_duration() -> u32 {
    KEY_ECHO_DURATION_DEFAULT_MS
}
fn default_key_echo_size() -> u32 {
    KEY_ECHO_SIZE_DEFAULT
}
fn default_key_echo_transparency() -> u32 {
    KEY_ECHO_TRANSPARENCY_DEFAULT
}
fn default_theme_dark() -> bool {
    true
}
fn default_theme_accent() -> u32 {
    0x60a5fa
}

/// 键盘归属：全部键盘（旧配置默认，对所有键盘生效）。
pub const DEVICE_ALL: &str = "all";
/// 键盘归属：本机键盘（笔记本电脑内置键盘）。
pub const DEVICE_INTERNAL: &str = "internal";
/// 键盘归属：外部键盘（外接的所有键盘）。
pub const DEVICE_EXTERNAL: &str = "external";

/// 规范化键盘归属名称。
pub fn normalize_device(input: &str) -> String {
    match input.trim().to_ascii_lowercase().as_str() {
        "internal" | "本机" | "本机键盘" => DEVICE_INTERNAL.into(),
        "external" | "外部" | "外部键盘" => DEVICE_EXTERNAL.into(),
        _ => DEVICE_ALL.into(),
    }
}

/// 单键映射：`from` 为源按键，`to` 为目标按键（均为规范化按键名）；
/// `device` 记录该映射来自哪个键盘（本机 / 外部 / 全部）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SingleMapping {
    pub from: String,
    pub to: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 键盘归属：`all` / `internal` / `external`。
    #[serde(default = "default_device")]
    pub device: String,
}

/// 多键映射：`from` 为源按键组合（至少两个按键），`to` 为目标按键组合（至少一个按键）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComboMapping {
    pub from: Vec<String>,
    pub to: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 键盘归属：`all` / `internal` / `external`。
    #[serde(default = "default_device")]
    pub device: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeymapSettings {
    #[serde(default)]
    pub singles: Vec<SingleMapping>,
    #[serde(default)]
    pub combos: Vec<ComboMapping>,
    /// 按键回显：按键时在屏幕指定位置显示当前按键 / 组合键。
    #[serde(default)]
    pub key_echo_enabled: bool,
    /// 按键回显位置：屏幕八方向之一（tl/tc/tr/ml/mr/bl/bc/br）。
    #[serde(default = "default_key_echo_pos")]
    pub key_echo_pos: String,
    /// 按键回显停留时长（毫秒，1000–5000，步进 100）。
    #[serde(default = "default_key_echo_duration")]
    pub key_echo_duration_ms: u32,
    /// 按键回显键帽高度（像素，32–96，步进 4）。
    #[serde(default = "default_key_echo_size")]
    pub key_echo_size_px: u32,
    /// 按键回显透明度百分比（0–90，步进 10，默认 20；数值越大越透明）。
    #[serde(default = "default_key_echo_transparency")]
    pub key_echo_transparency: u32,
    /// 运行时主题信息（不写入配置）：按键回显深浅色。
    #[serde(skip, default = "default_theme_dark")]
    pub theme_dark: bool,
    /// 运行时主题强调色（不写入配置，`RRGGBB`）。
    #[serde(skip, default = "default_theme_accent")]
    pub theme_accent: u32,
}

impl Default for KeymapSettings {
    fn default() -> Self {
        Self {
            singles: Vec::new(),
            combos: Vec::new(),
            key_echo_enabled: false,
            key_echo_pos: default_key_echo_pos(),
            key_echo_duration_ms: KEY_ECHO_DURATION_DEFAULT_MS,
            key_echo_size_px: KEY_ECHO_SIZE_DEFAULT,
            key_echo_transparency: KEY_ECHO_TRANSPARENCY_DEFAULT,
            theme_dark: default_theme_dark(),
            theme_accent: default_theme_accent(),
        }
    }
}

impl KeymapSettings {
    pub fn from_value(value: &Value) -> Self {
        let mut s: Self = serde_json::from_value(value.clone()).unwrap_or_default();
        s.sanitize();
        s
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| Value::Object(Default::default()))
    }

    /// 规范化并清理无效 / 重复的映射项（配置加载与界面提交时均调用）。
    pub fn sanitize(&mut self) {
        let mut singles: Vec<SingleMapping> = Vec::new();
        for item in self.singles.drain(..) {
            let (Some(from), Some(to)) = (normalize_key(&item.from), normalize_key(&item.to)) else {
                continue;
            };
            let device = normalize_device(&item.device);
            if singles
                .iter()
                .any(|m| m.from == from && m.device == device)
            {
                continue;
            }
            singles.push(SingleMapping {
                from,
                to,
                enabled: item.enabled,
                device,
            });
        }
        self.singles = singles;

        let mut combos: Vec<ComboMapping> = Vec::new();
        for item in self.combos.drain(..) {
            let Some(from) = normalize_combo(&item.from) else {
                continue;
            };
            let Some(to) = normalize_combo(&item.to) else {
                continue;
            };
            if from.len() < 2 || to.is_empty() {
                continue;
            }
            let device = normalize_device(&item.device);
            if combos
                .iter()
                .any(|m| same_set(&m.from, &from) && m.device == device)
            {
                continue;
            }
            combos.push(ComboMapping {
                from,
                to,
                enabled: item.enabled,
                device,
            });
        }
        self.combos = combos;
        if !KEY_ECHO_POSITIONS
            .iter()
            .any(|(id, _)| *id == self.key_echo_pos)
        {
            self.key_echo_pos = default_key_echo_pos();
        }
        self.key_echo_duration_ms = self
            .key_echo_duration_ms
            .clamp(KEY_ECHO_DURATION_MIN_MS, KEY_ECHO_DURATION_MAX_MS);
        self.key_echo_size_px = self
            .key_echo_size_px
            .clamp(KEY_ECHO_SIZE_MIN, KEY_ECHO_SIZE_MAX);
        // 透明度按 10% 步进取整并限制在 0%–90%。
        let t = self
            .key_echo_transparency
            .min(KEY_ECHO_TRANSPARENCY_MAX);
        self.key_echo_transparency =
            ((t + KEY_ECHO_TRANSPARENCY_STEP / 2) / KEY_ECHO_TRANSPARENCY_STEP
                * KEY_ECHO_TRANSPARENCY_STEP)
                .min(KEY_ECHO_TRANSPARENCY_MAX);
    }
}

fn same_set(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().all(|k| b.contains(k))
}

/// 校验并构造一条单键映射（供设置页添加时给出明确错误提示）。
pub fn build_single(from: &str, to: &str) -> Result<SingleMapping, String> {
    let from_parts = parse_combo(from).ok_or_else(|| "源按键无效，请填写按键名称如 a / f1 / capslock".to_string())?;
    if from_parts.len() > 1 {
        return Err("单键映射只能填写一个按键，多个按键的组合请使用「多键映射」".into());
    }
    let to_parts = parse_combo(to).ok_or_else(|| "目标按键无效，请填写按键名称如 b / esc / space".to_string())?;
    if to_parts.len() > 1 {
        return Err("单键映射的目标只能是一个按键，请使用「多键映射」".into());
    }
    Ok(SingleMapping {
        from: from_parts[0].clone(),
        to: to_parts[0].clone(),
        enabled: true,
        device: DEVICE_ALL.into(),
    })
}

/// 校验并构造一条多键映射；源仅一个按键时提示使用单键映射。
pub fn build_combo(from: &str, to: &str) -> Result<ComboMapping, String> {
    let from_parts = parse_combo(from)
        .ok_or_else(|| "源组合键无效，请用 + 连接多个按键，如 ctrl+shift+k".to_string())?;
    if from_parts.len() == 1 {
        return Err("源组合键仅包含一个按键，请改用「单键映射」卡片".into());
    }
    let to_parts = parse_combo(to)
        .ok_or_else(|| "目标组合键无效，请用 + 连接按键，如 ctrl+c".to_string())?;
    Ok(ComboMapping {
        from: from_parts,
        to: to_parts,
        enabled: true,
        device: DEVICE_ALL.into(),
    })
}

/// 组合键文本解析：以 `+`、`,` 或空白分隔；返回规范化后的按键名列表（去重保序）。
pub fn parse_combo(input: &str) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for part in input.split(|c: char| c == '+' || c == ',' || c.is_whitespace()) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let name = normalize_key(part)?;
        if !out.contains(&name) {
            out.push(name);
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

fn normalize_combo(keys: &[String]) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for key in keys {
        let name = normalize_key(key)?;
        if !out.contains(&name) {
            out.push(name);
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

/// 单个按键名规范化：转为小写标准名；支持常见别名。
pub fn normalize_key(input: &str) -> Option<String> {
    let k = input.trim().to_ascii_lowercase();
    let vk = key_to_vk(&k)?;
    Some(vk_to_key(vk))
}

/// 规范化按键名 → Windows 虚拟键码。
pub fn key_to_vk(name: &str) -> Option<u32> {
    let k = name.trim().to_ascii_lowercase();
    if k.len() == 1 {
        let b = k.as_bytes()[0];
        if b.is_ascii_lowercase() {
            return Some((b.to_ascii_uppercase() - b'A') as u32 + 0x41);
        }
        if b.is_ascii_digit() {
            return Some(b as u32);
        }
    }
    let vk = match k.as_str() {
        "ctrl" | "control" => 0x11,
        "shift" => 0x10,
        "alt" | "menu" => 0x12,
        "win" | "super" | "meta" => 0x5B,
        "space" | "spacebar" => 0x20,
        "enter" | "return" => 0x0D,
        "tab" => 0x09,
        "esc" | "escape" => 0x1B,
        "backspace" | "bksp" => 0x08,
        "delete" | "del" => 0x2E,
        "insert" | "ins" => 0x2D,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" | "pgup" => 0x21,
        "pagedown" | "pgdn" => 0x22,
        "up" => 0x26,
        "down" => 0x28,
        "left" => 0x25,
        "right" => 0x27,
        "capslock" | "caps" => 0x14,
        "numlock" => 0x90,
        "scrolllock" => 0x91,
        "pause" => 0x13,
        "printscreen" | "prtsc" => 0x2C,
        "`" | "backtick" | "grave" => 0xC0,
        "-" | "minus" => 0xBD,
        "=" | "equal" => 0xBB,
        "," | "comma" => 0xBC,
        "." | "period" => 0xBE,
        "/" | "slash" => 0xBF,
        ";" | "semicolon" => 0xBA,
        "'" | "quote" => 0xDE,
        "[" | "lbracket" => 0xDB,
        "]" | "rbracket" => 0xDD,
        "\\" | "backslash" => 0xDC,
        "lctrl" => 0xA2,
        "rctrl" => 0xA3,
        "lshift" => 0xA0,
        "rshift" => 0xA1,
        "lalt" => 0xA4,
        "ralt" => 0xA5,
        "lwin" => 0x5B,
        "rwin" => 0x5C,
        _ => {
            if let Some(rest) = k.strip_prefix('f') {
                if let Ok(n) = rest.parse::<u32>() {
                    if (1..=24).contains(&n) {
                        return Some(0x70 + n - 1);
                    }
                }
            }
            if let Some(rest) = k.strip_prefix("num") {
                if let Ok(n) = rest.parse::<u32>() {
                    if n <= 9 {
                        return Some(0x60 + n);
                    }
                }
            }
            return None;
        }
    };
    Some(vk)
}

/// Windows 虚拟键码 → 规范化按键名（用于钩子匹配与界面展示）。
pub fn vk_to_key(vk: u32) -> String {
    match vk {
        0x11 => "ctrl".into(),
        0x10 => "shift".into(),
        0x12 => "alt".into(),
        0x5B => "win".into(),
        0x08 => "backspace".into(),
        0x09 => "tab".into(),
        0x0D => "enter".into(),
        0x13 => "pause".into(),
        0x14 => "capslock".into(),
        0x1B => "esc".into(),
        0x20 => "space".into(),
        0x21 => "pageup".into(),
        0x22 => "pagedown".into(),
        0x23 => "end".into(),
        0x24 => "home".into(),
        0x25 => "left".into(),
        0x26 => "up".into(),
        0x27 => "right".into(),
        0x28 => "down".into(),
        0x2C => "printscreen".into(),
        0x2D => "insert".into(),
        0x2E => "delete".into(),
        0x30..=0x39 => ((b'0' + (vk as u8 - 0x30)) as char).to_string(),
        0x41..=0x5A => ((b'a' + (vk as u8 - 0x41)) as char).to_string(),
        0x5C => "rwin".into(),
        0x60..=0x69 => format!("num{}", vk - 0x60),
        0x70..=0x87 => format!("f{}", vk - 0x70 + 1),
        0x90 => "numlock".into(),
        0x91 => "scrolllock".into(),
        0xA0 => "lshift".into(),
        0xA1 => "rshift".into(),
        0xA2 => "lctrl".into(),
        0xA3 => "rctrl".into(),
        0xA4 => "lalt".into(),
        0xA5 => "ralt".into(),
        0xBA => ";".into(),
        0xBB => "=".into(),
        0xBC => ",".into(),
        0xBD => "-".into(),
        0xBE => ".".into(),
        0xBF => "/".into(),
        0xC0 => "`".into(),
        0xDB => "[".into(),
        0xDC => "\\".into(),
        0xDD => "]".into(),
        0xDE => "'".into(),
        _ => format!("vk_{vk:02x}"),
    }
}

/// 钩子中的物理键归一化：左右修饰键合并为通用虚拟键，便于与组合键描述匹配。
pub fn normalize_vk(vk: u32) -> u32 {
    match vk {
        0xA0 | 0xA1 => 0x10,
        0xA2 | 0xA3 => 0x11,
        0xA4 | 0xA5 => 0x12,
        0x5B | 0x5C => 0x5B,
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_normalizes_keys_and_combos() {
        assert_eq!(normalize_key("A").as_deref(), Some("a"));
        assert_eq!(normalize_key("ESC").as_deref(), Some("esc"));
        assert_eq!(normalize_key("CapsLock").as_deref(), Some("capslock"));
        assert_eq!(parse_combo("Ctrl + Shift + K").unwrap(), vec!["ctrl", "shift", "k"]);
        assert_eq!(parse_combo("alt+`").unwrap(), vec!["alt", "`"]);
        assert!(parse_combo("notakey").is_none());
    }

    #[test]
    fn single_and_combo_validation() {
        let s = build_single("a", "b").unwrap();
        assert_eq!((s.from.as_str(), s.to.as_str()), ("a", "b"));
        assert!(build_single("ctrl+a", "b").is_err());
        assert!(build_single("a", "ctrl+b").is_err());
        assert!(build_combo("ctrl+a", "esc").unwrap().from.len() == 2);
        let err = build_combo("a", "b").unwrap_err();
        assert!(err.contains("单键映射"));
    }

    #[test]
    fn sanitize_drops_invalid_and_duplicates() {
        let raw = serde_json::json!({
            "singles": [
                {"from": "CapsLock", "to": "Esc", "enabled": true},
                {"from": "capslock", "to": "tab", "enabled": true},
                {"from": "ctrl+a", "to": "b", "enabled": true},
                {"from": "x", "to": "notakey", "enabled": true}
            ],
            "combos": [
                {"from": ["ctrl", "shift", "k"], "to": ["ctrl", "c"], "enabled": true},
                {"from": ["k", "ctrl", "shift"], "to": ["esc"], "enabled": true},
                {"from": ["a"], "to": ["b"], "enabled": true}
            ]
        });
        let s = KeymapSettings::from_value(&raw);
        assert_eq!(s.singles.len(), 1);
        assert_eq!(s.singles[0].from, "capslock");
        assert_eq!(s.singles[0].to, "esc");
        assert_eq!(s.combos.len(), 1);
        assert_eq!(s.combos[0].from, vec!["ctrl", "shift", "k"]);
        // 旧配置缺少 device 字段时默认为全部键盘。
        assert_eq!(s.singles[0].device, DEVICE_ALL);
        assert_eq!(s.combos[0].device, DEVICE_ALL);
    }

    #[test]
    fn device_is_preserved_and_partitions_mappings() {
        let raw = serde_json::json!({
            "singles": [
                {"from": "capslock", "to": "esc", "enabled": true, "device": "internal"},
                {"from": "capslock", "to": "tab", "enabled": true, "device": "external"},
                {"from": "a", "to": "b", "enabled": true, "device": "本机"}
            ],
            "combos": [
                {"from": ["ctrl", "k"], "to": ["esc"], "enabled": true, "device": "external"},
                {"from": ["ctrl", "k"], "to": ["tab"], "enabled": true, "device": "internal"}
            ]
        });
        let s = KeymapSettings::from_value(&raw);
        assert_eq!(s.singles.len(), 3);
        assert_eq!(s.singles[0].device, DEVICE_INTERNAL);
        assert_eq!(s.singles[1].device, DEVICE_EXTERNAL);
        assert_eq!(s.singles[2].device, DEVICE_INTERNAL);
        assert_eq!(s.combos.len(), 2);
        // device 会随配置往返保存。
        let back = KeymapSettings::from_value(&s.to_value());
        assert_eq!(back, s);
    }

    #[test]
    fn echo_transparency_defaults_and_clamps_to_steps() {
        let s = KeymapSettings::default();
        assert_eq!(s.key_echo_transparency, 20);
        let mut s = KeymapSettings::from_value(&serde_json::json!({}));
        assert_eq!(s.key_echo_transparency, KEY_ECHO_TRANSPARENCY_DEFAULT);
        s.key_echo_transparency = 96;
        s.sanitize();
        assert_eq!(s.key_echo_transparency, KEY_ECHO_TRANSPARENCY_MAX);
        s.key_echo_transparency = 34;
        s.sanitize();
        assert_eq!(s.key_echo_transparency, 30);
        let back = KeymapSettings::from_value(&s.to_value());
        assert_eq!(back.key_echo_transparency, 30);
    }
}
