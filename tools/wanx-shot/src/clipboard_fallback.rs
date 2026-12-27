//! 通用文件管理器选中项回退方案：
//!
//! 对未做原生适配的第三方文件管理器，临时向当前前台窗口发送 Ctrl+C，读取剪贴板中的
//! `CF_HDROP`（文件列表）或文本路径列表，随后完整还原用户原来的剪贴板内容，并在还原
//! 前后抑制剪贴板历史采集，避免内部临时拷贝污染历史记录。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{GlobalFree, HWND};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::System::Ole::{CF_HDROP, CF_UNICODETEXT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{KEYEVENTF_KEYUP, keybd_event};
use windows_sys::Win32::UI::Shell::{DragQueryFileW, HDROP};

/// 单个剪贴板格式备份上限，避免异常超大数据占用过多内存。
const MAX_FORMAT_BYTES: usize = 64 * 1024 * 1024;
/// Ctrl+C 后等待剪贴板更新的最长时间。
const COPY_WAIT: Duration = Duration::from_millis(900);

struct SavedFormat {
    format: u32,
    bytes: Vec<u8>,
}

struct ClipboardBackup {
    formats: Vec<SavedFormat>,
}

impl ClipboardBackup {
    /// 备份当前剪贴板全部可还原格式；无法打开剪贴板时返回 None（此时不应执行临时拷贝）。
    fn capture() -> Option<Self> {
        unsafe {
            if !crate::gdi::open_clipboard_retry(std::ptr::null_mut()) {
                return None;
            }
            let mut formats = Vec::new();
            let mut fmt = 0u32;
            loop {
                fmt = EnumClipboardFormats(fmt);
                if fmt == 0 {
                    break;
                }
                if should_skip_format(fmt) {
                    continue;
                }
                let h = GetClipboardData(fmt);
                if h.is_null() {
                    continue;
                }
                let size = GlobalSize(h);
                if size == 0 || size > MAX_FORMAT_BYTES {
                    continue;
                }
                let ptr = GlobalLock(h) as *const u8;
                if ptr.is_null() {
                    continue;
                }
                let bytes = std::slice::from_raw_parts(ptr, size).to_vec();
                GlobalUnlock(h);
                formats.push(SavedFormat { format: fmt, bytes });
            }
            CloseClipboard();
            Some(Self { formats })
        }
    }

}

fn restore_formats(formats: Vec<SavedFormat>) {
    unsafe {
        if !crate::gdi::open_clipboard_retry(std::ptr::null_mut()) {
            return;
        }
        EmptyClipboard();
        for saved in formats {
            let h = GlobalAlloc(GMEM_MOVEABLE, saved.bytes.len().max(1));
            if h.is_null() {
                continue;
            }
            let ptr = GlobalLock(h) as *mut u8;
            if ptr.is_null() {
                GlobalFree(h);
                continue;
            }
            std::ptr::copy_nonoverlapping(saved.bytes.as_ptr(), ptr, saved.bytes.len());
            GlobalUnlock(h);
            if SetClipboardData(saved.format, h).is_null() {
                GlobalFree(h);
            }
        }
        CloseClipboard();
    }
    // 还原后的 WM_CLIPBOARDUPDATE 异步到达，继续保持一小段抑制窗口。
    wanx_core::suppress_clipboard_capture(800);
}

impl Drop for ClipboardBackup {
    fn drop(&mut self) {
        let formats = std::mem::take(&mut self.formats);
        restore_formats(formats);
    }
}

/// 这些格式不是 HGLOBAL（GDI 句柄 / 私有格式），无法安全通过 GlobalLock 备份，跳过。
fn should_skip_format(fmt: u32) -> bool {
    matches!(fmt, 2 | 3 | 9 | 14)
        || (0x0080..=0x008F).contains(&fmt)
        || (0x0200..=0x03FF).contains(&fmt)
}

/// 向 `root` 所在前台窗口发送 Ctrl+C，读取选中文件路径；无论结果如何都还原原剪贴板。
/// 返回 None 表示无法备份/还原剪贴板，未执行临时拷贝。
pub fn selection_via_copy(root: HWND) -> Option<Vec<PathBuf>> {
    let _ = root;
    // 触发文件贴图的快捷键往往刚按下尚未抬起，稍等片刻避免与 Ctrl+C 组合成其他快捷键。
    let backup = ClipboardBackup::capture()?;
    wanx_core::suppress_clipboard_capture(2500);
    std::thread::sleep(Duration::from_millis(120));
    let seq0 = unsafe { GetClipboardSequenceNumber() };
    send_ctrl_c();
    let paths = wait_for_paths(seq0);
    drop(backup);
    Some(paths)
}

fn send_ctrl_c() {
    unsafe {
        let vk_ctrl = 0x11u8;
        let vk_c = 0x43u8;
        keybd_event(vk_ctrl, 0, 0, 0);
        keybd_event(vk_c, 0, 0, 0);
        keybd_event(vk_c, 0, KEYEVENTF_KEYUP, 0);
        keybd_event(vk_ctrl, 0, KEYEVENTF_KEYUP, 0);
    }
}

fn wait_for_paths(seq0: u32) -> Vec<PathBuf> {
    let start = Instant::now();
    loop {
        let seq = unsafe { GetClipboardSequenceNumber() };
        if seq != seq0 {
            let paths = unsafe { read_clipboard_paths() };
            if !paths.is_empty() {
                return paths;
            }
        }
        if start.elapsed() >= COPY_WAIT {
            return Vec::new();
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

unsafe fn read_clipboard_paths() -> Vec<PathBuf> {
    unsafe {
        if !crate::gdi::open_clipboard_retry(std::ptr::null_mut()) {
            return Vec::new();
        }
        let mut out = Vec::new();
        if IsClipboardFormatAvailable(CF_HDROP as u32) != 0 {
            let h = GetClipboardData(CF_HDROP as u32);
            if !h.is_null() {
                out = hdrop_paths(h as HDROP);
            }
        }
        if out.is_empty() && IsClipboardFormatAvailable(CF_UNICODETEXT as u32) != 0 {
            let h = GetClipboardData(CF_UNICODETEXT as u32);
            if !h.is_null() {
                let ptr = GlobalLock(h) as *const u16;
                if !ptr.is_null() {
                    let mut len = 0usize;
                    while *ptr.add(len) != 0 {
                        len += 1;
                    }
                    let text =
                        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
                    GlobalUnlock(h);
                    for line in text.lines() {
                        // 部分管理器复制多行路径，或带引号包裹路径。
                        for part in line.split('\t') {
                            let p = part.trim().trim_matches('"').trim();
                            if !p.is_empty() {
                                out.push(PathBuf::from(p));
                            }
                        }
                    }
                }
            }
        }
        CloseClipboard();
        out
    }
}

unsafe fn hdrop_paths(hdrop: HDROP) -> Vec<PathBuf> {
    unsafe {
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
