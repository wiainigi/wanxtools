//! 系统托盘图标：由独立线程创建隐藏消息窗口并通过 `Shell_NotifyIconW` 常驻通知区域。
//!
//! - 左键双击托盘图标：向主循环发送 [`HostEvent::TrayShowMain`] 打开主窗口；
//! - 右键单击：弹出原生菜单（当前提供「退出」），选择后发送 [`HostEvent::TrayQuit`]；
//! - 开始菜单/资源管理器重启时响应 `TaskbarCreated` 自动重新添加图标；
//! - 图标直接复用可执行文件嵌入的资源组（ID = 1），与 exe/窗口图标一致。

use crate::host::HostEvent;
use std::sync::mpsc;

#[cfg(target_os = "windows")]
mod imp {
    use super::*;
    use std::cell::Cell;
    use std::ffi::OsStr;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::thread::JoinHandle;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
        DispatchMessageW, GWLP_USERDATA, GetCursorPos, GetMessageW, GetWindowLongPtrW, HICON,
        MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW,
        SetForegroundWindow, SetWindowLongPtrW, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON,
        TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_COMMAND,
        WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP,
        WNDCLASSEXW, WS_OVERLAPPED,
    };

    /// 托盘图标回调消息（lParam 为鼠标事件）。
    const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
    /// 主线程控制托盘显示 / 隐藏的消息（wParam 为 1/0）。
    const WM_TRAY_VISIBLE: u32 = WM_APP + 2;
    /// 右键菜单「退出」命令 ID。
    const ID_TRAY_EXIT: u32 = 1001;
    const TRAY_ICON_ID: u32 = 1;

    static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
    /// 期望的托盘可见状态：窗口尚未创建完成时先记录，创建后按该值初始添加。
    static TRAY_DESIRED: AtomicBool = AtomicBool::new(true);
    static TRAY_THREAD: std::sync::Mutex<Option<JoinHandle<()>>> = std::sync::Mutex::new(None);

    struct TrayCtx {
        tx: mpsc::Sender<HostEvent>,
        icon: HICON,
        visible: Cell<bool>,
        taskbar_created: u32,
    }

    fn wide(text: &str) -> Vec<u16> {
        OsStr::new(text).encode_wide().chain(Some(0)).collect()
    }

    /// 启动托盘线程并登记初始可见状态；重复调用不会重复创建。
    pub fn start(tx: mpsc::Sender<HostEvent>, visible: bool) {
        TRAY_DESIRED.store(visible, Ordering::Release);
        let mut guard = match TRAY_THREAD.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        if guard.is_some() {
            return;
        }
        let handle = std::thread::Builder::new()
            .name("wanx-tray".into())
            .spawn(move || run_tray(tx))
            .ok();
        *guard = handle;
    }

    /// 显示或隐藏托盘图标（供「显示托盘图标」设置实时生效）。
    pub fn set_visible(visible: bool) {
        TRAY_DESIRED.store(visible, Ordering::Release);
        let hwnd = TRAY_HWND.load(Ordering::Acquire);
        if hwnd != 0 {
            unsafe {
                PostMessageW(hwnd as HWND, WM_TRAY_VISIBLE, usize::from(visible), 0);
            }
        }
    }

    /// 退出前调用：移除托盘图标并请求托盘线程退出。
    pub fn shutdown() {
        let hwnd = TRAY_HWND.swap(0, Ordering::AcqRel);
        if hwnd != 0 {
            unsafe {
                let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
                nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = hwnd as HWND;
                nid.uID = TRAY_ICON_ID;
                Shell_NotifyIconW(NIM_DELETE, &nid);
                PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0);
            }
        }
        if let Ok(mut guard) = TRAY_THREAD.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
    }

    fn run_tray(tx: mpsc::Sender<HostEvent>) {
        unsafe {
            let hinst = GetModuleHandleW(std::ptr::null());
            let class_name = wide("WanxTools.TrayWindow");
            let window_name = wide("WanxTools Tray");
            let taskbar_created = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
            let icon = wanx_ui::win32::app_icon_handle();

            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: icon,
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name.as_ptr(),
                hIconSm: icon,
            };
            RegisterClassExW(&wc);

            let hwnd = CreateWindowExW(
                0 as WINDOW_EX_STYLE,
                class_name.as_ptr(),
                window_name.as_ptr(),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null_mut(),
            );
            if hwnd.is_null() {
                if !icon.is_null() {
                    windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon(icon);
                }
                return;
            }

            let visible = TRAY_DESIRED.load(Ordering::Acquire);
            let ctx = Box::new(TrayCtx {
                tx,
                icon,
                visible: Cell::new(false),
                taskbar_created,
            });
            let ctx_ptr = Box::into_raw(ctx);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ctx_ptr as isize);
            TRAY_HWND.store(hwnd as isize, Ordering::Release);
            if visible {
                add_icon(hwnd, &*ctx_ptr);
                (*ctx_ptr).visible.set(true);
            }

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            TRAY_HWND.store(0, Ordering::Release);
            remove_icon(hwnd);
            if !ctx_ptr.is_null() {
                let ctx = Box::from_raw(ctx_ptr);
                if !ctx.icon.is_null() {
                    windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon(ctx.icon);
                }
            }
        }
    }

    /// 通知区域图标结构：回调消息、当前 exe 嵌入的图标与提示文字。
    fn notify_data(hwnd: HWND, ctx: &TrayCtx) -> NOTIFYICONDATAW {
        unsafe {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = TRAY_ICON_ID;
            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.uCallbackMessage = WM_TRAY_CALLBACK;
            nid.hIcon = ctx.icon;
            let tip: Vec<u16> = "WanxTools".encode_utf16().collect();
            for (slot, ch) in nid.szTip.iter_mut().zip(tip) {
                *slot = ch;
            }
            nid
        }
    }

    fn add_icon(hwnd: HWND, ctx: &TrayCtx) {
        unsafe {
            let nid = notify_data(hwnd, ctx);
            Shell_NotifyIconW(NIM_ADD, &nid);
        }
    }

    fn remove_icon(hwnd: HWND) {
        unsafe {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = TRAY_ICON_ID;
            Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }

    /// 在光标处弹出右键菜单；当前仅提供「退出」，后续可按示意图扩展。
    fn show_context_menu(hwnd: HWND) {
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            let label = wide("退出");
            AppendMenuW(menu, MF_STRING, ID_TRAY_EXIT as usize, label.as_ptr());
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            SetForegroundWindow(hwnd);
            TrackPopupMenu(
                menu,
                TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN,
                pt.x,
                pt.y,
                0,
                hwnd,
                std::ptr::null(),
            );
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayCtx;
            if !ptr.is_null() {
                let ctx = &*ptr;
                if ctx.taskbar_created != 0 && msg == ctx.taskbar_created {
                    if TRAY_DESIRED.load(Ordering::Acquire) {
                        add_icon(hwnd, ctx);
                        ctx.visible.set(true);
                    } else {
                        remove_icon(hwnd);
                        ctx.visible.set(false);
                    }
                    return 0;
                }
                match msg {
                    WM_TRAY_CALLBACK => {
                        match lparam as u32 {
                            WM_LBUTTONUP => {
                                let _ = ctx.tx.send(HostEvent::TrayClick);
                            }
                            WM_LBUTTONDBLCLK => {
                                let _ = ctx.tx.send(HostEvent::TrayShowMain);
                            }
                            WM_RBUTTONUP | WM_CONTEXTMENU => show_context_menu(hwnd),
                            _ => {}
                        }
                        return 0;
                    }
                    WM_TRAY_VISIBLE => {
                        let show = wparam != 0;
                        if show && !ctx.visible.get() {
                            add_icon(hwnd, ctx);
                        } else if !show && ctx.visible.get() {
                            remove_icon(hwnd);
                        }
                        ctx.visible.set(show);
                        return 0;
                    }
                    WM_COMMAND => {
                        if (wparam & 0xFFFF) as u32 == ID_TRAY_EXIT {
                            let _ = ctx.tx.send(HostEvent::TrayQuit);
                            return 0;
                        }
                    }
                    WM_CLOSE => {
                        remove_icon(hwnd);
                        DestroyWindow(hwnd);
                        return 0;
                    }
                    WM_DESTROY => {
                        PostQuitMessage(0);
                        return 0;
                    }
                    _ => {}
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

#[cfg(target_os = "windows")]
pub use imp::{set_visible, shutdown, start};

#[cfg(not(target_os = "windows"))]
mod stub {
    use super::*;

    pub fn start(_tx: mpsc::Sender<HostEvent>, _visible: bool) {}
    pub fn set_visible(_visible: bool) {}
    pub fn shutdown() {}
}

#[cfg(not(target_os = "windows"))]
pub use stub::{set_visible, shutdown, start};
