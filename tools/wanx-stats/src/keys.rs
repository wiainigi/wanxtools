//! 虚拟键码（VK）到按键名称的映射。
//!
//! 名称同时用作数据文件 `keys` 的键与界面键帽文案，保证每个物理按键唯一、
//! 且无需依赖系统键盘布局即可稳定持久化。

/// 按键分类：字母、数字、功能键与其他。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCategory {
    Letter,
    Digit,
    Function,
    Other,
}

/// 按按键名称归类（字母 / 数字 / 功能键 / 其他）。
pub fn key_category(label: &str) -> KeyCategory {
    let b = label.as_bytes();
    if b.len() == 1 {
        if b[0].is_ascii_alphabetic() {
            return KeyCategory::Letter;
        }
        if b[0].is_ascii_digit() {
            return KeyCategory::Digit;
        }
    }
    if let Some(rest) = label.strip_prefix("Num") {
        if rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit() {
            return KeyCategory::Digit;
        }
    }
    let function = matches!(
        label,
        "Esc"
            | "Tab"
            | "Enter"
            | "Backspace"
            | "Space"
            | "CapsLock"
            | "Shift"
            | "LShift"
            | "RShift"
            | "Ctrl"
            | "LCtrl"
            | "RCtrl"
            | "Alt"
            | "LAlt"
            | "RAlt"
            | "LWin"
            | "RWin"
            | "Menu"
            | "Pause"
            | "PrintScreen"
            | "Insert"
            | "Delete"
            | "Home"
            | "End"
            | "PageUp"
            | "PageDown"
            | "↑"
            | "↓"
            | "←"
            | "→"
            | "NumLock"
            | "ScrollLock"
            | "Num*"
            | "Num+"
            | "Num-"
            | "Num."
            | "Num/"
            | "NumEnter"
    ) || (label.starts_with('F')
        && label.len() >= 2
        && label.len() <= 3
        && label[1..].bytes().all(|c| c.is_ascii_digit()))
        || label.starts_with("Volume")
        || label.starts_with("Media")
        || label.starts_with("Browser")
        || label.starts_with("Launch");
    if function {
        KeyCategory::Function
    } else {
        KeyCategory::Other
    }
}

/// 键盘键帽布局中的单个键帽：`label` 为统计数据的按键名，`width` 为相对标准键宽，
/// `text` 为界面展示文案（短名，便于在完整键盘布局中显示）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KeyCap {
    pub label: &'static str,
    pub width: f32,
    pub text: &'static str,
}

const fn cap(label: &'static str, width: f32) -> KeyCap {
    KeyCap {
        label,
        width,
        text: label,
    }
}

const fn cap_t(label: &'static str, width: f32, text: &'static str) -> KeyCap {
    KeyCap { label, width, text }
}

/// 占位空隙（不绘制键帽，仅用于对齐）。
const fn gap(width: f32) -> KeyCap {
    KeyCap {
        label: "",
        width,
        text: "",
    }
}

