//! 资源管理器选中项读取：通过 Shell COM 获取当前前台资源管理器窗口内选中的文件列表，
//! 供截图工具的「文件贴图」快捷键判断选中项是否为图片文件。

use std::path::PathBuf;

use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, DVASPECT_CONTENT,
    FORMATETC, IDataObject, IServiceProvider, STGMEDIUM, TYMED_HGLOBAL,
};
use windows::Win32::System::Ole::ReleaseStgMedium;
use windows::Win32::System::Variant::{VARIANT, VARIANT_0_0, VT_I4};
use windows::Win32::UI::Shell::{
    IShellBrowser, SID_STopLevelBrowser, SVGIO_SELECTION, ShellWindows,
};
use windows::core::Interface;

use windows_sys::Win32::System::Ole::CF_HDROP;
use windows_sys::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetForegroundWindow};

/// 当前前台资源管理器窗口中被选中的文件路径（仅返回存在的文件，不含目录）。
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
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() {
            return None;
        }
        let root = GetAncestor(fg, GA_ROOT);
        if root.is_null() {
            return None;
        }
        let shell: windows::Win32::UI::Shell::IShellWindows =
            CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).ok()?;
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
            let Ok(browser) = provider.QueryService::<IShellBrowser>(&SID_STopLevelBrowser)
            else {
                continue;
            };
            let Ok(hwnd) = browser.GetWindow() else {
                continue;
            };
            if hwnd.0 as isize != root as isize {
                continue;
            }
            let Ok(view) = browser.QueryActiveShellView() else {
                continue;
            };
            let Ok(data) = view.GetItemObject::<IDataObject>(SVGIO_SELECTION) else {
                continue;
            };
            return Some(read_hdrop_paths(&data));
        }
        None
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
pub fn is_image_path(path: &std::path::Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp" | "tif" | "tiff" | "ico" | "jfif"
    )
}

/// 从当前资源管理器选中项中挑选第一个图片文件（不存在或非图片时返回 None）。
pub fn selected_image_file() -> Option<PathBuf> {
    selected_file_paths()
        .into_iter()
        .find(|p| p.is_file() && is_image_path(p))
}
