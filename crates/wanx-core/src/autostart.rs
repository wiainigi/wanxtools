//! 开机启动注册表项管理。
//!
//! 在 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 下写入名为 `WanxTools` 的
//! 字符串值，数据为带引号的当前可执行文件路径。开启开机启动时写入 / 更新该项，
//! 关闭时删除该项；更名前残留的 `WanX` 值会在启动时自动清理。仅操作当前用户，不需要管理员权限。

/// 注册表 `Run` 子键路径。
#[cfg(any(windows, test))]
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// 开机启动项的值名称。
#[cfg(any(windows, test))]
pub const VALUE_NAME: &str = "WanxTools";
/// 更名前的值名称，仅用于启动时清理残留。
#[cfg(target_os = "windows")]
const LEGACY_VALUE_NAME: &str = "WanX";

/// 构造开机启动命令行：带引号的当前可执行文件完整路径。
#[cfg(any(windows, test))]
pub fn command_line_for(exe: &std::path::Path) -> String {
    format!("\"{}\"", exe.display())
}

/// 当前可执行文件对应的开机启动命令行。
#[cfg(target_os = "windows")]
pub fn command_line() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("无法获取程序路径：{e}"))?;
    Ok(command_line_for(&exe))
}

/// 读取开机启动项当前值（未设置或读取失败返回 None）。
#[cfg(target_os = "windows")]
pub fn current_value() -> Option<String> {
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_READ, REG_SZ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };
    let subkey = wide(RUN_KEY);
    let name = wide(VALUE_NAME);
    unsafe {
        let mut hkey = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return None;
        }
        let mut ty: u32 = 0;
        let mut size: u32 = 0;
        let mut status = RegQueryValueExW(
            hkey,
            name.as_ptr(),
            std::ptr::null(),
            &mut ty,
            std::ptr::null_mut(),
            &mut size,
        );
        if status != 0 || size == 0 {
            RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        status = RegQueryValueExW(
            hkey,
            name.as_ptr(),
            std::ptr::null(),
            &mut ty,
            buf.as_mut_ptr(),
            &mut size,
        );
        RegCloseKey(hkey);
        if status != 0 || ty != REG_SZ {
            return None;
        }
        let units: Vec<u16> = buf
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let end = units.iter().position(|&c| c == 0).unwrap_or(units.len());
        Some(String::from_utf16_lossy(&units[..end]))
    }
}

/// 写入或删除开机启动项：`enabled = true` 时写入当前 exe 路径，`false` 时删除记录。
#[cfg(target_os = "windows")]
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    let _ = remove_named_value(LEGACY_VALUE_NAME);
    if enabled {
        let cmd = command_line()?;
        set_value(&cmd)
    } else {
        remove_value()
    }
}

/// 启动时同步：开启则确保注册表指向当前 exe（程序移动位置后自动修正），关闭则清除残留记录。
#[cfg(target_os = "windows")]
pub fn apply(enabled: bool) -> Result<(), String> {
    // 清理更名前残留的 WanX 启动项，避免新旧两条记录同时自启。
    let _ = remove_named_value(LEGACY_VALUE_NAME);
    if enabled {
        let cmd = command_line()?;
        if current_value().as_deref() == Some(cmd.as_str()) {
            return Ok(());
        }
        set_value(&cmd)
    } else if current_value().is_some() {
        remove_value()
    } else {
        Ok(())
    }
}

#[cfg(target_os = "windows")]
fn set_value(cmd: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegSetValueExW,
    };
    let subkey = wide(RUN_KEY);
    let name = wide(VALUE_NAME);
    // REG_SZ 数据包含结尾 NUL，按字节长度传入。
    let data: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = data.len() * 2;
    unsafe {
        let mut hkey = std::ptr::null_mut();
        let status = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut hkey,
            std::ptr::null_mut(),
        );
        if status != 0 {
            return Err(format!("无法打开开机启动注册表项（错误码 {status}）"));
        }
        let status = RegSetValueExW(
            hkey,
            name.as_ptr(),
            0,
            REG_SZ,
            data.as_ptr() as *const u8,
            bytes as u32,
        );
        RegCloseKey(hkey);
        if status != 0 {
            return Err(format!("写入开机启动注册表项失败（错误码 {status}）"));
        }
        Ok(())
    }
}

#[cfg(target_os = "windows")]
fn remove_value() -> Result<(), String> {
    remove_named_value(VALUE_NAME)
}

#[cfg(target_os = "windows")]
fn remove_named_value(value_name: &str) -> Result<(), String> {
    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_SET_VALUE, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
    };
    let subkey = wide(RUN_KEY);
    let name = wide(value_name);
    unsafe {
        let mut hkey = std::ptr::null_mut();
        let status = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if status != 0 {
            // 键不存在等价于开机启动项已不存在。
            return if status == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                Err(format!("无法打开开机启动注册表项（错误码 {status}）"))
            };
        }
        let status = RegDeleteValueW(hkey, name.as_ptr());
        RegCloseKey(hkey);
        if status == 0 || status == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(format!("删除开机启动注册表项失败（错误码 {status}）"))
        }
    }
}

#[cfg(target_os = "windows")]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 非 Windows 平台：开机启动仅支持 Windows 注册表，统一返回未启用且不执行操作。
#[cfg(not(target_os = "windows"))]
mod stub {
    pub fn current_value() -> Option<String> {
        None
    }
    pub fn set_enabled(_enabled: bool) -> Result<(), String> {
        Err("开机启动仅支持 Windows".into())
    }
    pub fn apply(_enabled: bool) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(not(target_os = "windows"))]
pub use stub::{apply, current_value, set_enabled};

/// 开机启动项是否已启用（注册表存在 `WanxTools` 值且与当前 exe 路径一致）。
#[cfg(target_os = "windows")]
pub fn is_enabled() -> bool {
    match (current_value(), command_line()) {
        (Some(value), Ok(cmd)) => value.eq_ignore_ascii_case(&cmd),
        (Some(_), Err(_)) => true,
        _ => false,
    }
}

#[cfg(not(target_os = "windows"))]
pub fn is_enabled() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_quotes_path() {
        let cmd = command_line_for(std::path::Path::new(
            r"C:\Program Files\WanxTools\WanxTools.exe",
        ));
        assert_eq!(cmd, r#""C:\Program Files\WanxTools\WanxTools.exe""#);
    }
}
