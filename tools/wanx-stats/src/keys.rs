//! 虚拟键码（VK）到按键名称的映射。
//!
//! 名称同时用作数据文件 `keys` 的键与界面键帽文案，保证每个物理按键唯一、
//! 且无需依赖系统键盘布局即可稳定持久化。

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
}