/// 完整 104 键键盘布局（功能键行 + 主键区 + 编辑区 + 方向键 + 数字小键盘），用于热力图。
///
/// 每行总宽度保持一致：主键区 15u + 间隔 0.5u + 编辑区 3u + 间隔 0.5u + 数字区 5u（4 列 × 1.25u）= 24u；
/// 数字小键盘顶部（功能键行右侧）留空，与标准 104 键布局一致。
pub const KEYBOARD_LAYOUT: &[&[KeyCap]] = &[
    &[
        cap("Esc", 1.0),
        gap(1.0),
        cap("F1", 1.0),
        cap("F2", 1.0),
        cap("F3", 1.0),
        cap("F4", 1.0),
        gap(0.5),
        cap("F5", 1.0),
        cap("F6", 1.0),
        cap("F7", 1.0),
        cap("F8", 1.0),
        gap(0.5),
        cap("F9", 1.0),
        cap("F10", 1.0),
        cap("F11", 1.0),
        cap("F12", 1.0),
        gap(0.5),
        cap_t("PrintScreen", 1.0, "PrtSc"),
        cap_t("ScrollLock", 1.0, "ScrLk"),
        cap("Pause", 1.0),
        // 数字小键盘顶部留空一行（小键盘从下一行开始）。
        gap(5.5),
    ],
    &[
        cap("`", 1.0),
        cap("1", 1.0),
        cap("2", 1.0),
        cap("3", 1.0),
        cap("4", 1.0),
        cap("5", 1.0),
        cap("6", 1.0),
        cap("7", 1.0),
        cap("8", 1.0),
        cap("9", 1.0),
        cap("0", 1.0),
        cap("-", 1.0),
        cap("=", 1.0),
        cap("Backspace", 2.0),
        gap(0.5),
        cap_t("Insert", 1.0, "Ins"),
        cap("Home", 1.0),
        cap_t("PageUp", 1.0, "PgUp"),
        gap(0.5),
        cap_t("NumLock", 1.25, "NumLk"),
        cap("Num/", 1.25),
        cap("Num*", 1.25),
        cap("Num-", 1.25),
    ],
    &[
        cap("Tab", 1.5),
        cap("Q", 1.0),
        cap("W", 1.0),
        cap("E", 1.0),
        cap("R", 1.0),
        cap("T", 1.0),
        cap("Y", 1.0),
        cap("U", 1.0),
        cap("I", 1.0),
        cap("O", 1.0),
        cap("P", 1.0),
        cap("[", 1.0),
        cap("]", 1.0),
        cap("\\", 1.5),
        gap(0.5),
        cap_t("Delete", 1.0, "Del"),
        cap("End", 1.0),
        cap_t("PageDown", 1.0, "PgDn"),
        gap(0.5),
        cap("Num7", 1.25),
        cap("Num8", 1.25),
        cap("Num9", 1.25),
        cap("Num+", 1.25),
    ],
    &[
        cap("CapsLock", 1.75),
        cap("A", 1.0),
        cap("S", 1.0),
        cap("D", 1.0),
        cap("F", 1.0),
        cap("G", 1.0),
        cap("H", 1.0),
        cap("J", 1.0),
        cap("K", 1.0),
        cap("L", 1.0),
        cap(";", 1.0),
        cap("'", 1.0),
        cap("Enter", 2.25),
        gap(0.5),
        gap(1.0),
        gap(1.0),
        gap(1.0),
        gap(0.5),
        cap("Num4", 1.25),
        cap("Num5", 1.25),
        cap("Num6", 1.25),
        gap(1.25),
    ],
    &[
        cap("LShift", 2.25),
        cap("Z", 1.0),
        cap("X", 1.0),
        cap("C", 1.0),
        cap("V", 1.0),
        cap("B", 1.0),
        cap("N", 1.0),
        cap("M", 1.0),
        cap(",", 1.0),
        cap(".", 1.0),
        cap("/", 1.0),
        cap("RShift", 2.75),
        gap(0.5),
        gap(1.0),
        cap("↑", 1.0),
        gap(1.0),
        gap(0.5),
        cap("Num1", 1.25),
        cap("Num2", 1.25),
        cap("Num3", 1.25),
        cap_t("NumEnter", 1.25, "Num↵"),
    ],
    &[
        cap("LCtrl", 1.25),
        cap("LWin", 1.25),
        cap("LAlt", 1.25),
        cap("Space", 6.25),
        cap("RAlt", 1.25),
        cap("RWin", 1.25),
        cap("Menu", 1.25),
        cap("RCtrl", 1.25),
        gap(0.5),
        cap("←", 1.0),
        cap("↓", 1.0),
        cap("→", 1.0),
        gap(0.5),
        cap("Num0", 2.5),
        cap("Num.", 1.25),
        gap(1.25),
    ],
];

/// 按键回显显示的按键名：左右修饰键合并为通用名称，其余沿用 `key_label`。
pub fn echo_key_name(vk: u32) -> String {
    match key_label(vk).as_str() {
        "LShift" | "RShift" => "Shift".into(),
        "LCtrl" | "RCtrl" => "Ctrl".into(),
        "LAlt" | "RAlt" => "Alt".into(),
        "LWin" | "RWin" => "Win".into(),
        other => other.to_string(),
    }
}

/// 按键回显的组合键文案，如 `Ctrl + Shift + K`；单独按修饰键时只显示修饰键名。
pub fn echo_combo_label(vk: u32, ctrl: bool, alt: bool, shift: bool, win: bool) -> String {
    let base = echo_key_name(vk);
    let mut parts: Vec<String> = Vec::new();
    let is_ctrl = matches!(base.as_str(), "Ctrl");
    let is_alt = matches!(base.as_str(), "Alt");
    let is_shift = matches!(base.as_str(), "Shift");
    let is_win = matches!(base.as_str(), "Win");
    if ctrl || is_ctrl {
        parts.push("Ctrl".into());
    }
    if alt || is_alt {
        parts.push("Alt".into());
    }
    if shift || is_shift {
        parts.push("Shift".into());
    }
    if win || is_win {
        parts.push("Win".into());
    }
    if !(is_ctrl || is_alt || is_shift || is_win) {
        parts.push(base);
    }
    parts.join(" + ")
}

