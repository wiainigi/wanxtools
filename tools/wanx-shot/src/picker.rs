//! 文件夹选择对话框（独立线程调用）。

use std::ptr;
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows_sys::Win32::UI::Shell::{
    BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW, SHGetPathFromIDListW,
};

/// 打开系统「选择文件夹」对话框，返回所选目录；取消返回 None。
pub fn pick_folder(owner: *mut core::ffi::c_void) -> Option<String> {
    struct ComInit(i32);
    impl ComInit {
        fn new() -> Self {
            Self(unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) })
        }
    }
    impl Drop for ComInit {
        fn drop(&mut self) {
            if self.0 == 0 {
                unsafe { CoUninitialize() };
            }
        }
    }
    let _com = ComInit::new();
    let title: Vec<u16> = "选择保存目录".encode_utf16().chain(Some(0)).collect();
    let mut display = vec![0u16; 260];
    let bi = BROWSEINFOW {
        hwndOwner: owner,
        pidlRoot: ptr::null_mut(),
        pszDisplayName: display.as_mut_ptr(),
        lpszTitle: title.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
        lpfn: None,
        lParam: 0,
        iImage: 0,
    };
    let pidl = unsafe { SHBrowseForFolderW(&bi) };
    if pidl.is_null() {
        return None;
    }
    let mut path = vec![0u16; 1024];
    let ok = unsafe { SHGetPathFromIDListW(pidl, path.as_mut_ptr()) } != 0;
    unsafe { CoTaskMemFree(pidl as *const core::ffi::c_void) };
    if !ok {
        return None;
    }
    let end = path.iter().position(|&c| c == 0).unwrap_or(path.len());
    let s = String::from_utf16_lossy(&path[..end]);
    if s.trim().is_empty() { None } else { Some(s) }
}
