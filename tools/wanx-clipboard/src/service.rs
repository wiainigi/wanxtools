//! 剪贴板服务：剪贴板监听、数据采集、自实现面板窗口（GDI）与 Win+V 拦截。

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};
use std::thread::JoinHandle;

use crate::settings::ClipboardSettings;

/// 面板右下角拖动调整后的新尺寸，由主循环轮询并写回配置持久化。
static PANEL_SIZE_PENDING: Mutex<Option<(u32, u32)>> = Mutex::new(None);

static MAX_ITEMS: AtomicUsize = AtomicUsize::new(crate::settings::MAX_ITEMS_DEFAULT);
static REPLACE_WIN_V: AtomicBool = AtomicBool::new(false);
static PANEL_HWND: AtomicIsize = AtomicIsize::new(0);
/// 专用低级键盘钩子线程的线程 id（0 表示未运行）。
static HOOK_THREAD_TID: AtomicUsize = AtomicUsize::new(0);
static WIN_V_DOWN: AtomicBool = AtomicBool::new(false);
/// 拦截 Win+V 后需要连带吞掉随后的 Win 键抬起，避免触发开始菜单。
static WIN_V_SWALLOW: AtomicBool = AtomicBool::new(false);
/// 触发 Win+V 时按下的 Win 键虚拟键码（左 / 右 Win），用于合成对应的抬起事件。
static WIN_V_WIN_VK: AtomicUsize = AtomicUsize::new(0x5B);
/// 面板点击设置按钮后置位，由主线程轮询并打开设置界面。
static OPEN_SETTINGS: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use crate::DEFAULT_GROUP_ID;
    use crate::store::{
        self, ClipGroup, ClipItem, ClipKind, ClipMediaMeta, data_root, image_full_path, load_items,
        push_capture,
    };
    use std::cell::{Cell, RefCell};
    use std::collections::{HashMap, VecDeque};
    use std::ffi::c_void;
    use std::path::{Path, PathBuf};
    use std::ptr;
    use std::sync::atomic::{AtomicI32, AtomicIsize, AtomicU64};
    use std::sync::mpsc;

    use windows::Win32::Foundation as WinFoundation;
    use windows::Win32::Storage::EnhancedStorage::{
        PKEY_Image_HorizontalSize, PKEY_Image_VerticalSize, PKEY_Media_Duration,
        PKEY_Video_FrameHeight, PKEY_Video_FrameWidth,
    };
    use windows::Win32::System::Com::StructuredStorage::{
        PropVariantClear, PropVariantGetUInt32Elem, PropVariantGetUInt64Elem,
    };
    use windows::Win32::UI::Shell::PropertiesSystem::{
        GPS_BESTEFFORT, GPS_DELAYCREATION, IPropertyStore, SHGetPropertyStoreFromParsingName,
    };
    use windows::Win32::UI::Shell::{
        IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_SCALEUP,
        SIIGBF_THUMBNAILONLY,
    };

    use windows_sys::Win32::Foundation::{
        GlobalFree, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        BITMAP, BeginPaint, BitBlt, CLEARTYPE_QUALITY, ClientToScreen, CreateCompatibleBitmap,
        CreateCompatibleDC, CreateFontW, CreatePen, CreateRoundRectRgn, CreateSolidBrush,
        DEFAULT_CHARSET, DT_CALCRECT, DT_CENTER, DT_EDITCONTROL, DT_END_ELLIPSIS, DT_LEFT,
        DT_NOPREFIX, DT_SINGLELINE, DT_TOP, DT_VCENTER, DT_WORDBREAK, DeleteDC, DeleteObject,
        DrawTextW, EndPaint, FW_SEMIBOLD, FillRect, FillRgn, GetDC, GetMonitorInfoW, GetObjectW,
        GetTextExtentPoint32W, HALFTONE, InvalidateRect, LineTo, MONITOR_DEFAULTTONEAREST,
        MONITORINFO, MonitorFromPoint, MoveToEx, PAINTSTRUCT, PS_SOLID, ReleaseDC, SRCCOPY,
        ScreenToClient, SelectObject, SetBkMode, SetBrushOrgEx, SetStretchBltMode, SetTextColor,
        SetWindowRgn, StretchBlt, TRANSPARENT, UpdateWindow,
    };
    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    };
    use windows_sys::Win32::System::DataExchange::{
        AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
        GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
        RemoveClipboardFormatListener, SetClipboardData,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::Input::Ime::{
        CANDIDATEFORM, CFS_EXCLUDE, CFS_RECT, COMPOSITIONFORM, ImmGetContext, ImmReleaseContext,
        ImmSetCandidateWindow, ImmSetCompositionWindow,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, ReleaseCapture,
        SendInput, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
    };
    use windows_sys::Win32::UI::Shell::{
        BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, DragQueryFileW, HDROP,
        SHBrowseForFolderW, SHGetPathFromIDListW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GUITHREADINFO, GetClassNameW, GetClientRect, GetCursorPos, GetForegroundWindow,
        GetGUIThreadInfo, GetMessageW, GetWindowRect, GetWindowThreadProcessId, HC_ACTION,
        HWND_TOPMOST, IDC_ARROW, IDC_HAND, IDC_SIZENWSE, IMAGE_BITMAP, IsWindow, KBDLLHOOKSTRUCT,
        KillTimer, LR_LOADFROMFILE, LoadCursorW, LoadImageW, MSG, PostMessageW, PostQuitMessage,
        PostThreadMessageW, RegisterClassW, SPI_GETWORKAREA, SW_HIDE, SW_SHOW, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOREDRAW, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetCursor,
        SetForegroundWindow, SetTimer, SetWindowPos, SetWindowsHookExW, ShowWindow,
        SystemParametersInfoW, TranslateMessage, UnhookWindowsHookEx, UnregisterClassW,
        WH_KEYBOARD_LL, WM_ACTIVATE, WM_CAPTURECHANGED, WM_CHAR, WM_CLIPBOARDUPDATE, WM_DESTROY,
        WM_ERASEBKGND, WM_IME_COMPOSITION, WM_IME_NOTIFY, WM_IME_STARTCOMPOSITION, WM_KEYDOWN,
        WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_QUIT,
        WM_RBUTTONUP, WM_SETCURSOR, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WNDCLASSW,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    };

    const WM_MOUSELEAVE: u32 = 0x02A3;

    const WM_APP: u32 = 0x8000;
    const WM_APP_TOGGLE: u32 = WM_APP + 1;
    const WM_APP_HIDE: u32 = WM_APP + 2;
    const WM_APP_RELOAD: u32 = WM_APP + 3;
    const WM_APP_QUIT: u32 = WM_APP + 4;
    /// 由面板消息循环合成 Win 抬起（不能在钩子线程直接 SendInput，见 WM_APP_RELEASE_WIN）。
    const WM_APP_RELEASE_WIN: u32 = WM_APP + 5;

    const CF_FMT_DIB: u32 = 8;
    const CF_FMT_UNICODE: u32 = 13;
    const CF_FMT_HDROP: u32 = 15;
    const LLKHF_INJECTED: u32 = 0x10;
    const VK_BACK: u32 = 0x08;
    const VK_TAB: u32 = 0x09;
    const VK_RETURN: u32 = 0x0D;
    const VK_ESCAPE: u32 = 0x1B;
    const VK_DELETE: u32 = 0x2E;
    const VK_UP: u32 = 0x26;
    const VK_DOWN: u32 = 0x28;
    const VK_CONTROL: i32 = 0x11;
    const VK_SHIFT: i32 = 0x10;
    const VK_MENU: i32 = 0x12;
    const VK_LWIN: i32 = 0x5B;
    const VK_RWIN: i32 = 0x5C;
    const VK_V: u32 = 0x56;

    // 窗口尺寸与紧凑布局（默认尺寸；实际窗口尺寸支持右下角拖动调整并记忆）。
    const PANEL_W: i32 = crate::settings::PANEL_W_DEFAULT;
    const PANEL_H: i32 = crate::settings::PANEL_H_DEFAULT;
    /// 右下角缩放手柄命中区域边长（像素）。
    const GRIP_SIZE: i32 = 18;
    /// 列表区域下方为底部提示栏预留的高度（像素）。
    const LIST_FOOTER_H: i32 = 34;
    const TAB_X0: i32 = 12;
    const TAB_Y: i32 = 10;
    const TAB_H: i32 = 30;
    const TAB_GAP: i32 = 6;
    const SET_W: i32 = 30;
    const SEARCH_Y: i32 = 46;
    const SEARCH_H: i32 = 30;
    const DIVIDER_Y: i32 = 82;
    const LIST_TOP: i32 = 88;
    const ROW_H: i32 = 40;
    /// 图片 / 视频条目行高（含左侧缩略图与右侧名称、长宽 / 时长两行信息）。
    const MEDIA_ROW_H: i32 = 76;
    const ROW_GAP: i32 = 4;
    /// 条目左侧缩略图框尺寸与位置。
    const THUMB_X: i32 = 90;
    const THUMB_W: i32 = 64;
    const THUMB_H: i32 = 56;
    // 列表行高与行数按条目类型和窗口高度动态计算（见 row_layout）。
    const MAX_QUERY_CHARS: usize = 60;
    const RADIUS: i32 = 8;
    const MENU_W: i32 = 220;
    const MENU_ITEM_H: i32 = 28;
    const MENU_SEP_H: i32 = 8;
    const MENU_PAD: i32 = 4;
    /// 分组标签左右内边距与字号（自适应宽度）。
    const TAB_PAD_X: i32 = 7;
    const TAB_FONT_H: i32 = -14;
    /// 鼠标悬停多久后显示详情浮窗，以及浮窗最大行数。
    const HOVER_DELAY_MS: u32 = 500;
    const TIMER_HOVER: usize = 2;
    const TIP_W: i32 = 360;
    const TIP_LINE_H: i32 = 19;
    const TIP_MAX_LINES: i32 = 15;
    const TIP_FILE_MAX_LINES: i32 = 40;
    const TIP_PAD_X: i32 = 12;
    const TIP_PAD_Y: i32 = 10;
    /// 图片 / 视频悬停大图预览的最大尺寸（保持纵横比）。
    const TIP_IMAGE_MAX_W: i32 = 480;
    const TIP_IMAGE_MAX_H: i32 = 360;
    /// 缩略图缓存上限（LRU）。
    const THUMB_CACHE_MAX: usize = 64;
    /// 纵向滚动条轨道宽度与鼠标命中宽度（命中区向两侧扩展，便于抓握拖动）。
    const SCROLLBAR_TRACK_W: i32 = 4;
    const SCROLLBAR_HIT_W: i32 = 14;

    // COLORREF 为 0x00BBGGRR。
    const COL_BG: u32 = 0x0026_1E1E;
    const COL_PANEL: u32 = 0x0031_2626;
    const COL_PANEL_2: u32 = 0x003A_2D2D;
    const COL_BORDER: u32 = 0x004A_3A3A;
    const COL_TEXT: u32 = 0x00F0_E8E8;
    const COL_TEXT_DIM: u32 = 0x00D8_D0D0;
    const COL_MUTED: u32 = 0x00A8_9A9A;
    const COL_ACCENT: u32 = 0x00FA_A560;
    const COL_ACCENT_DIM: u32 = 0x005E_3F2B;
    const COL_ROW: u32 = 0x0031_2626;
    const COL_SELECTED: u32 = 0x005B_3F32;
    const COL_CHIP_BG: u32 = 0x0038_3030;

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);
    /// 当前面板尺寸（物理像素，运行时随拖动调整）。
    static PANEL_W_NOW: AtomicI32 = AtomicI32::new(PANEL_W);
    static PANEL_H_NOW: AtomicI32 = AtomicI32::new(PANEL_H);

    fn panel_size() -> (i32, i32) {
        let w = PANEL_W_NOW
            .load(Ordering::Relaxed)
            .clamp(crate::settings::PANEL_W_MIN, crate::settings::PANEL_W_MAX);
        let h = PANEL_H_NOW
            .load(Ordering::Relaxed)
            .clamp(crate::settings::PANEL_H_MIN, crate::settings::PANEL_H_MAX);
        (w, h)
    }

    fn panel_w() -> i32 {
        panel_size().0
    }

    fn panel_h() -> i32 {
        panel_size().1
    }

    fn set_panel_size(w: i32, h: i32) -> (i32, i32) {
        let w = w.clamp(crate::settings::PANEL_W_MIN, crate::settings::PANEL_W_MAX);
        let h = h.clamp(crate::settings::PANEL_H_MIN, crate::settings::PANEL_H_MAX);
        PANEL_W_NOW.store(w, Ordering::Relaxed);
        PANEL_H_NOW.store(h, Ordering::Relaxed);
        (w, h)
    }

    /// 单条记录占用的行距：图片 / 视频更高，以容纳左侧缩略图和右侧两行信息。
    fn row_stride(kind: ClipKind) -> i32 {
        match kind {
            ClipKind::Image | ClipKind::Video => MEDIA_ROW_H,
            _ => ROW_H,
        }
    }

    /// 当前视图中实际可见行的布局 `(view_pos, y, stride, row_h)`。
    fn row_layout(st: &PanelState, h: i32) -> Vec<(usize, i32, i32, i32)> {
        let limit = h - LIST_FOOTER_H;
        let mut y = LIST_TOP;
        let mut out = Vec::new();
        for r in 0..st.view.len().saturating_sub(st.scroll) {
            let vi = st.scroll + r;
            let Some(item) = st.items.get(st.view[vi]) else {
                continue;
            };
            let stride = row_stride(item.kind);
            if y + stride - ROW_GAP > limit {
                break;
            }
            out.push((vi, y, stride, stride - ROW_GAP));
            y += stride;
        }
        out
    }

    fn list_rows(st: &PanelState) -> usize {
        row_layout(st, panel_h()).len()
    }

    /// 坐标命中的列表视图位置（`view_pos`）。右侧为滚动条预留命中区。
    fn row_hit(st: &PanelState, x: i32, y: i32) -> Option<usize> {
        if x < 12 || x > panel_w() - 16 {
            return None;
        }
        for &(vi, ry, stride, _) in &row_layout(st, panel_h()) {
            if y >= ry && y < ry + stride {
                return Some(vi);
            }
        }
        None
    }

    /// 纵向滚动条几何 `(track_x, track_y, track_h, thumb_y, thumb_h, max_scroll)`；
    /// 内容无需滚动时返回 `None`。轨道高度固定，拖动过程中不会随可见行变化而跳动。
    fn scrollbar_geometry(st: &PanelState, h: i32) -> Option<(i32, i32, i32, i32, i32, usize)> {
        let rows = row_layout(st, h).len();
        if rows == 0 || st.view.len() <= rows {
            return None;
        }
        let track_x = panel_w() - 10;
        let track_y = LIST_TOP;
        let track_h = (h - LIST_FOOTER_H - 8 - track_y).max(24);
        let total = st.view.len() as i64;
        let thumb_h = ((track_h as i64 * rows as i64 / total).max(24) as i32).min(track_h);
        let max_scroll = st.view.len() - rows;
        let thumb_y =
            track_y + (track_h - thumb_h) * st.scroll.min(max_scroll) as i32 / max_scroll as i32;
        Some((track_x, track_y, track_h, thumb_y, thumb_h, max_scroll))
    }

    /// 坐标是否命中纵向滚动条（含滑块与扩展命中区）。
    fn in_scrollbar(x: i32, y: i32) -> bool {
        let (_, h) = panel_size();
        let geom = STATE.with(|c| scrollbar_geometry(&c.borrow(), h));
        let Some((track_x, track_y, track_h, _, _, _)) = geom else {
            return false;
        };
        let hit_left = track_x + SCROLLBAR_TRACK_W / 2 - SCROLLBAR_HIT_W / 2;
        x >= hit_left && x < hit_left + SCROLLBAR_HIT_W && y >= track_y && y < track_y + track_h
    }

    /// 由滑块顶部客户区 y 坐标反算 `scroll`（视图位置索引）。
    fn scroll_from_thumb_y(st: &PanelState, h: i32, thumb_y: i32) -> Option<usize> {
        let (_, track_y, track_h, _, thumb_h, max_scroll) = scrollbar_geometry(st, h)?;
        let span = track_h - thumb_h;
        if span <= 0 {
            return Some(0);
        }
        let ratio = (thumb_y - track_y).clamp(0, span) as f32 / span as f32;
        Some((ratio * max_scroll as f32).round() as usize)
    }

    /// 坐标是否位于面板右下角缩放手柄区域。
    fn in_resize_grip(x: i32, y: i32, w: i32, h: i32) -> bool {
        x >= w - GRIP_SIZE && x < w && y >= h - GRIP_SIZE && y < h
    }

    /// 同步窗口圆角裁剪区域与客户区尺寸。更新期间禁止重绘，由调用方统一重绘整帧，
    /// 避免尺寸 / 区域变化之间露出未绘制区域而闪烁。
    fn set_panel_surface(hwnd: HWND, w: i32, h: i32) {
        unsafe {
            let mut rc: RECT = std::mem::zeroed();
            let size_differs = GetClientRect(hwnd, &mut rc) == 0
                || (rc.right - rc.left) != w
                || (rc.bottom - rc.top) != h;
            if size_differs {
                SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    w,
                    h,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW,
                );
            }
            let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, 16, 16);
            if !rgn.is_null() && SetWindowRgn(hwnd, rgn, 0) == 0 {
                DeleteObject(rgn);
            }
        }
    }

    fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    fn next_local_id(prefix: &str) -> String {
        let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        format!("{prefix}_{}_{}", now_ms(), n)
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 自实现右键菜单的动作。
    #[derive(Clone)]
    enum ClipMenuAction {
        Delete,
        /// 删除选择模式中选中的所有条目。
        DeleteMany(Vec<String>),
        AddTo {
            group_id: String,
            name: String,
        },
        Export,
    }

    #[derive(Clone)]
    enum ClipMenuEntry {
        Item {
            label: String,
            action: ClipMenuAction,
        },
        Separator,
    }

    /// 自实现右键菜单状态（GDI 绘制在面板内，不使用系统弹出菜单）。
    #[derive(Clone)]
    struct ClipContextMenu {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        item_id: String,
        entries: Vec<ClipMenuEntry>,
        hover: Option<usize>,
    }

    /// 鼠标悬停目标：顶部分组标签或列表行（`usize` 为分组索引 / 视图位置）。
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum HoverTarget {
        Tab(usize),
        Row(usize),
    }

    struct PanelState {
        root: PathBuf,
        groups: Vec<ClipGroup>,
        active: usize,
        items: Vec<ClipItem>,
        view: Vec<usize>,
        query: String,
        selected: usize,
        scroll: usize,
        visible: bool,
        skip_seq: Option<u32>,
        /// 弹出面板前的前台窗口（确认选择后恢复焦点并回填粘贴）。
        prev_fg: HWND,
        /// 拖动中：起点光标坐标 + 窗口左上角坐标。
        drag: Option<(POINT, i32, i32)>,
        /// 纵向滚动条拖动中：按下时光标 y 相对滑块顶部的抓取偏移。
        scroll_drag: Option<i32>,
        /// 右下角缩放中：起点光标坐标 + 起始宽高。
        resize: Option<(POINT, i32, i32)>,
        /// 鼠标当前是否悬停在右下角缩放手柄上。
        resize_hover: bool,
        /// 右键菜单/目录对话框打开期间抑制失焦自动隐藏。
        modal_open: bool,
        /// 操作结果提示（显示在底部提示栏）。
        notice: Option<String>,
        /// 自实现右键菜单。
        context_menu: Option<ClipContextMenu>,
        /// 当前悬停目标（用于 500ms 后显示详情浮窗）。
        hover: Option<HoverTarget>,
        /// 是否已向系统注册 WM_MOUSELEAVE 跟踪。
        tracking_leave: bool,
        /// 选择模式中已选中的条目 id（仅默认分组「剪切板」生效）。
        selection: Vec<String>,
        /// Shift 连选的锚点（视图位置）。
        select_anchor: Option<usize>,
        /// 弹出面板前的前台窗口是否处于纯文本输入状态。
        prev_text_input: bool,
    }

    impl PanelState {
        fn new() -> Self {
            let root = data_root();
            let mut st = Self {
                root,
                groups: Vec::new(),
                active: 0,
                items: Vec::new(),
                view: Vec::new(),
                query: String::new(),
                selected: 0,
                scroll: 0,
                visible: false,
                skip_seq: None,
                prev_fg: ptr::null_mut(),
                drag: None,
                scroll_drag: None,
                resize: None,
                resize_hover: false,
                modal_open: false,
                notice: None,
                context_menu: None,
                hover: None,
                tracking_leave: false,
                selection: Vec::new(),
                select_anchor: None,
                prev_text_input: false,
            };
            let root = st.root.clone();
            reload_state(&mut st, &root);
            st
        }
    }

    /// 详情浮窗内容（独立小窗口绘制；图片条目附带大图路径）。
    #[derive(Clone)]
    struct TipData {
        text: String,
        image: Option<PathBuf>,
    }

    /// 缩略图 / 封面位图缓存：键为文件路径，值为 HBITMAP（失败时缓存 None 避免重复解析）。
    #[derive(Default)]
    struct ThumbCache {
        entries: HashMap<String, Option<*mut c_void>>,
        lru: VecDeque<String>,
    }

    impl Drop for ThumbCache {
        fn drop(&mut self) {
            for bmp in self.entries.values().flatten() {
                unsafe {
                    DeleteObject(*bmp);
                }
            }
        }
    }

    static TIP_HWND: AtomicIsize = AtomicIsize::new(0);
    /// 面板线程当前状态估算内存（字节），由面板线程在数据刷新时更新。
    static MEM_BYTES: AtomicU64 = AtomicU64::new(0);

    thread_local! {
        static STATE: RefCell<PanelState> = RefCell::new(PanelState::new());
        /// IME 定位重入保护：`ImmSetCompositionWindow` 等调用可能同步触发
        /// `WM_IME_*` 消息，若处理函数再次定位会无限递归导致线程栈溢出。
        static IME_PLACING: Cell<bool> = const { Cell::new(false) };
        static TIP_DATA: RefCell<TipData> = RefCell::new(TipData {
            text: String::new(),
            image: None,
        });
        static THUMB_CACHE: RefCell<ThumbCache> = RefCell::new(ThumbCache::default());
    }

    ///  Shell 属性系统读取图片 / 视频宽高与时长（Explorer 使用的元数据，无需解码媒体）。
    fn read_media_meta(path: &Path, is_video: bool) -> Option<ClipMediaMeta> {
        let wide_path: Vec<u16> = path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let store: IPropertyStore = SHGetPropertyStoreFromParsingName(
                windows::core::PCWSTR(wide_path.as_ptr()),
                None,
                GPS_BESTEFFORT | GPS_DELAYCREATION,
            )
            .ok()?;
            let get_u32 = |key: *const WinFoundation::PROPERTYKEY| -> Option<u32> {
                let mut pv: windows::Win32::System::Com::StructuredStorage::PROPVARIANT =
                    std::mem::zeroed();
                let ok = store.GetValue(key).ok().and_then(|v| {
                    pv = v;
                    PropVariantGetUInt32Elem(&pv, 0).ok()
                });
                let _ = PropVariantClear(&mut pv);
                ok
            };
            let mut meta = ClipMediaMeta {
                file_name: path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string(),
                ..Default::default()
            };
            if is_video {
                meta.width = get_u32(&PKEY_Video_FrameWidth).unwrap_or(0);
                meta.height = get_u32(&PKEY_Video_FrameHeight).unwrap_or(0);
                let mut pv: windows::Win32::System::Com::StructuredStorage::PROPVARIANT =
                    std::mem::zeroed();
                let duration = store.GetValue(&PKEY_Media_Duration).ok().and_then(|v| {
                    pv = v;
                    PropVariantGetUInt64Elem(&pv, 0).ok()
                });
                let _ = PropVariantClear(&mut pv);
                // PKEY_Media_Duration 单位为 100 纳秒。
                meta.duration_secs = duration.map(|v| (v / 10_000_000) as u32).unwrap_or(0);
            } else {
                meta.width = get_u32(&PKEY_Image_HorizontalSize).unwrap_or(0);
                meta.height = get_u32(&PKEY_Image_VerticalSize).unwrap_or(0);
            }
            Some(meta)
        }
    }

    /// 格式化时长为 `mm:ss` / `hh:mm:ss`。
    fn format_duration(secs: u32) -> String {
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        let s = secs % 60;
        if h > 0 {
            format!("{h:02}:{m:02}:{s:02}")
        } else {
            format!("{m:02}:{s:02}")
        }
    }

    /// 组合图片 / 视频右侧信息行（长宽 · 时长）。
    fn media_detail_text(meta: &ClipMediaMeta, is_video: bool) -> String {
        let mut out = String::new();
        if meta.width > 0 && meta.height > 0 {
            out.push_str(&format!("{} × {}", meta.width, meta.height));
        }
        if is_video && meta.duration_secs > 0 {
            if !out.is_empty() {
                out.push_str("  ·  ");
            }
            out.push_str(&format_duration(meta.duration_secs));
        }
        if out.is_empty() {
            out.push_str(if is_video { "视频" } else { "图片" });
        }
        out
    }

    /// 通过 Shell 缩略图提供程序或 BMP 直接加载获取缩略图 / 封面（HBITMAP）。
    fn extract_thumb(path: &Path) -> Option<*mut c_void> {
        let wide_path: Vec<u16> = path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let factory: IShellItemImageFactory =
                SHCreateItemFromParsingName(windows::core::PCWSTR(wide_path.as_ptr()), None)
                    .ok()?;
            let size = WinFoundation::SIZE {
                cx: TIP_IMAGE_MAX_W,
                cy: TIP_IMAGE_MAX_H,
            };
            let flags = SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK | SIIGBF_SCALEUP;
            if let Ok(bmp) = factory.GetImage(size, flags) {
                if !bmp.0.is_null() {
                    return Some(bmp.0);
                }
            }
            // BMP 截图回退：Shell 未安装缩略图提供程序时直接从文件加载。
            if path.extension().and_then(|e| e.to_str()) == Some("bmp") {
                let h = LoadImageW(
                    ptr::null_mut(),
                    wide_path.as_ptr(),
                    IMAGE_BITMAP,
                    0,
                    0,
                    LR_LOADFROMFILE,
                );
                if !h.is_null() {
                    return Some(h as *mut c_void);
                }
            }
            None
        }
    }

    // 防止 Shell COM 缩略图提供程序在 STA 中泵送消息时重入解码。
    thread_local! {
        static THUMB_BUSY: Cell<bool> = const { Cell::new(false) };
    }

    /// 获取并缓存路径对应的缩略图 HBITMAP；缓存命中不重复解码。
    fn cached_thumb(path: &Path) -> Option<*mut c_void> {
        if THUMB_BUSY.with(|c| c.get()) {
            return None;
        }
        let key = path.to_string_lossy().into_owned();
        THUMB_CACHE.with(|cell| {
            let mut cache = cell.borrow_mut();
            if let Some(&hit) = cache.entries.get(&key) {
                // 更新 LRU 顺序。
                if let Some(pos) = cache.lru.iter().position(|k| k == &key) {
                    cache.lru.remove(pos);
                }
                cache.lru.push_back(key.clone());
                return hit;
            }
            THUMB_BUSY.with(|c| c.set(true));
            let bmp = extract_thumb(path);
            THUMB_BUSY.with(|c| c.set(false));
            cache.entries.insert(key.clone(), bmp);
            cache.lru.push_back(key);
            while cache.entries.len() > THUMB_CACHE_MAX {
                if let Some(old) = cache.lru.pop_front() {
                    if let Some(Some(h)) = cache.entries.remove(&old) {
                        unsafe {
                            DeleteObject(h);
                        }
                    }
                } else {
                    break;
                }
            }
            bmp
        })
    }

    /// 按纵横比将 HBITMAP 缩放绘制到目标矩形内（居中留边），用于条目缩略图与悬停大图。
    unsafe fn draw_hbitmap_fit(hdc: *mut c_void, bmp: *mut c_void, x: i32, y: i32, w: i32, h: i32) {
        unsafe {
            let mut obj: BITMAP = std::mem::zeroed();
            if GetObjectW(
                bmp as _,
                std::mem::size_of::<BITMAP>() as i32,
                &mut obj as *mut _ as _,
            ) == 0
                || obj.bmWidth <= 0
                || obj.bmHeight <= 0
            {
                return;
            }
            let src = CreateCompatibleDC(hdc);
            if src.is_null() {
                return;
            }
            let old = SelectObject(src, bmp as _);
            let scale = (w as f32 / obj.bmWidth as f32).min(h as f32 / obj.bmHeight as f32);
            let dw = (obj.bmWidth as f32 * scale).round().max(1.0) as i32;
            let dh = (obj.bmHeight as f32 * scale).round().max(1.0) as i32;
            let dx = x + (w - dw) / 2;
            let dy = y + (h - dh) / 2;
            SetStretchBltMode(hdc, HALFTONE);
            SetBrushOrgEx(hdc, 0, 0, ptr::null_mut());
            StretchBlt(
                hdc,
                dx,
                dy,
                dw,
                dh,
                src,
                0,
                0,
                obj.bmWidth,
                obj.bmHeight,
                SRCCOPY,
            );
            SelectObject(src, old);
            DeleteDC(src);
        }
    }

    /// 悬停大图的实际绘制尺寸（保持纵横比，不超过上限）。
    fn thumb_display_size(bmp: *mut c_void, max_w: i32, max_h: i32) -> (i32, i32) {
        unsafe {
            let mut obj: BITMAP = std::mem::zeroed();
            if GetObjectW(
                bmp as _,
                std::mem::size_of::<BITMAP>() as i32,
                &mut obj as *mut _ as _,
            ) == 0
                || obj.bmWidth <= 0
                || obj.bmHeight <= 0
            {
                return (0, 0);
            }
            let scale = (max_w as f32 / obj.bmWidth as f32).min(max_h as f32 / obj.bmHeight as f32);
            (
                (obj.bmWidth as f32 * scale).round().max(1.0) as i32,
                (obj.bmHeight as f32 * scale).round().max(1.0) as i32,
            )
        }
    }

    fn estimate_state_bytes(st: &PanelState) -> u64 {
        let mut bytes = std::mem::size_of::<PanelState>() as u64;
        bytes += st.root.as_os_str().len() as u64;
        bytes += st.groups.capacity() as u64 * std::mem::size_of::<ClipGroup>() as u64;
        for g in &st.groups {
            bytes += (g.id.capacity() + g.name.capacity()) as u64;
        }
        bytes += st.items.capacity() as u64 * std::mem::size_of::<ClipItem>() as u64;
        for it in &st.items {
            bytes += (it.id.capacity()
                + it.text.capacity()
                + it.name.capacity()
                + it.image_path.capacity()) as u64;
        }
        bytes += st.view.capacity() as u64 * std::mem::size_of::<usize>() as u64;
        bytes += st.query.capacity() as u64;
        bytes += st.selection.capacity() as u64 * std::mem::size_of::<String>() as u64
            + st.selection
                .iter()
                .map(|s| s.capacity() as u64)
                .sum::<u64>();
        bytes += st.notice.as_ref().map_or(0, |s| s.capacity() as u64);
        if let Some(m) = &st.context_menu {
            bytes += std::mem::size_of::<ClipContextMenu>() as u64 + m.item_id.capacity() as u64;
            bytes += m.entries.capacity() as u64 * std::mem::size_of::<ClipMenuEntry>() as u64;
            for e in &m.entries {
                if let ClipMenuEntry::Item { label, action } = e {
                    bytes += label.capacity() as u64;
                    if let ClipMenuAction::DeleteMany(ids) = action {
                        bytes += ids.capacity() as u64 * std::mem::size_of::<String>() as u64;
                        bytes += ids.iter().map(|s| s.capacity() as u64).sum::<u64>();
                    }
                }
            }
        }
        bytes
    }

    fn rebuild_view(st: &mut PanelState) {
        let max_items = MAX_ITEMS.load(Ordering::Relaxed).max(1);
        let q = st.query.trim().to_lowercase();
        let mut order: Vec<usize> = (0..st.items.len()).collect();
        order.sort_by(|&a, &b| {
            let ia = &st.items[a];
            let ib = &st.items[b];
            ib.pinned
                .cmp(&ia.pinned)
                .then_with(|| ib.created_at.cmp(&ia.created_at))
                .then_with(|| b.cmp(&a))
        });
        // 复用单个拼接缓冲，避免每条记录都从空串反复扩容。
        let mut hay = String::new();
        let view: Vec<usize> = if q.is_empty() {
            order.into_iter().take(max_items).collect()
        } else {
            order
                .into_iter()
                .filter(|&i| {
                    st.items[i].search_text_into(&mut hay);
                    hay.to_lowercase().contains(&q)
                })
                .take(max_items)
                .collect()
        };
        st.view = view;
        if st.view.is_empty() {
            st.selected = 0;
            st.scroll = 0;
        } else {
            if st.selected >= st.view.len() {
                st.selected = st.view.len() - 1;
            }
            let max_scroll = st.view.len().saturating_sub(list_rows(st));
            if st.scroll > max_scroll {
                st.scroll = max_scroll;
            }
        }
        // 筛选后只保留仍在当前视图中的选中项，避免误删被过滤掉的条目。
        if !st.selection.is_empty() {
            let visible: Vec<String> = st
                .view
                .iter()
                .filter_map(|&ix| st.items.get(ix).map(|it| it.id.clone()))
                .collect();
            st.selection.retain(|id| visible.iter().any(|v| v == id));
            if st.selection.is_empty() {
                st.select_anchor = None;
            }
        }
        MEM_BYTES.store(estimate_state_bytes(st), Ordering::Relaxed);
    }

    fn clear_selection(st: &mut PanelState) {
        st.selection.clear();
        st.select_anchor = None;
    }

    /// 剪贴板更新 / 删除后剔除已不存在的选中项。
    fn prune_selection(st: &mut PanelState) {
        if st.selection.is_empty() {
            st.select_anchor = None;
            return;
        }
        st.selection
            .retain(|id| st.items.iter().any(|item| &item.id == id));
        if st.selection.is_empty() {
            st.select_anchor = None;
        }
    }

    fn is_default_active(st: &PanelState) -> bool {
        st.groups
            .get(st.active)
            .map(|g| g.id == DEFAULT_GROUP_ID)
            .unwrap_or(false)
    }

    fn load_active(st: &mut PanelState, root: &Path) {
        clear_selection(st);
        let Some(g) = st.groups.get(st.active) else {
            st.items.clear();
            st.view.clear();
            return;
        };
        st.items = load_items(root, &g.id);
        st.selected = 0;
        st.scroll = 0;
        rebuild_view(st);
    }

    fn reload_state(st: &mut PanelState, root: &Path) {
        let current_id = st.groups.get(st.active).map(|g| g.id.clone());
        let groups = store::ensure_layout(root).unwrap_or_default();
        st.groups = groups;
        let active = current_id
            .and_then(|id| st.groups.iter().position(|g| g.id == id))
            .unwrap_or(0);
        st.active = active.min(st.groups.len().saturating_sub(1));
        if let Some(g) = st.groups.get(st.active) {
            let group_id = g.id.clone();
            st.items = load_items(root, &group_id);
        } else {
            st.items.clear();
        }
        rebuild_view(st);
        prune_selection(st);
    }

    fn ensure_selected_visible(st: &mut PanelState) {
        let mut layout = row_layout(st, panel_h());
        if layout.is_empty() {
            return;
        }
        if st.selected < layout[0].0 {
            st.scroll = st.selected;
            layout = row_layout(st, panel_h());
        }
        while layout.last().is_some_and(|&(vi, _, _, _)| st.selected > vi)
            && st.view.len() > layout.len()
        {
            st.scroll += 1;
            layout = row_layout(st, panel_h());
        }
        if layout.is_empty() {
            return;
        }
        let max_scroll = st.view.len().saturating_sub(layout.len());
        st.scroll = st.scroll.min(max_scroll);
    }

    fn settings_button_x() -> i32 {
        panel_w() - TAB_X0 - SET_W
    }

    /// 测量分组标签文本宽度（与标签绘制使用同一字号 / 字体）。
    fn measure_tab_text(text: &str) -> i32 {
        unsafe {
            let hdc = GetDC(ptr::null_mut());
            if hdc.is_null() {
                return (text.chars().count() as i32) * 10;
            }
            let face = wide("Microsoft YaHei UI");
            let font = make_font(TAB_FONT_H, FW_SEMIBOLD, &face);
            let old = SelectObject(hdc, font);
            let w = wide(text);
            let mut size: SIZE = std::mem::zeroed();
            GetTextExtentPoint32W(
                hdc,
                w.as_ptr(),
                (w.len() as i32).saturating_sub(1),
                &mut size,
            );
            SelectObject(hdc, old);
            DeleteObject(font);
            ReleaseDC(ptr::null_mut(), hdc);
            size.cx
        }
    }

    /// 顶部分组标签：宽度随文案自适应，左右内边距更紧凑；超出可用宽度时逐步压缩。
    fn visible_tabs(groups: &[ClipGroup]) -> Vec<(i32, i32)> {
        let n = groups.len();
        if n == 0 {
            return Vec::new();
        }
        let right_limit = settings_button_x();
        let avail = (right_limit - 4 - TAB_GAP - TAB_X0).max(32);
        let gaps = TAB_GAP * (n as i32 - 1);
        let mut widths: Vec<i32> = groups
            .iter()
            .map(|g| (measure_tab_text(&g.name) + TAB_PAD_X * 2).clamp(28, 160))
            .collect();
        let mut total: i32 = widths.iter().sum::<i32>() + gaps;
        if total > avail {
            while total > avail {
                let Some((ix, _)) = widths
                    .iter()
                    .enumerate()
                    .filter(|(_, w)| **w > 28)
                    .max_by_key(|(_, w)| **w)
                else {
                    break;
                };
                widths[ix] -= 1;
                total -= 1;
            }
        }
        let mut out = Vec::new();
        let mut x = TAB_X0;
        for w in widths {
            if x + w > right_limit - 4 {
                break;
            }
            out.push((x, w));
            x += w + TAB_GAP;
        }
        out
    }

    /// 当前鼠标位置对应的悬停目标（分组标签或列表条目）。
    fn hover_at(st: &PanelState, x: i32, y: i32) -> Option<HoverTarget> {
        if !st.visible || st.context_menu.is_some() || st.drag.is_some() || st.scroll_drag.is_some()
        {
            return None;
        }
        if y >= TAB_Y && y <= TAB_Y + TAB_H {
            let tabs = visible_tabs(&st.groups);
            for (i, &(tx, tw)) in tabs.iter().enumerate() {
                if x >= tx && x <= tx + tw {
                    return Some(HoverTarget::Tab(i));
                }
            }
            return None;
        }
        row_hit(st, x, y).map(HoverTarget::Row)
    }

    /// 悬停目标详情：图片 / 视频附带大图预览路径，文件显示文件列表，目录显示完整路径。
    fn tip_content(st: &PanelState, target: HoverTarget) -> Option<TipData> {
        match target {
            HoverTarget::Row(pos) => {
                let item = st.items.get(*st.view.get(pos)?)?;
                let paths: Vec<String> = if item.paths.is_empty() {
                    vec![item.text.clone()]
                } else {
                    item.paths.clone()
                };
                match item.kind {
                    ClipKind::Image | ClipKind::Video => {
                        let meta = item.media_info();
                        let name = if meta.file_name.is_empty() {
                            item.display_text()
                        } else {
                            meta.file_name.clone()
                        };
                        let mut text = name;
                        text.push('\n');
                        text.push_str(&media_detail_text(&meta, item.kind == ClipKind::Video));
                        Some(TipData {
                            text,
                            image: item.thumb_path(&st.root),
                        })
                    }
                    ClipKind::File => {
                        let mut text = if paths.len() > 1 {
                            format!("文件列表（{} 项）", paths.len())
                        } else {
                            "文件".to_string()
                        };
                        for p in &paths {
                            text.push('\n');
                            text.push_str(p);
                        }
                        Some(TipData { text, image: None })
                    }
                    ClipKind::Dir => {
                        let mut text = paths.join("\n");
                        if text.trim().is_empty() {
                            text = item.display_text();
                        }
                        Some(TipData { text, image: None })
                    }
                    ClipKind::Text => {
                        let mut out = String::new();
                        if item.pinned {
                            let name = item.name.trim();
                            if !name.is_empty() {
                                out.push_str(name);
                                out.push('\n');
                            }
                        }
                        let body = item.text.trim();
                        if body.is_empty() {
                            out.push_str(&item.display_text());
                        } else {
                            out.push_str(body);
                        }
                        if out.is_empty() {
                            out.push_str("（无内容）");
                        }
                        Some(TipData {
                            text: out,
                            image: None,
                        })
                    }
                }
            }
            HoverTarget::Tab(i) => {
                let g = st.groups.get(i)?;
                let items = load_items(&st.root, &g.id);
                let mut out = format!("分组：{}（{} 条）", g.name, items.len());
                if items.is_empty() {
                    out.push_str("\n（暂无内容）");
                } else {
                    for item in items.iter().take(24) {
                        let title = if item.pinned && !item.name.trim().is_empty() {
                            item.name.trim().to_string()
                        } else {
                            item.display_text().lines().next().unwrap_or("").to_string()
                        };
                        let title: String = title.chars().take(48).collect();
                        out.push_str("\n· ");
                        out.push_str(&title);
                    }
                    if items.len() > 24 {
                        out.push_str("\n…");
                    }
                }
                Some(TipData {
                    text: out,
                    image: None,
                })
            }
        }
    }

    /// 悬停目标在面板客户区内的矩形 `(x, y, w, h)`。
    fn hover_anchor_rect(st: &PanelState, target: HoverTarget) -> (i32, i32, i32, i32) {
        match target {
            HoverTarget::Tab(i) => {
                let tabs = visible_tabs(&st.groups);
                tabs.get(i)
                    .map(|&(tx, tw)| (tx, TAB_Y, tw, TAB_H))
                    .unwrap_or((12, TAB_Y, 80, TAB_H))
            }
            HoverTarget::Row(pos) => row_layout(st, panel_h())
                .into_iter()
                .find(|&(vi, _, _, _)| vi == pos)
                .map(|(_, y, _, rh)| (12, y, panel_w() - 24, rh))
                .unwrap_or((12, LIST_TOP, panel_w() - 24, ROW_H - ROW_GAP)),
        }
    }

    /// 按浮窗内容（可选大图 + 说明文本）测量自适应尺寸。
    fn measure_tip_size(data: &TipData) -> (i32, i32) {
        let (img_w, img_h) = data
            .image
            .as_deref()
            .and_then(|p| cached_thumb(p))
            .map(|bmp| thumb_display_size(bmp, TIP_IMAGE_MAX_W, TIP_IMAGE_MAX_H))
            .unwrap_or((0, 0));
        let content_w = TIP_W.max(img_w).max(240);
        let max_lines = if data.text.starts_with("文件列表")
            || data.text.contains(":\\")
            || data.text.contains('/')
        {
            TIP_FILE_MAX_LINES
        } else {
            TIP_MAX_LINES
        };
        let mut text_h = TIP_LINE_H;
        if !data.text.is_empty() {
            unsafe {
                let hdc = GetDC(ptr::null_mut());
                if !hdc.is_null() {
                    let face = wide("Microsoft YaHei UI");
                    let font = make_font(-14, 400, &face);
                    let old = SelectObject(hdc, font);
                    let wtext = wide(&data.text);
                    let mut rc = RECT {
                        left: 0,
                        top: 0,
                        right: content_w,
                        bottom: 0,
                    };
                    DrawTextW(
                        hdc,
                        wtext.as_ptr(),
                        -1,
                        &mut rc,
                        DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX | DT_EDITCONTROL,
                    );
                    SelectObject(hdc, old);
                    DeleteObject(font);
                    ReleaseDC(ptr::null_mut(), hdc);
                    if rc.bottom > 0 {
                        text_h = rc.bottom;
                    }
                }
            }
        }
        let lines = ((text_h + TIP_LINE_H - 1) / TIP_LINE_H).clamp(1, max_lines);
        let gap = if img_h > 0 && !data.text.is_empty() {
            8
        } else {
            0
        };
        (
            content_w + TIP_PAD_X * 2,
            (img_h + gap + lines * TIP_LINE_H + TIP_PAD_Y * 2).max(TIP_LINE_H * 2),
        )
    }

    fn hide_tooltip() {
        let raw = TIP_HWND.load(Ordering::Acquire);
        if raw != 0 {
            unsafe {
                ShowWindow(raw as HWND, SW_HIDE);
            }
        }
    }

    fn kill_hover_timer(hwnd: HWND) {
        unsafe {
            KillTimer(hwnd, TIMER_HOVER);
        }
    }

    /// 在悬停条目上方或下方（按到屏幕上下边距离）显示详情浮窗。
    fn show_tooltip(hwnd: HWND, target: HoverTarget) {
        let prepared = STATE.with(|c| {
            let st = c.borrow();
            let data = tip_content(&st, target)?;
            let anchor = hover_anchor_rect(&st, target);
            Some((data, anchor))
        });
        let tip_raw = TIP_HWND.load(Ordering::Acquire);
        let Some((mut data, (ax, ay, aw, ah))) = prepared else {
            hide_tooltip();
            return;
        };
        if tip_raw == 0 {
            return;
        }
        // 在 STATE 借用之外加载缩略图，避免 COM 泵送消息造成的重入借用。
        if let Some(path) = &data.image {
            if cached_thumb(path).is_none() {
                data.image = None;
            }
        }
        let (mut w, mut h) = measure_tip_size(&data);
        let (panel_left, panel_top, panel_right, panel_bottom) = unsafe {
            let mut rc: RECT = std::mem::zeroed();
            if GetWindowRect(hwnd, &mut rc) == 0 {
                return;
            }
            (rc.left, rc.top, rc.right, rc.bottom)
        };
        let anchor_left = panel_left + ax;
        let anchor_top = panel_top + ay;
        let anchor_bottom = anchor_top + ah;
        // 使用条目所在显示器的可用工作区，根据上下剩余空间决定显示在条目上方还是下方。
        let probe = POINT {
            x: anchor_left + aw / 2,
            y: anchor_top + ah / 2,
        };
        let monitor = unsafe { MonitorFromPoint(probe, MONITOR_DEFAULTTONEAREST) };
        let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let (work_left, work_top, work_right, work_bottom) =
            if !monitor.is_null() && unsafe { GetMonitorInfoW(monitor, &mut mi) } != 0 {
                (
                    mi.rcWork.left,
                    mi.rcWork.top,
                    mi.rcWork.right,
                    mi.rcWork.bottom,
                )
            } else {
                (0, 0, panel_right.max(1920), panel_bottom.max(1080))
            };
        let margin = 8;
        let gap = 6;
        w = w.min((work_right - work_left - margin * 2).max(160));
        h = h.min((work_bottom - work_top - margin * 2).max(80));
        let space_above = anchor_top - work_top;
        let space_below = work_bottom - anchor_bottom;
        let y = if space_below >= h + gap + margin {
            anchor_bottom + gap
        } else if space_above >= h + gap + margin {
            anchor_top - h - gap
        } else if space_above >= space_below {
            (anchor_top - h - gap).max(work_top + margin)
        } else {
            (anchor_bottom + gap).min(work_bottom - margin - h)
        };
        let x = (panel_left + 12).clamp(
            work_left + margin,
            (work_right - w - margin).max(work_left + margin),
        );
        TIP_DATA.with(|c| {
            *c.borrow_mut() = data;
        });
        unsafe {
            let tip = tip_raw as HWND;
            let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, RADIUS * 2, RADIUS * 2);
            if !rgn.is_null() {
                SetWindowRgn(tip, rgn, 1);
            }
            SetWindowPos(
                tip,
                HWND_TOPMOST,
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            InvalidateRect(tip, ptr::null(), 0);
        }
    }

    unsafe extern "system" fn tip_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            match msg {
                WM_ERASEBKGND => 1,
                WM_PAINT => {
                    let mut ps: PAINTSTRUCT = std::mem::zeroed();
                    let hdc = BeginPaint(hwnd, &mut ps);
                    let mut rc: RECT = std::mem::zeroed();
                    GetClientRect(hwnd, &mut rc);
                    let w = rc.right - rc.left;
                    let h = rc.bottom - rc.top;
                    fill_round_rect(hdc, 0, 0, w, h, RADIUS, COL_BORDER);
                    fill_round_rect(hdc, 1, 1, w - 2, h - 2, (RADIUS - 1).max(1), COL_PANEL_2);
                    let face = wide("Microsoft YaHei UI");
                    let font = make_font(-14, 400, &face);
                    let data = TIP_DATA.with(|c| c.borrow().clone());
                    let content_w = (w - TIP_PAD_X * 2).max(1);
                    let mut text_top = TIP_PAD_Y;
                    if let Some(path) = &data.image {
                        if let Some(bmp) = cached_thumb(path) {
                            let (iw, ih) =
                                thumb_display_size(bmp, TIP_IMAGE_MAX_W, TIP_IMAGE_MAX_H);
                            if iw > 0 && ih > 0 {
                                let ix = TIP_PAD_X + (content_w - iw) / 2;
                                fill_round_rect(hdc, ix, TIP_PAD_Y, iw, ih, RADIUS, COL_ROW);
                                draw_hbitmap_fit(hdc, bmp, ix, TIP_PAD_Y, iw, ih);
                                text_top += ih + 8;
                            }
                        }
                    }
                    if !data.text.is_empty() && text_top < h - TIP_PAD_Y {
                        let mut t_rc = RECT {
                            left: TIP_PAD_X,
                            top: text_top,
                            right: w - TIP_PAD_X,
                            bottom: h - TIP_PAD_Y,
                        };
                        draw_text(
                            hdc,
                            &data.text,
                            &mut t_rc,
                            COL_TEXT,
                            font,
                            DT_LEFT | DT_TOP | DT_WORDBREAK | DT_NOPREFIX | DT_EDITCONTROL,
                        );
                    }
                    DeleteObject(font);
                    EndPaint(hwnd, &ps);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }

    thread_local! {
        /// 面板绘制画刷 / 画笔缓存：按颜色（与线宽）复用 GDI 对象，
        /// 避免每帧数十次 CreateSolidBrush / CreatePen / DeleteObject。
        static GDI_BRUSHES: RefCell<HashMap<u32, *mut c_void>> =
            RefCell::new(HashMap::new());
        static GDI_PENS: RefCell<HashMap<(i32, u32), *mut c_void>> =
            RefCell::new(HashMap::new());
        /// DrawTextW 的 UTF-16 临时缓冲：同线程绘制调用串行，复用容量避免逐次分配。
        static TEXT_BUF: RefCell<Vec<u16>> = const { RefCell::new(Vec::new()) };
    }

    fn cached_brush(color: u32) -> *mut c_void {
        GDI_BRUSHES.with(|cell| {
            let mut map = cell.borrow_mut();
            if let Some(&b) = map.get(&color) {
                return b;
            }
            let b = unsafe { CreateSolidBrush(color) };
            map.insert(color, b);
            b
        })
    }

    fn cached_pen(width: i32, color: u32) -> *mut c_void {
        GDI_PENS.with(|cell| {
            let mut map = cell.borrow_mut();
            if let Some(&p) = map.get(&(width, color)) {
                return p;
            }
            let p = unsafe { CreatePen(PS_SOLID, width, color) };
            map.insert((width, color), p);
            p
        })
    }

    /// 绘制线段（用于右下角缩放手柄斜线）。
    fn draw_line(hdc: *mut c_void, x0: i32, y0: i32, x1: i32, y1: i32, width: i32, color: u32) {
        unsafe {
            let pen = cached_pen(width, color);
            if pen.is_null() {
                return;
            }
            let old = SelectObject(hdc, pen);
            MoveToEx(hdc, x0, y0, ptr::null_mut());
            LineTo(hdc, x1, y1);
            SelectObject(hdc, old);
        }
    }

    fn fill_rect(hdc: *mut c_void, x: i32, y: i32, w: i32, h: i32, color: u32) {
        unsafe {
            let brush = cached_brush(color);
            if brush.is_null() {
                return;
            }
            let rc = RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            };
            FillRect(hdc, &rc, brush);
        }
    }

    /// 圆角填充（默认 8px 圆角，用于面板内部所有元素）。
    fn fill_round_rect(hdc: *mut c_void, x: i32, y: i32, w: i32, h: i32, radius: i32, color: u32) {
        unsafe {
            let rgn = CreateRoundRectRgn(x, y, x + w + 1, y + h + 1, radius * 2, radius * 2);
            if rgn.is_null() {
                fill_rect(hdc, x, y, w, h, color);
                return;
            }
            let brush = cached_brush(color);
            if !brush.is_null() {
                FillRgn(hdc, rgn, brush);
            }
            DeleteObject(rgn);
        }
    }

    unsafe fn draw_text(
        hdc: *mut c_void,
        text: &str,
        rc: &mut RECT,
        color: u32,
        font: *mut c_void,
        flags: u32,
    ) {
        unsafe {
            let old = SelectObject(hdc, font);
            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, color);
            TEXT_BUF.with(|cell| {
                let mut buf = cell.borrow_mut();
                buf.clear();
                buf.extend(text.encode_utf16());
                buf.push(0);
                DrawTextW(hdc, buf.as_ptr(), -1, rc, flags);
            });
            SelectObject(hdc, old);
        }
    }

    unsafe fn make_font(height: i32, weight: u32, face: &[u16]) -> *mut c_void {
        unsafe {
            CreateFontW(
                height,
                0,
                0,
                0,
                weight as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                face.as_ptr(),
            )
        }
    }

    /// 面板绘制固定使用 5 个字体；按面板线程缓存 GDI 字体句柄，
    /// 避免每次 WM_PAINT 重复 CreateFontW / DeleteObject 与字体名 UTF-16 转换。
    struct PanelFonts {
        item: *mut c_void,
        list: *mut c_void,
        small: *mut c_void,
        tab: *mut c_void,
        symbol: *mut c_void,
    }

    impl Drop for PanelFonts {
        fn drop(&mut self) {
            unsafe {
                DeleteObject(self.item);
                DeleteObject(self.list);
                DeleteObject(self.small);
                DeleteObject(self.tab);
                DeleteObject(self.symbol);
            }
        }
    }

    thread_local! {
        static PANEL_FONTS: RefCell<Option<PanelFonts>> = const { RefCell::new(None) };
    }

    fn panel_fonts() -> (
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut c_void,
    ) {
        PANEL_FONTS.with(|cell| {
            let mut slot = cell.borrow_mut();
            let fonts = slot.get_or_insert_with(|| {
                let face = wide("Microsoft YaHei UI");
                let symbol_face = wide("Segoe UI Symbol");
                unsafe {
                    PanelFonts {
                        item: make_font(-17, 400, &face),
                        list: make_font(-15, 400, &face),
                        small: make_font(-14, 400, &face),
                        tab: make_font(TAB_FONT_H, FW_SEMIBOLD, &face),
                        symbol: make_font(-18, 400, &symbol_face),
                    }
                }
            });
            (fonts.item, fonts.list, fonts.small, fonts.tab, fonts.symbol)
        })
    }

    fn kind_color(kind: ClipKind) -> u32 {
        match kind {
            ClipKind::Text => 0x0099_D334,
            ClipKind::Image => 0x000B_9BF5,
            ClipKind::Video => 0x00FA_8BA7,
            ClipKind::Dir => 0x00F8_BD38,
            ClipKind::File => 0x00B8_A394,
        }
    }

    fn menu_height(entries: &[ClipMenuEntry]) -> i32 {
        MENU_PAD * 2
            + entries
                .iter()
                .map(|e| match e {
                    ClipMenuEntry::Item { .. } => MENU_ITEM_H,
                    ClipMenuEntry::Separator => MENU_SEP_H,
                })
                .sum::<i32>()
    }

    /// 自实现菜单项的客户区矩形 `(x, y, w, h)`。
    fn menu_entry_rect(menu: &ClipContextMenu, ix: usize) -> (i32, i32, i32, i32) {
        let mut top = menu.y + MENU_PAD;
        for (i, e) in menu.entries.iter().enumerate() {
            let h = match e {
                ClipMenuEntry::Item { .. } => MENU_ITEM_H,
                ClipMenuEntry::Separator => MENU_SEP_H,
            };
            if i == ix {
                return (menu.x, top, menu.w, h);
            }
            top += h;
        }
        (menu.x, menu.y, menu.w, 0)
    }

    fn menu_hit(menu: &ClipContextMenu, mx: i32, my: i32) -> Option<usize> {
        if mx < menu.x || mx >= menu.x + menu.w || my < menu.y || my >= menu.y + menu.h {
            return None;
        }
        let mut top = menu.y + MENU_PAD;
        for (i, e) in menu.entries.iter().enumerate() {
            let h = match e {
                ClipMenuEntry::Item { .. } => MENU_ITEM_H,
                ClipMenuEntry::Separator => MENU_SEP_H,
            };
            if my >= top && my < top + h {
                return matches!(e, ClipMenuEntry::Item { .. }).then_some(i);
            }
            top += h;
        }
        None
    }

    fn paint_panel(hwnd: HWND) {
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let wdc = BeginPaint(hwnd, &mut ps);
            let (w, h) = panel_size();
            // 双缓冲：整帧先绘制到内存位图再一次性拷贝到窗口，避免拖动缩放时逐项绘制闪烁。
            let memdc = CreateCompatibleDC(wdc);
            let bmp = CreateCompatibleBitmap(wdc, w.max(1), h.max(1));
            let use_mem = !memdc.is_null() && !bmp.is_null();
            let old_bmp = if use_mem {
                SelectObject(memdc, bmp)
            } else {
                ptr::null_mut()
            };
            let hdc = if use_mem { memdc } else { wdc };
            fill_rect(hdc, 0, 0, w, h, COL_BG);
            let (font_item, font_list, font_small, font_tab, font_symbol) = panel_fonts();
            // 在 STATE 借用之外预加载当前可见行的缩略图（Shell COM 可能泵送消息）。
            let thumb_paths: Vec<PathBuf> = STATE.with(|cell| {
                let st = cell.borrow();
                row_layout(&st, h)
                    .into_iter()
                    .filter_map(|(vi, _, _, _)| {
                        let item = st.items.get(st.view[vi])?;
                        (matches!(item.kind, ClipKind::Image | ClipKind::Video))
                            .then(|| item.thumb_path(&st.root))
                            .flatten()
                    })
                    .collect()
            });
            for p in &thumb_paths {
                let _ = cached_thumb(p);
            }

            STATE.with(|cell| {
                let st = cell.borrow();
                // 分组选项卡
                let tabs = visible_tabs(&st.groups);
                for (i, &(tx, tw)) in tabs.iter().enumerate() {
                    let active = i == st.active;
                    fill_round_rect(
                        hdc,
                        tx,
                        TAB_Y,
                        tw,
                        TAB_H,
                        RADIUS,
                        if active { COL_ACCENT_DIM } else { COL_PANEL },
                    );
                    if let Some(g) = st.groups.get(i) {
                        let mut text_rc = RECT {
                            left: tx + 4,
                            top: TAB_Y,
                            right: tx + tw - 4,
                            bottom: TAB_Y + TAB_H,
                        };
                        draw_text(
                            hdc,
                            &g.name,
                            &mut text_rc,
                            if active { COL_ACCENT } else { COL_MUTED },
                            font_tab,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                        );
                    }
                }
                // 设置按钮（分组标签栏最右侧）
                let set_x = settings_button_x();
                fill_round_rect(hdc, set_x, TAB_Y, SET_W, TAB_H, RADIUS, COL_PANEL_2);
                let mut set_rc = RECT {
                    left: set_x,
                    top: TAB_Y,
                    right: set_x + SET_W,
                    bottom: TAB_Y + TAB_H,
                };
                draw_text(
                    hdc,
                    "⚙",
                    &mut set_rc,
                    COL_MUTED,
                    font_symbol,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );

                // 搜索框
                fill_round_rect(hdc, 12, SEARCH_Y, w - 24, SEARCH_H, RADIUS, COL_PANEL_2);
                if st.query.is_empty() {
                    let mut rc = RECT {
                        left: 24,
                        top: SEARCH_Y,
                        right: w - 24,
                        bottom: SEARCH_Y + SEARCH_H,
                    };
                    draw_text(
                        hdc,
                        "搜索当前分组（输入关键词筛选）",
                        &mut rc,
                        COL_MUTED,
                        font_small,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                    );
                } else {
                    let q = format!("{}▏", st.query);
                    let mut rc = RECT {
                        left: 24,
                        top: SEARCH_Y,
                        right: w - 24,
                        bottom: SEARCH_Y + SEARCH_H,
                    };
                    draw_text(
                        hdc,
                        &q,
                        &mut rc,
                        COL_TEXT,
                        font_item,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                    );
                }
                // 分隔线
                fill_rect(hdc, 0, DIVIDER_Y, w, 1, COL_BORDER);

                if st.view.is_empty() {
                    let in_default = st
                        .groups
                        .get(st.active)
                        .map(|g| g.id == DEFAULT_GROUP_ID)
                        .unwrap_or(false);
                    let empty_hint = if !st.query.is_empty() {
                        "没有找到匹配的内容，换个关键词试试吧～"
                    } else if in_default {
                        "当前分组暂无内容，复制文本 / 图片 / 文件 / 文件夹试试吧～"
                    } else {
                        "暂无分组快捷短语，点击右上角设置进行添加管理。"
                    };
                    let mut rc = RECT {
                        left: 22,
                        top: LIST_TOP + 24,
                        right: w - 22,
                        bottom: LIST_TOP + 60,
                    };
                    draw_text(
                        hdc,
                        empty_hint,
                        &mut rc,
                        COL_MUTED,
                        font_item,
                        DT_LEFT | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                    );
                } else {
                    let in_default = st
                        .groups
                        .get(st.active)
                        .map(|g| g.id == DEFAULT_GROUP_ID)
                        .unwrap_or(false);
                    let layout = row_layout(&st, h);
                    for &(vi, y, _, rh) in &layout {
                        let Some(item) = st.items.get(st.view[vi]) else {
                            continue;
                        };
                        let selected = vi == st.selected;
                        let checked = !st.selection.is_empty()
                            && st.selection.iter().any(|id| id == &item.id);
                        if checked {
                            // 选择模式：强调色描边 + 选中底色 + 右侧对勾。
                            fill_round_rect(hdc, 12, y, w - 24, rh, RADIUS, COL_ACCENT);
                            fill_round_rect(
                                hdc,
                                13,
                                y + 1,
                                w - 26,
                                rh - 2,
                                (RADIUS - 1).max(1),
                                COL_SELECTED,
                            );
                        } else {
                            fill_round_rect(
                                hdc,
                                12,
                                y,
                                w - 24,
                                rh,
                                RADIUS,
                                if selected { COL_SELECTED } else { COL_ROW },
                            );
                        }
                        if vi < 9 {
                            fill_round_rect(hdc, 20, y + 4, 16, 14, RADIUS, COL_ACCENT_DIM);
                            let mut n_rc = RECT {
                                left: 20,
                                top: y + 4,
                                right: 36,
                                bottom: y + 18,
                            };
                            draw_text(
                                hdc,
                                &(vi + 1).to_string(),
                                &mut n_rc,
                                COL_ACCENT,
                                font_small,
                                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                            );
                        }
                        let chip = if item.pinned {
                            "短语"
                        } else {
                            item.kind.label()
                        };
                        let chip_color = if item.pinned {
                            COL_ACCENT
                        } else {
                            kind_color(item.kind)
                        };
                        fill_round_rect(hdc, 42, y + 8, 40, 20, RADIUS, COL_CHIP_BG);
                        let mut c_rc = RECT {
                            left: 42,
                            top: y + 8,
                            right: 82,
                            bottom: y + 28,
                        };
                        draw_text(
                            hdc,
                            chip,
                            &mut c_rc,
                            chip_color,
                            font_small,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                        let text_color = if selected || checked {
                            COL_TEXT
                        } else {
                            COL_TEXT_DIM
                        };
                        let text_right = if checked { w - 48 } else { w - 28 };
                        if matches!(item.kind, ClipKind::Image | ClipKind::Video) {
                            // 图片 / 视频加高行：左侧缩略图 / 视频封面，右侧名称 + 长宽 / 时长。
                            fill_round_rect(
                                hdc,
                                THUMB_X,
                                y + 8,
                                THUMB_W,
                                THUMB_H,
                                RADIUS,
                                COL_PANEL_2,
                            );
                            if let Some(path) = item.thumb_path(&st.root) {
                                if let Some(bmp) = cached_thumb(&path) {
                                    draw_hbitmap_fit(
                                        hdc,
                                        bmp,
                                        THUMB_X + 2,
                                        y + 10,
                                        THUMB_W - 4,
                                        THUMB_H - 4,
                                    );
                                }
                            }
                            let meta = item.media_info();
                            let name = if meta.file_name.is_empty() {
                                item.display_text()
                            } else {
                                meta.file_name.clone()
                            };
                            let tx = THUMB_X + THUMB_W + 10;
                            let mut n_rc = RECT {
                                left: tx,
                                top: y + 4,
                                right: text_right,
                                bottom: y + 36,
                            };
                            draw_text(
                                hdc,
                                &name,
                                &mut n_rc,
                                text_color,
                                font_list,
                                DT_LEFT
                                    | DT_VCENTER
                                    | DT_SINGLELINE
                                    | DT_NOPREFIX
                                    | DT_END_ELLIPSIS,
                            );
                            let detail = media_detail_text(&meta, item.kind == ClipKind::Video);
                            let mut d_rc = RECT {
                                left: tx,
                                top: y + 36,
                                right: text_right,
                                bottom: y + rh - 4,
                            };
                            draw_text(
                                hdc,
                                &detail,
                                &mut d_rc,
                                COL_MUTED,
                                font_small,
                                DT_LEFT
                                    | DT_VCENTER
                                    | DT_SINGLELINE
                                    | DT_NOPREFIX
                                    | DT_END_ELLIPSIS,
                            );
                        } else {
                            // 默认分组显示完整内容（短语带名称）；其他分组仅显示快捷短语名称。
                            let text = if in_default {
                                let name = item.name.trim();
                                if item.pinned && !name.is_empty() {
                                    format!("{name}：{}", item.display_text())
                                } else {
                                    item.display_text()
                                }
                            } else {
                                item.phrase_title()
                            };
                            let mut t_rc = RECT {
                                left: 90,
                                top: y,
                                right: text_right,
                                bottom: y + rh,
                            };
                            draw_text(
                                hdc,
                                &text,
                                &mut t_rc,
                                text_color,
                                font_list,
                                DT_LEFT
                                    | DT_VCENTER
                                    | DT_SINGLELINE
                                    | DT_NOPREFIX
                                    | DT_END_ELLIPSIS,
                            );
                        }
                        if checked {
                            let mut ck_rc = RECT {
                                left: w - 46,
                                top: y,
                                right: w - 26,
                                bottom: y + rh,
                            };
                            draw_text(
                                hdc,
                                "✓",
                                &mut ck_rc,
                                COL_ACCENT,
                                font_symbol,
                                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                            );
                        }
                    }
                    if let Some((track_x, track_y, track_h, thumb_y, thumb_h, _)) =
                        scrollbar_geometry(&st, h)
                    {
                        fill_round_rect(
                            hdc,
                            track_x,
                            track_y,
                            SCROLLBAR_TRACK_W,
                            track_h,
                            2,
                            COL_PANEL_2,
                        );
                        let thumb_color = if st.scroll_drag.is_some() {
                            COL_TEXT
                        } else {
                            COL_ACCENT
                        };
                        fill_round_rect(
                            hdc,
                            track_x,
                            thumb_y,
                            SCROLLBAR_TRACK_W,
                            thumb_h,
                            2,
                            thumb_color,
                        );
                    }
                }

                // 底部操作提示 / 操作结果提示（底部空白区域可拖动窗口）
                let selection_hint = if st.notice.is_none() && !st.selection.is_empty() {
                    Some(format!(
                        "已选择 {} 项 · Ctrl/Shift+点击 多选 · Delete 删除 · Esc 退出",
                        st.selection.len()
                    ))
                } else {
                    None
                };
                let (hint, hint_color) = match &st.notice {
                    Some(n) => (n.as_str(), COL_ACCENT),
                    None => match selection_hint.as_deref() {
                        Some(h) => (h, COL_ACCENT),
                        None => (
                            "↑/↓ 选择 · Enter 确认 · Tab 切换分组 · Ctrl+1-9 快选 · Esc 关闭",
                            COL_MUTED,
                        ),
                    },
                };
                let mut hint_rc = RECT {
                    left: 16,
                    top: h - 24,
                    right: w - 16,
                    bottom: h - 6,
                };
                draw_text(
                    hdc,
                    hint,
                    &mut hint_rc,
                    hint_color,
                    font_small,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                );

                // 自实现右键菜单（绘制在最上层，不使用系统弹出菜单）
                if let Some(menu) = &st.context_menu {
                    fill_round_rect(
                        hdc,
                        menu.x - 1,
                        menu.y - 1,
                        menu.w + 2,
                        menu.h + 2,
                        RADIUS + 1,
                        COL_BORDER,
                    );
                    fill_round_rect(hdc, menu.x, menu.y, menu.w, menu.h, RADIUS, COL_PANEL_2);
                    for (ix, entry) in menu.entries.iter().enumerate() {
                        let (ex, ey, ew, eh) = menu_entry_rect(menu, ix);
                        match entry {
                            ClipMenuEntry::Separator => {
                                let sy = ey + eh / 2;
                                fill_rect(hdc, ex + 8, sy, ew - 16, 1, COL_BORDER);
                            }
                            ClipMenuEntry::Item { label, action } => {
                                if menu.hover == Some(ix) {
                                    fill_round_rect(
                                        hdc,
                                        ex + 4,
                                        ey + 2,
                                        ew - 8,
                                        eh - 4,
                                        RADIUS,
                                        COL_SELECTED,
                                    );
                                }
                                let color = match action {
                                    ClipMenuAction::Delete | ClipMenuAction::DeleteMany(_) => {
                                        0x006E_6EEF
                                    }
                                    _ => COL_TEXT_DIM,
                                };
                                let mut rc = RECT {
                                    left: ex + 12,
                                    top: ey,
                                    right: ex + ew - 12,
                                    bottom: ey + eh,
                                };
                                draw_text(
                                    hdc,
                                    label,
                                    &mut rc,
                                    color,
                                    font_small,
                                    DT_LEFT
                                        | DT_VCENTER
                                        | DT_SINGLELINE
                                        | DT_NOPREFIX
                                        | DT_END_ELLIPSIS,
                                );
                            }
                        }
                    }
                }

                // 右下角缩放手柄：三条斜线，悬停或拖动时高亮。
                let grip_color = if st.resize.is_some() || st.resize_hover {
                    COL_ACCENT
                } else {
                    COL_MUTED
                };
                let gx = w - 4;
                let gy = h - 4;
                draw_line(hdc, gx - 12, gy, gx, gy - 12, 2, grip_color);
                draw_line(hdc, gx - 7, gy, gx, gy - 7, 2, grip_color);
                draw_line(hdc, gx - 2, gy, gx, gy - 2, 2, grip_color);
            });

            if use_mem {
                BitBlt(wdc, 0, 0, w, h, memdc, 0, 0, SRCCOPY);
                SelectObject(memdc, old_bmp);
                DeleteObject(bmp);
                DeleteDC(memdc);
            }
            EndPaint(hwnd, &ps);
        }
    }

    fn open_clipboard_retry(owner: HWND) -> bool {
        for _ in 0..12 {
            if unsafe { OpenClipboard(owner) } != 0 {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        false
    }

    fn is_video_ext(ext: &str) -> bool {
        matches!(
            ext,
            "mp4"
                | "avi"
                | "mkv"
                | "mov"
                | "wmv"
                | "webm"
                | "flv"
                | "m4v"
                | "ts"
                | "3gp"
                | "mpg"
                | "mpeg"
                | "rmvb"
                | "rm"
        )
    }

    fn is_image_ext(ext: &str) -> bool {
        matches!(
            ext,
            "png"
                | "jpg"
                | "jpeg"
                | "bmp"
                | "gif"
                | "webp"
                | "tif"
                | "tiff"
                | "ico"
                | "heic"
                | "heif"
                | "avif"
                | "svg"
        )
    }

    fn classify_path(path: &str) -> (ClipKind, String) {
        let p = Path::new(path);
        if p.is_dir() {
            return (ClipKind::Dir, path.to_string());
        }
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if is_video_ext(&ext) {
            (ClipKind::Video, path.to_string())
        } else if is_image_ext(&ext) {
            (ClipKind::Image, path.to_string())
        } else {
            (ClipKind::File, path.to_string())
        }
    }

    fn new_item(kind: ClipKind, text: String, image_path: String) -> ClipItem {
        ClipItem {
            id: next_local_id("cap"),
            kind,
            text,
            name: String::new(),
            image_path,
            pinned: false,
            created_at: now_ms(),
            ..Default::default()
        }
    }

    /// 读取 CF_HDROP 中的全部路径。
    fn drag_all_paths(hdrop: HDROP) -> Vec<String> {
        unsafe {
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, ptr::null_mut(), 0);
            if count == 0 {
                return Vec::new();
            }
            let mut out = Vec::with_capacity(count.min(256) as usize);
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, ptr::null_mut(), 0);
                if len == 0 {
                    continue;
                }
                let mut buf = vec![0u16; len as usize + 1];
                let got = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), buf.len() as u32);
                if got == 0 {
                    continue;
                }
                let path = String::from_utf16_lossy(&buf[..got as usize]);
                if !path.trim().is_empty() {
                    out.push(path);
                }
            }
            out
        }
    }

    fn compute_dib_len(dib: &[u8], header_size: usize) -> Option<usize> {
        if dib.len() < header_size || header_size < 40 {
            return None;
        }
        let width = i32::from_le_bytes(dib[4..8].try_into().ok()?) as i64;
        let height = i32::from_le_bytes(dib[8..12].try_into().ok()?) as i64;
        let bpp = u16::from_le_bytes(dib[14..16].try_into().ok()?) as usize;
        let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
        let size_image = u32::from_le_bytes(dib[20..24].try_into().ok()?) as usize;
        let palette = if bpp <= 8 { (1usize << bpp) * 4 } else { 0 };
        let image = if compression == 0 || size_image == 0 {
            let row = (((width.unsigned_abs() as usize) * bpp + 31) / 32) * 4;
            row.checked_mul(height.unsigned_abs() as usize)?
        } else {
            size_image
        };
        let total = header_size.checked_add(palette)?.checked_add(image)?;
        Some(total.min(dib.len()))
    }

    fn save_dib_item(root: &Path, dib: &[u8]) -> Option<ClipItem> {
        if dib.len() < 40 {
            return None;
        }
        let header_size = u32::from_le_bytes(dib[0..4].try_into().ok()?) as usize;
        if header_size < 40 || header_size > dib.len() {
            return None;
        }
        let width = i32::from_le_bytes(dib[4..8].try_into().ok()?);
        let height = i32::from_le_bytes(dib[8..12].try_into().ok()?);
        let dib_len = compute_dib_len(dib, header_size)?;
        if dib_len == 0 {
            return None;
        }
        let name = format!("{}.bmp", next_local_id("img"));
        let rel = format!("{DEFAULT_GROUP_ID}/images/{name}");
        let path = root.join(&rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).ok()?;
        }
        let file_len = 14 + dib_len;
        let mut file = Vec::with_capacity(file_len);
        file.extend_from_slice(b"BM");
        file.extend_from_slice(&(file_len as u32).to_le_bytes());
        file.extend_from_slice(&[0u8; 4]);
        file.extend_from_slice(&((14 + header_size) as u32).to_le_bytes());
        file.extend_from_slice(&dib[..dib_len]);
        std::fs::write(&path, &file).ok()?;
        let w = width.unsigned_abs();
        let h = height.unsigned_abs();
        let text = if w != 0 || h != 0 {
            format!("图片 {w}×{h}")
        } else {
            "图片".to_string()
        };
        let mut item = new_item(ClipKind::Image, text, rel.clone());
        item.media = Some(ClipMediaMeta {
            file_name: name,
            width: w,
            height: h,
            duration_secs: 0,
        });
        Some(item)
    }

    /// 按路径列表的整体类型生成条目：全部为目录记为目录；含视频记为视频；含图片记为图片；
    /// 其余记为文件。同时采集图片 / 视频的名称、长宽与时长元数据。
    fn item_from_paths(paths: Vec<String>) -> Option<ClipItem> {
        let first = paths.first()?.clone();
        let kinds: Vec<ClipKind> = paths.iter().map(|p| classify_path(p).0).collect();
        let kind = if kinds.iter().all(|&k| k == ClipKind::Dir) {
            ClipKind::Dir
        } else if kinds.contains(&ClipKind::Video) {
            ClipKind::Video
        } else if kinds.contains(&ClipKind::Image) {
            ClipKind::Image
        } else {
            ClipKind::File
        };
        let mut item = new_item(kind, first.clone(), String::new());
        item.paths = paths.clone();
        if matches!(kind, ClipKind::Image | ClipKind::Video) {
            // 取第一个匹配类型的路径作为预览与元数据来源。
            let media_path = paths
                .iter()
                .zip(kinds.iter())
                .find(|&(_, &k)| k == kind)
                .map(|(p, _)| PathBuf::from(p));
            if let Some(p) = media_path {
                item.media = read_media_meta(&p, kind == ClipKind::Video).or_else(|| {
                    Some(ClipMediaMeta {
                        file_name: p
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("")
                            .to_string(),
                        ..Default::default()
                    })
                });
            }
        }
        Some(item)
    }

    /// 读取当前剪贴板内容为一条记录（调用方需已打开剪贴板）。
    unsafe fn read_clipboard_item(root: &Path) -> Option<ClipItem> {
        unsafe {
            // 1. 文件 / 目录列表（资源管理器复制）
            if IsClipboardFormatAvailable(CF_FMT_HDROP) != 0 {
                let h = GetClipboardData(CF_FMT_HDROP);
                if !h.is_null() {
                    let paths = drag_all_paths(h as HDROP);
                    if let Some(item) = item_from_paths(paths) {
                        return Some(item);
                    }
                }
            }
            // 2. 位图（截图 / 复制图片）
            if IsClipboardFormatAvailable(CF_FMT_DIB) != 0 {
                let h = GetClipboardData(CF_FMT_DIB);
                if !h.is_null() {
                    let p = GlobalLock(h);
                    if !p.is_null() {
                        let size = GlobalSize(h);
                        if size > 0 {
                            let dib = std::slice::from_raw_parts(p as *const u8, size).to_vec();
                            GlobalUnlock(h);
                            if let Some(item) = save_dib_item(root, &dib) {
                                return Some(item);
                            }
                        } else {
                            GlobalUnlock(h);
                        }
                    }
                }
            }
            // 3. Unicode 文本
            if IsClipboardFormatAvailable(CF_FMT_UNICODE) != 0 {
                let h = GetClipboardData(CF_FMT_UNICODE);
                if !h.is_null() {
                    let p = GlobalLock(h);
                    if !p.is_null() {
                        let size = GlobalSize(h);
                        let u16_len = size / 2;
                        let slice = std::slice::from_raw_parts(p as *const u16, u16_len);
                        let end = slice.iter().position(|&c| c == 0).unwrap_or(u16_len);
                        let text = String::from_utf16_lossy(&slice[..end]);
                        GlobalUnlock(h);
                        if !text.trim().is_empty() {
                            let trimmed = text.trim();
                            if !trimmed.contains(['\n', '\r']) && Path::new(trimmed).exists() {
                                let (kind, path_text) = classify_path(trimmed);
                                if kind != ClipKind::File {
                                    return item_from_paths(vec![path_text]);
                                }
                            }
                            return Some(new_item(ClipKind::Text, text, String::new()));
                        }
                    }
                }
            }
            None
        }
    }

    unsafe fn set_unicode_unlocked(text: &str) {
        unsafe {
            let w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = w.len() * 2;
            let h = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if h.is_null() {
                return;
            }
            let p = GlobalLock(h);
            if p.is_null() {
                GlobalFree(h);
                return;
            }
            ptr::copy_nonoverlapping(w.as_ptr() as *const u8, p as *mut u8, bytes);
            GlobalUnlock(h);
            if SetClipboardData(CF_FMT_UNICODE, h).is_null() {
                GlobalFree(h);
            }
        }
    }

    unsafe fn set_dib_unlocked(dib: &[u8]) {
        unsafe {
            if dib.is_empty() {
                return;
            }
            let h = GlobalAlloc(GMEM_MOVEABLE, dib.len());
            if h.is_null() {
                return;
            }
            let p = GlobalLock(h);
            if p.is_null() {
                GlobalFree(h);
                return;
            }
            ptr::copy_nonoverlapping(dib.as_ptr(), p as *mut u8, dib.len());
            GlobalUnlock(h);
            if SetClipboardData(CF_FMT_DIB, h).is_null() {
                GlobalFree(h);
            }
        }
    }

    /// 以 CF_HDROP 写入单个路径（同时供资源管理器等粘贴文件/目录）。
    unsafe fn set_hdrop_unlocked(path: &str) {
        unsafe {
            let w: Vec<u16> = path.encode_utf16().collect();
            let header = 20usize;
            let bytes = header + (w.len() + 2) * 2;
            let h = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if h.is_null() {
                return;
            }
            let p = GlobalLock(h);
            if p.is_null() {
                GlobalFree(h);
                return;
            }
            let base = p as *mut u8;
            ptr::write_bytes(base, 0, bytes);
            // DROPFILES { pFiles: u32, pt: POINT, fNC: i32, fWide: i32 }
            let mut off = 0usize;
            ptr::copy_nonoverlapping((header as u32).to_le_bytes().as_ptr(), base, 4);
            off += 4;
            // pt.x, pt.y, fNC 保持 0
            off += 12;
            ptr::copy_nonoverlapping(1i32.to_le_bytes().as_ptr(), base.add(off), 4);
            off += 4;
            ptr::copy_nonoverlapping(w.as_ptr() as *const u8, base.add(off), w.len() * 2);
            GlobalUnlock(h);
            if SetClipboardData(CF_FMT_HDROP, h).is_null() {
                GlobalFree(h);
            }
        }
    }

    fn copy_item_to_clipboard(hwnd: HWND, root: &Path, item: &ClipItem) {
        unsafe {
            if !open_clipboard_retry(hwnd) {
                return;
            }
            EmptyClipboard();
            match item.kind {
                ClipKind::Text => set_unicode_unlocked(&item.text),
                ClipKind::Image => {
                    // 来自文件的图片条目保留原路径粘贴（同时提供文本与文件拖放格式）。
                    let src = Path::new(&item.text);
                    if src.is_file() {
                        set_hdrop_unlocked(&item.text);
                        set_unicode_unlocked(&item.text);
                    } else if let Some(path) = image_full_path(root, item) {
                        if let Ok(bytes) = std::fs::read(&path) {
                            if bytes.len() > 14 && &bytes[0..2] == b"BM" {
                                set_dib_unlocked(&bytes[14..]);
                            }
                        }
                    }
                }
                ClipKind::Video | ClipKind::Dir | ClipKind::File => {
                    set_hdrop_unlocked(&item.text);
                    set_unicode_unlocked(&item.text);
                }
            }
            CloseClipboard();
            let seq = GetClipboardSequenceNumber();
            STATE.with(|c| {
                c.borrow_mut().skip_seq = Some(seq);
            });
        }
    }

    /// 仅写入 Unicode 纯文本（用于文本输入框内粘贴图片 / 视频 / 目录的路径）。
    fn copy_text_to_clipboard(hwnd: HWND, text: &str) {
        unsafe {
            if !open_clipboard_retry(hwnd) {
                return;
            }
            EmptyClipboard();
            set_unicode_unlocked(text);
            CloseClipboard();
            let seq = GetClipboardSequenceNumber();
            STATE.with(|c| {
                c.borrow_mut().skip_seq = Some(seq);
            });
        }
    }

    /// 图片 / 视频 / 目录条目可粘贴的路径文本；其他类型返回 None 按系统默认处理。
    fn path_text_for_item(root: &Path, item: &ClipItem) -> Option<String> {
        match item.kind {
            ClipKind::Image => {
                image_full_path(root, item).map(|p| p.to_string_lossy().into_owned())
            }
            ClipKind::Video | ClipKind::Dir => {
                let p = item.text.trim();
                (!p.is_empty()).then(|| p.to_string())
            }
            _ => None,
        }
    }

    /// 前台窗口是否处于纯文本输入状态（存在输入光标或为常见编辑控件）。
    fn target_is_text_input(hwnd: HWND) -> bool {
        if hwnd.is_null() {
            return false;
        }
        unsafe {
            let tid = GetWindowThreadProcessId(hwnd, ptr::null_mut());
            if tid != 0 {
                let mut gti: GUITHREADINFO = std::mem::zeroed();
                gti.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
                if GetGUIThreadInfo(tid, &mut gti) != 0 && !gti.hwndCaret.is_null() {
                    return true;
                }
            }
            let mut buf = [0u16; 64];
            let n = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if n <= 0 {
                return false;
            }
            let cls = String::from_utf16_lossy(&buf[..n as usize]);
            matches!(
                cls.as_str(),
                "Edit" | "RichEdit" | "RichEdit20A" | "RichEdit20W" | "RichEdit50W" | "Scintilla"
            )
        }
    }

    fn hide_panel(hwnd: HWND) {
        STATE.with(|c| {
            let mut st = c.borrow_mut();
            st.visible = false;
            st.items.clear();
            st.view.clear();
            st.query.clear();
            st.selected = 0;
            st.scroll = 0;
            st.drag = None;
            st.scroll_drag = None;
            st.resize = None;
            st.resize_hover = false;
            st.modal_open = false;
            st.notice = None;
            st.context_menu = None;
            st.hover = None;
            st.tracking_leave = false;
            clear_selection(&mut st);
        });
        unsafe {
            KillTimer(hwnd, TIMER_HOVER);
            hide_tooltip();
            ShowWindow(hwnd, SW_HIDE);
        }
    }

    /// 将输入法组合串 / 候选窗定位到面板顶部搜索框位置，避免候选框出现在屏幕左上角。
    fn place_ime_window(hwnd: HWND) {
        // 防止 ImmSetCompositionWindow / ImmSetCandidateWindow 同步回调 WM_IME_* 后递归重入。
        if IME_PLACING.with(|f| f.get()) {
            return;
        }
        IME_PLACING.with(|f| f.set(true));
        place_ime_window_inner(hwnd);
        IME_PLACING.with(|f| f.set(false));
    }

    fn place_ime_window_inner(hwnd: HWND) {
        unsafe {
            let himc = ImmGetContext(hwnd);
            if himc.is_null() {
                return;
            }
            let area = RECT {
                left: 12,
                top: SEARCH_Y,
                right: panel_w() - 12,
                bottom: SEARCH_Y + SEARCH_H,
            };
            let pos = POINT {
                x: 24,
                y: SEARCH_Y + 6,
            };
            let cf = COMPOSITIONFORM {
                dwStyle: CFS_RECT,
                ptCurrentPos: pos,
                rcArea: area,
            };
            ImmSetCompositionWindow(himc, &cf);
            let cand = CANDIDATEFORM {
                dwIndex: 0,
                dwStyle: CFS_EXCLUDE,
                ptCurrentPos: POINT {
                    x: 24,
                    y: SEARCH_Y + SEARCH_H,
                },
                rcArea: area,
            };
            ImmSetCandidateWindow(himc, &cand);
            ImmReleaseContext(hwnd, himc);
        }
    }

    unsafe fn position_panel(hwnd: HWND, fg: HWND) {
        unsafe {
            let mut anchor: POINT = std::mem::zeroed();
            let mut found = false;
            // 优先使用目标窗口的插入光标位置（rcCaret 为窗口客户区坐标，需换算到屏幕坐标）。
            if !fg.is_null() {
                let tid = GetWindowThreadProcessId(fg, ptr::null_mut());
                if tid != 0 {
                    let mut gti: GUITHREADINFO = std::mem::zeroed();
                    gti.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
                    if GetGUIThreadInfo(tid, &mut gti) != 0 && !gti.hwndCaret.is_null() {
                        let mut pt = POINT {
                            x: gti.rcCaret.left,
                            y: gti.rcCaret.bottom,
                        };
                        if ClientToScreen(gti.hwndCaret, &mut pt) != 0 {
                            anchor = pt;
                            found = true;
                        }
                    }
                }
            }
            if !found && GetCursorPos(&mut anchor) == 0 {
                anchor.x = 960;
                anchor.y = 540;
            }
            // 以输入位置所在显示器的可用工作区为边界（兼容多显示器与任务栏）。
            let monitor = MonitorFromPoint(anchor, MONITOR_DEFAULTTONEAREST);
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            let (left, top, right, bottom) =
                if !monitor.is_null() && GetMonitorInfoW(monitor, &mut mi) != 0 {
                    (
                        mi.rcWork.left,
                        mi.rcWork.top,
                        mi.rcWork.right,
                        mi.rcWork.bottom,
                    )
                } else {
                    let mut wa: RECT = std::mem::zeroed();
                    let ok = SystemParametersInfoW(
                        SPI_GETWORKAREA,
                        0,
                        &mut wa as *mut RECT as *mut c_void,
                        0,
                    );
                    if ok != 0 {
                        (wa.left, wa.top, wa.right, wa.bottom)
                    } else {
                        (0, 0, 1920, 1080)
                    }
                };
            let margin = 8;
            let gap = 10;
            // 从输入位置上方弹出时额外多留一段距离（给输入法候选窗 / 多行输入框留出空间），
            // 避免面板下沿盖住正在输入的位置。
            let gap_up = gap + 28;
            // 使用记忆的面板尺寸；若当前显示器工作区小于记忆尺寸则按工作区收窄显示。
            let (raw_w, raw_h) = panel_size();
            let pw = raw_w.min((right - left - margin * 2).max(crate::settings::PANEL_W_MIN));
            let ph = raw_h.min((bottom - top - margin * 2).max(crate::settings::PANEL_H_MIN));
            if pw != raw_w || ph != raw_h {
                set_panel_size(pw, ph);
            }
            // 根据输入位置到屏幕上下边的距离：下方空间足够则显示在输入位置下方，否则显示在上方。
            let space_below = bottom - anchor.y;
            let space_above = anchor.y - top;
            let needed_below = ph + gap + margin;
            let needed_above = ph + gap_up + margin;
            let y = if space_below >= needed_below {
                anchor.y + gap
            } else if space_above >= needed_above {
                anchor.y - ph - gap_up
            } else if space_below >= space_above {
                anchor.y + gap
            } else {
                anchor.y - ph - gap_up
            };
            let y = y.clamp(top + margin, (bottom - ph - margin).max(top + margin));
            // 水平方向按输入位置到左右边的距离选择展开方向，并夹取在工作区内。
            let dist_right = right - anchor.x;
            let x = if dist_right >= pw + margin {
                anchor.x
            } else if anchor.x - left >= pw + margin {
                anchor.x - pw
            } else {
                (right - pw - margin).max(left + margin)
            };
            let x = x.clamp(left + margin, (right - pw - margin).max(left + margin));
            set_panel_surface(hwnd, pw, ph);
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                x,
                y,
                pw,
                ph,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    fn show_panel(hwnd: HWND) {
        unsafe {
            let prev = GetForegroundWindow();
            let prev_text_input = prev != hwnd && target_is_text_input(prev);
            STATE.with(|c| {
                let mut st = c.borrow_mut();
                if !prev.is_null() && prev != hwnd {
                    st.prev_fg = prev;
                }
                st.prev_text_input = prev_text_input;
                let root = st.root.clone();
                st.visible = true;
                st.query.clear();
                st.selected = 0;
                st.scroll = 0;
                st.notice = None;
                st.drag = None;
                st.scroll_drag = None;
                st.resize = None;
                st.resize_hover = false;
                st.context_menu = None;
                st.hover = None;
                st.tracking_leave = false;
                clear_selection(&mut st);
                reload_state(&mut st, &root);
            });
            KillTimer(hwnd, TIMER_HOVER);
            hide_tooltip();
            position_panel(hwnd, prev);
            // 面板即将成为前台窗口：Windows 在自有窗口位于前台且本进程注册了键盘 Raw Input 时
            // 会跳过本进程的低级键盘钩子，导致面板显示后 Win+V 等拦截失效。抢前台前先撤销键盘
            // Raw Input（前台离开后由后台监视线程恢复）。
            wanx_keymap::set_keyboard_raw_input_enabled(false);
            ShowWindow(hwnd, SW_SHOW);
            let fg = if prev.is_null() { hwnd } else { prev };
            let fg_tid = if fg.is_null() || fg == hwnd {
                0
            } else {
                GetWindowThreadProcessId(fg, ptr::null_mut())
            };
            let cur = GetCurrentThreadId();
            let attached = fg_tid != 0 && fg_tid != cur && AttachThreadInput(cur, fg_tid, 1) != 0;
            SetForegroundWindow(hwnd);
            SetFocus(hwnd);
            if attached {
                AttachThreadInput(cur, fg_tid, 0);
            }
            place_ime_window(hwnd);
            InvalidateRect(hwnd, ptr::null(), 1);
        }
    }

    fn toggle_panel(hwnd: HWND) {
        let visible = STATE.with(|c| c.borrow().visible);
        if visible {
            hide_panel(hwnd);
        } else {
            show_panel(hwnd);
        }
    }

    fn on_clipboard_update(hwnd: HWND) {
        if wanx_core::clipboard_capture_suppressed() {
            return;
        }
        let (skip, visible, root) = STATE.with(|c| {
            let st = c.borrow();
            (st.skip_seq, st.visible, st.root.clone())
        });
        let seq = unsafe { GetClipboardSequenceNumber() };
        if skip == Some(seq) {
            return;
        }
        if !open_clipboard_retry(hwnd) {
            return;
        }
        let item = unsafe { read_clipboard_item(&root) };
        unsafe {
            CloseClipboard();
        }
        let Some(item) = item else {
            return;
        };
        match push_capture(&root, item) {
            Ok(true) => {
                if visible {
                    STATE.with(|c| {
                        let mut st = c.borrow_mut();
                        reload_state(&mut st, &root);
                    });
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 1);
                    }
                }
            }
            Ok(false) => {}
            Err(e) => eprintln!("[WanxTools] 保存剪贴板记录失败：{e}"),
        }
    }

    unsafe fn send_key(vk: u16, up: bool) {
        unsafe {
            let mut input: INPUT = std::mem::zeroed();
            input.r#type = INPUT_KEYBOARD;
            input.Anonymous.ki = KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            };
            SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
        }
    }

    /// 恢复前台到弹出面板前的窗口并注入 Ctrl+V，把选中的剪贴板内容回填到原输入位置。
    unsafe fn restore_and_paste(prev: HWND) {
        unsafe {
            if prev.is_null() || IsWindow(prev) == 0 {
                return;
            }
            let cur = GetCurrentThreadId();
            let fg = GetForegroundWindow();
            let fg_tid = if fg.is_null() {
                0
            } else {
                GetWindowThreadProcessId(fg, ptr::null_mut())
            };
            let prev_tid = GetWindowThreadProcessId(prev, ptr::null_mut());
            let a_fg = fg_tid != 0 && fg_tid != cur && AttachThreadInput(cur, fg_tid, 1) != 0;
            let a_prev = prev_tid != 0
                && prev_tid != cur
                && prev_tid != fg_tid
                && AttachThreadInput(cur, prev_tid, 1) != 0;
            // 目标窗口若有子焦点控件（如翻译面板的输入框），恢复焦点时应直接交还给该子控件，
            // 否则仅聚焦顶层窗口会导致注入的 Ctrl+V 落到父窗口而被吞掉。
            let mut focus_target = prev;
            if prev_tid != 0 {
                let mut gti: GUITHREADINFO = std::mem::zeroed();
                gti.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
                if GetGUIThreadInfo(prev_tid, &mut gti) != 0 && !gti.hwndFocus.is_null() {
                    let focus_tid = GetWindowThreadProcessId(gti.hwndFocus, ptr::null_mut());
                    if focus_tid == prev_tid {
                        focus_target = gti.hwndFocus;
                    }
                }
            }
            SetForegroundWindow(prev);
            SetFocus(focus_target);
            if a_prev {
                AttachThreadInput(cur, prev_tid, 0);
            }
            if a_fg {
                AttachThreadInput(cur, fg_tid, 0);
            }
            // 在独立线程中延迟注入粘贴按键：等待目标窗口重新获得焦点后再发送，
            // 同时避免在面板消息线程内同步 SendInput 造成钩子重入或阻塞。
            let _ = std::thread::Builder::new()
                .name("wanx-clipboard-paste".into())
                .spawn(|| {
                    // 等待目标窗口重新获得焦点后再注入粘贴，避免按键落到错误窗口。
                    std::thread::sleep(std::time::Duration::from_millis(30));
                    unsafe {
                        send_key(0x11, false); // Ctrl down
                        send_key(VK_V as u16, false);
                        send_key(VK_V as u16, true);
                        send_key(0x11, true); // Ctrl up
                    }
                });
        }
    }

    fn copy_view_pos_and_hide(hwnd: HWND, pos: usize) {
        let (item, root, prev, text_input) = STATE.with(|c| {
            let st = c.borrow();
            (
                st.view.get(pos).and_then(|&i| st.items.get(i)).cloned(),
                st.root.clone(),
                st.prev_fg,
                st.prev_text_input,
            )
        });
        if let Some(item) = item {
            // 纯文本输入状态粘贴图片 / 视频 / 目录：改为粘贴路径文本。
            if text_input {
                if let Some(path) = path_text_for_item(&root, &item) {
                    copy_text_to_clipboard(hwnd, &path);
                    hide_panel(hwnd);
                    unsafe {
                        restore_and_paste(prev);
                    }
                    return;
                }
            }
            copy_item_to_clipboard(hwnd, &root, &item);
            hide_panel(hwnd);
            unsafe {
                restore_and_paste(prev);
            }
        }
    }

    fn pick_directory(owner: HWND, title: &str) -> Option<String> {
        unsafe {
            let hr = CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32);
            let owned = hr == 0;
            let t = wide(title);
            let mut display = vec![0u16; 260];
            let bi = BROWSEINFOW {
                hwndOwner: owner,
                pidlRoot: ptr::null_mut(),
                pszDisplayName: display.as_mut_ptr(),
                lpszTitle: t.as_ptr(),
                ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
                lpfn: None,
                lParam: 0,
                iImage: 0,
            };
            let pidl = SHBrowseForFolderW(&bi);
            let mut out = None;
            if !pidl.is_null() {
                let mut path = vec![0u16; 1024];
                if SHGetPathFromIDListW(pidl, path.as_mut_ptr()) != 0 {
                    let end = path.iter().position(|&c| c == 0).unwrap_or(path.len());
                    let s = String::from_utf16_lossy(&path[..end]);
                    if !s.is_empty() {
                        out = Some(s);
                    }
                }
                CoTaskMemFree(pidl as *const c_void);
            }
            if owned {
                CoUninitialize();
            }
            out
        }
    }

    /// 删除选择模式中的全部选中项；未进入选择模式时删除当前高亮条目。
    /// 仅默认分组「剪切板」支持，其他分组内容不执行删除。
    fn delete_current_or_selected(hwnd: HWND) {
        let data = STATE.with(|c| {
            let st = c.borrow();
            if !is_default_active(&st) {
                return None;
            }
            let ids: Vec<String> = if !st.selection.is_empty() {
                st.selection.clone()
            } else if let Some(&ix) = st.view.get(st.selected) {
                st.items
                    .get(ix)
                    .map(|it| vec![it.id.clone()])
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            if ids.is_empty() {
                None
            } else {
                Some((st.root.clone(), ids))
            }
        });
        let Some((root, ids)) = data else {
            return;
        };
        let result = store::remove_items(&root, DEFAULT_GROUP_ID, &ids);
        let notice = match result {
            Ok(n) if n > 1 => format!("已删除选中的 {n} 条记录"),
            Ok(1) => "已删除该条记录".to_string(),
            Ok(_) => "没有可删除的记录".to_string(),
            Err(e) => format!("删除失败：{e}"),
        };
        STATE.with(|c| {
            let mut st = c.borrow_mut();
            st.notice = Some(notice);
            st.context_menu = None;
            clear_selection(&mut st);
            reload_state(&mut st, &root);
        });
        unsafe {
            InvalidateRect(hwnd, ptr::null(), 1);
        }
    }

    fn on_key_down(hwnd: HWND, vk: u32) {
        // 右键菜单打开时优先处理：Esc 关闭，其余按键不触发列表操作。
        let menu_open = STATE.with(|c| {
            let mut st = c.borrow_mut();
            if st.context_menu.is_some() {
                if vk == VK_ESCAPE {
                    st.context_menu = None;
                    true
                } else {
                    true
                }
            } else {
                false
            }
        });
        if menu_open {
            unsafe {
                InvalidateRect(hwnd, ptr::null(), 1);
            }
            return;
        }
        let ctrl = unsafe { GetAsyncKeyState(VK_CONTROL) } < 0;
        let shift = unsafe { GetAsyncKeyState(VK_SHIFT) } < 0;
        match vk {
            VK_ESCAPE => {
                // 选择模式下 Esc 先退出选择模式，再按一次才关闭面板。
                let cleared = STATE.with(|c| {
                    let mut st = c.borrow_mut();
                    if !st.selection.is_empty() || st.select_anchor.is_some() {
                        clear_selection(&mut st);
                        true
                    } else {
                        false
                    }
                });
                if cleared {
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 1);
                    }
                } else {
                    hide_panel(hwnd);
                }
            }
            VK_DELETE => {
                delete_current_or_selected(hwnd);
            }
            VK_TAB => {
                let root = STATE.with(|c| c.borrow().root.clone());
                STATE.with(|c| {
                    let mut st = c.borrow_mut();
                    if st.groups.is_empty() {
                        return;
                    }
                    let n = st.groups.len();
                    st.active = if shift {
                        (st.active + n - 1) % n
                    } else {
                        (st.active + 1) % n
                    };
                    st.query.clear();
                    load_active(&mut st, &root);
                });
                unsafe {
                    InvalidateRect(hwnd, ptr::null(), 1);
                }
            }
            VK_UP => {
                let changed = STATE.with(|c| {
                    let mut st = c.borrow_mut();
                    if st.view.is_empty() {
                        return false;
                    }
                    st.notice = None;
                    if st.selected > 0 {
                        st.selected -= 1;
                    }
                    ensure_selected_visible(&mut st);
                    true
                });
                if changed {
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 1);
                    }
                }
            }
            VK_DOWN => {
                let changed = STATE.with(|c| {
                    let mut st = c.borrow_mut();
                    if st.view.is_empty() {
                        return false;
                    }
                    st.notice = None;
                    if st.selected + 1 < st.view.len() {
                        st.selected += 1;
                    }
                    ensure_selected_visible(&mut st);
                    true
                });
                if changed {
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 1);
                    }
                }
            }
            VK_RETURN => {
                let pos = STATE.with(|c| c.borrow().selected);
                copy_view_pos_and_hide(hwnd, pos);
            }
            VK_BACK => {
                let changed = STATE.with(|c| {
                    let mut st = c.borrow_mut();
                    if st.query.pop().is_some() {
                        st.selected = 0;
                        st.scroll = 0;
                        rebuild_view(&mut st);
                        true
                    } else {
                        false
                    }
                });
                if changed {
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 1);
                    }
                }
            }
            0x31..=0x39 if ctrl => {
                let pos = (vk - 0x31) as usize;
                let valid = STATE.with(|c| {
                    let st = c.borrow();
                    pos < st.view.len()
                });
                if valid {
                    copy_view_pos_and_hide(hwnd, pos);
                }
            }
            _ => {}
        }
    }

    fn on_char(hwnd: HWND, ch: u32) {
        if ch < 0x20 || ch == 0x7F {
            return;
        }
        let ctrl = unsafe { GetAsyncKeyState(VK_CONTROL) } < 0;
        let alt = unsafe { GetAsyncKeyState(VK_MENU) } < 0;
        if ctrl || alt {
            return;
        }
        let Some(c) = char::from_u32(ch) else {
            return;
        };
        let changed = STATE.with(|cell| {
            let mut st = cell.borrow_mut();
            if st.query.chars().count() >= MAX_QUERY_CHARS {
                return false;
            }
            st.query.push(c);
            st.selected = 0;
            st.scroll = 0;
            st.notice = None;
            rebuild_view(&mut st);
            true
        });
        if changed {
            unsafe {
                InvalidateRect(hwnd, ptr::null(), 1);
            }
        }
    }

    fn on_wheel(hwnd: HWND, delta: i32) {
        if delta == 0 {
            return;
        }
        let changed = STATE.with(|cell| {
            let mut st = cell.borrow_mut();
            let rows = list_rows(&st);
            if st.view.len() <= rows {
                return false;
            }
            let max_scroll = (st.view.len() - rows) as i32;
            let step = if delta > 0 { -1 } else { 1 };
            let next = (st.scroll as i32 + step).clamp(0, max_scroll) as usize;
            if next != st.scroll {
                st.scroll = next;
                true
            } else {
                false
            }
        });
        if changed {
            unsafe {
                InvalidateRect(hwnd, ptr::null(), 1);
            }
        }
    }

    /// 判断坐标是否命中面板内的交互控件（分组标签栏空白处等非控件区域可拖动窗口）。
    fn hit_control(x: i32, y: i32) -> bool {
        if in_scrollbar(x, y) {
            return true;
        }
        if y >= TAB_Y && y <= TAB_Y + TAB_H {
            let set_x = settings_button_x();
            if x >= set_x && x <= set_x + SET_W {
                return true;
            }
            return STATE.with(|c| {
                let st = c.borrow();
                let tabs = visible_tabs(&st.groups);
                tabs.iter().any(|&(tx, tw)| x >= tx && x <= tx + tw)
            });
        }
        let (w, _) = panel_size();
        if y >= SEARCH_Y && y <= SEARCH_Y + SEARCH_H && x >= 12 && x <= w - 12 {
            return true;
        }
        STATE.with(|c| row_hit(&c.borrow(), x, y).is_some())
    }

    fn on_click(hwnd: HWND, x: i32, y: i32) {
        hide_tooltip();
        kill_hover_timer(hwnd);
        STATE.with(|c| {
            c.borrow_mut().hover = None;
        });
        // 顶部选项卡与设置按钮
        if y >= TAB_Y && y <= TAB_Y + TAB_H {
            let set_x = settings_button_x();
            if x >= set_x && x <= set_x + SET_W {
                hide_panel(hwnd);
                OPEN_SETTINGS.store(true, Ordering::Release);
                return;
            }
            let tabs = STATE.with(|c| {
                let st = c.borrow();
                visible_tabs(&st.groups)
            });
            for (i, &(tx, tw)) in tabs.iter().enumerate() {
                if x < tx || x > tx + tw {
                    continue;
                }
                STATE.with(|c| {
                    let mut st = c.borrow_mut();
                    clear_selection(&mut st);
                    if st.active != i {
                        let root = st.root.clone();
                        st.active = i;
                        st.query.clear();
                        st.notice = None;
                        st.context_menu = None;
                        load_active(&mut st, &root);
                    }
                });
                unsafe {
                    InvalidateRect(hwnd, ptr::null(), 1);
                }
                return;
            }
            return;
        }
        // 列表行点击：默认分组下 Ctrl / Shift + 左键进入选择模式；普通点击确认复制并隐藏面板。
        let (ctrl, shift) = unsafe {
            (
                GetAsyncKeyState(VK_CONTROL) < 0,
                GetAsyncKeyState(VK_SHIFT) < 0,
            )
        };
        // Some(Some(pos))：复制该条并隐藏；Some(None)：仅刷新选择状态。
        let outcome: Option<Option<usize>> = STATE.with(|c| {
            let mut st = c.borrow_mut();
            let pos = row_hit(&st, x, y)?;
            // 仅 Ctrl / Shift 点击进入多选；不按修饰键的普通左键点击始终为选中并粘贴，
            // 同时退出多选模式（隐藏面板时会清空已选集合）。
            let selection_mode = is_default_active(&st) && (ctrl || shift);
            if !selection_mode {
                return Some(Some(pos));
            }
            let item_ix = *st.view.get(pos)?;
            let item_id = st.items.get(item_ix)?.id.clone();
            let prev_selected = st.selected;
            st.notice = None;
            if shift {
                let anchor = st
                    .select_anchor
                    .unwrap_or(prev_selected)
                    .min(st.view.len().saturating_sub(1));
                let lo = anchor.min(pos);
                let hi = anchor.max(pos);
                let mut ids: Vec<String> = Vec::new();
                for vi in lo..=hi {
                    if let Some(&ix) = st.view.get(vi) {
                        if let Some(it) = st.items.get(ix) {
                            if !ids.contains(&it.id) {
                                ids.push(it.id.clone());
                            }
                        }
                    }
                }
                st.selection = ids;
                st.select_anchor = Some(anchor);
            } else {
                // Ctrl 点击：在已选集合中增减当前条目。
                if let Some(p) = st.selection.iter().position(|id| id == &item_id) {
                    st.selection.remove(p);
                } else {
                    st.selection.push(item_id);
                }
                st.select_anchor = Some(pos);
                if st.selection.is_empty() {
                    st.select_anchor = None;
                }
            }
            st.selected = pos;
            Some(None)
        });
        match outcome {
            Some(Some(pos)) => copy_view_pos_and_hide(hwnd, pos),
            Some(None) => unsafe {
                InvalidateRect(hwnd, ptr::null(), 1);
            },
            None => {}
        }
    }

    /// 仅默认分组（「剪切板」）的列表项支持右键菜单：删除 / 添加到分组[xxx] / 导出。
    fn on_right_click(hwnd: HWND, x: i32, y: i32) {
        hide_tooltip();
        kill_hover_timer(hwnd);
        STATE.with(|c| {
            c.borrow_mut().hover = None;
        });
        let info = STATE.with(|c| {
            let st = c.borrow();
            if !is_default_active(&st) {
                return None;
            }
            let pos = row_hit(&st, x, y)?;
            let item = st.items.get(st.view[pos])?.clone();
            let others: Vec<ClipGroup> = st
                .groups
                .iter()
                .filter(|g| g.id != DEFAULT_GROUP_ID)
                .cloned()
                .collect();
            let in_selection =
                !st.selection.is_empty() && st.selection.iter().any(|id| id == &item.id);
            Some((pos, item, others, in_selection, st.selection.clone()))
        });
        let Some((pos, item, others, in_selection, selection_ids)) = info else {
            STATE.with(|c| c.borrow_mut().context_menu = None);
            unsafe {
                InvalidateRect(hwnd, ptr::null(), 1);
            }
            return;
        };
        if !in_selection {
            // 右键未选中的条目：退出选择模式，显示普通单项菜单。
            STATE.with(|c| {
                let mut st = c.borrow_mut();
                clear_selection(&mut st);
            });
        }
        let mut entries = Vec::new();
        if in_selection {
            let label = if selection_ids.len() > 1 {
                format!("删除选中的 {} 项", selection_ids.len())
            } else {
                "删除".to_string()
            };
            entries.push(ClipMenuEntry::Item {
                label,
                action: ClipMenuAction::DeleteMany(selection_ids),
            });
        } else {
            entries.push(ClipMenuEntry::Item {
                label: "删除".into(),
                action: ClipMenuAction::Delete,
            });
        }
        if !others.is_empty() {
            entries.push(ClipMenuEntry::Separator);
            for g in &others {
                entries.push(ClipMenuEntry::Item {
                    label: format!("添加到分组[{}]", g.name),
                    action: ClipMenuAction::AddTo {
                        group_id: g.id.clone(),
                        name: g.name.clone(),
                    },
                });
            }
        }
        entries.push(ClipMenuEntry::Separator);
        entries.push(ClipMenuEntry::Item {
            label: "导出".into(),
            action: ClipMenuAction::Export,
        });
        let w = MENU_W;
        let h = menu_height(&entries);
        let (pw, ph) = panel_size();
        let mx = x.clamp(6, (pw - w - 6).max(6));
        let my = y.clamp(6, (ph - h - 6).max(6));
        STATE.with(|c| {
            let mut st = c.borrow_mut();
            st.selected = pos;
            st.notice = None;
            st.context_menu = Some(ClipContextMenu {
                x: mx,
                y: my,
                w,
                h,
                item_id: item.id.clone(),
                entries,
                hover: None,
            });
        });
        unsafe {
            InvalidateRect(hwnd, ptr::null(), 1);
        }
    }

    /// 执行自实现右键菜单选中的动作。
    fn run_menu_action(hwnd: HWND, action: ClipMenuAction, item_id: &str) {
        let root = STATE.with(|c| c.borrow().root.clone());
        let mut notice: Option<String> = None;
        match action {
            ClipMenuAction::Delete => match store::remove_item(&root, DEFAULT_GROUP_ID, item_id) {
                Ok(()) => notice = Some("已删除该条记录".into()),
                Err(e) => notice = Some(format!("删除失败：{e}")),
            },
            ClipMenuAction::DeleteMany(ids) => {
                match store::remove_items(&root, DEFAULT_GROUP_ID, &ids) {
                    Ok(n) if n > 1 => notice = Some(format!("已删除选中的 {n} 条记录")),
                    Ok(_) => notice = Some("已删除该条记录".into()),
                    Err(e) => notice = Some(format!("删除失败：{e}")),
                }
            }
            ClipMenuAction::AddTo { group_id, name } => {
                match store::add_item_copy(&root, DEFAULT_GROUP_ID, item_id, &group_id) {
                    Ok(_) => notice = Some(format!("已添加到分组「{name}」")),
                    Err(e) => notice = Some(format!("添加失败：{e}")),
                }
            }
            ClipMenuAction::Export => {
                STATE.with(|c| c.borrow_mut().modal_open = true);
                let dir = pick_directory(hwnd, "选择导出目录");
                STATE.with(|c| c.borrow_mut().modal_open = false);
                if let Some(dir) = dir {
                    match store::export_item_txt(&root, DEFAULT_GROUP_ID, item_id, Path::new(&dir))
                    {
                        Ok(p) => notice = Some(format!("已导出：{}", p.display())),
                        Err(e) => notice = Some(format!("导出失败：{e}")),
                    }
                }
            }
        }
        STATE.with(|c| {
            let mut st = c.borrow_mut();
            st.notice = notice;
            st.context_menu = None;
            clear_selection(&mut st);
            reload_state(&mut st, &root);
        });
        unsafe {
            InvalidateRect(hwnd, ptr::null(), 1);
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            match msg {
                WM_ERASEBKGND => 1,
                WM_PAINT => {
                    paint_panel(hwnd);
                    0
                }
                WM_ACTIVATE => {
                    let inactive = (wparam & 0xFFFF) as u32 == 0;
                    if inactive {
                        let should_hide = STATE.with(|c| {
                            let st = c.borrow();
                            st.visible
                                && !st.modal_open
                                && st.drag.is_none()
                                && st.resize.is_none()
                                && st.scroll_drag.is_none()
                        });
                        if should_hide {
                            hide_panel(hwnd);
                        }
                    }
                    0
                }
                WM_APP_TOGGLE => {
                    toggle_panel(hwnd);
                    0
                }
                WM_APP_RELEASE_WIN => {
                    // 合成「Ctrl 按住时的 Win 抬起」：既清除系统认为 Win 仍按下的残留状态，
                    // 也避免开始菜单被唤起。在独立线程中 SendInput：注入的按键需经过本进程的
                    // 低级键盘钩子，避免在消息处理线程内同步注入造成钩子重入或阻塞。
                    let vk = WIN_V_WIN_VK.load(Ordering::Relaxed) as u16;
                    let _ = std::thread::Builder::new()
                        .name("wanx-clipboard-release-win".into())
                        .spawn(move || {
                            std::thread::sleep(std::time::Duration::from_millis(8));
                            unsafe {
                                send_key(0x11, false); // Ctrl down
                                std::thread::sleep(std::time::Duration::from_millis(12));
                                send_key(vk, true); // 合成 Win up 清除系统状态
                                std::thread::sleep(std::time::Duration::from_millis(12));
                                send_key(0x11, true); // Ctrl up
                            }
                        });
                    0
                }
                WM_APP_HIDE => {
                    hide_panel(hwnd);
                    0
                }
                WM_APP_RELOAD => {
                    hide_tooltip();
                    let (w, h) = panel_size();
                    set_panel_surface(hwnd, w, h);
                    let visible = STATE.with(|c| c.borrow().visible);
                    if visible {
                        let root = STATE.with(|c| c.borrow().root.clone());
                        STATE.with(|c| {
                            let mut st = c.borrow_mut();
                            reload_state(&mut st, &root);
                        });
                        InvalidateRect(hwnd, ptr::null(), 1);
                    }
                    0
                }
                WM_APP_QUIT => {
                    PostQuitMessage(0);
                    0
                }
                WM_CLIPBOARDUPDATE => {
                    on_clipboard_update(hwnd);
                    0
                }
                WM_KEYDOWN => {
                    on_key_down(hwnd, wparam as u32);
                    0
                }
                WM_CHAR => {
                    on_char(hwnd, wparam as u32);
                    0
                }
                WM_MOUSEWHEEL => {
                    let delta = ((wparam >> 16) as u16 as i16) as i32;
                    on_wheel(hwnd, delta);
                    0
                }
                WM_LBUTTONDOWN => {
                    let x = (lparam & 0xFFFF) as i16 as i32;
                    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                    hide_tooltip();
                    KillTimer(hwnd, TIMER_HOVER);
                    STATE.with(|c| {
                        c.borrow_mut().hover = None;
                    });
                    // 右键菜单打开时先处理菜单点击 / 点击外部关闭。
                    let menu_click = STATE.with(|c| {
                        let mut st = c.borrow_mut();
                        if let Some(menu) = st.context_menu.clone() {
                            let action =
                                menu_hit(&menu, x, y).and_then(|ix| match &menu.entries[ix] {
                                    ClipMenuEntry::Item { action, .. } => Some(action.clone()),
                                    ClipMenuEntry::Separator => None,
                                });
                            st.context_menu = None;
                            Some((action, menu.item_id.clone()))
                        } else {
                            None
                        }
                    });
                    if let Some((action, item_id)) = menu_click {
                        InvalidateRect(hwnd, ptr::null(), 1);
                        if let Some(action) = action {
                            run_menu_action(hwnd, action, &item_id);
                        }
                        return 0;
                    }
                    // 右下角缩放手柄：开始拖动调整面板大小。
                    let (pw, ph) = panel_size();
                    if in_resize_grip(x, y, pw, ph) {
                        let mut pt: POINT = std::mem::zeroed();
                        GetCursorPos(&mut pt);
                        STATE.with(|c| {
                            let mut st = c.borrow_mut();
                            st.resize = Some((pt, pw, ph));
                            st.drag = None;
                            st.hover = None;
                            st.resize_hover = true;
                        });
                        SetCapture(hwnd);
                        let cur = LoadCursorW(ptr::null_mut(), IDC_SIZENWSE);
                        if !cur.is_null() {
                            SetCursor(cur);
                        }
                        return 0;
                    }
                    // 纵向滚动条：按下滑块保持抓取偏移；按下轨道空白处先跳转再拖动。
                    if in_scrollbar(x, y) {
                        let (_, h) = panel_size();
                        let geom = STATE.with(|c| scrollbar_geometry(&c.borrow(), h));
                        if let Some((_, _, _, thumb_y, thumb_h, _)) = geom {
                            let grab = if y >= thumb_y && y < thumb_y + thumb_h {
                                y - thumb_y
                            } else {
                                let half = thumb_h / 2;
                                let changed = STATE.with(|c| {
                                    let mut st = c.borrow_mut();
                                    let next =
                                        scroll_from_thumb_y(&st, h, y - half).unwrap_or(st.scroll);
                                    if next != st.scroll {
                                        st.scroll = next;
                                        true
                                    } else {
                                        false
                                    }
                                });
                                if changed {
                                    InvalidateRect(hwnd, ptr::null(), 0);
                                }
                                half
                            };
                            STATE.with(|c| {
                                let mut st = c.borrow_mut();
                                st.scroll_drag = Some(grab);
                                st.drag = None;
                                st.resize = None;
                                st.hover = None;
                            });
                            SetCapture(hwnd);
                            let cur = LoadCursorW(ptr::null_mut(), IDC_HAND);
                            if !cur.is_null() {
                                SetCursor(cur);
                            }
                            return 0;
                        }
                    }
                    if hit_control(x, y) {
                        on_click(hwnd, x, y);
                    } else {
                        // 非控件区域（分组标签空白处、底部空白等）按下：开始拖动窗口（不记录位置）。
                        let mut pt: POINT = std::mem::zeroed();
                        GetCursorPos(&mut pt);
                        let mut rc: RECT = std::mem::zeroed();
                        GetWindowRect(hwnd, &mut rc);
                        STATE.with(|c| {
                            c.borrow_mut().drag = Some((pt, rc.left, rc.top));
                        });
                        SetCapture(hwnd);
                    }
                    0
                }
                WM_MOUSEMOVE => {
                    let x = (lparam & 0xFFFF) as i16 as i32;
                    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                    // 右键菜单打开时只重绘鼠标离开 / 进入的菜单项区域，避免整窗重绘造成闪烁。
                    let menu_invalid = STATE.with(|c| {
                        let mut st = c.borrow_mut();
                        let menu = st.context_menu.as_mut()?;
                        let hover = menu_hit(menu, x, y);
                        if menu.hover == hover {
                            return Some(Vec::new());
                        }
                        let mut rects = Vec::new();
                        for ix in [menu.hover, hover].into_iter().flatten() {
                            let (ex, ey, ew, eh) = menu_entry_rect(menu, ix);
                            rects.push(RECT {
                                left: ex,
                                top: ey - 2,
                                right: ex + ew,
                                bottom: ey + eh + 2,
                            });
                        }
                        menu.hover = hover;
                        Some(rects)
                    });
                    if let Some(rects) = menu_invalid {
                        for r in rects {
                            InvalidateRect(hwnd, &r, 0);
                        }
                        return 0;
                    }
                    // 纵向滚动条拖动：按滑块抓取偏移反算 scroll，可拖出客户区。
                    let scroll_drag = STATE.with(|c| c.borrow().scroll_drag);
                    if let Some(grab) = scroll_drag {
                        let (_, h) = panel_size();
                        let changed = STATE.with(|c| {
                            let mut st = c.borrow_mut();
                            let next = scroll_from_thumb_y(&st, h, y - grab)?;
                            if next != st.scroll {
                                st.scroll = next;
                                Some(true)
                            } else {
                                Some(false)
                            }
                        });
                        if changed == Some(true) {
                            InvalidateRect(hwnd, ptr::null(), 0);
                        }
                        KillTimer(hwnd, TIMER_HOVER);
                        hide_tooltip();
                        let cur = LoadCursorW(ptr::null_mut(), IDC_HAND);
                        if !cur.is_null() {
                            SetCursor(cur);
                        }
                        return 0;
                    }
                    let drag = STATE.with(|c| c.borrow().drag);
                    if let Some((origin, wx, wy)) = drag {
                        let mut pt: POINT = std::mem::zeroed();
                        GetCursorPos(&mut pt);
                        let dx = pt.x - origin.x;
                        let dy = pt.y - origin.y;
                        SetWindowPos(
                            hwnd,
                            HWND_TOPMOST,
                            wx + dx,
                            wy + dy,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                        hide_tooltip();
                        return 0;
                    }
                    // 右下角拖动缩放：以窗口左上角为锚点实时改变宽高，限制在当前显示器工作区内。
                    let resize = STATE.with(|c| c.borrow().resize);
                    if let Some((origin, start_w, start_h)) = resize {
                        let mut pt: POINT = std::mem::zeroed();
                        GetCursorPos(&mut pt);
                        let dx = pt.x - origin.x;
                        let dy = pt.y - origin.y;
                        let mut rc: RECT = std::mem::zeroed();
                        GetWindowRect(hwnd, &mut rc);
                        let probe = POINT {
                            x: rc.left + 8,
                            y: rc.top + 8,
                        };
                        let monitor = MonitorFromPoint(probe, MONITOR_DEFAULTTONEAREST);
                        let mut mi: MONITORINFO = std::mem::zeroed();
                        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                        let (work_right, work_bottom) =
                            if !monitor.is_null() && GetMonitorInfoW(monitor, &mut mi) != 0 {
                                (mi.rcWork.right, mi.rcWork.bottom)
                            } else {
                                (rc.right, rc.bottom)
                            };
                        let max_w = (work_right - rc.left - 8).max(crate::settings::PANEL_W_MIN);
                        let max_h = (work_bottom - rc.top - 8).max(crate::settings::PANEL_H_MIN);
                        let nw = (start_w + dx).clamp(
                            crate::settings::PANEL_W_MIN,
                            max_w.min(crate::settings::PANEL_W_MAX),
                        );
                        let nh = (start_h + dy).clamp(
                            crate::settings::PANEL_H_MIN,
                            max_h.min(crate::settings::PANEL_H_MAX),
                        );
                        let (cur_w, cur_h) = panel_size();
                        if nw != cur_w || nh != cur_h {
                            set_panel_size(nw, nh);
                            set_panel_surface(hwnd, nw, nh);
                            STATE.with(|c| {
                                let mut st = c.borrow_mut();
                                rebuild_view(&mut st);
                            });
                            // 在同一条消息处理内同步输出完整一帧（双缓冲），
                            // 避免 SetWindowPos / 区域更新之间露出旧帧或空白帧。
                            InvalidateRect(hwnd, ptr::null(), 0);
                            UpdateWindow(hwnd);
                        }
                        let cur = LoadCursorW(ptr::null_mut(), IDC_SIZENWSE);
                        if !cur.is_null() {
                            SetCursor(cur);
                        }
                        hide_tooltip();
                        return 0;
                    }
                    // 右下角缩放手柄悬停高亮与光标形态。
                    let (cur_w, cur_h) = panel_size();
                    let on_grip = in_resize_grip(x, y, cur_w, cur_h);
                    let grip_changed = STATE.with(|c| {
                        let mut st = c.borrow_mut();
                        let next = on_grip && st.visible && st.context_menu.is_none();
                        if st.resize_hover != next {
                            st.resize_hover = next;
                            true
                        } else {
                            false
                        }
                    });
                    if grip_changed {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    let cur = LoadCursorW(
                        ptr::null_mut(),
                        if on_grip {
                            IDC_SIZENWSE
                        } else if in_scrollbar(x, y) {
                            IDC_HAND
                        } else {
                            IDC_ARROW
                        },
                    );
                    if !cur.is_null() {
                        SetCursor(cur);
                    }
                    // 悬停跟踪：停留 500ms 后在条目上 / 下方显示详情浮窗。
                    let tracking = STATE.with(|c| c.borrow().tracking_leave);
                    if !tracking {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        TrackMouseEvent(&mut tme);
                        STATE.with(|c| {
                            c.borrow_mut().tracking_leave = true;
                        });
                    }
                    let hover_changed = STATE.with(|c| {
                        let mut st = c.borrow_mut();
                        if !st.visible {
                            return false;
                        }
                        let next = hover_at(&st, x, y);
                        if st.hover != next {
                            st.hover = next;
                            true
                        } else {
                            false
                        }
                    });
                    if hover_changed {
                        hide_tooltip();
                        let has_hover = STATE.with(|c| c.borrow().hover.is_some());
                        if has_hover {
                            SetTimer(hwnd, TIMER_HOVER, HOVER_DELAY_MS, None);
                        } else {
                            KillTimer(hwnd, TIMER_HOVER);
                        }
                    }
                    0
                }
                WM_MOUSELEAVE => {
                    let grip_reset = STATE.with(|c| {
                        let mut st = c.borrow_mut();
                        st.tracking_leave = false;
                        st.hover = None;
                        let was_grip = st.resize_hover;
                        st.resize_hover = false;
                        was_grip
                    });
                    if grip_reset {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    KillTimer(hwnd, TIMER_HOVER);
                    hide_tooltip();
                    0
                }
                WM_TIMER => {
                    if wparam == TIMER_HOVER {
                        KillTimer(hwnd, TIMER_HOVER);
                        let mut pt: POINT = std::mem::zeroed();
                        GetCursorPos(&mut pt);
                        ScreenToClient(hwnd, &mut pt);
                        let target = STATE.with(|c| {
                            let mut st = c.borrow_mut();
                            if !st.visible
                                || st.context_menu.is_some()
                                || st.drag.is_some()
                                || st.resize.is_some()
                                || st.scroll_drag.is_some()
                            {
                                st.hover = None;
                                return None;
                            }
                            let current = hover_at(&st, pt.x, pt.y);
                            st.hover = current;
                            current
                        });
                        match target {
                            Some(t) => show_tooltip(hwnd, t),
                            None => hide_tooltip(),
                        }
                    }
                    0
                }
                WM_LBUTTONUP => {
                    let (dragging, resized, scroll_dragging) = STATE.with(|c| {
                        let mut st = c.borrow_mut();
                        (
                            st.drag.take().is_some(),
                            st.resize.take().is_some(),
                            st.scroll_drag.take().is_some(),
                        )
                    });
                    if dragging || resized || scroll_dragging {
                        ReleaseCapture();
                    }
                    if scroll_dragging {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    if resized {
                        let (w, h) = panel_size();
                        if let Ok(mut pending) = PANEL_SIZE_PENDING.lock() {
                            *pending = Some((w as u32, h as u32));
                        }
                        let cur = LoadCursorW(ptr::null_mut(), IDC_ARROW);
                        if !cur.is_null() {
                            SetCursor(cur);
                        }
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    0
                }
                WM_RBUTTONUP => {
                    let x = (lparam & 0xFFFF) as i16 as i32;
                    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                    on_right_click(hwnd, x, y);
                    0
                }
                WM_SETCURSOR => {
                    let mut pt: POINT = std::mem::zeroed();
                    GetCursorPos(&mut pt);
                    ScreenToClient(hwnd, &mut pt);
                    let (w, h) = panel_size();
                    let on_grip = in_resize_grip(pt.x, pt.y, w, h);
                    let cur = LoadCursorW(
                        ptr::null_mut(),
                        if on_grip {
                            IDC_SIZENWSE
                        } else if in_scrollbar(pt.x, pt.y) {
                            IDC_HAND
                        } else {
                            IDC_ARROW
                        },
                    );
                    if !cur.is_null() {
                        SetCursor(cur);
                    }
                    1
                }
                WM_CAPTURECHANGED => {
                    let had = STATE.with(|c| {
                        let mut st = c.borrow_mut();
                        let had = st.drag.take().is_some()
                            || st.resize.take().is_some()
                            || st.scroll_drag.take().is_some();
                        if had {
                            st.resize_hover = false;
                        }
                        had
                    });
                    if had {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    0
                }
                WM_IME_STARTCOMPOSITION | WM_IME_COMPOSITION | WM_IME_NOTIFY => {
                    place_ime_window(hwnd);
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
                WM_DESTROY => {
                    PostQuitMessage(0);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }

    unsafe extern "system" fn low_level_keyboard(
        n_code: i32,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        unsafe {
            if n_code >= HC_ACTION as i32 && REPLACE_WIN_V.load(Ordering::Relaxed) {
                let kb = &*(l_param as *const KBDLLHOOKSTRUCT);
                if kb.flags & LLKHF_INJECTED == 0 {
                    let wp = w_param as u32;
                    let is_down = wp == WM_KEYDOWN as u32 || wp == WM_SYSKEYDOWN as u32;
                    let is_up = wp == WM_KEYUP as u32 || wp == WM_SYSKEYUP as u32;
                    // 吞掉触发 Win+V 后的 Win 键抬起，防止开始菜单弹出。
                    // 注意：这里不能直接 SendInput —— 低级键盘钩子回调里注入按键会让注入事件
                    // 反过来等待当前回调线程处理，造成阻塞超时，系统会卸载该钩子（表现为
                    // 替换 Win+V 只能用一次）。因此把合成按键投递到面板消息循环，由独立线程合成。
                    if (kb.vkCode == VK_LWIN as u32 || kb.vkCode == VK_RWIN as u32)
                        && WIN_V_SWALLOW.load(Ordering::Relaxed)
                    {
                        if is_up {
                            WIN_V_SWALLOW.store(false, Ordering::Relaxed);
                            WIN_V_DOWN.store(false, Ordering::Relaxed);
                            let raw = PANEL_HWND.load(Ordering::Acquire);
                            if raw != 0 {
                                PostMessageW(raw as HWND, WM_APP_RELEASE_WIN, 0, 0);
                            }
                            return 1;
                        }
                        if is_down {
                            if !WIN_V_DOWN.load(Ordering::Relaxed) {
                                // 上一次的 Win 抬起事件丢失（被其他钩子吞掉等）：清理残留标记
                                // 并放行本次按下，避免 Win 键被永久吞掉。
                                WIN_V_SWALLOW.store(false, Ordering::Relaxed);
                            } else {
                                // 在 Win 仍被按住期间再次按键，继续保持吞掉状态。
                                return 1;
                            }
                        }
                    }
                    if kb.vkCode == VK_V {
                        if is_down {
                            let lwin = GetAsyncKeyState(VK_LWIN) < 0;
                            let rwin = GetAsyncKeyState(VK_RWIN) < 0;
                            let ctrl = GetAsyncKeyState(VK_CONTROL) < 0;
                            let alt = GetAsyncKeyState(VK_MENU) < 0;
                            if (lwin || rwin) && !ctrl && !alt {
                                WIN_V_WIN_VK.store(
                                    if rwin && !lwin {
                                        VK_RWIN as usize
                                    } else {
                                        VK_LWIN as usize
                                    },
                                    Ordering::Relaxed,
                                );
                                WIN_V_SWALLOW.store(true, Ordering::Relaxed);
                                if !WIN_V_DOWN.swap(true, Ordering::Relaxed) {
                                    let raw = PANEL_HWND.load(Ordering::Acquire);
                                    if raw != 0 {
                                        PostMessageW(raw as HWND, WM_APP_TOGGLE, 0, 0);
                                    }
                                }
                                return 1;
                            }
                        } else if is_up {
                            if WIN_V_DOWN.swap(false, Ordering::Relaxed) {
                                return 1;
                            }
                        }
                    }
                }
            }
            CallNextHookEx(ptr::null_mut(), n_code, w_param, l_param)
        }
    }

    /// 启动专用的低级键盘钩子线程。
    ///
    /// 低级键盘钩子的回调在安装线程的消息循环中执行：若与面板 UI 共用线程，面板显示、
    /// 重绘等 UI 工作会延迟钩子回调，超时后系统会静默移除钩子。因此钩子放在独立、
    /// 轻量的消息循环线程；面板成为前台前还会撤销键盘 Raw Input（见 show_panel），
    /// 否则 Windows 在自有窗口位于前台时会跳过本进程的钩子。
    fn start_hook_thread() -> Option<JoinHandle<()>> {
        let (tx, rx) = mpsc::sync_channel::<isize>(1);
        let handle = std::thread::Builder::new()
            .name("wanx-clipboard-hook".into())
            .spawn(move || unsafe {
                let hmod = GetModuleHandleW(ptr::null());
                let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard), hmod, 0);
                if hook.is_null() {
                    eprintln!(
                        "[WanxTools] 剪贴板工具：Win+V 键盘钩子安装失败，替换 Win+V 功能不可用"
                    );
                    let _ = tx.send(0);
                    return;
                }
                let tid = GetCurrentThreadId() as usize;
                HOOK_THREAD_TID.store(tid, Ordering::Release);
                let _ = tx.send(tid as isize);
                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {}
                UnhookWindowsHookEx(hook);
                HOOK_THREAD_TID.store(0, Ordering::Release);
            })
            .ok()?;
        let _ = rx.recv_timeout(std::time::Duration::from_secs(2));
        Some(handle)
    }

    fn service_loop(ready: mpsc::SyncSender<Result<(), String>>) {
        unsafe {
            // Shell 缩略图提供程序与属性系统要求 STA COM；整个面板线程共享同一套 COM 套间。
            CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32);
            let hmod = GetModuleHandleW(ptr::null());
            let class_name = wide("WanxClipboardPanelWindow");
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hmod,
                hIcon: ptr::null_mut(),
                hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
                hbrBackground: ptr::null_mut(),
                lpszMenuName: ptr::null(),
                lpszClassName: class_name.as_ptr(),
            };
            let _ = RegisterClassW(&wc);
            let title = wide("WanxClipboardPanel");
            let (init_w, init_h) = panel_size();
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                init_w,
                init_h,
                ptr::null_mut(),
                ptr::null_mut(),
                hmod,
                ptr::null(),
            );
            if hwnd.is_null() {
                let _ = ready.send(Err("无法创建剪贴板面板窗口".into()));
                UnregisterClassW(class_name.as_ptr(), hmod);
                return;
            }
            // 窗口本身 8px 圆角（CreateRoundRectRgn 的椭圆宽高为圆角直径 2×8=16）。
            let rgn = CreateRoundRectRgn(0, 0, init_w + 1, init_h + 1, 16, 16);
            if !rgn.is_null() {
                SetWindowRgn(hwnd, rgn, 1);
            }
            // 创建悬停详情浮窗（置顶、不抢焦点、初始隐藏）。
            let tip_class = wide("WanxClipboardTipWindow");
            let tip_wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(tip_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hmod,
                hIcon: ptr::null_mut(),
                hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
                hbrBackground: ptr::null_mut(),
                lpszMenuName: ptr::null(),
                lpszClassName: tip_class.as_ptr(),
            };
            let _ = RegisterClassW(&tip_wc);
            let tip_title = wide("WanxClipboardTip");
            let tip_hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                tip_class.as_ptr(),
                tip_title.as_ptr(),
                WS_POPUP,
                0,
                0,
                TIP_W,
                80,
                ptr::null_mut(),
                ptr::null_mut(),
                hmod,
                ptr::null(),
            );
            TIP_HWND.store(tip_hwnd as isize, Ordering::Release);
            AddClipboardFormatListener(hwnd);
            PANEL_HWND.store(hwnd as isize, Ordering::Release);
            let _ = ready.send(Ok(()));
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            RemoveClipboardFormatListener(hwnd);
            if !tip_hwnd.is_null() {
                DestroyWindow(tip_hwnd);
            }
            TIP_HWND.store(0, Ordering::Release);
            UnregisterClassW(tip_class.as_ptr(), hmod);
            DestroyWindow(hwnd);
            UnregisterClassW(class_name.as_ptr(), hmod);
            PANEL_HWND.store(0, Ordering::Release);
            CoUninitialize();
        }
    }

    pub fn take_open_settings_request() -> bool {
        OPEN_SETTINGS.swap(false, Ordering::AcqRel)
    }

    pub fn take_panel_size_request() -> Option<(u32, u32)> {
        PANEL_SIZE_PENDING
            .lock()
            .ok()
            .and_then(|mut pending| pending.take())
    }

    fn post_panel(msg: u32) {
        let raw = PANEL_HWND.load(Ordering::Acquire);
        if raw != 0 {
            unsafe {
                PostMessageW(raw as HWND, msg, 0, 0);
            }
        }
    }

    /// 估算剪贴板面板当前加载的分组 / 条目数据占用字节（供工具箱显示）。
    pub fn memory_estimate_bytes() -> u64 {
        MEM_BYTES.load(Ordering::Relaxed)
    }

    pub struct ClipboardService {
        thread: Option<JoinHandle<()>>,
        /// 专用低级键盘钩子线程；与面板 UI 线程隔离，避免 UI 操作导致钩子失效。
        hook_thread: Option<JoinHandle<()>>,
    }

    impl ClipboardService {
        pub fn start(settings: ClipboardSettings) -> Result<Self, String> {
            MAX_ITEMS.store(settings.max_items, Ordering::Relaxed);
            REPLACE_WIN_V.store(settings.replace_win_v, Ordering::Relaxed);
            set_panel_size(settings.panel_width, settings.panel_height);
            if let Ok(mut pending) = PANEL_SIZE_PENDING.lock() {
                *pending = None;
            }
            WIN_V_DOWN.store(false, Ordering::Relaxed);
            WIN_V_SWALLOW.store(false, Ordering::Relaxed);
            OPEN_SETTINGS.store(false, Ordering::Relaxed);
            let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);
            let thread = std::thread::Builder::new()
                .name("wanx-clipboard-panel".into())
                .spawn(move || service_loop(ready_tx))
                .map_err(|e| format!("无法启动剪贴板面板线程：{e}"))?;
            match ready_rx.recv_timeout(std::time::Duration::from_secs(3)) {
                Ok(Ok(())) => {
                    let hook_thread = start_hook_thread();
                    Ok(Self {
                        thread: Some(thread),
                        hook_thread,
                    })
                }
                Ok(Err(e)) => {
                    let _ = thread.join();
                    Err(e)
                }
                Err(_) => {
                    post_panel(WM_APP_QUIT);
                    let _ = thread.join();
                    Err("剪贴板面板线程启动超时".into())
                }
            }
        }

        pub fn toggle(&self) {
            post_panel(WM_APP_TOGGLE);
        }

        pub fn hide(&self) {
            post_panel(WM_APP_HIDE);
        }

        pub fn update(&self, settings: ClipboardSettings) {
            MAX_ITEMS.store(settings.max_items, Ordering::Relaxed);
            set_panel_size(settings.panel_width, settings.panel_height);
            let replace = settings.replace_win_v;
            REPLACE_WIN_V.store(replace, Ordering::Relaxed);
            if !replace {
                WIN_V_DOWN.store(false, Ordering::Relaxed);
                WIN_V_SWALLOW.store(false, Ordering::Relaxed);
            }
            post_panel(WM_APP_RELOAD);
        }
    }

    impl Drop for ClipboardService {
        fn drop(&mut self) {
            if let Some(t) = self.hook_thread.take() {
                let tid = HOOK_THREAD_TID.load(Ordering::Acquire);
                if tid != 0 {
                    unsafe {
                        PostThreadMessageW(tid as u32, WM_QUIT, 0, 0);
                    }
                }
                let _ = t.join();
            }
            post_panel(WM_APP_QUIT);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    #[cfg(test)]
    mod scrollbar_tests {
        use super::*;

        fn state_with(n: usize, scroll: usize) -> PanelState {
            let items = (0..n)
                .map(|i| ClipItem {
                    id: format!("test-{i}"),
                    kind: ClipKind::Text,
                    text: "x".into(),
                    ..Default::default()
                })
                .collect();
            PanelState {
                root: PathBuf::from("."),
                groups: Vec::new(),
                active: 0,
                items,
                view: (0..n).collect(),
                query: String::new(),
                selected: 0,
                scroll,
                visible: true,
                skip_seq: None,
                prev_fg: ptr::null_mut(),
                drag: None,
                scroll_drag: None,
                resize: None,
                resize_hover: false,
                modal_open: false,
                notice: None,
                context_menu: None,
                hover: None,
                tracking_leave: false,
                selection: Vec::new(),
                select_anchor: None,
                prev_text_input: false,
            }
        }

        #[test]
        fn scrollbar_hidden_when_all_rows_fit() {
            let st = state_with(3, 0);
            assert!(scrollbar_geometry(&st, panel_h()).is_none());
        }

        #[test]
        fn scrollbar_thumb_spans_full_track_and_maps_back_to_scroll() {
            let n = 60;
            let st0 = state_with(n, 0);
            let h = panel_h();
            let (_, track_y, track_h, thumb_y0, thumb_h, max_scroll) =
                scrollbar_geometry(&st0, h).expect("scrollbar should be visible");
            assert!(max_scroll > 0);
            assert_eq!(thumb_y0, track_y);
            assert!(thumb_h >= 24 && thumb_h <= track_h);

            let st_end = state_with(n, max_scroll);
            let (_, _, _, thumb_y_end, _, _) = scrollbar_geometry(&st_end, h).unwrap();
            assert_eq!(thumb_y_end + thumb_h, track_y + track_h);

            assert_eq!(scroll_from_thumb_y(&st0, h, track_y), Some(0));
            assert_eq!(
                scroll_from_thumb_y(&st0, h, track_y + track_h - thumb_h),
                Some(max_scroll)
            );
            let mid = scroll_from_thumb_y(&st0, h, track_y + (track_h - thumb_h) / 2).unwrap();
            assert!(mid > 0 && mid < max_scroll);
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod platform {
    use super::*;

    pub struct ClipboardService;

    impl ClipboardService {
        pub fn start(_settings: ClipboardSettings) -> Result<Self, String> {
            Err("剪贴板工具仅支持 Windows".into())
        }
        pub fn toggle(&self) {}
        pub fn hide(&self) {}
        pub fn update(&self, _settings: ClipboardSettings) {}
    }

    pub fn take_open_settings_request() -> bool {
        false
    }

    pub fn take_panel_size_request() -> Option<(u32, u32)> {
        None
    }
    pub fn memory_estimate_bytes() -> u64 {
        0
    }
}

pub use platform::{
    ClipboardService, memory_estimate_bytes, take_open_settings_request, take_panel_size_request,
};
