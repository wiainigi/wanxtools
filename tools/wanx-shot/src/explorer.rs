//! 文件管理器选中项读取：
//! - Windows 资源管理器 / 桌面：Shell COM（`ShellWindows` / `SWC_DESKTOP`）读取所选文件；
//! - Directory Opus：调用 `dopusrt.exe /info ...,listsel,0` 读取活动标签页所选文件；
//! - 其他常见第三方文件管理器：通用回退，临时 Ctrl+C + 读取剪贴板 CF_HDROP 并还原原剪贴板
//!   （见 [`crate::clipboard_fallback`]）。

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, DVASPECT_CONTENT,
    FORMATETC, IDataObject, IServiceProvider, STGMEDIUM, TYMED_HGLOBAL,
};
use windows::Win32::System::Ole::ReleaseStgMedium;
use windows::Win32::System::Variant::{VARIANT, VARIANT_0_0, VT_I4};
use windows::Win32::UI::Shell::{
    IShellBrowser, SID_STopLevelBrowser, SVGIO_SELECTION, SWC_DESKTOP, SWFO_NEEDDISPATCH,
    ShellWindows,
};
use windows::core::Interface;

use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::System::Ole::CF_HDROP;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GetAncestor, GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId,
    IsWindowVisible,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const OPUS_INFO_TIMEOUT: Duration = Duration::from_millis(1500);

/// 当前前台窗口中被选中的文件路径（仅返回路径，不做文件存在性过滤）。
pub fn selected_file_paths() -> Vec<PathBuf> {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let owned = hr.is_ok();
        let out = selected_file_paths_inner().unwrap_or_default();
        if owned {
            windows::Win32::System::Com::CoUninitialize();
        }
        out
    }
}

unsafe fn selected_file_paths_inner() -> Option<Vec<PathBuf>> {
    unsafe { selected_paths_for_foreground(GetForegroundWindow()) }
}

/// 按指定前台窗口读取其选中项（抽离以便测试：无需真实切换系统焦点）。
unsafe fn selected_paths_for_foreground(fg: HWND) -> Option<Vec<PathBuf>> {
    unsafe {
        if fg.is_null() {
            return None;
        }
        let root = GetAncestor(fg, GA_ROOT);
        if root.is_null() {
            return None;
        }
        // 本程序自己的窗口：不读取，也不触发通用回退，避免误发 Ctrl+C。
        if is_own_window(root) {
            return Some(Vec::new());
        }
        // 1) Directory Opus：通过其官方命令行工具读取当前活动标签页选中项，不触碰剪贴板。
        if is_opus_lister(root) {
            if let Some(paths) = opus_selection(root) {
                return Some(paths);
            }
        }
        // 2) 桌面（Progman / WorkerW）：ShellWindows 枚举项不支持 IShellBrowser，
        //    改用 FindWindowSW(SWC_DESKTOP) 获取桌面 Shell 视图。
        if is_desktop_window(root) {
            let shell: windows::Win32::UI::Shell::IShellWindows =
                CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).ok()?;
            return desktop_selection(&shell);
        }
        // 3) 资源管理器：按顶层窗口框架匹配。Win11 多标签下 IShellBrowser::GetWindow()
        //    返回标签页的 ShellTabWindowClass 子窗口，而非 CabinetWClass 顶层句柄；
        //    同时跳过不可见的后台标签页。
        if let Ok(shell) = CoCreateInstance::<_, windows::Win32::UI::Shell::IShellWindows>(
            &ShellWindows,
            None,
            CLSCTX_ALL,
        ) {
            if let Some(paths) = explorer_selection(&shell, root) {
                return Some(paths);
            }
        }
        // 4) 其他文件管理器：仅对已知文件管理器进程启用通用 Ctrl+C 回退，
        //    避免在终端、编辑器等窗口中误发 Ctrl+C 造成中断/副作用。
        if is_file_manager_process(root) {
            return crate::clipboard_fallback::selection_via_copy(root);
        }
        None
    }
}

