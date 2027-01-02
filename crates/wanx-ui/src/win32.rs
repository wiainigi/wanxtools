//! Windows 窗口外观、显隐、半透明、系统对话框与启动目标辅助。

#[cfg(target_os = "windows")]
mod imp {
    use gpui::Window;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::cell::Cell;
    use std::collections::HashMap;
    use std::collections::hash_map::DefaultHasher;
    use std::ffi::OsStr;
    use std::hash::{Hash, Hasher};
    use std::os::windows::ffi::OsStrExt;
    use std::sync::{Mutex, OnceLock, RwLock};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HWND, POINT, RECT,
    };
    use windows_sys::Win32::Graphics::Dwm::{
        DWMNCRP_DISABLED, DWMWA_BORDER_COLOR, DWMWA_NCRENDERING_POLICY,
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmSetWindowAttribute,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, ClientToScreen, CombineRgn, CreateRectRgn,
        DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, GetMonitorInfoW, GetObjectW,
        InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
        MonitorFromPoint, MonitorFromWindow, RGN_OR, ReleaseDC, SetWindowRgn, UpdateWindow,
    };
    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows_sys::Win32::System::Threading::{
        AttachThreadInput, CreateMutexW, GetCurrentThreadId,
    };
    use windows_sys::Win32::UI::Controls::Dialogs::{
        CC_ENABLEHOOK, CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW, GetOpenFileNameW,
        GetSaveFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT,
        OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    use windows_sys::Win32::UI::HiDpi::{
        GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow, MDT_EFFECTIVE_DPI,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, SetActiveWindow, SetFocus, VK_LBUTTON,
    };
    use windows_sys::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows_sys::Win32::UI::Shell::{
        BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, FOLDERID_AppsFolder, ILFree,
        KF_FLAG_DEFAULT, SHBindToObject, SHBrowseForFolderW, SHCONTF_FOLDERS, SHCONTF_NONFOLDERS,
        SHCreateItemFromParsingName, SHCreateItemWithParent, SHFILEINFOW, SHGFI_ICON,
        SHGFI_LARGEICON, SHGetFileInfoW, SHGetIDListFromObject, SHGetKnownFolderItem,
        SHGetPathFromIDListW, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
        SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY, ShellExecuteW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, DestroyIcon, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetClientRect,
        GetCursorPos, GetForegroundWindow, GetIconInfo, GetSystemMetrics, GetWindowLongPtrW,
        GetWindowRect, GetWindowThreadProcessId, HICON, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST,
        ICON_BIG, ICON_SMALL, ICONINFO, IMAGE_ICON, IsWindowVisible, LR_DEFAULTCOLOR, LWA_ALPHA,
        LoadImageW, PostMessageW, PrivateExtractIconsW, SM_CXICON, SM_CXSMICON, SM_CYICON,
        SM_CYSMICON, SW_HIDE, SW_SHOWNOACTIVATE, SW_SHOWNORMAL, SWP_FRAMECHANGED, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SendMessageW, SetForegroundWindow,
        SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow, WA_INACTIVE,
        WM_ACTIVATE, WM_CLOSE, WM_INITDIALOG, WM_SETICON, WS_BORDER, WS_CAPTION, WS_DLGFRAME,
        WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_SYSMENU,
        WS_THICKFRAME,
    };
    use windows_sys::core::GUID;

    use std::sync::atomic::{AtomicIsize, Ordering as AtomicOrdering};
    /// 单实例互斥体句柄（0 表示未持有），供提权重启前手动释放。
    static SINGLE_INSTANCE_HANDLE: AtomicIsize = AtomicIsize::new(0);

    /// 光标所在显示器的物理尺寸（monitor：整屏，work：工作区）与有效 DPI。
    #[derive(Clone, Copy)]
    pub struct MonitorMetrics {
        pub monitor: RECT,
        pub work: RECT,
        pub dpi: u32,
    }

    const DWMWCP_ROUND: u32 = 2;
    const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;

    /// 当前会话内的进程单例锁：基于命名互斥体。
    /// 返回 true 表示本进程获得锁；已有实例或创建失败时返回 false（调用方静默退出）。
    /// 句柄记录在模块级静态变量中，进程退出时由系统回收；提权重启前可调用
    /// [`release_single_instance_lock`] 提前释放，让新实例接管。
    pub fn acquire_single_instance_lock() -> bool {
        const NAME: &str = "Local\\WanxTools.SingleInstance.Mutex";
        let name: Vec<u16> = OsStr::new(NAME).encode_wide().chain(Some(0)).collect();
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
            if handle.is_null() {
                return false;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                return false;
            }
            SINGLE_INSTANCE_HANDLE.store(handle as isize, AtomicOrdering::Release);
            true
        }
    }

    /// 释放单实例锁（提权重启前调用，使新实例能获得锁）；未持有时无操作。
    pub fn release_single_instance_lock() {
        let handle = SINGLE_INSTANCE_HANDLE.swap(0, AtomicOrdering::AcqRel);
        if handle != 0 {
            unsafe { CloseHandle(handle as usize as *mut core::ffi::c_void) };
        }
    }

    pub fn window_hwnd(window: &Window) -> Option<HWND> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::Win32(h) = handle.as_raw() else {
            return None;
        };
        Some(h.hwnd.get() as HWND)
    }

    /// 从当前可执行文件嵌入的图标资源（资源组 ID = 1）加载图标句柄。
    /// 返回的 HICON 由调用方负责销毁（`DestroyIcon`）；加载失败返回空指针。
    pub fn app_icon_handle() -> HICON {
        unsafe {
            let hinst = GetModuleHandleW(std::ptr::null());
            let cx = GetSystemMetrics(SM_CXSMICON);
            let cy = GetSystemMetrics(SM_CYSMICON);
            LoadImageW(hinst, 1 as *const u16, IMAGE_ICON, cx, cy, LR_DEFAULTCOLOR)
        }
    }

    /// 为主窗口设置大 / 小图标（任务栏、Alt+Tab 与窗口标题栏使用）。
    pub fn set_window_icon(hwnd: HWND) {
        unsafe {
            let hinst = GetModuleHandleW(std::ptr::null());
            let big = LoadImageW(
                hinst,
                1 as *const u16,
                IMAGE_ICON,
                GetSystemMetrics(SM_CXICON),
                GetSystemMetrics(SM_CYICON),
                LR_DEFAULTCOLOR,
            );
            let small = LoadImageW(
                hinst,
                1 as *const u16,
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_DEFAULTCOLOR,
            );
            if !big.is_null() {
                SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, big as isize);
            }
            if !small.is_null() {
                SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, small as isize);
            }
        }
    }

    /// 去除系统边框色并启用 Windows 11 圆角（约 8px），与全局 8px 圆角规范一致。
    pub fn apply_round_borderless(hwnd: HWND) {
        unsafe {
            let corner: i32 = DWMWCP_ROUND as i32;
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                &corner as *const _ as *const core::ffi::c_void,
                4,
            );
            let none: u32 = DWMWA_COLOR_NONE;
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR as u32,
                &none as *const _ as *const core::ffi::c_void,
                4,
            );
        }
    }

    /// 贴边小胶囊等平整覆盖窗：禁用 DWM 非客户区渲染（阴影）、去除窗口边框与系统圆角裁剪。
    pub fn apply_flat_overlay(hwnd: HWND) {
        unsafe {
            let policy: i32 = DWMNCRP_DISABLED as i32;
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_NCRENDERING_POLICY as u32,
                &policy as *const _ as *const core::ffi::c_void,
                4,
            );
            let corner: i32 = DWMWCP_DONOTROUND as i32;
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                &corner as *const _ as *const core::ffi::c_void,
                4,
            );
            let none: u32 = DWMWA_COLOR_NONE;
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR as u32,
                &none as *const _ as *const core::ffi::c_void,
                4,
            );
        }
    }

    /// 将 GPUI 弹窗转换为真正的无边框 `WS_POPUP` 窗口。
    ///
    /// GPUI 的 `WindowKind::PopUp` 实际创建为带系统边框的普通窗口，存在不可见非客户区
    /// （阴影边距）与系统最小跟踪高度限制，会导致客户区小于请求尺寸、贴边留缝。
    /// 去掉边框 / 标题栏样式并加上 `WS_POPUP` 后，客户区与窗口矩形完全一致，
    /// 可精确贴合胶囊尺寸并紧贴屏幕边缘。
    pub fn make_borderless_popup(hwnd: HWND) {
        if hwnd.is_null() {
            return;
        }
        unsafe {
            let mut style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
            style &= !(WS_BORDER | WS_DLGFRAME | WS_THICKFRAME | WS_CAPTION | WS_SYSMENU);
            style |= WS_POPUP;
            SetWindowLongPtrW(hwnd, GWL_STYLE, style as isize);
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }

    /// 设置窗口整体不透明度（0.00 - 1.00），用于淡入 / 淡出动画。
    pub fn set_window_alpha(hwnd: HWND, opacity: f32) {
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            if (ex & WS_EX_LAYERED as isize) == 0 {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED as isize);
            }
            let alpha = (opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
            SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA);
        }
    }

    /// 设置窗口整体不透明度（0.35 - 1.00），用于启动器半透明配置。
    pub fn set_window_opacity(hwnd: HWND, opacity: f32) {
        set_window_alpha(hwnd, opacity.clamp(0.35, 1.0));
    }

    /// 当前操作显示器（前台窗口所在，回退光标所在）的平台显示 ID（HMONITOR 值）。
    /// 供 GPUI `WindowOptions.display_id` 使用，保证窗口落到正确的显示器上。
    pub fn active_monitor_display_id() -> Option<u64> {
        unsafe {
            let fg = GetForegroundWindow();
            let monitor = if !fg.is_null() {
                MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST)
            } else {
                let mut pt = POINT { x: 0, y: 0 };
                GetCursorPos(&mut pt);
                MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST)
            };
            if monitor.is_null() {
                None
            } else {
                Some(monitor as usize as u64)
            }
        }
    }

    /// 光标所在显示器的整屏矩形、工作区矩形与有效 DPI（按显示器 DPI 感知）。
    fn cursor_monitor_metrics() -> MonitorMetrics {
        unsafe {
            let mut cursor = POINT { x: 0, y: 0 };
            GetCursorPos(&mut cursor);
            let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            let (monitor_rect, work) = if GetMonitorInfoW(monitor, &mut info) != 0 {
                (info.rcMonitor, info.rcWork)
            } else {
                (
                    RECT {
                        left: 0,
                        top: 0,
                        right: 1920,
                        bottom: 1080,
                    },
                    RECT {
                        left: 0,
                        top: 0,
                        right: 1920,
                        bottom: 1040,
                    },
                )
            };
            let mut dx: u32 = 0;
            let mut dy: u32 = 0;
            let dpi =
                if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) == 0 && dx > 0 {
                    dx
                } else {
                    GetDpiForSystem().max(96)
                };
            MonitorMetrics {
                monitor: monitor_rect,
                work,
                dpi,
            }
        }
    }

    /// 主显示器度量缓存有效期：避免高频轮询（光标换算 / 悬停判定）每次都执行
    /// 多次显示器枚举系统调用；显示器布局或 DPI 变化最迟在缓存过期后生效。
    const PRIMARY_METRICS_TTL: Duration = Duration::from_millis(250);

    fn query_primary_monitor_metrics() -> MonitorMetrics {
        unsafe {
            let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            let (monitor_rect, work) = if GetMonitorInfoW(monitor, &mut info) != 0 {
                (info.rcMonitor, info.rcWork)
            } else {
                (
                    RECT {
                        left: 0,
                        top: 0,
                        right: 1920,
                        bottom: 1080,
                    },
                    RECT {
                        left: 0,
                        top: 0,
                        right: 1920,
                        bottom: 1040,
                    },
                )
            };
            let mut dx: u32 = 0;
            let mut dy: u32 = 0;
            let dpi =
                if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) == 0 && dx > 0 {
                    dx
                } else {
                    GetDpiForSystem().max(96)
                };
            MonitorMetrics {
                monitor: monitor_rect,
                work,
                dpi,
            }
        }
    }

    /// 主显示器整屏矩形、工作区矩形与有效 DPI（带短时缓存）。
    fn primary_monitor_metrics() -> MonitorMetrics {
        static CACHE: OnceLock<Mutex<Option<(Instant, MonitorMetrics)>>> = OnceLock::new();
        let now = Instant::now();
        if let Ok(g) = CACHE.get_or_init(|| Mutex::new(None)).lock() {
            if let Some((at, metrics)) = *g {
                if now.duration_since(at) < PRIMARY_METRICS_TTL {
                    return metrics;
                }
            }
        }
        let fresh = query_primary_monitor_metrics();
        if let Ok(mut g) = CACHE.get_or_init(|| Mutex::new(None)).lock() {
            *g = Some((Instant::now(), fresh));
        }
        fresh
    }

    /// 主显示器工作区的物理像素矩形与缩放比例：`(left, top, right, bottom, scale)`。
    pub fn primary_layout_metrics() -> (i32, i32, i32, i32, f32) {
        let m = primary_monitor_metrics();
        let scale = (m.dpi as f32 / 96.0).max(1.0);
        (m.work.left, m.work.top, m.work.right, m.work.bottom, scale)
    }

    /// 主显示器工作区矩形换算为逻辑像素：`(x, y, width, height)`。
    pub fn primary_work_area_logical() -> (f32, f32, f32, f32) {
        let m = primary_monitor_metrics();
        let scale = (m.dpi as f32 / 96.0).max(1.0);
        (
            m.work.left as f32 / scale,
            m.work.top as f32 / scale,
            (m.work.right - m.work.left) as f32 / scale,
            (m.work.bottom - m.work.top) as f32 / scale,
        )
    }

    /// 「当前操作屏幕」（前台窗口所在显示器，前台不可用时回退光标所在显示器）
    /// 的工作区物理矩形与有效 DPI。
    fn active_monitor_metrics() -> Option<(RECT, u32)> {
        unsafe {
            let fg = GetForegroundWindow();
            let monitor = if !fg.is_null() {
                MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST)
            } else {
                let mut cursor = POINT { x: 0, y: 0 };
                GetCursorPos(&mut cursor);
                MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST)
            };
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(monitor, &mut info) == 0 {
                return None;
            }
            let mut dx: u32 = 0;
            let mut dy: u32 = 0;
            let dpi =
                if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) == 0 && dx > 0 {
                    dx
                } else {
                    GetDpiForSystem().max(96)
                };
            Some((info.rcWork, dpi))
        }
    }

    /// 前台窗口所在显示器的工作区逻辑矩形（前台不可用时回退光标所在显示器）：
    /// 返回 `(x, y, width, height)`，用于把弹窗居中到「当前操作的屏幕」。
    pub fn active_work_area_logical() -> (f32, f32, f32, f32) {
        let Some((work, dpi)) = active_monitor_metrics() else {
            return (0.0, 0.0, 1920.0, 1040.0);
        };
        let scale = (dpi as f32 / 96.0).max(1.0);
        (
            work.left as f32 / scale,
            work.top as f32 / scale,
            (work.right - work.left) as f32 / scale,
            (work.bottom - work.top) as f32 / scale,
        )
    }

    /// 将隐藏窗口按逻辑**客户区**矩形定位到「当前操作屏幕」（前台窗口所在
    /// 显示器），逻辑坐标与 `active_work_area_logical` 同一坐标系。
    ///
    /// `(x, y, w, h)` 描述目标客户区（GPUI 布局与绘制区域）：PopUp 窗口带有
    /// 系统不可见的缩放边框（阴影边距），直接按外框设置会让客户区小于请求尺寸、
    /// 导致内容底部 / 右侧被裁切——因此按窗口实测非客户边框补偿外框。
    /// 跨 DPI 移动会触发 `WM_DPICHANGED` 覆盖首次 `SetWindowPos`，因此写入两遍；
    /// 仅在窗口不可见时调用，避免用户看到中间状态。
    pub fn place_hidden_active(hwnd: HWND, x: f32, y: f32, w: f32, h: f32) {
        if hwnd.is_null() {
            return;
        }
        let Some((_work, dpi)) = active_monitor_metrics() else {
            return;
        };
        let scale = (dpi as f32 / 96.0).max(1.0);
        let target_left = (x * scale).round() as i32;
        let target_top = (y * scale).round() as i32;
        let target_w = ((w * scale).round() as i32).max(1);
        let target_h = ((h * scale).round() as i32).max(1);
        unsafe {
            let flags = SWP_NOZORDER | SWP_NOACTIVATE;
            for _ in 0..2 {
                let mut wr = RECT::default();
                let mut cr = RECT::default();
                let mut origin = POINT { x: 0, y: 0 };
                if GetWindowRect(hwnd, &mut wr) == 0
                    || GetClientRect(hwnd, &mut cr) == 0
                    || ClientToScreen(hwnd, &mut origin) == 0
                {
                    return;
                }
                // 客户区相对窗口外框的偏移，以及外框比客户区多出的总尺寸。
                let inset_l = origin.x - wr.left;
                let inset_t = origin.y - wr.top;
                let frame_w = (wr.right - wr.left) - cr.right;
                let frame_h = (wr.bottom - wr.top) - cr.bottom;
                let outer_x = target_left - inset_l;
                let outer_y = target_top - inset_t;
                let outer_w = target_w + frame_w;
                let outer_h = target_h + frame_h;
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    outer_x,
                    outer_y,
                    outer_w,
                    outer_h,
                    flags,
                );
            }
        }
    }

    /// 按逻辑坐标将无边框浮窗定位到主显示器（置顶、不激活）。
    ///
    /// 传入的 `(x, y, w, h)` 描述目标**客户区**（GPUI 的布局与绘制区域）：
    /// 浮窗带系统不可见非客户边框（左右 / 底部阴影边距），需按窗口实测边框补偿，
    /// 否则客户区会小于请求尺寸且贴边处留下间隙。
    /// 跨 DPI 移动会触发 `WM_DPICHANGED` 覆盖首次 `SetWindowPos`，因此写入两遍。
    /// 把浮窗客户区定位到给定逻辑矩形；返回是否实际移动 / 改变了窗口几何
    /// （目标几何与当前完全一致时跳过 `SetWindowPos`，避免动画逐帧无效重设）。
    pub fn position_overlay_window(hwnd: HWND, x: f32, y: f32, w: f32, h: f32) -> bool {
        if hwnd.is_null() {
            return false;
        }
        unsafe {
            let dpi = match GetDpiForWindow(hwnd) {
                0 => primary_monitor_metrics().dpi,
                d => d,
            };
            let scale = (dpi as f32 / 96.0).max(1.0);
            // 以左右 / 上下边界分别取整，保证贴边侧（如右缘）精确落在屏幕边缘。
            let target_left = (x * scale).round() as i32;
            let target_top = (y * scale).round() as i32;
            let target_right = ((x + w) * scale).round() as i32;
            let target_bottom = ((y + h) * scale).round() as i32;
            let target_w = (target_right - target_left).max(1);
            let target_h = (target_bottom - target_top).max(1);

            let flags = SWP_NOACTIVATE;
            let mut changed = false;
            for _ in 0..2 {
                let mut wr = RECT::default();
                let mut cr = RECT::default();
                let mut origin = POINT { x: 0, y: 0 };
                if GetWindowRect(hwnd, &mut wr) == 0
                    || GetClientRect(hwnd, &mut cr) == 0
                    || ClientToScreen(hwnd, &mut origin) == 0
                {
                    return changed;
                }
                // 客户区相对窗口外框的偏移，以及外框比客户区多出的总尺寸。
                let inset_l = origin.x - wr.left;
                let inset_t = origin.y - wr.top;
                let frame_w = (wr.right - wr.left) - cr.right;
                let frame_h = (wr.bottom - wr.top) - cr.bottom;
                let outer_x = target_left - inset_l;
                let outer_y = target_top - inset_t;
                let outer_w = target_w + frame_w;
                let outer_h = target_h + frame_h;
                if wr.left == outer_x
                    && wr.top == outer_y
                    && (wr.right - wr.left) == outer_w
                    && (wr.bottom - wr.top) == outer_h
                {
                    break;
                }
                SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    outer_x,
                    outer_y,
                    outer_w,
                    outer_h,
                    flags,
                );
                changed = true;
            }
            changed
        }
    }

    /// 设置窗口命中 / 裁剪区域（物理像素，相对客户区左上角）；`None` 恢复整窗矩形。
    /// 贴边胶囊折叠时用它将预留的透明关闭区裁掉，使该区域点击穿透。
    pub fn set_window_region(hwnd: HWND, rect: Option<(i32, i32, i32, i32)>) {
        if hwnd.is_null() {
            return;
        }
        unsafe {
            match rect {
                Some((l, t, r, b)) => {
                    let rgn = CreateRectRgn(l, t, r, b);
                    if !rgn.is_null() {
                        SetWindowRgn(hwnd, rgn, 1);
                    }
                }
                None => {
                    SetWindowRgn(hwnd, std::ptr::null_mut(), 1);
                }
            }
        }
    }

    /// 叠加层窗口（`set_window_regions` 支持多个不重叠矩形，未覆盖的透明间隙点击穿透）。
    pub fn set_window_regions(hwnd: HWND, rects: &[(i32, i32, i32, i32)]) {
        if hwnd.is_null() {
            return;
        }
        unsafe {
            if rects.is_empty() {
                SetWindowRgn(hwnd, std::ptr::null_mut(), 1);
                return;
            }
            let total = CreateRectRgn(0, 0, 0, 0);
            if total.is_null() {
                return;
            }
            for &(l, t, r, b) in rects {
                if r <= l || b <= t {
                    continue;
                }
                let part = CreateRectRgn(l, t, r, b);
                if part.is_null() {
                    continue;
                }
                CombineRgn(total, total, part, RGN_OR);
                DeleteObject(part);
            }
            if SetWindowRgn(hwnd, total, 1) == 0 {
                DeleteObject(total);
            }
        }
    }

    /// 设置无边框浮窗扩展样式：不进入任务栏 / Alt+Tab；`no_activate` 为真时点击不抢焦点。
    pub fn set_overlay_tool_window(hwnd: HWND, no_activate: bool) {
        if hwnd.is_null() {
            return;
        }
        unsafe {
            let mut ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            ex |= WS_EX_TOOLWINDOW as isize | WS_EX_TOPMOST as isize;
            if no_activate {
                ex |= WS_EX_NOACTIVATE as isize;
            } else {
                ex &= !(WS_EX_NOACTIVATE as isize);
            }
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
        }
    }

    /// 不激活地显示置顶浮窗（贴边胶囊）。
    pub fn show_overlay_no_activate(hwnd: HWND) {
        if hwnd.is_null() {
            return;
        }
        unsafe {
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }

    /// 触发无边框弹出窗口重新提交画面：先隐藏再以不激活方式显示。
    ///
    /// 去边框的弹出窗口在首次显示时 GPUI 可能尚未提交首帧（画面保留为空白），
    /// 在显示后稍作延迟调用本函数可触发一次完整的 `WM_SHOWWINDOW` 重绘。
    pub fn nudge_overlay(hwnd: HWND) {
        if hwnd.is_null() {
            return;
        }
        unsafe {
            if IsWindowVisible(hwnd) == 0 {
                return;
            }
            ShowWindow(hwnd, SW_HIDE);
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }

    /// 当前前台窗口句柄（无前台窗口时为 0）。
    pub fn foreground_hwnd() -> isize {
        unsafe { GetForegroundWindow() as isize }
    }

    /// 当前前台窗口是否是指定句柄。
    pub fn foreground_is(hwnd: HWND) -> bool {
        if hwnd.is_null() {
            return false;
        }
        unsafe { GetForegroundWindow() == hwnd }
    }

    /// 当前前台窗口是否属于本进程（WanxTools 自有窗口，例如剪贴板面板、翻译面板、设置页等）。
    pub fn foreground_is_self_process() -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() {
                return false;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(fg, &mut pid);
            pid == std::process::id()
        }
    }

    /// 主显示器逻辑坐标系下的当前光标位置。
    pub fn cursor_logical() -> (f32, f32) {
        unsafe {
            let mut p = POINT { x: 0, y: 0 };
            if GetCursorPos(&mut p) == 0 {
                return (0.0, 0.0);
            }
            let scale = (primary_monitor_metrics().dpi as f32 / 96.0).max(1.0);
            (p.x as f32 / scale, p.y as f32 / scale)
        }
    }

    /// 鼠标左键当前是否按下（全局按键状态，不依赖窗口焦点）。
    pub fn left_button_down() -> bool {
        unsafe { (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0 }
    }

    /// 光标是否位于指定可见窗口的屏幕矩形内。
    pub fn cursor_in_window(hwnd: HWND) -> bool {
        if hwnd.is_null() {
            return false;
        }
        unsafe {
            if IsWindowVisible(hwnd) == 0 {
                return false;
            }
            let mut p = POINT { x: 0, y: 0 };
            let mut wr = RECT::default();
            if GetCursorPos(&mut p) == 0 || GetWindowRect(hwnd, &mut wr) == 0 {
                return false;
            }
            p.x >= wr.left && p.x < wr.right && p.y >= wr.top && p.y < wr.bottom
        }
    }

    /// 指定窗口左上角在主显示器逻辑坐标系下的位置。
    pub fn window_origin_logical(hwnd: HWND) -> Option<(f32, f32)> {
        if hwnd.is_null() {
            return None;
        }
        unsafe {
            let mut wr = RECT::default();
            if GetWindowRect(hwnd, &mut wr) == 0 {
                return None;
            }
            let dpi = match GetDpiForWindow(hwnd) {
                0 => primary_monitor_metrics().dpi,
                d => d,
            };
            let scale = (dpi as f32 / 96.0).max(1.0);
            Some((wr.left as f32 / scale, wr.top as f32 / scale))
        }
    }

    /// 当前前台窗口是否覆盖其所在显示器（全屏程序 / 全屏视频 / 游戏）。
    /// 排除桌面、任务栏、锁屏界面以及本进程自身窗口。
    pub fn fullscreen_foreground_active() -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() || IsWindowVisible(fg) == 0 {
                return false;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(fg, &mut pid);
            if pid == std::process::id() {
                return false;
            }
            let mut cls = [0u16; 64];
            let n = GetClassNameW(fg, cls.as_mut_ptr(), cls.len() as i32);
            if n > 0 {
                let name = &cls[..n as usize];
                let is_desktop_or_shell = [
                    "Progman",
                    "WorkerW",
                    "Shell_TrayWnd",
                    "Shell_SecondaryTrayWnd",
                    "LockScreenBackstopFrame",
                ]
                .iter()
                .any(|target| {
                    let bytes = target.as_bytes();
                    name.len() == bytes.len()
                        && name
                            .iter()
                            .zip(bytes.iter())
                            .all(|(&ch, &b)| ch == b as u16)
                });
                if is_desktop_or_shell {
                    return false;
                }
            }
            let mut rc = RECT::default();
            if GetWindowRect(fg, &mut rc) == 0 {
                return false;
            }
            let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
            if mon.is_null() {
                return false;
            }
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(mon, &mut mi) == 0 {
                return false;
            }
            let m = mi.rcMonitor;
            rc.left <= m.left + 1
                && rc.top <= m.top + 1
                && rc.right >= m.right - 1
                && rc.bottom >= m.bottom - 1
        }
    }

    /// 指定窗口的逻辑坐标矩形 `(x, y, w, h)`（按窗口 DPI 换算）。
    pub fn window_rect_logical(hwnd: HWND) -> Option<(f32, f32, f32, f32)> {
        if hwnd.is_null() {
            return None;
        }
        unsafe {
            let mut wr = RECT::default();
            if GetWindowRect(hwnd, &mut wr) == 0 {
                return None;
            }
            let dpi = match GetDpiForWindow(hwnd) {
                0 => primary_monitor_metrics().dpi,
                d => d,
            };
            let scale = (dpi as f32 / 96.0).max(1.0);
            Some((
                wr.left as f32 / scale,
                wr.top as f32 / scale,
                (wr.right - wr.left) as f32 / scale,
                (wr.bottom - wr.top) as f32 / scale,
            ))
        }
    }

    /// 指定窗口客户区在主显示器逻辑坐标系下的矩形 (x, y, w, h)。
    pub fn window_client_rect_logical(hwnd: HWND) -> Option<(f32, f32, f32, f32)> {
        if hwnd.is_null() {
            return None;
        }
        unsafe {
            let mut cr = RECT::default();
            let mut origin = POINT { x: 0, y: 0 };
            if GetClientRect(hwnd, &mut cr) == 0 || ClientToScreen(hwnd, &mut origin) == 0 {
                return None;
            }
            let dpi = match GetDpiForWindow(hwnd) {
                0 => primary_monitor_metrics().dpi,
                d => d,
            };
            let scale = (dpi as f32 / 96.0).max(1.0);
            Some((
                origin.x as f32 / scale,
                origin.y as f32 / scale,
                (cr.right - cr.left) as f32 / scale,
                (cr.bottom - cr.top) as f32 / scale,
            ))
        }
    }

    /// 设置或恢复系统计时器最小分辨率（1ms）。
    /// 胶囊拖动与动画期间开启，可让主循环定时器以更小步长触发，提升交互帧率。
    pub fn set_high_res_timer(on: bool) {
        unsafe {
            use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod};
            if on {
                timeBeginPeriod(1);
            } else {
                timeEndPeriod(1);
            }
        }
    }

    /// 启动器按目标显示器整屏尺寸比例计算的物理像素矩形（居中于工作区）。
    pub fn launcher_target_rect(width_ratio: f32, height_ratio: f32) -> (i32, i32, i32, i32) {
        let m = cursor_monitor_metrics();
        let mon_w = (m.monitor.right - m.monitor.left).max(1);
        let mon_h = (m.monitor.bottom - m.monitor.top).max(1);
        let work_w = (m.work.right - m.work.left).max(1);
        let work_h = (m.work.bottom - m.work.top).max(1);
        let w = (mon_w as f32 * width_ratio.clamp(0.2, 1.0)).round() as i32;
        let h = (mon_h as f32 * height_ratio.clamp(0.2, 1.0)).round() as i32;
        let w = w.clamp(320, work_w.max(320));
        let h = h.clamp(240, work_h.max(240));
        let x = m.work.left + (work_w - w) / 2;
        let y = m.work.top + (work_h - h) / 2;
        (x, y, w, h)
    }

    /// 启动器初始逻辑尺寸（用于隐藏创建窗口时给定合理大小）。
    pub fn launcher_logical_size(width_ratio: f32, height_ratio: f32) -> (f32, f32) {
        let m = cursor_monitor_metrics();
        let scale = (m.dpi as f32 / 96.0).max(1.0);
        let mon_w = (m.monitor.right - m.monitor.left).max(1) as f32;
        let mon_h = (m.monitor.bottom - m.monitor.top).max(1) as f32;
        (
            (mon_w * width_ratio.clamp(0.2, 1.0) / scale).max(320.0),
            (mon_h * height_ratio.clamp(0.2, 1.0) / scale).max(240.0),
        )
    }

    /// 在窗口隐藏时移动到目标显示器并设置精确物理矩形。
    ///
    /// 跨 DPI 移动会同步触发 `WM_DPICHANGED`，GPUI 会按系统建议矩形缩放窗口，
    /// 从而覆盖首次 `SetWindowPos` 的目标尺寸；因此需要再写一遍精确矩形。
    /// 仅在窗口不可见时调用，避免用户看到中间状态。
    pub fn place_hidden(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
        unsafe {
            let flags = SWP_NOZORDER | SWP_NOACTIVATE;
            SetWindowPos(hwnd, std::ptr::null_mut(), x, y, w, h, flags);
            SetWindowPos(hwnd, std::ptr::null_mut(), x, y, w, h, flags);
        }
    }

    /// 窗口保持隐藏时按逻辑尺寸居中定位（用于最小化启动时把主窗口约束到实际尺寸，
    /// 避免隐藏窗口保留系统默认大尺寸的 GPU 交换链缓冲）。
    pub fn place_hidden_centered(hwnd: HWND, logical_w: f32, logical_h: f32) {
        if hwnd.is_null() {
            return;
        }
        let m = cursor_monitor_metrics();
        let work = m.work;
        let scale = (m.dpi as f32 / 96.0).max(1.0);
        let w = (logical_w * scale).round() as i32;
        let h = (logical_h * scale).round() as i32;
        let work_w = (work.right - work.left).max(1);
        let work_h = (work.bottom - work.top).max(1);
        let x = work.left + (work_w - w) / 2;
        let y = work.top + ((work_h - h) / 2 - (20.0 * scale) as i32).max(0);
        place_hidden(hwnd, x, y, w.max(1), h.max(1));
    }

    /// 显示已定位、已绘制的启动器窗口并置顶激活。
    pub fn show_ready(hwnd: HWND, topmost: bool) {
        unsafe {
            let z = if topmost { HWND_TOPMOST } else { HWND_TOP };
            SetWindowPos(
                hwnd,
                z,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            ShowWindow(hwnd, SW_SHOWNORMAL);
            force_foreground(hwnd);
        }
    }

    /// 读取系统应用主题偏好：`AppsUseLightTheme != 0` 表示浅色，键缺失时回退为浅色。
    pub fn system_uses_light_theme() -> bool {
        let subkey: Vec<u16> =
            "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
                .encode_utf16()
                .collect();
        let name: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();
        let mut value: u32 = 1;
        let mut size = std::mem::size_of::<u32>() as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&mut value as *mut u32).cast(),
                &mut size,
            )
        };
        if status == 0 { value != 0 } else { true }
    }

    /// 在光标所在显示器工作区居中显示窗口，并按目标显示器 DPI 换算逻辑尺寸。
    pub fn show_centered(hwnd: HWND, logical_w: f32, logical_h: f32, topmost: bool) {
        let m = cursor_monitor_metrics();
        let work = m.work;
        unsafe {
            let scale = (m.dpi as f32 / 96.0).max(1.0);
            let w = (logical_w * scale).round() as i32;
            let h = (logical_h * scale).round() as i32;
            let work_w = work.right - work.left;
            let work_h = work.bottom - work.top;
            let x = work.left + (work_w - w) / 2;
            let y = work.top + ((work_h - h) / 2 - (20.0 * scale) as i32).max(0);

            // 与启动器一致：跨 DPI 移动时 WM_DPICHANGED 会覆盖首次 SetWindowPos，
            // 因此写入两遍再显示，保证尺寸与居中位置精确。
            let flags = SWP_NOZORDER | SWP_NOACTIVATE;
            SetWindowPos(hwnd, std::ptr::null_mut(), x, y, w, h, flags);
            SetWindowPos(hwnd, std::ptr::null_mut(), x, y, w, h, flags);

            let z = if topmost { HWND_TOPMOST } else { HWND_TOP };
            SetWindowPos(
                hwnd,
                z,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
            ShowWindow(hwnd, SW_SHOWNORMAL);
            force_foreground(hwnd);
        }
    }

    /// 绕过 Windows 前台锁，确保弹窗真正获得键盘焦点。
    unsafe fn force_foreground(hwnd: HWND) {
        unsafe {
            let fg = GetForegroundWindow();
            let cur_tid = GetCurrentThreadId();
            let fg_tid = if fg.is_null() {
                0
            } else {
                GetWindowThreadProcessId(fg, std::ptr::null_mut())
            };
            let target_tid = GetWindowThreadProcessId(hwnd, std::ptr::null_mut());
            let attached_fg =
                fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, 1) != 0;
            let attached_target = target_tid != 0
                && target_tid != cur_tid
                && AttachThreadInput(cur_tid, target_tid, 1) != 0;
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
            SetActiveWindow(hwnd);
            SetFocus(hwnd);
            if attached_target {
                AttachThreadInput(cur_tid, target_tid, 0);
            }
            if attached_fg {
                AttachThreadInput(cur_tid, fg_tid, 0);
            }
        }
    }

    /// 切换窗口置顶状态，不改变位置、尺寸与激活状态。
    pub fn set_topmost(hwnd: HWND, topmost: bool) {
        unsafe {
            let z = if topmost {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            };
            SetWindowPos(
                hwnd,
                z,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    pub fn is_visible(hwnd: HWND) -> bool {
        unsafe { IsWindowVisible(hwnd) != 0 }
    }

    pub fn hide(hwnd: HWND) {
        unsafe {
            ShowWindow(hwnd, SW_HIDE);
        }
    }

    /// 在用户交互事件中立即请求重绘。
    ///
    /// GPUI 0.3 在部分 Windows 显示环境（如远程桌面 / 无稳定 DWM vsync 回调）下，
    /// `cx.notify()` / `Window::refresh()` 可能长期等不到帧唤醒。执行一次
    /// `InvalidateRect + UpdateWindow` 以完成绘制，避免只失效不绘制导致的 WM_PAINT 风暴。
    pub fn request_repaint(hwnd: HWND) {
        unsafe {
            if IsWindowVisible(hwnd) == 0 {
                return;
            }
            InvalidateRect(hwnd, std::ptr::null(), 0);
            UpdateWindow(hwnd);
        }
    }

    /// 定时兜底的异步失效请求，不强制同步绘制。
    pub fn request_repaint_async(hwnd: HWND) {
        unsafe {
            if IsWindowVisible(hwnd) != 0 {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
        }
    }

    /// 打开系统「选择文件」对话框，用于添加自选应用程序。
    pub fn pick_file(owner: HWND) -> Option<String> {
        pick_file_with_filter(
            owner,
            "选择应用程序",
            "应用程序与快捷方式\0*.exe;*.lnk;*.bat;*.cmd\0所有文件\0*.*\0\0",
        )
    }

    /// 打开系统「选择文件」对话框并指定标题与过滤器（`标题\0模式\0标题\0模式\0\0`）。
    pub fn pick_file_with_filter(owner: HWND, title_text: &str, filter: &str) -> Option<String> {
        let mut buf = vec![0u16; 1024];
        let filter: Vec<u16> = OsStr::new(filter).encode_wide().collect();
        let title = to_wide(title_text);
        let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = owner;
        ofn.lpstrFilter = filter.as_ptr();
        ofn.lpstrFile = buf.as_mut_ptr();
        ofn.nMaxFile = buf.len() as u32;
        ofn.lpstrTitle = title.as_ptr();
        ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
        if unsafe { GetOpenFileNameW(&mut ofn) } != 0 {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let path: String = String::from_utf16_lossy(&buf[..end]);
            if !path.is_empty() {
                return Some(path);
            }
        }
        None
    }

    /// 打开系统「另存为」对话框：`default_name` 为默认文件名，`default_ext` 为用户
    /// 未输入扩展名时自动补全的扩展名（如 "json"）。返回所选保存路径。
    pub fn save_file(
        owner: HWND,
        title_text: &str,
        default_name: &str,
        default_ext: &str,
        filter: &str,
    ) -> Option<String> {
        let mut buf = vec![0u16; 1024];
        let seed: Vec<u16> = OsStr::new(default_name).encode_wide().collect();
        let seed_len = seed.len().min(buf.len() - 1);
        buf[..seed_len].copy_from_slice(&seed[..seed_len]);
        let filter: Vec<u16> = OsStr::new(filter).encode_wide().collect();
        let title = to_wide(title_text);
        let ext = to_wide(default_ext);
        let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = owner;
        ofn.lpstrFilter = filter.as_ptr();
        ofn.lpstrFile = buf.as_mut_ptr();
        ofn.nMaxFile = buf.len() as u32;
        ofn.lpstrTitle = title.as_ptr();
        ofn.lpstrDefExt = ext.as_ptr();
        ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
        if unsafe { GetSaveFileNameW(&mut ofn) } != 0 {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let path: String = String::from_utf16_lossy(&buf[..end]);
            if !path.is_empty() {
                return Some(path);
            }
        }
        None
    }

    /// 打开系统「选择文件夹」对话框，用于配置搜索范围目录。
    /// 在独立线程调用时 `owner` 传空，且本函数会自行初始化 COM 套间。
    pub fn pick_folder(owner: HWND) -> Option<String> {
        pick_folder_with_title(owner, "选择搜索目录")
    }

    /// 打开系统「选择文件夹」对话框并指定标题，返回所选文件夹路径。
    pub fn pick_folder_with_title(owner: HWND, title_text: &str) -> Option<String> {
        struct ComInit(i32);
        impl ComInit {
            fn new() -> Self {
                Self(unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) })
            }
        }
        impl Drop for ComInit {
            fn drop(&mut self) {
                // S_OK 表示本调用初始化了套间，返回前需释放；S_FALSE 表示已存在套间，不能释放。
                if self.0 == 0 {
                    unsafe { CoUninitialize() };
                }
            }
        }
        let _com = ComInit::new();
        let title = to_wide(title_text);
        let mut display = vec![0u16; 260];
        let bi = BROWSEINFOW {
            hwndOwner: owner,
            pidlRoot: std::ptr::null_mut(),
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
        if s.is_empty() { None } else { Some(s) }
    }

    /// 0xRRGGBB 与 Win32 COLORREF（0x00BBGGRR）互相转换。
    fn rgb_to_colorref(rgb: u32) -> u32 {
        ((rgb & 0xFF) << 16) | (rgb & 0x00FF00) | ((rgb >> 16) & 0xFF)
    }

    fn colorref_to_rgb(c: u32) -> u32 {
        ((c & 0xFF) << 16) | (c & 0x00FF00) | ((c >> 16) & 0xFF)
    }

    thread_local! {
        /// 颜色对话框线程期望的左上角屏幕坐标（物理像素）。
        static COLOR_DIALOG_ANCHOR: Cell<Option<(i32, i32)>> = const { Cell::new(None) };
    }

    /// 颜色对话框钩子：对话框创建时移动到调用方给定的锚点（按钮下方），并钳制在所在显示器工作区内；
    /// 对话框失去激活（用户点击了对话框外的区域）时立即关闭，等效于取消。
    unsafe extern "system" fn color_dialog_hook(
        hwnd: HWND,
        msg: u32,
        wparam: usize,
        _lparam: isize,
    ) -> usize {
        // 模态对话框的无所有者窗口在点击外部区域时只会失去激活而不关闭；
        // 检测到 WA_INACTIVE 即发送 WM_CLOSE，使其像弹出面板一样点击外部即消失。
        if msg == WM_ACTIVATE
            && (wparam & 0xFFFF) as u32 == WA_INACTIVE
            && unsafe { IsWindowVisible(hwnd) } != 0
        {
            unsafe {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            return 0;
        }
        if msg == WM_INITDIALOG {
            if let Some((ax, ay)) = COLOR_DIALOG_ANCHOR.with(|a| a.get()) {
                let mut rect: RECT = unsafe { std::mem::zeroed() };
                if unsafe { GetWindowRect(hwnd, &mut rect) } != 0 {
                    let w = rect.right - rect.left;
                    let h = rect.bottom - rect.top;
                    let mut x = ax;
                    let mut y = ay;
                    let monitor =
                        unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
                    let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
                    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                    if unsafe { GetMonitorInfoW(monitor, &mut info) } != 0 {
                        let work = info.rcWork;
                        x = x.max(work.left);
                        y = y.max(work.top);
                        if x + w > work.right {
                            x = (work.right - w).max(work.left);
                        }
                        if y + h > work.bottom {
                            y = (work.bottom - h).max(work.top);
                        }
                    }
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            std::ptr::null_mut(),
                            x,
                            y,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
            }
        }
        0
    }

    /// 打开系统「颜色选择器」，返回 0xRRGGBB。
    /// 在独立线程调用时 `owner` 传空；`anchor` 为对话框左上角屏幕坐标（物理像素），
    /// 传入时通过钩子把对话框移动到该位置（如按钮下方），避免系统默认弹在屏幕左上角。
    pub fn pick_color(owner: HWND, current: u32, anchor: Option<(i32, i32)>) -> Option<u32> {
        let mut custom = [0u32; 16];
        let mut cc: CHOOSECOLORW = unsafe { std::mem::zeroed() };
        cc.lStructSize = std::mem::size_of::<CHOOSECOLORW>() as u32;
        cc.hwndOwner = owner;
        cc.rgbResult = rgb_to_colorref(current);
        cc.lpCustColors = custom.as_mut_ptr();
        cc.Flags = CC_RGBINIT | CC_FULLOPEN;
        if anchor.is_some() {
            COLOR_DIALOG_ANCHOR.with(|a| a.set(anchor));
            cc.Flags |= CC_ENABLEHOOK;
            cc.lpfnHook = Some(color_dialog_hook);
        }
        let picked = unsafe { ChooseColorW(&mut cc) };
        COLOR_DIALOG_ANCHOR.with(|a| a.set(None));
        if picked != 0 {
            Some(colorref_to_rgb(cc.rgbResult))
        } else {
            None
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    /// 把图标句柄转为 RGBA 像素（32 位 DIB）。
    unsafe fn hicon_to_rgba(hicon: *mut core::ffi::c_void) -> Option<(u32, u32, Vec<u8>)> {
        unsafe {
            let mut ii: ICONINFO = std::mem::zeroed();
            if GetIconInfo(hicon, &mut ii) == 0 {
                return None;
            }
            let result = (|| {
                if ii.hbmColor.is_null() {
                    return None;
                }
                let mut bm: BITMAP = std::mem::zeroed();
                if GetObjectW(
                    ii.hbmColor,
                    std::mem::size_of::<BITMAP>() as i32,
                    &mut bm as *mut BITMAP as *mut core::ffi::c_void,
                ) == 0
                {
                    return None;
                }
                let w = bm.bmWidth;
                let h = bm.bmHeight;
                if w <= 0 || h <= 0 || w > 256 || h > 256 {
                    return None;
                }
                let mut bi: BITMAPINFO = std::mem::zeroed();
                bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                bi.bmiHeader.biWidth = w;
                // 负高度 → top-down DIB。
                bi.bmiHeader.biHeight = -h;
                bi.bmiHeader.biPlanes = 1;
                bi.bmiHeader.biBitCount = 32;
                bi.bmiHeader.biCompression = BI_RGB;
                let mut buf = vec![0u8; (w * h * 4) as usize];
                let hdc = GetDC(std::ptr::null_mut());
                if hdc.is_null() {
                    return None;
                }
                let lines = GetDIBits(
                    hdc,
                    ii.hbmColor,
                    0,
                    h as u32,
                    buf.as_mut_ptr() as *mut core::ffi::c_void,
                    &mut bi,
                    DIB_RGB_COLORS,
                );
                ReleaseDC(std::ptr::null_mut(), hdc);
                if lines == 0 {
                    return None;
                }
                let mut has_alpha = false;
                for px in buf.chunks_exact_mut(4) {
                    px.swap(0, 2); // BGRA → RGBA
                    if px[3] != 0 {
                        has_alpha = true;
                    }
                }
                if !has_alpha {
                    for px in buf.chunks_exact_mut(4) {
                        px[3] = 255;
                    }
                }
                Some((w as u32, h as u32, buf))
            })();
            if !ii.hbmColor.is_null() {
                DeleteObject(ii.hbmColor);
            }
            if !ii.hbmMask.is_null() {
                DeleteObject(ii.hbmMask);
            }
            result
        }
    }

    /// 进程内图标路径记忆：键为小写目标路径，值为缓存 PNG 路径（提取失败记为 None）。
    /// 避免列表每次重绘都重复执行哈希、文件 stat 与图标提取。
    static APP_ICON_MEMO: OnceLock<RwLock<HashMap<String, Option<String>>>> = OnceLock::new();

    fn icon_memo() -> &'static RwLock<HashMap<String, Option<String>>> {
        APP_ICON_MEMO.get_or_init(|| RwLock::new(HashMap::new()))
    }

    /// 进程内图标记忆上限：超出后整体清空，避免长期运行或大批量索引时无限增长。
    const APP_ICON_MEMO_MAX: usize = 4096;

    fn icon_memo_insert(key: String, value: Option<String>) {
        if let Ok(mut g) = icon_memo().write() {
            if g.len() >= APP_ICON_MEMO_MAX && !g.contains_key(&key) {
                g.clear();
            }
            g.insert(key, value);
        }
    }

    fn icon_memo_key(target: &str) -> String {
        let t = target.trim().trim_matches('"');
        // 路径通常已是反斜杠：仅在含正斜杠时才构造替换后的新串。
        if t.contains('/') {
            t.replace('/', "\\").to_ascii_lowercase()
        } else {
            t.to_ascii_lowercase()
        }
    }

    /// 清空进程内图标记忆（重建索引或系统图标缓存刷新后调用）。
    pub fn clear_app_icon_memo() {
        if let Ok(mut g) = icon_memo().write() {
            g.clear();
        }
    }

    /// 目标是否已处理过（成功或失败均已记入进程内记忆），供后台预热跳过已处理条目。
    pub fn app_icon_cached(target: &str) -> bool {
        let key = icon_memo_key(target);
        if key.is_empty() {
            return true;
        }
        icon_memo()
            .read()
            .map(|g| g.contains_key(&key))
            .unwrap_or(false)
    }

    /// 图标 PNG 缓存目录：`<缓存根目录>/wanx-launcher/icons`（缓存根目录默认位于运行目录的 cache）。
    fn app_icon_cache_dir() -> Option<std::path::PathBuf> {
        Some(wanx_core::Config::tool_cache_dir(wanx_core::DEFAULT_TOOL).join("icons"))
    }

    /// 图标缓存版本与输出边长：版本号参与缓存键，升级提取逻辑后自动生成新文件。
    const ICON_CACHE_VERSION: u32 = 2;
    const ICON_PNG_SIZE: u32 = 128;

    /// 目标对应的 PNG 缓存路径：由缓存版本、尺寸、目标路径与文件修改时间共同决定。
    fn app_icon_cache_path(target: &str) -> Option<std::path::PathBuf> {
        let cache_dir = app_icon_cache_dir()?;
        let mut hasher = DefaultHasher::new();
        "wanx-icon".hash(&mut hasher);
        ICON_CACHE_VERSION.hash(&mut hasher);
        ICON_PNG_SIZE.hash(&mut hasher);
        target.to_ascii_lowercase().hash(&mut hasher);
        if let Ok(meta) = std::fs::metadata(target) {
            if let Ok(modified) = meta.modified() {
                if let Ok(dur) = modified.duration_since(std::time::UNIX_EPOCH) {
                    dur.as_secs().hash(&mut hasher);
                }
            }
        }
        Some(cache_dir.join(format!("{:016x}.png", hasher.finish())))
    }

    /// 非阻塞查询已缓存的图标 PNG 路径：仅命中进程内记忆或磁盘缓存，绝不触发 Shell 提取。
    /// 供 UI 渲染路径调用，未命中时返回 None，由后台预热线程补充提取。
    pub fn app_icon_cached_png(target: &str) -> Option<String> {
        // 快路径：先用规范化键查进程内记忆，命中时无需再构造反斜杠副本。
        let key = icon_memo_key(target);
        if key.is_empty() {
            return None;
        }
        if let Ok(g) = icon_memo().read() {
            if let Some(hit) = g.get(&key) {
                return hit.clone();
            }
        }
        let trimmed = target.trim().trim_matches('"');
        let normalized: std::borrow::Cow<'_, str> = if trimmed.contains('/') {
            std::borrow::Cow::Owned(trimmed.replace('/', "\\"))
        } else {
            std::borrow::Cow::Borrowed(trimmed)
        };
        let cache_path = app_icon_cache_path(&normalized)?;
        if !cache_path.is_file() {
            return None;
        }
        let path = cache_path.to_string_lossy().to_string();
        icon_memo_insert(key, Some(path.clone()));
        Some(path)
    }

    /// 提取文件 / 快捷方式图标并缓存为 PNG，返回本地路径；失败返回 None。
    /// 会执行 Shell / COM 提取，可能阻塞数十至数百毫秒，只应在后台线程调用。
    pub fn app_icon_png(target: &str) -> Option<String> {
        // 统一为反斜杠：开始菜单路径可能含正斜杠，Shell 图标接口会拒绝这类路径。
        let target = target.trim().trim_matches('"').replace('/', "\\");
        if target.is_empty() {
            return None;
        }
        let key = icon_memo_key(&target);
        if let Ok(g) = icon_memo().read() {
            if let Some(hit) = g.get(&key) {
                return hit.clone();
            }
        }
        let resolved = extract_app_icon_png(&target);
        icon_memo_insert(key, resolved.clone());
        resolved
    }

    fn extract_app_icon_png(target: &str) -> Option<String> {
        let cache_dir = app_icon_cache_dir()?;
        let cache_path = app_icon_cache_path(target)?;
        if cache_path.is_file() {
            return Some(cache_path.to_string_lossy().to_string());
        }

        let (w, h, rgba) = extract_best_icon_rgba(target)?;
        let img = image::RgbaImage::from_raw(w, h, rgba)?;
        let img = if w > ICON_PNG_SIZE || h > ICON_PNG_SIZE {
            image::imageops::resize(
                &img,
                ICON_PNG_SIZE,
                ICON_PNG_SIZE,
                image::imageops::FilterType::Lanczos3,
            )
        } else {
            img
        };
        std::fs::create_dir_all(&cache_dir).ok()?;
        // 先写临时文件再改名，避免并发读取到半张 PNG；序号区分同进程并发线程。
        static ICON_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = ICON_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = cache_path.with_extension(format!("png.{}.{}.tmp", std::process::id(), seq));
        img.save_with_format(&tmp, image::ImageFormat::Png).ok()?;
        if std::fs::rename(&tmp, &cache_path).is_err() {
            let _ = std::fs::remove_file(&tmp);
            return None;
        }
        Some(cache_path.to_string_lossy().to_string())
    }

    /// 尝试 256px 高分辨率图标，其次回退 Shell 大图标（32px）；
    /// 快捷方式优先解析出真实目标（通常为 .exe），以取得更清晰的图标。
    fn extract_best_icon_rgba(target: &str) -> Option<(u32, u32, Vec<u8>)> {
        if let Some(parse) = apps_folder_parse_name(target) {
            if let Some(rgba) = apps_folder_icon_rgba(parse) {
                return Some(rgba);
            }
        }
        let resolved = if target.to_ascii_lowercase().ends_with(".lnk") {
            resolve_shortcut_target(target)
        } else {
            None
        };
        let hi = resolved.as_deref().unwrap_or(target);
        for candidate in [Some(hi), Some(target)].into_iter().flatten() {
            if let Some(hicon) = extract_hicon_jumbo(candidate) {
                let decoded = unsafe { hicon_to_rgba(hicon) };
                unsafe { DestroyIcon(hicon) };
                if decoded.is_some() {
                    return decoded;
                }
            }
        }
        for candidate in [resolved.as_deref(), Some(target)].into_iter().flatten() {
            let wide = to_wide(candidate);
            let mut sfi: SHFILEINFOW = unsafe { std::mem::zeroed() };
            let ok = unsafe {
                SHGetFileInfoW(
                    wide.as_ptr(),
                    0,
                    &mut sfi,
                    std::mem::size_of::<SHFILEINFOW>() as u32,
                    SHGFI_ICON | SHGFI_LARGEICON,
                )
            };
            if ok == 0 || sfi.hIcon.is_null() {
                continue;
            }
            let decoded = unsafe { hicon_to_rgba(sfi.hIcon) };
            unsafe { DestroyIcon(sfi.hIcon) };
            if decoded.is_some() {
                return decoded;
            }
        }
        None
    }

    fn extract_hicon_jumbo(path: &str) -> Option<*mut core::ffi::c_void> {
        let lower = path.to_ascii_lowercase();
        if !(lower.ends_with(".exe") || lower.ends_with(".ico") || lower.ends_with(".dll")) {
            return None;
        }
        let wide = to_wide(path);
        let mut icon: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut id: u32 = 0;
        let count =
            unsafe { PrivateExtractIconsW(wide.as_ptr(), 0, 256, 256, &mut icon, &mut id, 1, 0) };
        if count == 0 || icon.is_null() {
            None
        } else {
            Some(icon)
        }
    }

    fn read_cstr(z: &[u8], start: usize, limit: usize) -> Option<String> {
        if start == 0 || start >= limit || start >= z.len() {
            return None;
        }
        let slice = &z[start..limit.min(z.len())];
        let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
        if end == 0 {
            return None;
        }
        Some(String::from_utf8_lossy(&slice[..end]).to_string())
    }

    fn read_utf16z(z: &[u8], start: usize, limit: usize) -> Option<String> {
        if start == 0 || start >= limit || start >= z.len() {
            return None;
        }
        let slice = &z[start..limit.min(z.len())];
        let mut units = Vec::new();
        let mut i = 0;
        while i + 1 < slice.len() {
            let u = u16::from_le_bytes([slice[i], slice[i + 1]]);
            i += 2;
            if u == 0 {
                break;
            }
            units.push(u);
        }
        if units.is_empty() {
            return None;
        }
        Some(String::from_utf16_lossy(&units))
    }

    /// 解析 `.lnk` 快捷方式的目标路径（仅解析 MS-SHLLINK 二进制结构，不依赖 COM）。
    /// 依次尝试 LinkInfo 本地基础路径与 StringData 相对路径，失败返回 None。
    fn resolve_shortcut_target(target: &str) -> Option<String> {
        if !target.to_ascii_lowercase().ends_with(".lnk") {
            return None;
        }
        let bytes = std::fs::read(target).ok()?;
        if bytes.len() < 0x4C {
            return None;
        }
        if u32::from_le_bytes(bytes[0..4].try_into().ok()?) != 0x4C {
            return None;
        }
        let flags = u32::from_le_bytes(bytes[0x14..0x18].try_into().ok()?);
        let mut off = 0x4Cusize;
        if flags & 0x01 != 0 {
            // HasLinkTargetIDList
            let size = u16::from_le_bytes(bytes.get(off..off + 2)?.try_into().ok()?) as usize;
            off += 2 + size;
        }
        if off >= bytes.len() {
            return None;
        }
        if flags & 0x02 != 0 {
            // HasLinkInfo
            let li = off;
            let li_size = u32::from_le_bytes(bytes.get(li..li + 4)?.try_into().ok()?) as usize;
            let li_header =
                u32::from_le_bytes(bytes.get(li + 4..li + 8)?.try_into().ok()?) as usize;
            let li_flags = u32::from_le_bytes(bytes.get(li + 8..li + 12)?.try_into().ok()?);
            let limit = (li + li_size).min(bytes.len());
            if li_flags & 0x01 != 0 && li_header >= 0x1C {
                let base_off =
                    u32::from_le_bytes(bytes.get(li + 16..li + 20)?.try_into().ok()?) as usize;
                let suffix_off =
                    u32::from_le_bytes(bytes.get(li + 24..li + 28)?.try_into().ok()?) as usize;
                let (ubase, usuffix) = if li_header >= 0x24 {
                    (
                        u32::from_le_bytes(bytes.get(li + 28..li + 32)?.try_into().ok()?) as usize,
                        u32::from_le_bytes(bytes.get(li + 32..li + 36)?.try_into().ok()?) as usize,
                    )
                } else {
                    (0, 0)
                };
                let read_c = |off: usize| -> Option<String> {
                    if off == 0 {
                        None
                    } else {
                        read_cstr(&bytes, li + off, limit)
                    }
                };
                let read_u = |off: usize| -> Option<String> {
                    if off == 0 {
                        None
                    } else {
                        read_utf16z(&bytes, li + off, limit)
                    }
                };
                let base = read_u(ubase).or_else(|| read_c(base_off));
                if let Some(mut base) = base {
                    if let Some(suffix) = read_u(usuffix).or_else(|| read_c(suffix_off)) {
                        base.push_str(&suffix);
                    }
                    if std::path::Path::new(&base).exists() {
                        return Some(base);
                    }
                }
            }
            off = li + li_size.max(4);
        }
        // StringData：按标志位顺序读取 CountedString（UTF-16）。
        let mut cursor = off;
        let read_counted = |cursor: &mut usize| -> Option<String> {
            let count =
                u16::from_le_bytes(bytes.get(*cursor..*cursor + 2)?.try_into().ok()?) as usize;
            *cursor += 2;
            let nbytes = count.checked_mul(2)?;
            let slice = bytes.get(*cursor..*cursor + nbytes)?;
            *cursor += nbytes;
            let mut units = Vec::with_capacity(count);
            for c in slice.chunks_exact(2) {
                units.push(u16::from_le_bytes([c[0], c[1]]));
            }
            while units.last() == Some(&0) {
                units.pop();
            }
            let s = String::from_utf16_lossy(&units);
            if s.is_empty() { None } else { Some(s) }
        };
        if flags & 0x04 != 0 {
            let _ = read_counted(&mut cursor);
        }
        let mut rel: Option<String> = None;
        if flags & 0x08 != 0 {
            rel = read_counted(&mut cursor);
        }
        if let Some(rel) = rel {
            let p = std::path::Path::new(&rel);
            if p.is_absolute() && p.exists() {
                return Some(rel);
            }
            if let Some(parent) = std::path::Path::new(target).parent() {
                let joined = parent.join(&rel);
                if joined.exists() {
                    return Some(joined.to_string_lossy().to_string());
                }
            }
        }
        None
    }

    // ── shell:AppsFolder 枚举 ──
    // 开始菜单「所有应用」的权威来源：包含 Win32 快捷方式、UWP/MSIX 打包应用与系统工具。
    // 通过 IShellItem / IShellFolder / IEnumIDList 的原始虚表调用，不依赖额外 COM 封装。

    const IID_ISHELLITEM: GUID = GUID::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);
    const IID_ISHELLFOLDER: GUID = GUID::from_u128(0x000214e6_0000_0000_c000_000000000046);
    const IID_ISHELLITEMIMAGEFACTORY: GUID =
        GUID::from_u128(0xbcc18b79_ba16_442f_80c4_8a59c30c463b);

    type ComReleaseFn = unsafe extern "system" fn(*mut core::ffi::c_void) -> u32;
    type ShellGetDisplayNameFn =
        unsafe extern "system" fn(*mut core::ffi::c_void, i32, *mut *mut u16) -> i32;
    type ShellEnumObjectsFn = unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        i32,
        *mut *mut core::ffi::c_void,
    ) -> i32;
    type ShellEnumNextFn = unsafe extern "system" fn(
        *mut core::ffi::c_void,
        u32,
        *mut *mut core::ffi::c_void,
        *mut u32,
    ) -> i32;
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SizeI32 {
        cx: i32,
        cy: i32,
    }
    type ShellItemGetImageFn = unsafe extern "system" fn(
        *mut core::ffi::c_void,
        SizeI32,
        i32,
        *mut *mut core::ffi::c_void,
    ) -> i32;

    fn com_vfn<T>(obj: *mut core::ffi::c_void, idx: usize) -> T {
        unsafe {
            let vtbl = *(obj as *const *const *const core::ffi::c_void);
            std::mem::transmute_copy(&*vtbl.add(idx))
        }
    }

    unsafe fn com_release(obj: *mut core::ffi::c_void) {
        if !obj.is_null() {
            let f: ComReleaseFn = com_vfn(obj, 2);
            unsafe { f(obj) };
        }
    }

    /// 读取 IShellItem 的指定显示名，并释放 COM 分配的内存。
    unsafe fn shell_item_display_name(item: *mut core::ffi::c_void, sigdn: i32) -> String {
        let f: ShellGetDisplayNameFn = com_vfn(item, 5);
        let mut raw: *mut u16 = std::ptr::null_mut();
        if unsafe { f(item, sigdn, &mut raw) } < 0 || raw.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        while unsafe { *raw.add(len) } != 0 {
            len += 1;
        }
        let text = unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(raw, len)) };
        unsafe { CoTaskMemFree(raw as *const core::ffi::c_void) };
        text
    }

    /// 在当前线程（已初始化 COM）枚举 AppsFolder；回调参数为（显示名、解析名、IShellItem）。
    unsafe fn walk_apps_folder(mut visit: impl FnMut(&str, &str, *mut core::ffi::c_void)) -> bool {
        unsafe {
            let mut root: *mut core::ffi::c_void = std::ptr::null_mut();
            let hr = SHGetKnownFolderItem(
                &FOLDERID_AppsFolder,
                KF_FLAG_DEFAULT,
                std::ptr::null_mut(),
                &IID_ISHELLITEM,
                &mut root,
            );
            if hr < 0 || root.is_null() {
                return false;
            }
            let mut root_pidl: *mut ITEMIDLIST = std::ptr::null_mut();
            let hr = SHGetIDListFromObject(root, &mut root_pidl);
            if hr < 0 || root_pidl.is_null() {
                com_release(root);
                return false;
            }
            let mut folder: *mut core::ffi::c_void = std::ptr::null_mut();
            let hr = SHBindToObject(
                std::ptr::null_mut(),
                root_pidl,
                std::ptr::null_mut(),
                &IID_ISHELLFOLDER,
                &mut folder,
            );
            if hr < 0 || folder.is_null() {
                ILFree(root_pidl);
                com_release(root);
                return false;
            }
            let mut enumer: *mut core::ffi::c_void = std::ptr::null_mut();
            let enum_objects: ShellEnumObjectsFn = com_vfn(folder, 4);
            let hr = enum_objects(
                folder,
                std::ptr::null_mut(),
                SHCONTF_FOLDERS | SHCONTF_NONFOLDERS,
                &mut enumer,
            );
            if hr >= 0 && !enumer.is_null() {
                let next: ShellEnumNextFn = com_vfn(enumer, 3);
                loop {
                    let mut pidl: *mut core::ffi::c_void = std::ptr::null_mut();
                    let mut fetched = 0u32;
                    let hr = next(enumer, 1, &mut pidl, &mut fetched);
                    if hr < 0 || fetched == 0 || pidl.is_null() {
                        break;
                    }
                    let mut item: *mut core::ffi::c_void = std::ptr::null_mut();
                    let hr = SHCreateItemWithParent(
                        std::ptr::null(),
                        folder,
                        pidl as *const ITEMIDLIST,
                        &IID_ISHELLITEM,
                        &mut item,
                    );
                    if hr >= 0 && !item.is_null() {
                        let name = shell_item_display_name(item, SIGDN_NORMALDISPLAY);
                        let parse = shell_item_display_name(item, SIGDN_PARENTRELATIVEPARSING);
                        if !name.is_empty() && !parse.is_empty() {
                            visit(&name, &parse, item);
                        }
                        com_release(item);
                    }
                    CoTaskMemFree(pidl);
                }
                com_release(enumer);
            }
            com_release(folder);
            ILFree(root_pidl);
            com_release(root);
            hr >= 0
        }
    }

    /// 枚举开始菜单全部应用：返回（本地化显示名、AppsFolder 解析名）。
    /// 在独立 STA 线程中执行，失败时返回空列表由调用方回退到快捷方式扫描。
    pub fn apps_folder_entries() -> Vec<(String, String)> {
        std::thread::Builder::new()
            .name("wanx-apps-folder".into())
            .spawn(|| unsafe {
                let hr = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
                if hr < 0 {
                    return Vec::new();
                }
                let mut out = Vec::new();
                walk_apps_folder(|name, parse, _item| {
                    out.push((name.to_string(), parse.to_string()));
                });
                CoUninitialize();
                out
            })
            .ok()
            .and_then(|h| h.join().ok())
            .unwrap_or_default()
    }

    /// HBITMAP（32bpp）转 RGBA。
    unsafe fn hbitmap_to_rgba(hbm: *mut core::ffi::c_void) -> Option<(u32, u32, Vec<u8>)> {
        unsafe {
            let mut bm: BITMAP = std::mem::zeroed();
            if GetObjectW(
                hbm,
                std::mem::size_of::<BITMAP>() as i32,
                &mut bm as *mut BITMAP as *mut core::ffi::c_void,
            ) == 0
            {
                return None;
            }
            let w = bm.bmWidth;
            let h = bm.bmHeight;
            if w <= 0 || h <= 0 || w > 512 || h > 512 {
                return None;
            }
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -h;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB;
            let mut buf = vec![0u8; (w * h * 4) as usize];
            let hdc = GetDC(std::ptr::null_mut());
            if hdc.is_null() {
                return None;
            }
            let lines = GetDIBits(
                hdc,
                hbm,
                0,
                h as u32,
                buf.as_mut_ptr() as *mut core::ffi::c_void,
                &mut bi,
                DIB_RGB_COLORS,
            );
            ReleaseDC(std::ptr::null_mut(), hdc);
            if lines == 0 {
                return None;
            }
            let mut has_alpha = false;
            for px in buf.chunks_exact_mut(4) {
                px.swap(0, 2);
                if px[3] != 0 {
                    has_alpha = true;
                }
            }
            if !has_alpha {
                for px in buf.chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }
            Some((w as u32, h as u32, buf))
        }
    }

    /// 若目标是 `shell:AppsFolder\<解析名>`，返回解析名部分。
    fn apps_folder_parse_name(target: &str) -> Option<&str> {
        const PREFIX: &str = "shell:appsfolder\\";
        let bytes = target.as_bytes();
        if bytes.len() > PREFIX.len()
            && bytes[..PREFIX.len()].eq_ignore_ascii_case(PREFIX.as_bytes())
        {
            Some(&target[PREFIX.len()..])
        } else {
            None
        }
    }

    /// 确保当前线程已初始化 COM（STA）。线程生命周期内只需成功初始化一次；
    /// 已被其它模块初始化的线程再次调用同一模式仅增加引用计数，不影响已有状态。
    fn ensure_com_initialized() {
        thread_local! {
            static COM_READY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        COM_READY.with(|ready| {
            if !ready.get() {
                unsafe {
                    CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
                }
                ready.set(true);
            }
        });
    }

    /// 按 `shell:AppsFolder\<解析名>` 直接解析为 IShellItemImageFactory 并提取图标位图。
    /// 相比逐项完整枚举 AppsFolder 定位目标，单次提取由约 180ms 降至约 20ms。
    fn apps_folder_icon_rgba(parse_name: &str) -> Option<(u32, u32, Vec<u8>)> {
        ensure_com_initialized();
        let path = format!("shell:AppsFolder\\{parse_name}");
        let wide = to_wide(&path);
        unsafe {
            let mut factory: *mut core::ffi::c_void = std::ptr::null_mut();
            let hr = SHCreateItemFromParsingName(
                wide.as_ptr(),
                std::ptr::null_mut(),
                &IID_ISHELLITEMIMAGEFACTORY,
                &mut factory,
            );
            if hr < 0 || factory.is_null() {
                return None;
            }
            let get_image: ShellItemGetImageFn = com_vfn(factory, 3);
            let mut hbm: *mut core::ffi::c_void = std::ptr::null_mut();
            let mut found: Option<(u32, u32, Vec<u8>)> = None;
            if get_image(
                factory,
                SizeI32 { cx: 256, cy: 256 },
                SIIGBF_BIGGERSIZEOK | SIIGBF_ICONONLY,
                &mut hbm,
            ) >= 0
                && !hbm.is_null()
            {
                found = hbitmap_to_rgba(hbm);
                DeleteObject(hbm);
            }
            com_release(factory);
            found
        }
    }

    /// 打开目标（解析快捷方式后的真实程序）所在目录。
    pub fn open_containing_folder(target: &str) -> Result<(), String> {
        let target = target.trim().trim_matches('"').replace('/', "\\");
        if target.is_empty() {
            return Err("目标为空".into());
        }
        let lower = target.to_ascii_lowercase();
        if lower.contains("://") || lower.starts_with("shell:") {
            return Err(format!("无法定位安装目录：{target}"));
        }
        let resolved = resolve_shortcut_target(&target).unwrap_or_else(|| target.clone());
        let path = std::path::Path::new(&resolved);
        let dir = if path.is_dir() {
            path.to_path_buf()
        } else {
            match path.parent() {
                Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
                _ => return Err(format!("无法定位安装目录：{target}")),
            }
        };
        let dir_str = dir.to_string_lossy().to_string();
        if !dir.exists() {
            return Err(format!("目录不存在：{dir_str}"));
        }
        launch_target(&dir_str)
    }

    /// 以管理员身份（UAC 提权）启动目标程序；成功返回 Ok。
    pub fn launch_elevated(target: &str) -> Result<(), String> {
        let wide: Vec<u16> = OsStr::new(target).encode_wide().chain(Some(0)).collect();
        let verb: Vec<u16> = OsStr::new("runas").encode_wide().chain(Some(0)).collect();
        let ret = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                wide.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if ret as isize > 32 {
            Ok(())
        } else {
            Err(format!(
                "无法以管理员身份启动：{target}（ShellExecute 返回 {}）",
                ret as isize
            ))
        }
    }

    /// 通过 ShellExecute 打开应用、快捷方式、文件夹或 URL。
    pub fn launch_target(target: &str) -> Result<(), String> {
        let wide: Vec<u16> = OsStr::new(target).encode_wide().chain(Some(0)).collect();
        let verb: Vec<u16> = OsStr::new("open").encode_wide().chain(Some(0)).collect();
        let ret = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                wide.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if ret as isize > 32 {
            Ok(())
        } else {
            Err(format!(
                "无法打开：{target}（ShellExecute 返回 {}）",
                ret as isize
            ))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{colorref_to_rgb, rgb_to_colorref};

        #[test]
        fn colorref_roundtrip() {
            for rgb in [0x000000, 0xFFFFFF, 0x3B82F6, 0x123456, 0xFF0080] {
                assert_eq!(colorref_to_rgb(rgb_to_colorref(rgb)), rgb);
            }
            assert_eq!(rgb_to_colorref(0x3B82F6), 0x00F6823B);
            assert_eq!(colorref_to_rgb(0x00F6823B), 0x3B82F6);
        }
    }
}

#[cfg(target_os = "windows")]
pub use imp::{
    acquire_single_instance_lock, active_monitor_display_id, active_work_area_logical,
    app_icon_cached, app_icon_cached_png, app_icon_handle, app_icon_png, apply_flat_overlay,
    apply_round_borderless, apps_folder_entries, clear_app_icon_memo, cursor_in_window,
    cursor_logical, foreground_hwnd, foreground_is, foreground_is_self_process,
    fullscreen_foreground_active, hide, is_visible, launch_elevated, launch_target,
    launcher_logical_size, launcher_target_rect, left_button_down, make_borderless_popup,
    nudge_overlay, open_containing_folder, pick_color, pick_file, pick_file_with_filter,
    pick_folder, pick_folder_with_title, place_hidden, place_hidden_active,
    place_hidden_centered, position_overlay_window, primary_layout_metrics,
    primary_work_area_logical, release_single_instance_lock, request_repaint,
    request_repaint_async, save_file, set_high_res_timer, set_overlay_tool_window, set_topmost,
    set_window_alpha, set_window_icon, set_window_opacity, set_window_region, set_window_regions,
    show_centered, show_overlay_no_activate, show_ready, system_uses_light_theme,
    window_client_rect_logical, window_hwnd, window_origin_logical, window_rect_logical,
};

#[cfg(not(target_os = "windows"))]
mod stub {
    use gpui::Window;

    pub fn acquire_single_instance_lock() -> bool {
        true
    }

    pub fn release_single_instance_lock() {}

    pub fn launch_elevated(_target: &str) -> Result<(), String> {
        Err("仅 Windows 支持以管理员身份启动".into())
    }

    pub fn active_monitor_display_id() -> Option<u64> {
        None
    }

    pub fn window_hwnd(_window: &Window) -> Option<*mut core::ffi::c_void> {
        None
    }

    pub fn apps_folder_entries() -> Vec<(String, String)> {
        Vec::new()
    }
    pub fn app_icon_handle() -> *mut core::ffi::c_void {
        std::ptr::null_mut()
    }
    pub fn set_window_icon(_hwnd: *mut core::ffi::c_void) {}
    pub fn apply_round_borderless(_hwnd: *mut core::ffi::c_void) {}
    pub fn apply_flat_overlay(_hwnd: *mut core::ffi::c_void) {}
    pub fn make_borderless_popup(_hwnd: *mut core::ffi::c_void) {}
    pub fn nudge_overlay(_hwnd: *mut core::ffi::c_void) {}
    pub fn set_window_alpha(_hwnd: *mut core::ffi::c_void, _opacity: f32) {}
    pub fn set_window_opacity(_hwnd: *mut core::ffi::c_void, _opacity: f32) {}
    pub fn set_topmost(_hwnd: *mut core::ffi::c_void, _topmost: bool) {}
    pub fn is_visible(_hwnd: *mut core::ffi::c_void) -> bool {
        false
    }
    pub fn show_centered(_hwnd: *mut core::ffi::c_void, _w: f32, _h: f32, _topmost: bool) {}
    pub fn launcher_target_rect(_w: f32, _h: f32) -> (i32, i32, i32, i32) {
        (0, 0, 960, 648)
    }
    pub fn launcher_logical_size(_w: f32, _h: f32) -> (f32, f32) {
        (960.0, 648.0)
    }
    pub fn place_hidden(_hwnd: *mut core::ffi::c_void, _x: i32, _y: i32, _w: i32, _h: i32) {}
    pub fn place_hidden_active(_hwnd: *mut core::ffi::c_void, _x: f32, _y: f32, _w: f32, _h: f32) {}
    pub fn place_hidden_centered(_hwnd: *mut core::ffi::c_void, _w: f32, _h: f32) {}
    pub fn show_ready(_hwnd: *mut core::ffi::c_void, _topmost: bool) {}
    pub fn system_uses_light_theme() -> bool {
        false
    }
    pub fn pick_color(
        _owner: *mut core::ffi::c_void,
        current: u32,
        _anchor: Option<(i32, i32)>,
    ) -> Option<u32> {
        Some(current)
    }
    pub fn hide(_hwnd: *mut core::ffi::c_void) {}
    pub fn request_repaint(_hwnd: *mut core::ffi::c_void) {}
    pub fn request_repaint_async(_hwnd: *mut core::ffi::c_void) {}
    pub fn pick_file(_owner: *mut core::ffi::c_void) -> Option<String> {
        None
    }
    pub fn pick_file_with_filter(
        _owner: *mut core::ffi::c_void,
        _title: &str,
        _filter: &str,
    ) -> Option<String> {
        None
    }
    pub fn save_file(
        _owner: *mut core::ffi::c_void,
        _title: &str,
        _default_name: &str,
        _default_ext: &str,
        _filter: &str,
    ) -> Option<String> {
        None
    }
    pub fn pick_folder(_owner: *mut core::ffi::c_void) -> Option<String> {
        None
    }
    pub fn pick_folder_with_title(_owner: *mut core::ffi::c_void, _title: &str) -> Option<String> {
        None
    }
    pub fn primary_layout_metrics() -> (i32, i32, i32, i32, f32) {
        (0, 0, 1920, 1040, 1.0)
    }
    pub fn primary_work_area_logical() -> (f32, f32, f32, f32) {
        (0.0, 0.0, 1920.0, 1040.0)
    }
    pub fn position_overlay_window(
        _hwnd: *mut core::ffi::c_void,
        _x: f32,
        _y: f32,
        _w: f32,
        _h: f32,
    ) -> bool {
        false
    }
    pub fn set_window_region(_hwnd: *mut core::ffi::c_void, _rect: Option<(i32, i32, i32, i32)>) {}
    pub fn set_window_regions(_hwnd: *mut core::ffi::c_void, _rects: &[(i32, i32, i32, i32)]) {}
    pub fn set_overlay_tool_window(_hwnd: *mut core::ffi::c_void, _no_activate: bool) {}
    pub fn show_overlay_no_activate(_hwnd: *mut core::ffi::c_void) {}
    pub fn active_work_area_logical() -> (f32, f32, f32, f32) {
        (0.0, 0.0, 1920.0, 1040.0)
    }
    pub fn foreground_is(_hwnd: *mut core::ffi::c_void) -> bool {
        false
    }
    pub fn foreground_is_self_process() -> bool {
        false
    }
    pub fn foreground_hwnd() -> isize {
        0
    }
    pub fn cursor_logical() -> (f32, f32) {
        (0.0, 0.0)
    }
    pub fn left_button_down() -> bool {
        false
    }
    pub fn cursor_in_window(_hwnd: *mut core::ffi::c_void) -> bool {
        false
    }
    pub fn window_origin_logical(_hwnd: *mut core::ffi::c_void) -> Option<(f32, f32)> {
        None
    }
    pub fn fullscreen_foreground_active() -> bool {
        false
    }
    pub fn window_rect_logical(_hwnd: *mut core::ffi::c_void) -> Option<(f32, f32, f32, f32)> {
        None
    }
    pub fn window_client_rect_logical(
        _hwnd: *mut core::ffi::c_void,
    ) -> Option<(f32, f32, f32, f32)> {
        None
    }
    pub fn set_high_res_timer(_on: bool) {}
    pub fn launch_target(_target: &str) -> Result<(), String> {
        Err("仅 Windows 支持启动目标".into())
    }
    pub fn open_containing_folder(_target: &str) -> Result<(), String> {
        Err("仅 Windows 支持打开安装目录".into())
    }
    pub fn app_icon_png(_target: &str) -> Option<String> {
        None
    }
    pub fn app_icon_cached_png(_target: &str) -> Option<String> {
        None
    }
    pub fn app_icon_cached(_target: &str) -> bool {
        true
    }
    pub fn clear_app_icon_memo() {}
}

#[cfg(not(target_os = "windows"))]
pub use stub::{
    acquire_single_instance_lock, active_monitor_display_id, active_work_area_logical,
    app_icon_cached, app_icon_cached_png, app_icon_handle, app_icon_png, apply_flat_overlay,
    apply_round_borderless, apps_folder_entries, clear_app_icon_memo, cursor_in_window,
    cursor_logical, foreground_hwnd, foreground_is, foreground_is_self_process,
    fullscreen_foreground_active, hide, is_visible, launch_elevated, launch_target,
    launcher_logical_size, launcher_target_rect, left_button_down, make_borderless_popup,
    nudge_overlay, open_containing_folder, pick_color, pick_file, pick_folder,
    pick_folder_with_title, place_hidden, place_hidden_active, place_hidden_centered,
    position_overlay_window, primary_layout_metrics, primary_work_area_logical, release_single_instance_lock,
    request_repaint, request_repaint_async, set_high_res_timer, set_overlay_tool_window,
    set_window_alpha, set_window_icon, set_window_opacity, set_window_region,
    set_window_regions, show_centered, show_overlay_no_activate, show_ready,
    system_uses_light_theme, window_client_rect_logical, window_hwnd, window_origin_logical,
    window_rect_logical,
};
