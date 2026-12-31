//! 开机启动与管理员自启动管理。
//!
//! - 普通自启：在 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 下写入名为 `WanxTools` 的
//!   字符串值（当前 exe 路径），仅操作当前用户，不需要管理员权限。
//! - 管理员自启：在任务计划程序中创建名为 `WanxTools` 的登录触发任务，以最高权限
//!   （`RunLevel=HighestAvailable`）运行当前 exe，登录时静默提权、不弹 UAC；同时移除普通 Run 项，
//!   避免重复启动。创建 / 删除该任务需要当前进程以管理员身份运行。
//! - 更名前残留的 `WanX` Run 值会在启动时自动清理。

/// 注册表 `Run` 子键路径。
#[cfg(any(windows, test))]
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// 开机启动项的值名称。
#[cfg(any(windows, test))]
pub const VALUE_NAME: &str = "WanxTools";
/// 管理员自启计划任务名称。
#[cfg(any(windows, test))]
pub const TASK_NAME: &str = "WanxTools";
/// 更名前的值名称，仅用于启动时清理残留。
#[cfg(target_os = "windows")]
const LEGACY_VALUE_NAME: &str = "WanX";

/// 当前进程是否以管理员身份运行（令牌已提权）。非 Windows 恒为 `false`。
#[cfg(target_os = "windows")]
pub fn is_elevated() -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elevation as *mut TOKEN_ELEVATION as *mut core::ffi::c_void,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        );
        CloseHandle(token);
        ok != 0 && elevation.TokenIsElevated != 0
    }
}

/// 非 Windows 平台不支持 UAC 提权，恒为 `false`。
#[cfg(not(target_os = "windows"))]
pub fn is_elevated() -> bool {
    false
}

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

/// 创建管理员自启计划任务时传给 `schtasks.exe` 的参数（单独提取便于单测）。
#[cfg(any(windows, test))]
pub fn task_create_args(exe: &std::path::Path, user: &str) -> Vec<String> {
    vec![
        "/Create".into(),
        "/F".into(),
        "/TN".into(),
        TASK_NAME.into(),
        "/TR".into(),
        command_line_for(exe),
        "/SC".into(),
        "ONLOGON".into(),
        "/RL".into(),
        "HIGHEST".into(),
        "/RU".into(),
        user.to_string(),
        "/IT".into(),
    ]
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
/// `run_as_admin = true` 时改用任务计划程序最高权限登录任务（需管理员权限）。
#[cfg(target_os = "windows")]
pub fn set_enabled(enabled: bool, run_as_admin: bool) -> Result<(), String> {
    apply(enabled, run_as_admin)
}

/// 启动时同步：按配置确保自启项与当前 exe、权限模式一致；关闭时清除全部残留记录。
#[cfg(target_os = "windows")]
pub fn apply(enabled: bool, run_as_admin: bool) -> Result<(), String> {
    // 清理更名前残留的 WanX 启动项，避免新旧两条记录同时自启。
    let _ = remove_named_value(LEGACY_VALUE_NAME);
    if !enabled {
        remove_value()?;
        let _ = remove_elevated_task();
        return Ok(());
    }
    if run_as_admin {
        // 先创建最高权限计划任务；成功后再清理普通 Run 项，避免切换期间丢失自启。
        create_elevated_task()?;
        let _ = remove_value();
    } else {
        let cmd = command_line()?;
        if current_value().as_deref() != Some(cmd.as_str()) {
            set_value(&cmd)?;
        }
        // 之前以管理员方式自启时残留的计划任务需要移除，否则常规模式下来源重复。
        let _ = remove_elevated_task();
    }
    Ok(())
}

/// 当前 Windows 用户标识（`域\用户名`），供计划任务 `/RU` 参数使用。
#[cfg(target_os = "windows")]
fn current_user() -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    let domain = std::env::var("USERDOMAIN").unwrap_or_default();
    if domain.is_empty() {
        user
    } else {
        format!("{domain}\\{user}")
    }
}

/// 以隐藏窗口方式运行 `schtasks.exe`，返回是否成功。
#[cfg(target_os = "windows")]
fn run_schtasks(args: &[&str]) -> bool {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    /// `CREATE_NO_WINDOW`：避免每次同步自启项时闪现黑色控制台窗口。
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    Command::new("schtasks")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// 创建（或覆盖）最高权限的登录触发任务；需要管理员权限。
#[cfg(target_os = "windows")]
fn create_elevated_task() -> Result<(), String> {
    if !is_elevated() {
        return Err("以管理员身份自启动需要管理员权限".into());
    }
    let exe = std::env::current_exe().map_err(|e| format!("无法获取程序路径：{e}"))?;
    let user = current_user();
    if user.is_empty() {
        return Err("无法获取当前用户名".into());
    }
    let args = task_create_args(&exe, &user);
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    if run_schtasks(&refs) {
        Ok(())
    } else {
        Err("创建管理员自启动计划任务失败（请确认当前进程以管理员身份运行）".into())
    }
}

/// 删除管理员自启计划任务（不存在或失败时忽略）。
#[cfg(target_os = "windows")]
fn remove_elevated_task() -> bool {
    run_schtasks(&["/Delete", "/TN", TASK_NAME, "/F"])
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

/// 非 Windows 平台：开机启动仅支持 Windows 注册表 / 任务计划程序，统一返回未启用且不执行操作。
#[cfg(not(target_os = "windows"))]
mod stub {
    pub fn current_value() -> Option<String> {
        None
    }
    pub fn set_enabled(_enabled: bool, _run_as_admin: bool) -> Result<(), String> {
        Err("开机启动仅支持 Windows".into())
    }
    pub fn apply(_enabled: bool, _run_as_admin: bool) -> Result<(), String> {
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

    #[test]
    fn elevated_task_args_use_logon_trigger_with_highest_privileges() {
        let args = task_create_args(
            std::path::Path::new(r"C:\Program Files\WanxTools\WanxTools.exe"),
            r"PC\user",
        );
        let joined = args.join(" ");
        assert!(joined.contains("/TN WanxTools"));
        assert!(joined.contains(r#"/TR "C:\Program Files\WanxTools\WanxTools.exe""#));
        assert!(joined.contains("/SC ONLOGON"));
        assert!(joined.contains("/RL HIGHEST"));
        assert!(joined.contains(r"/RU PC\user"));
        assert!(joined.contains("/IT"));
        assert!(joined.contains("/F"));
    }
}