/// 在已打开的 Shell 窗口中找到位于 `root` 顶层框架下、当前可见的资源管理器标签页并读取其选中项。
unsafe fn explorer_selection(
    shell: &windows::Win32::UI::Shell::IShellWindows,
    root: HWND,
) -> Option<Vec<PathBuf>> {
    unsafe {
        let count = shell.Count().ok()?;
        for i in 0..count {
            let mut v0 = VARIANT_0_0::default();
            v0.vt = VT_I4;
            v0.Anonymous.lVal = i;
            let mut var = VARIANT::default();
            var.Anonymous.Anonymous = std::mem::ManuallyDrop::new(v0);
            let Ok(disp) = shell.Item(&var) else {
                continue;
            };
            let Ok(provider) = disp.cast::<IServiceProvider>() else {
                continue;
            };
            let Ok(browser) = provider.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) else {
                continue;
            };
            let Ok(hwnd) = browser.GetWindow() else {
                continue;
            };
            let raw = hwnd.0 as HWND;
            if IsWindowVisible(raw) == 0 {
                continue;
            }
            if GetAncestor(raw, GA_ROOT) != root {
                continue;
            }
            return Some(browser_selection_paths(&browser).unwrap_or_default());
        }
        None
    }
}

/// 读取桌面 Shell 视图中当前选中的文件路径。
unsafe fn desktop_selection(
    shell: &windows::Win32::UI::Shell::IShellWindows,
) -> Option<Vec<PathBuf>> {
    unsafe {
        let loc = VARIANT::default();
        let mut hwnd = 0i32;
        let disp = shell
            .FindWindowSW(&loc, &loc, SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)
            .ok()?;
        let provider = disp.cast::<IServiceProvider>().ok()?;
        let browser = provider
            .QueryService::<IShellBrowser>(&SID_STopLevelBrowser)
            .ok()?;
        browser_selection_paths(&browser)
    }
}

/// 从前台 Shell 浏览器的活动视图读取选中项（CF_HDROP）。
unsafe fn browser_selection_paths(browser: &IShellBrowser) -> Option<Vec<PathBuf>> {
    unsafe {
        let view = browser.QueryActiveShellView().ok()?;
        let data = view.GetItemObject::<IDataObject>(SVGIO_SELECTION).ok()?;
        Some(read_hdrop_paths(&data))
    }
}

// ───────────────────────────── Directory Opus ─────────────────────────────

/// 顶层窗口是否为 Directory Opus 文件窗口（lister）。
fn is_opus_lister(root: HWND) -> bool {
    window_class(root).is_some_and(|c| c.eq_ignore_ascii_case("dopus.lister"))
}

/// 通过 foreground lister 同目录下的 `dopusrt.exe` 导出活动标签页选中项。
/// 返回 None 表示工具不可用/超时（交由通用回退处理）；成功执行但无选中项时返回 Some(空)。
unsafe fn opus_selection(root: HWND) -> Option<Vec<PathBuf>> {
    let exe = unsafe { process_exe_path(root) }?;
    let dopusrt = exe.parent()?.join("dopusrt.exe");
    if !dopusrt.is_file() {
        return None;
    }
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let out_path = std::env::temp_dir().join(format!(
        "wanx_opus_sel_{}_{}.xml",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_file(&out_path);
    let info_arg = format!("{},listsel,0", out_path.display());
    let mut child = Command::new(&dopusrt)
        .arg("/info")
        .arg(&info_arg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()?;
    let deadline = Instant::now() + OPUS_INFO_TIMEOUT;
    let mut finished = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                finished = true;
                break;
            }
            Ok(None) => {}
            Err(_) => break,
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if !finished {
        let _ = std::fs::remove_file(&out_path);
        return None;
    }
    // 无选中项时 dopusrt 可能不生成文件：视为“已处理但无选中项”。
    let data = match std::fs::read(&out_path) {
        Ok(d) => d,
        Err(_) => return Some(Vec::new()),
    };
    let _ = std::fs::remove_file(&out_path);
    let text = String::from_utf8_lossy(data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&data));
    Some(parse_opus_item_paths(&text))
}

/// 解析 `dopusrt.exe /info ...,listsel` 输出的 XML 中 `<item ... path="..."/>`。
fn parse_opus_item_paths(xml: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for seg in xml.split("<item ").skip(1) {
        let Some(start) = seg.find("path=\"") else {
            continue;
        };
        let rest = &seg[start + 6..];
        let Some(end) = rest.find('"') else {
            continue;
        };
        let raw = &rest[..end];
        let path = unescape_xml(raw);
        if !path.is_empty() {
            out.push(PathBuf::from(path));
        }
    }
    out
}

fn unescape_xml(input: &str) -> String {
    input
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn window_class(hwnd: HWND) -> Option<String> {
    if hwnd.is_null() {
        return None;
    }
    unsafe {
        let mut buf = [0u16; 128];
        let n = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if n <= 0 {
            None
        } else {
            Some(String::from_utf16_lossy(&buf[..n as usize]))
        }
    }
}

/// 顶层窗口是否为桌面宿主（Progman / WorkerW）。
fn is_desktop_window(root: HWND) -> bool {
    window_class(root)
        .is_some_and(|c| c.eq_ignore_ascii_case("Progman") || c.eq_ignore_ascii_case("WorkerW"))
}

/// 窗口所属进程是否为当前 WanxTools 进程。
unsafe fn is_own_window(root: HWND) -> bool {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(root, &mut pid);
        pid != 0 && pid == GetCurrentProcessId()
    }
}

unsafe fn process_exe_path(hwnd: HWND) -> Option<PathBuf> {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return None;
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 || len == 0 {
            return None;
        }
        Some(PathBuf::from(String::from_utf16_lossy(
            &buf[..len as usize],
        )))
    }
}