/// 将 Windows 虚拟键码转换为可读的按键名称（如 `A`、`Space`、`LShift`、`Num7`）。
pub fn key_label(vk: u32) -> String {
    if vk == 0 || vk > 0xFF {
        return format!("VK_{vk:02X}");
    }
    let vk = vk as u8;
    match vk {
        0x08 => "Backspace".into(),
        0x09 => "Tab".into(),
        0x0D => "Enter".into(),
        0x10 => "Shift".into(),
        0x11 => "Ctrl".into(),
        0x12 => "Alt".into(),
        0x13 => "Pause".into(),
        0x14 => "CapsLock".into(),
        0x1B => "Esc".into(),
        0x20 => "Space".into(),
        0x21 => "PageUp".into(),
        0x22 => "PageDown".into(),
        0x23 => "End".into(),
        0x24 => "Home".into(),
        0x25 => "←".into(),
        0x26 => "↑".into(),
        0x27 => "→".into(),
        0x28 => "↓".into(),
        0x2C => "PrintScreen".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0x30..=0x39 => ((b'0' + (vk - 0x30)) as char).to_string(),
        0x41..=0x5A => ((b'A' + (vk - 0x41)) as char).to_string(),
        0x5B => "LWin".into(),
        0x5C => "RWin".into(),
        0x5D => "Menu".into(),
        0x5F => "Sleep".into(),
        0x60..=0x69 => format!("Num{}", vk - 0x60),
        0x6A => "Num*".into(),
        0x6B => "Num+".into(),
        0x6C => "NumEnter".into(),
        0x6D => "Num-".into(),
        0x6E => "Num.".into(),
        0x6F => "Num/".into(),
        0x70..=0x87 => format!("F{}", vk - 0x70 + 1),
        0x90 => "NumLock".into(),
        0x91 => "ScrollLock".into(),
        0xA0 => "LShift".into(),
        0xA1 => "RShift".into(),
        0xA2 => "LCtrl".into(),
        0xA3 => "RCtrl".into(),
        0xA4 => "LAlt".into(),
        0xA5 => "RAlt".into(),
        0xA6 => "BrowserBack".into(),
        0xA7 => "BrowserForward".into(),
        0xA8 => "BrowserRefresh".into(),
        0xA9 => "BrowserStop".into(),
        0xAA => "BrowserSearch".into(),
        0xAB => "BrowserFavorites".into(),
        0xAC => "BrowserHome".into(),
        0xAD => "VolumeMute".into(),
        0xAE => "VolumeDown".into(),
        0xAF => "VolumeUp".into(),
        0xB0 => "MediaNext".into(),
        0xB1 => "MediaPrev".into(),
        0xB2 => "MediaStop".into(),
        0xB3 => "MediaPlayPause".into(),
        0xB4 => "LaunchMail".into(),
        0xB5 => "LaunchMedia".into(),
        0xB6 => "LaunchApp1".into(),
        0xB7 => "LaunchApp2".into(),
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
        0xE2 => "Oem102".into(),
        _ => format!("VK_{vk:02X}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_keys_have_stable_labels() {
        assert_eq!(key_label(0x41), "A");
        assert_eq!(key_label(0x30), "0");
        assert_eq!(key_label(0x20), "Space");
        assert_eq!(key_label(0x0D), "Enter");
        assert_eq!(key_label(0xA0), "LShift");
        assert_eq!(key_label(0x60), "Num0");
        assert_eq!(key_label(0x7B), "F12");
        assert_eq!(key_label(0x25), "←");
        assert_eq!(key_label(0x2100), "VK_2100");
    }

    #[test]
    fn distinct_keys_keep_distinct_labels() {
        // 主键盘数字与数字小键盘、左右修饰键必须可区分。
        assert_ne!(key_label(0x31), key_label(0x61));
        assert_ne!(key_label(0xA0), key_label(0xA1));
        assert_ne!(key_label(0xBD), key_label(0x6D));
    }

    #[test]
    fn keyboard_layout_is_complete_and_aligned() {
        // 6 行布局，每行按宽度合计均为 24u（保证完整 104 键且列对齐）。
        assert_eq!(KEYBOARD_LAYOUT.len(), 6);
        for row in KEYBOARD_LAYOUT {
            let total: f32 = row.iter().map(|c| c.width).sum();
            assert!((total - 24.0).abs() < 0.01, "row width {total}");
        }
        for label in [
            "PrintScreen",
            "ScrollLock",
            "Pause",
            "Insert",
            "Home",
            "PageUp",
            "Delete",
            "End",
            "PageDown",
            "↑",
            "↓",
            "←",
            "→",
            "NumLock",
            "Num0",
            "NumEnter",
            "Num/",
            "Num*",
            "Num-",
            "Num+",
            "Num.",
            "LWin",
            "RWin",
            "Menu",
        ] {
            assert!(
                KEYBOARD_LAYOUT
                    .iter()
                    .flat_map(|row| row.iter())
                    .any(|c| c.label == label),
                "missing {label}"
            );
        }
    }

    #[test]
    fn echo_label_combines_modifiers() {
        assert_eq!(
            echo_combo_label(0x41, true, false, false, false),
            "Ctrl + A"
        );
        assert_eq!(
            echo_combo_label(0x4B, true, false, true, false),
            "Ctrl + Shift + K"
        );
        assert_eq!(echo_combo_label(0xA2, true, false, false, false), "Ctrl");
        assert_eq!(echo_combo_label(0xA0, false, false, true, false), "Shift");
        assert_eq!(echo_combo_label(0x10, false, false, true, false), "Shift");
    }

    #[test]
    fn key_categories_split_letters_digits_and_functions() {
        assert_eq!(key_category("A"), KeyCategory::Letter);
        assert_eq!(key_category("7"), KeyCategory::Digit);
        assert_eq!(key_category("Num3"), KeyCategory::Digit);
        assert_eq!(key_category("F11"), KeyCategory::Function);
        assert_eq!(key_category("Enter"), KeyCategory::Function);
        assert_eq!(key_category("`"), KeyCategory::Other);
    }
}
