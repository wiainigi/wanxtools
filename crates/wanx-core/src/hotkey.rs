//! 跨平台快捷键描述与解析。
//!
//! 配置中统一使用小写连字符形式，例如 `alt-space`、`ctrl-shift-k`。
//! 界面展示时可调用 [`Hotkey::display`] 还原为 `Alt + Space`。

use serde::{Deserialize, Serialize};

pub const MOD_ALT: u8 = 1;
pub const MOD_CTRL: u8 = 2;
pub const MOD_SHIFT: u8 = 4;
pub const MOD_WIN: u8 = 8;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Hotkey {
    pub modifiers: u8,
    pub key: String,
}

impl Hotkey {
    /// 规范化展示名，如 `Alt + Space`。
    pub fn display(&self) -> String {
        let mut parts = Vec::new();
        if self.modifiers & MOD_CTRL != 0 {
            parts.push("Ctrl");
        }
        if self.modifiers & MOD_ALT != 0 {
            parts.push("Alt");
        }
        if self.modifiers & MOD_SHIFT != 0 {
            parts.push("Shift");
        }
        if self.modifiers & MOD_WIN != 0 {
            parts.push("Win");
        }
        parts.push(&self.key);
        parts.join(" + ")
    }

    /// 规范化配置键，如 `alt-space`。
    pub fn canonical(&self) -> String {
        let mut parts = Vec::new();
        if self.modifiers & MOD_CTRL != 0 {
            parts.push("ctrl");
        }
        if self.modifiers & MOD_ALT != 0 {
            parts.push("alt");
        }
        if self.modifiers & MOD_SHIFT != 0 {
            parts.push("shift");
        }
        if self.modifiers & MOD_WIN != 0 {
            parts.push("win");
        }
        parts.push(self.key.as_str());
        parts.join("-")
    }

    /// 转为 Windows 虚拟键码。
    pub fn vk(&self) -> Option<u32> {
        key_to_vk(&self.key)
    }
}

/// 解析 `alt-space` / `Alt+Space` / `ctrl-shift-k` 等写法。
pub fn parse_hotkey(input: &str) -> Result<Hotkey, String> {
    let raw = input.trim().to_ascii_lowercase();
    if raw.is_empty() {
        return Err("快捷键不能为空".into());
    }
    let parts: Vec<&str> = raw
        .split(|c: char| c == '+' || c == '-' || c == '_' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        return Err("快捷键不能为空".into());
    }
    let mut modifiers = 0u8;
    let mut key: Option<&str> = None;
    for part in parts {
        match part {
            "alt" | "menu" => modifiers |= MOD_ALT,
            "ctrl" | "control" | "secondary" => modifiers |= MOD_CTRL,
            "shift" => modifiers |= MOD_SHIFT,
            "win" | "super" | "meta" | "primary" => modifiers |= MOD_WIN,
            _ => {
                if key.is_some() {
                    return Err(format!("无法确定主键：{input}"));
                }
                key = Some(part);
            }
        }
    }
    let key = key.ok_or_else(|| format!("缺少主键：{input}"))?;
    if key_to_vk(key).is_none() {
        return Err(format!("不支持的按键：{key}"));
    }
    Ok(Hotkey {
        modifiers,
        key: key.to_string(),
    })
}

pub fn normalize_hotkey(input: &str) -> Result<String, String> {
    parse_hotkey(input).map(|h| h.canonical())
}

pub fn key_to_vk(key: &str) -> Option<u32> {
    // 字母 A-Z
    if key.len() == 1 {
        let b = key.as_bytes()[0];
        if b.is_ascii_lowercase() {
            return Some((b.to_ascii_uppercase() - b'A') as u32 + 0x41);
        }
        if b.is_ascii_digit() {
            return Some(b as u32);
        }
    }
    match key {
        "space" | "spacebar" => Some(0x20),
        "enter" | "return" => Some(0x0D),
        "tab" => Some(0x09),
        "esc" | "escape" => Some(0x1B),
        "backspace" => Some(0x08),
        "delete" | "del" => Some(0x2E),
        "insert" => Some(0x2D),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" | "pgup" => Some(0x21),
        "pagedown" | "pgdn" => Some(0x22),
        "up" => Some(0x26),
        "down" => Some(0x28),
        "left" => Some(0x25),
        "right" => Some(0x27),
        "backtick" | "grave" | "`" => Some(0xC0),
        "minus" | "-" => Some(0xBD),
        "equal" | "=" => Some(0xBB),
        "comma" | "," => Some(0xBC),
        "period" | "." => Some(0xBE),
        "slash" | "/" => Some(0xBF),
        "semicolon" | ";" => Some(0xBA),
        "quote" | "'" => Some(0xDE),
        "lbracket" | "[" => Some(0xDB),
        "rbracket" | "]" => Some(0xDD),
        "backslash" | "\\" => Some(0xDC),
        _ => {
            if let Some(n) = key.strip_prefix('f') {
                if let Ok(n) = n.parse::<u32>() {
                    if (1..=12).contains(&n) {
                        return Some(0x70 + n - 1);
                    }
                }
            }
            None
        }
    }
}

/// 用于低层钩子判断当前修饰键的 Windows VK 码。
pub fn modifier_vks() -> [(u8, u32); 4] {
    [
        (MOD_CTRL, 0x11),  // VK_CONTROL
        (MOD_ALT, 0x12),   // VK_MENU
        (MOD_SHIFT, 0x10), // VK_SHIFT
        (MOD_WIN, 0x5B),   // VK_LWIN
    ]
}