/// 判断前台窗口所属进程是否为支持通用 Ctrl+C 回退的常见文件管理器。
fn is_file_manager_process(root: HWND) -> bool {
    unsafe {
        let Some(exe) = process_exe_path(root) else {
            return false;
        };
        let Some(name) = exe.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        let stem = Path::new(name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(name)
            .to_ascii_lowercase();
        if matches!(
            stem.as_str(),
            "files"
                | "everything"
                | "te64"
                | "te32"
                | "totalcmd"
                | "totalcmd64"
                | "doublecmd"
                | "freecommander"
                | "freecommander.xe"
                | "q-dir"
                | "q-dir_inst"
                | "onecommander"
                | "xyplorer"
                | "7zfm"
                | "winfile"
                | "multicommander"
                | "multicommander64"
        ) {
            return true;
        }
        [
            "commander",
            "explorer",
            "dopus",
            "filemanager",
            "file_manager",
            "tablacus",
            "nautilus",
            "dolphin",
            "thunar",
            "nemo",
        ]
        .iter()
        .any(|k| stem.contains(k))
    }
}

fn read_hdrop_paths(data: &IDataObject) -> Vec<PathBuf> {
    let fmt = FORMATETC {
        cfFormat: CF_HDROP,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    let Ok(mut medium) = (unsafe { data.GetData(&fmt) }) else {
        return Vec::new();
    };
    let paths = unsafe { hdrop_to_paths(&medium) };
    unsafe {
        ReleaseStgMedium(&mut medium as *mut STGMEDIUM);
    }
    paths
}

unsafe fn hdrop_to_paths(medium: &STGMEDIUM) -> Vec<PathBuf> {
    unsafe {
        let hdrop = medium.u.hGlobal.0 as HDROP;
        if hdrop.is_null() {
            return Vec::new();
        }
        let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, std::ptr::null_mut(), 0);
        let mut out = Vec::new();
        for i in 0..count {
            let len = DragQueryFileW(hdrop, i, std::ptr::null_mut(), 0);
            if len == 0 {
                continue;
            }
            let mut buf = vec![0u16; len as usize + 1];
            let got = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), len + 1);
            if got == 0 {
                continue;
            }
            let text = String::from_utf16_lossy(&buf[..got as usize]);
            if !text.is_empty() {
                out.push(PathBuf::from(text));
            }
        }
        out
    }
}

/// 判断扩展名是否可能为图片（仅用于减少无谓解码；最终以实际解码成功为准）。
pub fn is_image_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp" | "tif" | "tiff" | "ico" | "jfif"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_opus_xml_paths() {
        let xml = "<?xml version=\"1.0\"?>\n<results command=\"listsel,0\" result=\"1\">\n\t<items display_path=\"E:\\ExampleData\" lister=\"0x9f162a\" path=\"E:\\ExampleData\" tab=\"0xb104b2\">\n\t\t<item id=\"5\" name=\"a&amp;b.png\" path=\"E:\\ExampleData\\a&amp;b &quot;c&quot;.png\" type=\"0\" />\n\t</items>\n</results>";
        let got = parse_opus_item_paths(xml);
        assert_eq!(got, vec![PathBuf::from("E:\\ExampleData\\a&b \"c\".png")]);
    }

    #[test]
    fn parse_opus_xml_empty() {
        let xml = "<results command=\"listsel,0\" result=\"0\"></results>";
        assert!(parse_opus_item_paths(xml).is_empty());
    }
}
