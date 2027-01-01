//! 窗口工具服务：低层鼠标钩子（窗口排布拖拽检测、任意拖动、九宫格缩放、
//! 扩展菜单触发）与自绘覆盖层线程（顶部感应条 / 布局条、扩展菜单与透明度二级菜单、
//! 聚焦窗口遮罩）。

use crate::settings::WindowSettings;

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use crate::geometry::*;
    use crate::settings::{LayoutKind, Trigger, parse_trigger};
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::os::windows::process::CommandExt;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
    use std::sync::{Mutex, RwLock};
    use std::time::Duration;
    use wanx_core::{MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_WIN};
    use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, CLEARTYPE_QUALITY, CombineRgn, CreateFontW, CreateRectRgn, CreateRoundRectRgn,
        CreateSolidBrush, DEFAULT_CHARSET, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX,
        DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW, EndPaint, FillRect, FillRgn, FrameRgn,
        GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
        PAINTSTRUCT, RGN_DIFF, RGN_OR, SelectObject, SetBkMode, SetTextColor, SetWindowRgn,
        TRANSPARENT, UpdateWindow,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::{
        AttachThreadInput, GetCurrentThreadId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess,
    };
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow,
        DispatchMessageW, EnumWindows, GWL_EXSTYLE, GetAncestor, GetClassNameW, GetClientRect,
        GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect,
        GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, HC_ACTION, HWND_NOTOPMOST,
        HWND_TOPMOST, IDC_ARROW, IsIconic, IsWindow, IsWindowVisible, IsZoomed, KillTimer,
        LWA_ALPHA, LoadCursorW, MSG, MSLLHOOKSTRUCT, PostMessageW, PostQuitMessage,
        PostThreadMessageW, RegisterClassW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
        SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_HIDE, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE,
        SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
        SetForegroundWindow, SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, SetWindowPos,
        ShowWindow, TranslateMessage, UnhookWindowsHookEx, WH_MOUSE_LL, WM_APP, WM_DESTROY,
        WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE,
        WM_PAINT, WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_LAYERED,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    };
    const WM_APP_ARRANGE: u32 = WM_APP + 1;
    const WM_APP_MENU: u32 = WM_APP + 2;
    const WM_APP_MENU_REFRESH: u32 = WM_APP + 3;
    const WM_APP_MENU_CLOSE: u32 = WM_APP + 4;
    const WM_APP_MENU_ACT: u32 = WM_APP + 5;
    const WM_APP_QUIT: u32 = WM_APP + 16;

    /// 焦点遮罩跟随定时器（16ms）、菜单失焦检查定时器（120ms）、延迟放置定时器、
    /// 安装位置后聚焦资源管理器的轮询定时器。
    const TIMER_FOCUS: usize = 1;
    const TIMER_MENU_FOCUS: usize = 2;
    const TIMER_PLACE: usize = 3;
    const TIMER_REVEAL: usize = 4;

    /// 菜单动作编码（通过 WM_APP_MENU_ACT 的 wparam 传给 UI 线程执行）。
    const ACT_PIN: usize = 1;
    const ACT_FOCUS: usize = 2;
    const ACT_CENTER: usize = 3;
    const ACT_REVEAL: usize = 4;
    const ACT_MAXIMIZE: usize = 5;
    const ACT_MINIMIZE: usize = 6;
    const ACT_KILL: usize = 7;
    const ACT_NONE: usize = 8;
    /// 透明度动作 = ACT_OPACITY_BASE + 百分比（10..=100）。
    const ACT_OPACITY_BASE: usize = 100;

    /// 遮罩不透明度（0–255）。
    const MASK_ALPHA: u8 = 110;

    // ───────────────────────────── 全局状态 ─────────────────────────────

    /// 运行时配置快照。
    struct WinCfg {
        arrange_enabled: bool,
        arrange_trigger: Option<Trigger>,
        assist_enabled: bool,
        assist_trigger: Option<Trigger>,
        layouts: Vec<LayoutKind>,
        dark: bool,
        accent: u32,
    }

    static CFG: RwLock<Option<WinCfg>> = RwLock::new(None);
    /// DPI 缩放（千分比，1000 = 100%）。
    static DPI_MILLI: AtomicU32 = AtomicU32::new(1000);
    /// UI 线程隐藏宿主窗口句柄（跨线程投递消息的目标）。
    static HOST_HWND: AtomicIsize = AtomicIsize::new(0);
    static BAR_HWND: AtomicIsize = AtomicIsize::new(0);
    static MENU_HWND: AtomicIsize = AtomicIsize::new(0);
    static MASK_HWND: AtomicIsize = AtomicIsize::new(0);
    /// 钩子线程 id。
    static HOOK_TID: AtomicU32 = AtomicU32::new(0);
    /// 聚焦窗口遮罩当前目标（0 = 未启用）。
    static FOCUS_TARGET: AtomicIsize = AtomicIsize::new(0);
    /// 遮罩上一次的挖洞矩形（避免每帧重复重设区域）。
    static FOCUS_LAST: Mutex<PhysRect> = Mutex::new(PhysRect::new(0, 0, 0, 0));
    /// 聚焦遮罩是否生效（供菜单勾选显示）。
    static FOCUS_ACTIVE: AtomicBool = AtomicBool::new(false);

    fn scale() -> f32 {
        DPI_MILLI.load(Ordering::Relaxed) as f32 / 1000.0
    }

    fn post_to_ui(msg: u32) {
        let host = HOST_HWND.load(Ordering::Acquire);
        if host != 0 {
            unsafe {
                PostMessageW(host as HWND, msg, 0, 0);
            }
        }
    }

    fn cur_layouts() -> Vec<LayoutKind> {
        CFG.read()
            .ok()
            .and_then(|g| g.as_ref().map(|c| c.layouts.clone()))
            .unwrap_or_default()
    }

    fn apply_settings(settings: &WindowSettings) {
        let cfg = WinCfg {
            arrange_enabled: settings.arrange_enabled,
            arrange_trigger: parse_trigger(&settings.arrange_hotkey).ok(),
            assist_enabled: settings.assist_enabled,
            assist_trigger: parse_trigger(&settings.assist_hotkey).ok(),
            layouts: settings.enabled_layouts(),
            dark: settings.theme_dark,
            accent: settings.theme_accent,
        };
        if let Ok(mut g) = CFG.write() {
            *g = Some(cfg);
        }
        // 主题 / 布局变化后立即重绘可见的覆盖层与菜单。
        let bar_stage = UI_STATE.lock().map(|g| g.stage).unwrap_or(0);
        if bar_stage != 0 {
            post_to_ui(WM_APP_ARRANGE);
        }
        if menu_is_open() {
            post_to_ui(WM_APP_MENU_REFRESH);
        }
    }

    // ───────────────────────────── 钩子线程状态 ─────────────────────────────

    #[derive(Clone, Copy)]
    struct ArrangeDrag {
        target: isize,
        start_rect: PhysRect,
        /// 目标窗口是否已经实际移动（拖动开始后才显示顶部感应条）。
        tracking: bool,
        /// 顶部布局条是否已展开。
        expanded: bool,
        hot: Option<(LayoutKind, usize)>,
    }

    #[derive(Clone, Copy)]
    struct MoveDrag {
        target: isize,
        dx: i32,
        dy: i32,
    }

    #[derive(Clone, Copy)]
    struct ResizeDrag {
        target: isize,
        start: PhysRect,
        start_pt: (i32, i32),
        edges: ResizeEdges,
    }

    #[derive(Default)]
    struct HookState {
        arrange: Option<ArrangeDrag>,
        drag: Option<MoveDrag>,
        resize: Option<ResizeDrag>,
        middle_swallow: bool,
        /// 菜单点击被吞掉后，对应按键的释放也需要吞掉，避免下层窗口收到无配对的释放消息。
        left_swallow: bool,
        right_swallow: bool,
        /// 由钩子事件自行维护的鼠标按键状态：在 WH_MOUSE_LL 回调内
        /// GetAsyncKeyState 对鼠标按键不可靠（被吞掉的按下可能不更新），不能用它判断。
        left_down: bool,
        right_down: bool,
    }

    thread_local! {
        static STATE: RefCell<HookState> = RefCell::new(HookState::default());
    }

    // ───────────────────────────── UI 共享状态 ─────────────────────────────

    #[derive(Clone, Copy)]
    struct MenuReq {
        hwnd: isize,
        x: i32,
        y: i32,
    }

    #[derive(Clone, Copy)]
    struct PendingPlace {
        target: isize,
        rect: PhysRect,
    }

    struct UiState {
        /// 排布覆盖层阶段：0 隐藏、1 顶部 20px 感应条、2 展开布局条。
        stage: u8,
        monitor: PhysRect,
        hot_kind: Option<LayoutKind>,
        hot_zone: usize,
        menu: Option<MenuReq>,
        pending: Option<PendingPlace>,
    }

    static UI_STATE: Mutex<UiState> = Mutex::new(UiState {
        stage: 0,
        monitor: PhysRect::new(0, 0, 0, 0),
        hot_kind: None,
        hot_zone: 0,
        menu: None,
        pending: None,
    });

    fn ui_set_arrange(stage: u8, monitor: PhysRect, hot: Option<(LayoutKind, usize)>) {
        let Ok(mut g) = UI_STATE.lock() else {
            return;
        };
        let hk = hot.map(|h| h.0);
        let hz = hot.map(|h| h.1).unwrap_or(0);
        if g.stage != stage || g.monitor != monitor || g.hot_kind != hk || g.hot_zone != hz {
            g.stage = stage;
            g.monitor = monitor;
            g.hot_kind = hk;
            g.hot_zone = hz;
            drop(g);
            post_to_ui(WM_APP_ARRANGE);
        }
    }

    fn ui_hide_arrange() {
        let Ok(mut g) = UI_STATE.lock() else {
            return;
        };
        if g.stage != 0 || g.hot_kind.is_some() {
            g.stage = 0;
            g.hot_kind = None;
            g.hot_zone = 0;
            drop(g);
            post_to_ui(WM_APP_ARRANGE);
        }
    }

    // ───────────────────────────── 扩展菜单状态 ─────────────────────────────

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum MenuAction {
        Pin,
        OpacityMenu,
        Focus,
        Center,
        Reveal,
        Maximize,
        Minimize,
        Kill,
        None,
    }

    #[derive(Clone, Copy)]
    enum MenuRowDef {
        Item(MenuAction, &'static str),
        Sep,
    }

    const MENU_ROWS: [MenuRowDef; 11] = [
        MenuRowDef::Item(MenuAction::Pin, "窗口置顶"),
        MenuRowDef::Item(MenuAction::OpacityMenu, "窗口透明度"),
        MenuRowDef::Item(MenuAction::Focus, "聚焦窗口"),
        MenuRowDef::Item(MenuAction::Center, "桌面居中"),
        MenuRowDef::Sep,
        MenuRowDef::Item(MenuAction::Reveal, "安装位置"),
        MenuRowDef::Item(MenuAction::Maximize, "最大化"),
        MenuRowDef::Item(MenuAction::Minimize, "最小化"),
        MenuRowDef::Item(MenuAction::Kill, "结束进程"),
        MenuRowDef::Sep,
        MenuRowDef::Item(MenuAction::None, "无操作"),
    ];

    /// 不透明度档位：不透明（100%）以及 10%–90%；与二级菜单展示顺序一致。
    const OPACITY_STEPS: [u32; 10] = [100, 10, 20, 30, 40, 50, 60, 70, 80, 90];

    #[derive(Clone, Copy, Default)]
    struct MenuState {
        open: bool,
        target: isize,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        hover_main: i32,
        hover_sub: i32,
        sub_open: bool,
        /// 「结束进程」二次确认面板是否展开。
        confirm: bool,
        /// 确认面板悬停项：0 取消，1 结束进程，-1 无。
        hover_confirm: i32,
        /// 菜单打开时的前台窗口：菜单自身不激活，据此判断是否已切换到其它应用。
        fg: isize,
    }

    static MENU: Mutex<MenuState> = Mutex::new(MenuState {
        open: false,
        target: 0,
        x: 0,
        y: 0,
        w: 0,
        h: 0,
        hover_main: -1,
        hover_sub: -1,
        sub_open: false,
        confirm: false,
        hover_confirm: -1,
        fg: 0,
    });

    /// 「安装位置」打开资源管理器后的聚焦轮询状态。
    struct RevealState {
        folder: String,
        existing: Vec<isize>,
        ticks: u32,
        focused: u32,
    }

    static REVEAL: Mutex<Option<RevealState>> = Mutex::new(None);

    struct MenuItemGeom {
        y0: i32,
        y1: i32,
        action: MenuAction,
        label: &'static str,
    }

    struct MenuMetrics {
        main_w: i32,
        sub_w: i32,
        pad: i32,
        main_h: i32,
        sub_h: i32,
        items: Vec<MenuItemGeom>,
        seps: Vec<(i32, i32)>,
        sub_items: Vec<(i32, i32, u32)>,
    }

    impl MenuMetrics {
        /// 当前应显示的菜单高度：二级菜单展开时取两者较高值，否则仅为主菜单高度。
        fn height(&self, sub_open: bool) -> i32 {
            if sub_open {
                self.main_h.max(self.sub_h)
            } else {
                self.main_h
            }
        }
    }

    fn menu_metrics(s: f32) -> MenuMetrics {
        let row_h = scaled(30, s);
        let sep_h = scaled(9, s);
        let pad = scaled(6, s);
        let main_w = scaled(176, s);
        let sub_w = scaled(150, s);
        let mut items = Vec::new();
        let mut seps = Vec::new();
        let mut y = pad;
        for def in MENU_ROWS.iter() {
            match def {
                MenuRowDef::Item(action, label) => {
                    items.push(MenuItemGeom {
                        y0: y,
                        y1: y + row_h,
                        action: *action,
                        label,
                    });
                    y += row_h;
                }
                MenuRowDef::Sep => {
                    seps.push((y, sep_h));
                    y += sep_h;
                }
            }
        }
        let main_h = y + pad;
        // 二级菜单（不透明度档位）行高比主菜单紧凑，整体高度低于主菜单。
        let sub_row_h = scaled(24, s);
        let sub_items: Vec<(i32, i32, u32)> = (0..10)
            .map(|i| {
                let y0 = pad + i * sub_row_h;
                (y0, y0 + sub_row_h, OPACITY_STEPS[i as usize])
            })
            .collect();
        let sub_h = pad * 2 + 10 * sub_row_h;
        MenuMetrics {
            main_w,
            sub_w,
            pad,
            main_h,
            sub_h,
            items,
            seps,
            sub_items,
        }
    }

    enum MenuHit {
        Main(usize),
        Sub(usize),
        None,
        Outside,
    }

    fn menu_hit(m: &MenuMetrics, lx: i32, ly: i32, sub_open: bool) -> MenuHit {
        if lx < 0 || ly < 0 {
            return MenuHit::Outside;
        }
        let in_main = lx < m.main_w && ly < m.main_h;
        let in_sub = sub_open && lx >= m.main_w && lx < m.main_w + m.sub_w && ly < m.sub_h;
        if !in_main && !in_sub {
            return MenuHit::Outside;
        }
        if in_main {
            for (ix, it) in m.items.iter().enumerate() {
                if ly >= it.y0 && ly < it.y1 {
                    return MenuHit::Main(ix);
                }
            }
            return MenuHit::None;
        }
        for (ix, (y0, y1, _)) in m.sub_items.iter().enumerate() {
            if ly >= *y0 && ly < *y1 {
                return MenuHit::Sub(ix);
            }
        }
        MenuHit::None
    }

    const CONFIRM_W: i32 = 224;
    const CONFIRM_H: i32 = 108;

    #[derive(Clone, Copy)]
    struct ConfirmMetrics {
        w: i32,
        h: i32,
        msg: (i32, i32, i32, i32),
        desc: (i32, i32, i32, i32),
        cancel: (i32, i32, i32, i32),
        kill: (i32, i32, i32, i32),
    }

    fn confirm_metrics(s: f32) -> ConfirmMetrics {
        let w = scaled(CONFIRM_W, s);
        let h = scaled(CONFIRM_H, s);
        let pad = scaled(12, s);
        let gap = scaled(8, s);
        let btn_h = scaled(30, s);
        let btn_w = ((w - pad * 2 - gap) / 2).max(1);
        let btn_y = h - pad - btn_h;
        ConfirmMetrics {
            w,
            h,
            msg: (pad, pad, w - pad * 2, scaled(24, s)),
            desc: (pad, pad + scaled(26, s), w - pad * 2, scaled(22, s)),
            cancel: (pad, btn_y, btn_w, btn_h),
            kill: (pad + btn_w + gap, btn_y, btn_w, btn_h),
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ConfirmHit {
        Cancel,
        Kill,
        Inside,
        Outside,
    }

    fn confirm_hit(cm: &ConfirmMetrics, lx: i32, ly: i32) -> ConfirmHit {
        let inside = |r: (i32, i32, i32, i32)| -> bool {
            lx >= r.0 && ly >= r.1 && lx < r.0 + r.2 && ly < r.1 + r.3
        };
        if inside(cm.cancel) {
            ConfirmHit::Cancel
        } else if inside(cm.kill) {
            ConfirmHit::Kill
        } else if lx >= 0 && ly >= 0 && lx < cm.w && ly < cm.h {
            ConfirmHit::Inside
        } else {
            ConfirmHit::Outside
        }
    }

    fn menu_is_open() -> bool {
        MENU.lock().map(|g| g.open).unwrap_or(false)
    }

    /// 钩子线程：鼠标移动时更新菜单悬停与二级菜单展开状态。
    fn hook_menu_move(pt: (i32, i32)) {
        let s = scale();
        let m = menu_metrics(s);
        let Ok(mut st) = MENU.lock() else {
            return;
        };
        if !st.open {
            return;
        }
        let lx = pt.0 - st.x;
        let ly = pt.1 - st.y;
        if st.confirm {
            let cm = confirm_metrics(s);
            let hover = match confirm_hit(&cm, lx, ly) {
                ConfirmHit::Cancel => 0,
                ConfirmHit::Kill => 1,
                _ => -1,
            };
            if st.hover_confirm != hover {
                st.hover_confirm = hover;
                drop(st);
                post_to_ui(WM_APP_MENU_REFRESH);
            }
            return;
        }
        let opacity_idx = m
            .items
            .iter()
            .position(|it| it.action == MenuAction::OpacityMenu)
            .map(|i| i as i32)
            .unwrap_or(-1);
        let old = (st.hover_main, st.hover_sub, st.sub_open);
        let mut hover_main = -1i32;
        let mut hover_sub = -1i32;
        let sub_open = match menu_hit(&m, lx, ly, st.sub_open) {
            MenuHit::Main(ix) => {
                hover_main = ix as i32;
                m.items[ix].action == MenuAction::OpacityMenu
            }
            MenuHit::Sub(ix) => {
                hover_main = opacity_idx;
                hover_sub = ix as i32;
                true
            }
            MenuHit::None => {
                // 菜单内空白 / 分隔线：保持当前二级菜单状态，清空子项高亮。
                if lx >= m.main_w {
                    hover_main = opacity_idx;
                }
                st.sub_open && lx >= m.main_w
            }
            MenuHit::Outside => false,
        };
        let changed = old != (hover_main, hover_sub, sub_open);
        if changed {
            st.hover_main = hover_main;
            st.hover_sub = hover_sub;
            st.sub_open = sub_open;
            drop(st);
            post_to_ui(WM_APP_MENU_REFRESH);
        }
    }

    fn hook_close_menu() {
        let Ok(mut st) = MENU.lock() else {
            return;
        };
        if st.open {
            st.open = false;
            st.sub_open = false;
            st.confirm = false;
            st.hover_main = -1;
            st.hover_sub = -1;
            st.hover_confirm = -1;
            drop(st);
            post_to_ui(WM_APP_MENU_CLOSE);
        }
    }

    fn post_menu_action(code: usize) {
        let host = HOST_HWND.load(Ordering::Acquire);
        if host != 0 {
            unsafe {
                PostMessageW(host as HWND, WM_APP_MENU_ACT, code as WPARAM, 0);
            }
        }
    }

    fn set_swallow(left: bool, right: bool, middle: bool) {
        STATE.with(|c| {
            let mut st = c.borrow_mut();
            if left {
                st.left_swallow = true;
            }
            if right {
                st.right_swallow = true;
            }
            if middle {
                st.middle_swallow = true;
            }
        });
    }

    /// 钩子线程：处理菜单上的左键点击；返回是否吞掉事件。
    fn hook_menu_click(pt: (i32, i32)) -> bool {
        let s = scale();
        let m = menu_metrics(s);
        let Ok(mut st) = MENU.lock() else {
            return true;
        };
        if !st.open {
            return false;
        }
        let lx = pt.0 - st.x;
        let ly = pt.1 - st.y;
        set_swallow(true, false, false);
        if st.confirm {
            let cm = confirm_metrics(s);
            match confirm_hit(&cm, lx, ly) {
                ConfirmHit::Cancel => {
                    st.confirm = false;
                    st.hover_confirm = -1;
                    st.hover_main = -1;
                    st.hover_sub = -1;
                    st.sub_open = false;
                    drop(st);
                    post_to_ui(WM_APP_MENU_REFRESH);
                }
                ConfirmHit::Kill => {
                    st.open = false;
                    st.confirm = false;
                    st.sub_open = false;
                    st.hover_main = -1;
                    st.hover_sub = -1;
                    st.hover_confirm = -1;
                    drop(st);
                    post_to_ui(WM_APP_MENU_CLOSE);
                    post_menu_action(ACT_KILL);
                }
                ConfirmHit::Inside => {}
                ConfirmHit::Outside => {
                    st.open = false;
                    st.confirm = false;
                    st.sub_open = false;
                    st.hover_main = -1;
                    st.hover_sub = -1;
                    st.hover_confirm = -1;
                    drop(st);
                    post_to_ui(WM_APP_MENU_CLOSE);
                }
            }
            return true;
        }
        match menu_hit(&m, lx, ly, st.sub_open) {
            MenuHit::Main(ix) => {
                let action = m.items[ix].action;
                if action == MenuAction::OpacityMenu {
                    st.sub_open = true;
                    st.hover_main = ix as i32;
                    st.hover_sub = -1;
                    drop(st);
                    post_to_ui(WM_APP_MENU_REFRESH);
                    return true;
                }
                if action == MenuAction::Kill {
                    // 「结束进程」先进入二次确认，确认后才执行结束。
                    st.confirm = true;
                    st.hover_confirm = -1;
                    st.sub_open = false;
                    st.hover_main = -1;
                    st.hover_sub = -1;
                    drop(st);
                    post_to_ui(WM_APP_MENU_REFRESH);
                    return true;
                }
                st.open = false;
                st.sub_open = false;
                st.hover_main = -1;
                st.hover_sub = -1;
                drop(st);
                post_to_ui(WM_APP_MENU_CLOSE);
                let code = match action {
                    MenuAction::Pin => ACT_PIN,
                    MenuAction::Focus => ACT_FOCUS,
                    MenuAction::Center => ACT_CENTER,
                    MenuAction::Reveal => ACT_REVEAL,
                    MenuAction::Maximize => ACT_MAXIMIZE,
                    MenuAction::Minimize => ACT_MINIMIZE,
                    MenuAction::Kill => ACT_KILL,
                    MenuAction::OpacityMenu | MenuAction::None => ACT_NONE,
                };
                if code != ACT_NONE {
                    post_menu_action(code);
                }
                true
            }
            MenuHit::Sub(ix) => {
                let pct = m.sub_items[ix].2;
                st.open = false;
                st.sub_open = false;
                st.hover_main = -1;
                st.hover_sub = -1;
                drop(st);
                post_to_ui(WM_APP_MENU_CLOSE);
                post_menu_action(ACT_OPACITY_BASE + pct as usize);
                true
            }
            MenuHit::None => true,
            MenuHit::Outside => {
                st.open = false;
                st.sub_open = false;
                st.hover_main = -1;
                st.hover_sub = -1;
                drop(st);
                post_to_ui(WM_APP_MENU_CLOSE);
                true
            }
        }
    }

    // ───────────────────────────── 钩子逻辑 ─────────────────────────────

    fn modifier_down(bit: u8) -> bool {
        let key = |vk: i32| -> bool {
            // SAFETY: GetAsyncKeyState 可任意线程调用。
            (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0
        };
        match bit {
            MOD_CTRL => key(0x11) || key(0xA2) || key(0xA3),
            MOD_ALT => key(0x12) || key(0xA4) || key(0xA5),
            MOD_SHIFT => key(0x10) || key(0xA0) || key(0xA1),
            MOD_WIN => key(0x5B) || key(0x5C),
            _ => false,
        }
    }

    fn trigger_down(t: &Trigger) -> bool {
        let m = t.modifiers;
        if m & MOD_CTRL != 0 && !modifier_down(MOD_CTRL) {
            return false;
        }
        if m & MOD_ALT != 0 && !modifier_down(MOD_ALT) {
            return false;
        }
        if m & MOD_SHIFT != 0 && !modifier_down(MOD_SHIFT) {
            return false;
        }
        if m & MOD_WIN != 0 && !modifier_down(MOD_WIN) {
            return false;
        }
        match t.vk {
            None => true,
            Some(vk) => (unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000) != 0,
        }
    }

    fn window_rect(hwnd: HWND) -> Option<PhysRect> {
        unsafe {
            let mut rc: RECT = std::mem::zeroed();
            if GetWindowRect(hwnd, &mut rc) == 0 {
                return None;
            }
            Some(PhysRect::new(
                rc.left,
                rc.top,
                rc.right - rc.left,
                rc.bottom - rc.top,
            ))
        }
    }

    fn monitor_info_for_point(pt: (i32, i32)) -> Option<MONITORINFO> {
        unsafe {
            let hmon = MonitorFromPoint(POINT { x: pt.0, y: pt.1 }, MONITOR_DEFAULTTONEAREST);
            if hmon.is_null() {
                return None;
            }
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut mi) == 0 {
                return None;
            }
            Some(mi)
        }
    }

    fn monitor_rect_for_point(pt: (i32, i32)) -> Option<PhysRect> {
        monitor_info_for_point(pt).map(|mi| {
            let r = mi.rcMonitor;
            PhysRect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
        })
    }

    fn monitor_work_for_point(pt: (i32, i32)) -> Option<PhysRect> {
        monitor_info_for_point(pt).map(|mi| {
            let r = mi.rcWork;
            PhysRect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
        })
    }

    /// 与目标 ASCII 字符串逐 UTF-16 单元比较，避免构造 `String`。
    fn utf16_eq(buf: &[u16], target: &str) -> bool {
        let mut enc = target.encode_utf16();
        for &c in buf {
            match enc.next() {
                Some(t) if t == c => {}
                _ => return false,
            }
        }
        enc.next().is_none()
    }

    /// 桌面 / 任务栏等外壳窗口，不参与拖动、缩放与排布。
    fn is_shell_class(buf: &[u16]) -> bool {
        utf16_eq(buf, "Progman")
            || utf16_eq(buf, "WorkerW")
            || utf16_eq(buf, "Shell_TrayWnd")
            || utf16_eq(buf, "Shell_SecondaryTrayWnd")
            || utf16_eq(buf, "Windows.UI.Core.CoreWindow")
    }

    /// 光标处的可操作顶层窗口（排除本进程窗口与桌面 / 任务栏外壳）。
    fn window_under(pt: (i32, i32)) -> Option<HWND> {
        unsafe {
            let point = POINT { x: pt.0, y: pt.1 };
            let h = windows_sys::Win32::UI::WindowsAndMessaging::WindowFromPoint(point);
            if h.is_null() {
                return None;
            }
            // 命中窗口可能属于本进程的覆盖层或外壳窗口，此时按 Z 序继续向下查找。
            let mut cand = h;
            for _ in 0..128 {
                let root = GetAncestor(cand, 2); // GA_ROOT
                let top = if root.is_null() { cand } else { root };
                if top.is_null() {
                    break;
                }
                let usable = IsWindowVisible(top) != 0
                    && IsIconic(top) == 0
                    && window_rect(top).is_some_and(|r| r.contains(pt.0, pt.1))
                    && {
                        let mut pid = 0u32;
                        GetWindowThreadProcessId(top, &mut pid);
                        if pid == 0 || pid == std::process::id() {
                            false
                        } else {
                            let mut buf = [0u16; 64];
                            let n = GetClassNameW(top, buf.as_mut_ptr(), buf.len() as i32);
                            !(n > 0 && is_shell_class(&buf[..n as usize]))
                        }
                    };
                if usable {
                    return Some(top);
                }
                let next: HWND = windows_sys::Win32::UI::WindowsAndMessaging::GetWindow(
                    top,
                    windows_sys::Win32::UI::WindowsAndMessaging::GW_HWNDNEXT,
                );
                if next.is_null() || next == top {
                    break;
                }
                cand = next;
            }
            None
        }
    }

    fn on_mouse_move(pt: (i32, i32)) -> bool {
        let Ok(guard) = CFG.read() else {
            return false;
        };
        let Some(cfg) = guard.as_ref() else {
            return false;
        };
        STATE.with(|cell| {
            let mut st = cell.borrow_mut();
            if let Some(d) = st.drag {
                let active = cfg.assist_enabled
                    && st.left_down
                    && cfg.assist_trigger.as_ref().is_some_and(|t| trigger_down(t));
                if !active {
                    st.drag = None;
                    return;
                }
                let x = pt.0 - d.dx;
                let y = pt.1 - d.dy;
                unsafe {
                    SetWindowPos(
                        d.target as HWND,
                        ptr::null_mut(),
                        x,
                        y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                return;
            }
            if let Some(r) = st.resize {
                let active = cfg.assist_enabled
                    && st.right_down
                    && cfg.assist_trigger.as_ref().is_some_and(|t| trigger_down(t));
                if !active {
                    st.resize = None;
                    return;
                }
                let dx = pt.0 - r.start_pt.0;
                let dy = pt.1 - r.start_pt.1;
                let s = scale();
                let nr = apply_resize(
                    r.start,
                    r.edges,
                    dx,
                    dy,
                    scaled(MIN_WINDOW_W, s),
                    scaled(MIN_WINDOW_H, s),
                );
                unsafe {
                    SetWindowPos(
                        r.target as HWND,
                        ptr::null_mut(),
                        nr.x,
                        nr.y,
                        nr.w,
                        nr.h,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                return;
            }
            if st.arrange.is_some() {
                // 左键已松开则结束本次拖动观察。
                if !st.left_down {
                    st.arrange = None;
                    ui_hide_arrange();
                    return;
                }
                let a = st.arrange.as_mut().unwrap();
                if !a.tracking {
                    match window_rect(a.target as HWND) {
                        Some(rect) if rect != a.start_rect => a.tracking = true,
                        _ => return,
                    }
                }
                // 排布覆盖层仅在拖动窗口且按住排布快捷键时显示；拖动过程中按下快捷键同样生效。
                let active = cfg.arrange_enabled
                    && cfg
                        .arrange_trigger
                        .as_ref()
                        .is_some_and(|t| trigger_down(t));
                if !active {
                    a.expanded = false;
                    a.hot = None;
                    ui_hide_arrange();
                    return;
                }
                let s = scale();
                let layouts = &cfg.layouts;
                let Some(mon) = monitor_rect_for_point(pt) else {
                    return;
                };
                let strip = trigger_strip_rect(mon, layouts, s);
                let bar = bar_layout(mon, layouts, s).bar;
                if !a.expanded {
                    // 光标进入顶部感应条时展开布局选择窗口。
                    if strip.contains(pt.0, pt.1) {
                        a.expanded = true;
                        let hot = hit_bar(mon, layouts, s, pt.0, pt.1);
                        a.hot = hot;
                        ui_set_arrange(2, mon, hot);
                    } else {
                        a.hot = None;
                        ui_set_arrange(1, mon, None);
                    }
                } else {
                    // 展开后以排布条所在区域（自屏幕顶部至排布条底部）为保持范围，
                    // 光标在顶部感应条与布局选择窗口之间移动时不会闪烁收起。
                    let within =
                        pt.0 >= bar.x && pt.0 < bar.right() && pt.1 >= mon.y && pt.1 < bar.bottom();
                    if within {
                        let hot = hit_bar(mon, layouts, s, pt.0, pt.1);
                        a.hot = hot;
                        ui_set_arrange(2, mon, hot);
                    } else {
                        a.expanded = false;
                        a.hot = None;
                        ui_set_arrange(1, mon, None);
                    }
                }
            }
        });
        // 注意：移动事件必须放行给系统。低级鼠标钩子返回非零会阻止系统更新光标位置，
        // 导致拖动时光标停在原地、窗口随钩子坐标抖动而无法正常跟随。
        false
    }

    fn on_left_down(pt: (i32, i32)) -> bool {
        let Ok(guard) = CFG.read() else {
            return false;
        };
        let Some(cfg) = guard.as_ref() else {
            return false;
        };
        let busy = STATE.with(|c| {
            let st = c.borrow();
            st.arrange.is_some() || st.drag.is_some() || st.resize.is_some()
        });
        if busy {
            return false;
        }
        if cfg.assist_enabled && cfg.assist_trigger.as_ref().is_some_and(|t| trigger_down(t)) {
            let Some(h) = window_under(pt) else {
                return false;
            };
            // 最大化窗口先还原，再按其还原后的矩形计算抓取偏移，否则 SetWindowPos
            // 只会改变还原位置而窗口仍保持最大化，表现为抖动且拖不动。
            unsafe {
                if IsZoomed(h) != 0 {
                    ShowWindow(h, SW_RESTORE);
                }
            }
            let Some(rect) = window_rect(h) else {
                return false;
            };
            STATE.with(|c| {
                c.borrow_mut().drag = Some(MoveDrag {
                    target: h as isize,
                    // 最大化窗口还原后光标可能已落在还原矩形之外，限制抓取偏移使光标保持在窗口内。
                    dx: (pt.0 - rect.x).clamp(0, rect.w.saturating_sub(1)),
                    dy: (pt.1 - rect.y).clamp(0, rect.h.saturating_sub(1)),
                });
            });
            return true;
        }
        if cfg.arrange_enabled {
            // 不论此刻是否按住排布快捷键都记录本次拖动，以便拖动过程中按下快捷键也能显示
            // 顶部感应条；不吞事件，让系统按标题栏正常拖动窗口。
            if let Some(h) = window_under(pt)
                && let Some(rect) = window_rect(h)
            {
                STATE.with(|c| {
                    c.borrow_mut().arrange = Some(ArrangeDrag {
                        target: h as isize,
                        start_rect: rect,
                        tracking: false,
                        expanded: false,
                        hot: None,
                    });
                });
            }
        }
        false
    }

    fn on_left_up(pt: (i32, i32)) -> bool {
        let swallow_left = STATE.with(|c| {
            let mut st = c.borrow_mut();
            if st.left_swallow {
                st.left_swallow = false;
                true
            } else {
                false
            }
        });
        if swallow_left {
            return true;
        }
        STATE.with(|cell| {
            let mut st = cell.borrow_mut();
            if let Some(a) = st.arrange.take() {
                let hit = if a.expanded { a.hot } else { None };
                if let Some((kind, zix)) = hit
                    && let Some(work) = monitor_work_for_point(pt)
                    && let Some(rect) = placed_rect(work, kind, zix)
                {
                    // 原生窗口拖动在松开按键后才会最终落位；延迟一小段时间再放置，
                    // 避免被系统移动循环的最终位置覆盖。
                    if let Ok(mut g) = UI_STATE.lock() {
                        g.pending = Some(PendingPlace {
                            target: a.target,
                            rect,
                        });
                    }
                    ui_hide_arrange();
                    post_to_ui(WM_APP_ARRANGE);
                } else {
                    ui_hide_arrange();
                }
                return false;
            }
            if st.drag.take().is_some() {
                return true;
            }
            if st.resize.take().is_some() {
                return true;
            }
            false
        })
    }

    fn on_right_down(pt: (i32, i32)) -> bool {
        let Ok(guard) = CFG.read() else {
            return false;
        };
        let Some(cfg) = guard.as_ref() else {
            return false;
        };
        let busy = STATE.with(|c| {
            let st = c.borrow();
            st.arrange.is_some() || st.drag.is_some() || st.resize.is_some()
        });
        if busy {
            return false;
        }
        if cfg.assist_enabled && cfg.assist_trigger.as_ref().is_some_and(|t| trigger_down(t)) {
            let Some(h) = window_under(pt) else {
                return false;
            };
            // 最大化窗口无法直接改变大小，先还原再按还原后的窗口计算九宫格区域。
            unsafe {
                if IsZoomed(h) != 0 {
                    ShowWindow(h, SW_RESTORE);
                }
            }
            let Some(rect) = window_rect(h) else {
                return false;
            };
            let nx = (pt.0 - rect.x) as f32 / rect.w.max(1) as f32;
            let ny = (pt.1 - rect.y) as f32 / rect.h.max(1) as f32;
            let edges = resize_edges(nx, ny);
            STATE.with(|c| {
                c.borrow_mut().resize = Some(ResizeDrag {
                    target: h as isize,
                    start: rect,
                    start_pt: pt,
                    edges,
                });
            });
            return true;
        }
        false
    }

    fn on_right_up() -> bool {
        STATE.with(|c| {
            let mut st = c.borrow_mut();
            if st.right_swallow {
                st.right_swallow = false;
                return true;
            }
            st.resize.take().is_some()
        })
    }

    fn on_middle_down(pt: (i32, i32)) -> bool {
        let Ok(guard) = CFG.read() else {
            return false;
        };
        let Some(cfg) = guard.as_ref() else {
            return false;
        };
        if cfg.assist_enabled && cfg.assist_trigger.as_ref().is_some_and(|t| trigger_down(t)) {
            let Some(h) = window_under(pt) else {
                return false;
            };
            if let Ok(mut g) = UI_STATE.lock() {
                g.menu = Some(MenuReq {
                    hwnd: h as isize,
                    x: pt.0,
                    y: pt.1,
                });
            }
            post_to_ui(WM_APP_MENU);
            STATE.with(|c| c.borrow_mut().middle_swallow = true);
            return true;
        }
        false
    }

    fn on_middle_up() -> bool {
        STATE.with(|c| {
            let mut st = c.borrow_mut();
            if st.middle_swallow {
                st.middle_swallow = false;
                true
            } else {
                false
            }
        })
    }

    fn handle_hook(msg: u32, lparam: LPARAM) -> bool {
        let pt = match msg {
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP
            | WM_MBUTTONDOWN | WM_MBUTTONUP => unsafe {
                let ms = &*(lparam as *const MSLLHOOKSTRUCT);
                (ms.pt.x, ms.pt.y)
            },
            _ => return false,
        };
        STATE.with(|c| {
            let mut st = c.borrow_mut();
            match msg {
                WM_LBUTTONDOWN => st.left_down = true,
                WM_LBUTTONUP => st.left_down = false,
                WM_RBUTTONDOWN => st.right_down = true,
                WM_RBUTTONUP => st.right_down = false,
                _ => {}
            }
        });
        if menu_is_open() {
            return match msg {
                WM_MOUSEMOVE => {
                    hook_menu_move(pt);
                    false
                }
                WM_LBUTTONDOWN => hook_menu_click(pt),
                // 菜单打开期间吞掉按键释放，避免下层窗口收到无配对的释放消息。
                WM_LBUTTONUP => {
                    STATE.with(|c| c.borrow_mut().left_swallow = false);
                    true
                }
                WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
                    if msg == WM_RBUTTONDOWN {
                        set_swallow(false, true, false);
                    } else {
                        set_swallow(false, false, true);
                    }
                    hook_close_menu();
                    true
                }
                WM_RBUTTONUP | WM_MBUTTONUP => {
                    STATE.with(|c| {
                        let mut st = c.borrow_mut();
                        st.right_swallow = false;
                        st.middle_swallow = false;
                    });
                    true
                }
                _ => false,
            };
        }
        match msg {
            WM_MOUSEMOVE => on_mouse_move(pt),
            WM_LBUTTONDOWN => on_left_down(pt),
            WM_LBUTTONUP => on_left_up(pt),
            WM_RBUTTONDOWN => on_right_down(pt),
            WM_RBUTTONUP => on_right_up(),
            WM_MBUTTONDOWN => on_middle_down(pt),
            WM_MBUTTONUP => on_middle_up(),
            _ => false,
        }
    }

    unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 && handle_hook(wparam as u32, lparam) {
            return 1;
        }
        unsafe { CallNextHookEx(ptr::null_mut(), code, wparam, lparam) }
    }

    // ───────────────────────────── GDI 绘制 ─────────────────────────────

    #[derive(Clone, Copy)]
    struct Colors {
        accent: u32,
        panel: u32,
        border: u32,
        text: u32,
        hover: u32,
        sep: u32,
        zone: u32,
        /// 顶部感应条使用的浅主题色（强调色与底色混合）。
        soft: u32,
    }

    fn rgb_to_colorref(hex: u32) -> u32 {
        let r = (hex >> 16) & 0xff;
        let g = (hex >> 8) & 0xff;
        let b = hex & 0xff;
        r | (g << 8) | (b << 16)
    }

    /// 在两个 COLORREF 之间按 `t`（0..1）线性混合。
    fn mix_colorref(a: u32, b: u32, t: f32) -> u32 {
        let t = t.clamp(0.0, 1.0);
        let channel = |shift: u32| -> u32 {
            let x = ((a >> shift) & 0xff) as f32;
            let y = ((b >> shift) & 0xff) as f32;
            ((x * (1.0 - t) + y * t).round() as u32).clamp(0, 255) << shift
        };
        channel(0) | channel(8) | channel(16)
    }

    fn colors() -> Colors {
        let (dark, accent_hex) = CFG
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|c| (c.dark, c.accent)))
            .unwrap_or((true, 0x60a5fa));
        let accent_hex = accent_hex & 0x00ff_ffff;
        let accent = rgb_to_colorref(accent_hex);
        if dark {
            let panel = rgb_to_colorref(0x252830);
            Colors {
                accent,
                panel,
                border: rgb_to_colorref(0x3a3f4b),
                text: rgb_to_colorref(0xf2f4f8),
                hover: rgb_to_colorref(0x343b49),
                sep: rgb_to_colorref(0x3a3f4b),
                zone: rgb_to_colorref(0x3a4150),
                soft: mix_colorref(panel, accent, 0.34),
            }
        } else {
            let white = rgb_to_colorref(0xffffff);
            Colors {
                accent,
                panel: white,
                border: rgb_to_colorref(0xc9cfd9),
                text: rgb_to_colorref(0x1b1f27),
                hover: rgb_to_colorref(0xe4eaf4),
                sep: rgb_to_colorref(0xd8dde6),
                zone: rgb_to_colorref(0xcdd5e1),
                soft: mix_colorref(white, accent, 0.18),
            }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn fill_rect(hdc: *mut c_void, x: i32, y: i32, w: i32, h: i32, color: u32) {
        if w <= 0 || h <= 0 {
            return;
        }
        unsafe {
            let brush = CreateSolidBrush(color);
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
            DeleteObject(brush);
        }
    }

    fn round_rgn(x: i32, y: i32, w: i32, h: i32, radius: i32) -> *mut c_void {
        let r = radius.max(1);
        unsafe { CreateRoundRectRgn(x, y, x + w, y + h, r * 2, r * 2) }
    }

    /// 绘制 8px 圆角填充矩形（用于覆盖层内的元素与高亮）。
    fn fill_round(hdc: *mut c_void, x: i32, y: i32, w: i32, h: i32, color: u32, radius: i32) {
        if w <= 0 || h <= 0 {
            return;
        }
        unsafe {
            let rgn = round_rgn(x, y, w, h, radius);
            if rgn.is_null() {
                return;
            }
            let brush = CreateSolidBrush(color);
            if !brush.is_null() {
                FillRgn(hdc, rgn, brush);
                DeleteObject(brush);
            }
            DeleteObject(rgn);
        }
    }

    /// 绘制 8px 圆角描边矩形。
    fn frame_round(hdc: *mut c_void, x: i32, y: i32, w: i32, h: i32, color: u32, radius: i32) {
        if w <= 0 || h <= 0 {
            return;
        }
        unsafe {
            let rgn = round_rgn(x, y, w, h, radius);
            if rgn.is_null() {
                return;
            }
            let brush = CreateSolidBrush(color);
            if !brush.is_null() {
                FrameRgn(hdc, rgn, brush, 1, 1);
                DeleteObject(brush);
            }
            DeleteObject(rgn);
        }
    }

    /// 为覆盖层窗口设置 8px 圆角窗口区域（窗口形状随尺寸同步更新）。
    fn set_round_window_region(hwnd: HWND, w: i32, h: i32, radius: i32) {
        if hwnd.is_null() || w <= 0 || h <= 0 {
            return;
        }
        unsafe {
            let r = radius.max(1);
            let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, r * 2, r * 2);
            if !rgn.is_null() {
                SetWindowRgn(hwnd, rgn, 1);
            }
        }
    }

    /// 单个圆角矩形窗口区域。
    fn round_region(w: i32, h: i32, s: f32) -> *mut c_void {
        let r = scaled(UI_RADIUS, s).max(1);
        unsafe { CreateRoundRectRgn(0, 0, w + 1, h + 1, r * 2, r * 2) }
    }

    /// 菜单窗口区域：主菜单为圆角矩形，二级菜单展开时与右侧圆角矩形合并。
    fn menu_region(m: &MenuMetrics, sub_open: bool, s: f32) -> *mut c_void {
        unsafe {
            let r = scaled(UI_RADIUS, s).max(1);
            let main = CreateRoundRectRgn(0, 0, m.main_w + 1, m.main_h + 1, r * 2, r * 2);
            if !sub_open {
                return main;
            }
            let sub = CreateRoundRectRgn(
                m.main_w - 2,
                0,
                m.main_w + m.sub_w + 1,
                m.sub_h + 1,
                r * 2,
                r * 2,
            );
            if sub.is_null() {
                return main;
            }
            if !main.is_null() {
                CombineRgn(main, main, sub, RGN_OR);
            }
            DeleteObject(sub);
            main
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text(
        hdc: *mut c_void,
        text: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        color: u32,
        size_px: i32,
        flags: u32,
    ) {
        if text.is_empty() || w <= 0 || h <= 0 {
            return;
        }
        unsafe {
            let face = wide("Microsoft YaHei UI");
            let font = CreateFontW(
                -size_px.max(8),
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                face.as_ptr(),
            );
            if font.is_null() {
                return;
            }
            let old = SelectObject(hdc, font);
            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, color);
            let wtext = wide(text);
            let mut rc = RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            };
            DrawTextW(hdc, wtext.as_ptr(), wtext.len() as i32 - 1, &mut rc, flags);
            SelectObject(hdc, old);
            DeleteObject(font);
        }
    }

    fn paint_bar(hwnd: HWND) {
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let (cw, ch) = (rc.right - rc.left, rc.bottom - rc.top);
            let (stage, monitor, hot_kind, hot_zone) = match UI_STATE.lock() {
                Ok(g) => (g.stage, g.monitor, g.hot_kind, g.hot_zone),
                Err(_) => (0, PhysRect::new(0, 0, 0, 0), None, 0),
            };
            let c = colors();
            let s = scale();
            let radius = scaled(UI_RADIUS, s);
            if stage == 1 {
                // 顶部感应条：浅主题色圆角条，宽度与内部布局预览的实际内容宽度一致。
                fill_round(hdc, 0, 0, cw, ch, c.soft, radius);
                frame_round(hdc, 0, 0, cw, ch, c.accent, radius);
            } else if stage == 2 {
                let layouts = cur_layouts();
                let bl = bar_layout(monitor, &layouts, s);
                fill_round(hdc, 0, 0, cw, ch, c.panel, radius);
                frame_round(hdc, 0, 0, cw, ch, c.border, radius);
                // 排布条窗口原点在 bl.bar 的屏幕坐标处（不是显示器原点），
                // 所有绘制坐标必须相对窗口原点换算，否则缩略图整体偏移被裁切。
                // 仿 Win11 布局选择 UI：每套布局只绘制若干圆角小区域，不再额外包裹外框。
                let gap = scaled(4, s);
                let zone_line = mix_colorref(c.zone, c.text, 0.28);
                for thumb in &bl.thumbs {
                    for (ix, zr) in zone_rects(thumb.rect, thumb.kind).iter().enumerate() {
                        let lr = bar_local(bl.bar, *zr);
                        let zx = lr.x + gap / 2;
                        let zy = lr.y + gap / 2;
                        let zw = (lr.w - gap).max(1);
                        let zh = (lr.h - gap).max(1);
                        let zr_radius = scaled(4, s).min(zw.min(zh) / 2).max(1);
                        let hot = hot_kind == Some(thumb.kind) && hot_zone == ix;
                        if hot {
                            // 鼠标落在具体小区域时以灰色 30% 透明度（70% 不透明）叠加预览。
                            let gray = rgb_to_colorref(0x808080);
                            let fill = mix_colorref(c.zone, gray, 0.70);
                            fill_round(hdc, zx, zy, zw, zh, fill, zr_radius);
                            frame_round(
                                hdc,
                                zx,
                                zy,
                                zw,
                                zh,
                                mix_colorref(fill, c.text, 0.30),
                                zr_radius,
                            );
                        } else {
                            fill_round(hdc, zx, zy, zw, zh, c.zone, zr_radius);
                            frame_round(hdc, zx, zy, zw, zh, zone_line, zr_radius);
                        }
                    }
                }
            }
            EndPaint(hwnd, &mut ps);
        }
    }

    fn target_is_topmost(target: isize) -> bool {
        if target == 0 {
            return false;
        }
        unsafe {
            let ex = GetWindowLongPtrW(target as HWND, GWL_EXSTYLE) as usize;
            (ex & WS_EX_TOPMOST as usize) != 0
        }
    }

    /// 「结束进程」二次确认面板。
    fn paint_confirm(hdc: *mut c_void, st: &MenuState, c: Colors, s: f32) {
        let cm = confirm_metrics(s);
        let rgn = round_region(cm.w, cm.h, s);
        if !rgn.is_null() {
            unsafe {
                let brush = CreateSolidBrush(c.panel);
                if !brush.is_null() {
                    FillRgn(hdc, rgn, brush);
                    DeleteObject(brush);
                }
                let border = CreateSolidBrush(c.border);
                if !border.is_null() {
                    FrameRgn(hdc, rgn, border, 1, 1);
                    DeleteObject(border);
                }
                DeleteObject(rgn);
            }
        }
        let dim = mix_colorref(c.text, c.panel, 0.35);
        draw_text(
            hdc,
            "结束该进程？",
            cm.msg.0,
            cm.msg.1,
            cm.msg.2,
            cm.msg.3,
            c.text,
            scaled(14, s),
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        let name = process_exe_name(st.target as HWND);
        let desc = if name.is_empty() {
            "此操作无法撤销".to_string()
        } else {
            format!("{name} · 无法撤销")
        };
        draw_text(
            hdc,
            &desc,
            cm.desc.0,
            cm.desc.1,
            cm.desc.2,
            cm.desc.3,
            dim,
            scaled(11, s),
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        let btn_radius = scaled(6, s);
        let (cx, cy, cw_, ch_) = cm.cancel;
        let cancel_bg = if st.hover_confirm == 0 {
            c.hover
        } else {
            mix_colorref(c.panel, c.hover, 0.55)
        };
        fill_round(hdc, cx, cy, cw_, ch_, cancel_bg, btn_radius);
        frame_round(
            hdc,
            cx,
            cy,
            cw_,
            ch_,
            if st.hover_confirm == 0 {
                c.accent
            } else {
                c.border
            },
            btn_radius,
        );
        draw_text(
            hdc,
            "取消",
            cx,
            cy,
            cw_,
            ch_,
            c.text,
            scaled(12, s),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        let (kx, ky, kw, kh) = cm.kill;
        let red = rgb_to_colorref(0xe5484d);
        let kill_bg = if st.hover_confirm == 1 {
            mix_colorref(red, rgb_to_colorref(0xffffff), 0.16)
        } else {
            red
        };
        fill_round(hdc, kx, ky, kw, kh, kill_bg, btn_radius);
        draw_text(
            hdc,
            "结束进程",
            kx,
            ky,
            kw,
            kh,
            rgb_to_colorref(0xffffff),
            scaled(12, s),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    fn paint_menu(hwnd: HWND) {
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let c = colors();
            let s = scale();
            let radius = scaled(UI_RADIUS, s);
            let m = menu_metrics(s);
            let st = MENU.lock().map(|g| *g).unwrap_or_default();
            if st.confirm {
                paint_confirm(hdc, &st, c, s);
                EndPaint(hwnd, &mut ps);
                return;
            }
            // 按主菜单 / 二级菜单各自的矩形绘制合并区域：二级菜单较矮时其下方保持透明。
            let rgn = menu_region(&m, st.sub_open, s);
            if !rgn.is_null() {
                let brush = CreateSolidBrush(c.panel);
                if !brush.is_null() {
                    FillRgn(hdc, rgn, brush);
                    DeleteObject(brush);
                }
                let border = CreateSolidBrush(c.border);
                if !border.is_null() {
                    FrameRgn(hdc, rgn, border, 1, 1);
                    DeleteObject(border);
                }
                DeleteObject(rgn);
            }
            let focus_on = FOCUS_ACTIVE.load(Ordering::Relaxed)
                && FOCUS_TARGET.load(Ordering::Relaxed) == st.target;
            for (ix, item) in m.items.iter().enumerate() {
                let hovered = st.hover_main == ix as i32;
                if hovered {
                    fill_round(
                        hdc,
                        m.pad / 2,
                        item.y0 + 1,
                        m.main_w - m.pad,
                        item.y1 - item.y0 - 2,
                        c.hover,
                        radius,
                    );
                }
                draw_text(
                    hdc,
                    item.label,
                    m.pad + 4,
                    item.y0,
                    m.main_w - m.pad - 4,
                    item.y1 - item.y0,
                    c.text,
                    scaled(13, s),
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                let mark = match item.action {
                    MenuAction::Pin if target_is_topmost(st.target) => Some("✓"),
                    MenuAction::Focus if focus_on => Some("✓"),
                    MenuAction::OpacityMenu => Some("›"),
                    _ => None,
                };
                if let Some(mark) = mark {
                    draw_text(
                        hdc,
                        mark,
                        m.main_w - m.pad - 14,
                        item.y0,
                        14,
                        item.y1 - item.y0,
                        c.accent,
                        scaled(13, s),
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }
            }
            for (y, h) in &m.seps {
                fill_rect(hdc, m.pad, y + h / 2, m.main_w - m.pad * 2, 1, c.sep);
            }
            if st.sub_open {
                let sx = m.main_w;
                let sh = m.sub_h;
                fill_rect(hdc, sx, 1, 1, sh - 2, c.sep);
                for (ix, (y0, y1, pct)) in m.sub_items.iter().enumerate() {
                    if st.hover_sub == ix as i32 {
                        fill_round(
                            hdc,
                            sx + m.pad / 2,
                            *y0 + 1,
                            m.sub_w - m.pad,
                            y1 - y0 - 2,
                            c.hover,
                            radius,
                        );
                    }
                    let label = if *pct >= 100 {
                        "不透明".to_string()
                    } else {
                        format!("{pct}%")
                    };
                    draw_text(
                        hdc,
                        &label,
                        sx + m.pad + 4,
                        *y0,
                        m.sub_w - m.pad - 4,
                        y1 - y0,
                        c.text,
                        scaled(13, s),
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }
            }
            EndPaint(hwnd, &mut ps);
        }
    }

    fn paint_mask(hwnd: HWND) {
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            fill_rect(hdc, 0, 0, rc.right, rc.bottom, rgb_to_colorref(0x000000));
            EndPaint(hwnd, &mut ps);
        }
    }

    // ───────────────────────────── 窗口动作 ─────────────────────────────

    fn apply_opacity(target: HWND, pct: u32) {
        unsafe {
            let ex = GetWindowLongPtrW(target, GWL_EXSTYLE) as usize;
            if ex & WS_EX_LAYERED as usize == 0 {
                let _ =
                    SetWindowLongPtrW(target, GWL_EXSTYLE, (ex | WS_EX_LAYERED as usize) as isize);
            }
            let alpha = ((pct.clamp(10, 100) * 255 + 50) / 100).clamp(1, 255) as u8;
            SetLayeredWindowAttributes(target, 0, alpha, LWA_ALPHA);
        }
    }

    fn process_exe_path(target: HWND) -> Option<String> {
        unsafe {
            let mut pid = 0u32;
            GetWindowThreadProcessId(target, &mut pid);
            if pid == 0 {
                return None;
            }
            let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if proc.is_null() {
                return None;
            }
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(proc, 0, buf.as_mut_ptr(), &mut len);
            CloseHandle(proc);
            if ok == 0 || len == 0 {
                return None;
            }
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        }
    }

    fn process_exe_name(target: HWND) -> String {
        process_exe_path(target)
            .and_then(|p| {
                std::path::Path::new(&p)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
            })
            .unwrap_or_default()
    }

    /// 枚举当前可见的资源管理器文件夹窗口（CabinetWClass）。
    fn cabinet_windows() -> Vec<isize> {
        let mut list: Vec<isize> = Vec::new();
        unsafe {
            EnumWindows(
                Some(enum_cabinet_windows),
                &mut list as *mut Vec<isize> as LPARAM,
            );
        }
        list
    }

    unsafe extern "system" fn enum_cabinet_windows(hwnd: HWND, lparam: LPARAM) -> i32 {
        unsafe {
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            let mut buf = [0u16; 64];
            let n = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if n > 0 && utf16_eq(&buf[..n as usize], "CabinetWClass") {
                let list = &mut *(lparam as *mut Vec<isize>);
                list.push(hwnd as isize);
            }
        }
        1
    }

    fn window_title(hwnd: HWND) -> String {
        unsafe {
            let len = GetWindowTextLengthW(hwnd);
            if len <= 0 {
                return String::new();
            }
            let mut buf = vec![0u16; len as usize + 1];
            let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if n <= 0 {
                return String::new();
            }
            String::from_utf16_lossy(&buf[..n as usize])
        }
    }

    /// 将目标窗口切换为前台并聚焦（最小化时先还原）。
    fn force_foreground(hwnd: HWND) {
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            } else {
                ShowWindow(hwnd, SW_SHOW);
            }
            let cur = GetCurrentThreadId();
            let fg = GetForegroundWindow();
            let fg_tid = if fg.is_null() {
                0
            } else {
                GetWindowThreadProcessId(fg, ptr::null_mut())
            };
            let target_tid = GetWindowThreadProcessId(hwnd, ptr::null_mut());
            if fg_tid != 0 && fg_tid != cur {
                AttachThreadInput(cur, fg_tid, 1);
            }
            if target_tid != 0 && target_tid != cur {
                AttachThreadInput(cur, target_tid, 1);
            }
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
            // 先置顶再取消置顶，保证资源管理器不会被其它置顶窗口压住并稳定获得焦点。
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
            SetWindowPos(
                hwnd,
                HWND_NOTOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
            SetForegroundWindow(hwnd);
            if target_tid != 0 && target_tid != cur {
                AttachThreadInput(cur, target_tid, 0);
            }
            if fg_tid != 0 && fg_tid != cur {
                AttachThreadInput(cur, fg_tid, 0);
            }
        }
    }

    fn reveal_process(target: HWND) {
        let Some(path) = process_exe_path(target) else {
            return;
        };
        let folder = std::path::Path::new(&path)
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let existing = cabinet_windows();
        // 资源管理器 /select 参数定位到具体 exe：使用 raw_arg 原样传递 `/select,"路径"`，
        // 避免带空格的路径被 Command 二次转义后 Explorer 只打开默认窗口。
        let escaped = path.replace('"', "");
        let _ = std::process::Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{escaped}\""))
            .spawn();
        if let Ok(mut g) = REVEAL.lock() {
            *g = Some(RevealState {
                folder,
                existing,
                ticks: 0,
                focused: 0,
            });
        }
        let host = HOST_HWND.load(Ordering::Acquire);
        if host != 0 {
            unsafe {
                SetTimer(host as HWND, TIMER_REVEAL, 60, None);
            }
        }
    }

    /// 轮询等待资源管理器打开目标文件夹并聚焦；连续聚焦两次以覆盖资源管理器自身的激活时序。
    fn reveal_tick() {
        let host = HOST_HWND.load(Ordering::Acquire) as HWND;
        let Ok(mut guard) = REVEAL.lock() else {
            return;
        };
        let Some(st) = guard.as_mut() else {
            if !host.is_null() {
                unsafe {
                    KillTimer(host, TIMER_REVEAL);
                }
            }
            return;
        };
        st.ticks += 1;
        let wins = cabinet_windows();
        let folder = st.folder.to_lowercase();
        let mut found: Option<isize> = None;
        if !folder.is_empty() {
            // 资源管理器标题在不同系统语言下可能是「文件夹」或「文件夹 - 文件资源管理器」等。
            let prefix_space = format!("{folder} ");
            let prefix_dash = format!("{folder} - ");
            let prefix_endash = format!("{folder} – ");
            for &h in &wins {
                let title = window_title(h as HWND).to_lowercase();
                if title == folder
                    || title.starts_with(&prefix_space)
                    || title.starts_with(&prefix_dash)
                    || title.starts_with(&prefix_endash)
                {
                    found = Some(h);
                    break;
                }
            }
        }
        if found.is_none() && st.ticks >= 25 {
            // 标题未匹配时回退到新出现的资源管理器窗口。
            found = wins.iter().copied().find(|h| !st.existing.contains(h));
        }
        if let Some(h) = found {
            force_foreground(h as HWND);
            st.focused += 1;
            if st.focused >= 2 {
                *guard = None;
                if !host.is_null() {
                    unsafe {
                        KillTimer(host, TIMER_REVEAL);
                    }
                }
            }
            return;
        }
        if st.ticks >= 60 {
            *guard = None;
            if !host.is_null() {
                unsafe {
                    KillTimer(host, TIMER_REVEAL);
                }
            }
        }
    }

    fn kill_process(target: HWND) {
        unsafe {
            let mut pid = 0u32;
            GetWindowThreadProcessId(target, &mut pid);
            if pid == 0 {
                return;
            }
            let proc = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if proc.is_null() {
                return;
            }
            TerminateProcess(proc, 1);
            CloseHandle(proc);
        }
    }

    fn center_window(target: HWND) {
        unsafe {
            let Some(rect) = window_rect(target) else {
                return;
            };
            let hmon = MonitorFromPoint(
                POINT {
                    x: rect.x + rect.w / 2,
                    y: rect.y + rect.h / 2,
                },
                MONITOR_DEFAULTTONEAREST,
            );
            if hmon.is_null() {
                return;
            }
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut mi) == 0 {
                return;
            }
            let r = mi.rcWork;
            let work = PhysRect::new(r.left, r.top, r.right - r.left, r.bottom - r.top);
            let nr = centered_rect(work, rect.w, rect.h);
            SetWindowPos(
                target,
                ptr::null_mut(),
                nr.x,
                nr.y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    fn toggle_topmost(target: HWND) {
        unsafe {
            let ex = GetWindowLongPtrW(target, GWL_EXSTYLE) as usize;
            let is_top = ex & WS_EX_TOPMOST as usize != 0;
            let after = if is_top { HWND_NOTOPMOST } else { HWND_TOPMOST };
            SetWindowPos(
                target,
                after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    // ───────────────────────────── 聚焦窗口遮罩 ─────────────────────────────

    fn update_focus_mask() {
        let raw = FOCUS_TARGET.load(Ordering::Relaxed);
        let mask = MASK_HWND.load(Ordering::Acquire);
        if raw == 0 {
            if mask != 0 {
                unsafe {
                    ShowWindow(mask as HWND, SW_HIDE);
                }
            }
            return;
        }
        if mask == 0 {
            return;
        }
        let target = raw as HWND;
        unsafe {
            if IsWindow(target) == 0 || IsWindowVisible(target) == 0 || IsIconic(target) != 0 {
                deactivate_focus();
                return;
            }
            let mut rc: RECT = std::mem::zeroed();
            if GetWindowRect(target, &mut rc) == 0 {
                deactivate_focus();
                return;
            }
            let cur = PhysRect::new(rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top);
            let changed = FOCUS_LAST.lock().map(|g| *g != cur).unwrap_or(true);
            if !changed {
                return;
            }
            if let Ok(mut g) = FOCUS_LAST.lock() {
                *g = cur;
            }
            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            if vw <= 0 || vh <= 0 {
                return;
            }
            let full = CreateRectRgn(0, 0, vw, vh);
            if full.is_null() {
                return;
            }
            let hole = CreateRectRgn(
                cur.x - vx,
                cur.y - vy,
                cur.x - vx + cur.w,
                cur.y - vy + cur.h,
            );
            if !hole.is_null() {
                CombineRgn(full, full, hole, RGN_DIFF);
                DeleteObject(hole);
            }
            SetWindowRgn(mask as HWND, full, 1);
        }
    }

    fn activate_focus(target: isize) {
        let mask = MASK_HWND.load(Ordering::Acquire);
        if mask == 0 || target == 0 {
            return;
        }
        FOCUS_TARGET.store(target, Ordering::Relaxed);
        FOCUS_ACTIVE.store(true, Ordering::Relaxed);
        if let Ok(mut g) = FOCUS_LAST.lock() {
            *g = PhysRect::new(0, 0, 0, 0);
        }
        unsafe {
            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            SetWindowPos(
                mask as HWND,
                HWND_TOPMOST,
                vx,
                vy,
                vw.max(1),
                vh.max(1),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            SetLayeredWindowAttributes(mask as HWND, 0, MASK_ALPHA, LWA_ALPHA);
            let host = HOST_HWND.load(Ordering::Acquire);
            if host != 0 {
                SetTimer(host as HWND, TIMER_FOCUS, 16, None);
            }
            update_focus_mask();
            InvalidateRect(mask as HWND, ptr::null(), 0);
            UpdateWindow(mask as HWND);
        }
    }

    fn deactivate_focus() {
        FOCUS_TARGET.store(0, Ordering::Relaxed);
        FOCUS_ACTIVE.store(false, Ordering::Relaxed);
        unsafe {
            let host = HOST_HWND.load(Ordering::Acquire);
            if host != 0 {
                KillTimer(host as HWND, TIMER_FOCUS);
            }
            let mask = MASK_HWND.load(Ordering::Acquire);
            if mask != 0 {
                ShowWindow(mask as HWND, SW_HIDE);
            }
        }
    }

    fn toggle_focus(target: isize) {
        if target == 0 {
            return;
        }
        if FOCUS_ACTIVE.load(Ordering::Relaxed) && FOCUS_TARGET.load(Ordering::Relaxed) == target {
            deactivate_focus();
        } else {
            activate_focus(target);
        }
    }

    // ───────────────────────────── UI 线程 ─────────────────────────────

    fn ui_apply_arrange() {
        let host = HOST_HWND.load(Ordering::Acquire) as HWND;
        let bar = BAR_HWND.load(Ordering::Acquire) as HWND;
        let (stage, monitor) = match UI_STATE.lock() {
            Ok(g) => (g.stage, g.monitor),
            Err(_) => return,
        };
        let has_pending = UI_STATE
            .lock()
            .map(|g| g.pending.is_some())
            .unwrap_or(false);
        if has_pending && !host.is_null() {
            unsafe {
                SetTimer(host, TIMER_PLACE, 90, None);
            }
        }
        if bar.is_null() {
            return;
        }
        if stage == 0 {
            unsafe {
                ShowWindow(bar, SW_HIDE);
            }
            return;
        }
        let s = scale();
        let layouts = cur_layouts();
        let rect = if stage == 1 {
            trigger_strip_rect(monitor, &layouts, s)
        } else {
            bar_layout(monitor, &layouts, s).bar
        };
        unsafe {
            SetWindowPos(
                bar,
                HWND_TOPMOST,
                rect.x,
                rect.y,
                rect.w,
                rect.h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        set_round_window_region(bar, rect.w, rect.h, scaled(UI_RADIUS, s));
        unsafe {
            InvalidateRect(bar, ptr::null(), 0);
            UpdateWindow(bar);
        }
    }

    fn run_pending_place() {
        if let Ok(mut g) = UI_STATE.lock() {
            let pending = g.pending.take();
            drop(g);
            if let Some(p) = pending {
                unsafe {
                    let target = p.target as HWND;
                    if !target.is_null() && IsWindow(target) != 0 {
                        if IsZoomed(target) != 0 || IsIconic(target) != 0 {
                            ShowWindow(target, SW_RESTORE);
                        }
                        SetWindowPos(
                            target,
                            ptr::null_mut(),
                            p.rect.x,
                            p.rect.y,
                            p.rect.w,
                            p.rect.h,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
            }
        }
        unsafe {
            let host = HOST_HWND.load(Ordering::Acquire);
            if host != 0 {
                KillTimer(host as HWND, TIMER_PLACE);
            }
        }
    }

    fn ui_show_menu() {
        let host = HOST_HWND.load(Ordering::Acquire);
        let menu = MENU_HWND.load(Ordering::Acquire);
        if host == 0 || menu == 0 {
            return;
        }
        let host = host as HWND;
        let menu = menu as HWND;
        let req = match UI_STATE.lock() {
            Ok(mut g) => g.menu.take(),
            Err(_) => None,
        };
        let Some(req) = req else {
            return;
        };
        unsafe {
            if IsWindow(req.hwnd as HWND) == 0 {
                return;
            }
            let s = scale();
            let m = menu_metrics(s);
            let width = m.main_w;
            let height = m.main_h;
            let work = monitor_work_for_point((req.x, req.y)).unwrap_or_else(|| {
                PhysRect::new(
                    0,
                    0,
                    GetSystemMetrics(SM_CXVIRTUALSCREEN),
                    GetSystemMetrics(SM_CYVIRTUALSCREEN),
                )
            });
            let x = req.x.min(work.right() - width).max(work.x);
            let y = req.y.min(work.bottom() - height).max(work.y);
            let fg = GetForegroundWindow();
            if let Ok(mut st) = MENU.lock() {
                *st = MenuState {
                    open: true,
                    target: req.hwnd,
                    x,
                    y,
                    w: width,
                    h: height,
                    hover_main: -1,
                    hover_sub: -1,
                    sub_open: false,
                    confirm: false,
                    hover_confirm: -1,
                    fg: if fg.is_null() { 0 } else { fg as isize },
                };
            }
            SetWindowPos(
                menu,
                HWND_TOPMOST,
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let rgn = menu_region(&m, false, s);
            if !rgn.is_null() {
                SetWindowRgn(menu, rgn, 1);
            }
            InvalidateRect(menu, ptr::null(), 0);
            UpdateWindow(menu);
            SetTimer(host, TIMER_MENU_FOCUS, 120, None);
        }
    }

    fn ui_refresh_menu() {
        let menu = MENU_HWND.load(Ordering::Acquire);
        if menu == 0 {
            return;
        }
        let menu = menu as HWND;
        let s = scale();
        let m = menu_metrics(s);
        let st = match MENU.lock() {
            Ok(g) => *g,
            Err(_) => return,
        };
        if !st.open {
            return;
        }
        let (width, height) = if st.confirm {
            let cm = confirm_metrics(s);
            (cm.w, cm.h)
        } else {
            (
                m.main_w + if st.sub_open { m.sub_w } else { 0 },
                m.height(st.sub_open),
            )
        };
        let mut nx = st.x;
        let mut ny = st.y;
        if let Some(work) = monitor_work_for_point((st.x + m.pad, st.y + m.pad)) {
            if nx + width > work.right() {
                nx = (work.right() - width).max(work.x);
            }
            if ny + height > work.bottom() {
                ny = (work.bottom() - height).max(work.y);
            }
        }
        if st.w != width || st.h != height || st.x != nx || st.y != ny {
            unsafe {
                SetWindowPos(
                    menu,
                    HWND_TOPMOST,
                    nx,
                    ny,
                    width,
                    height,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
            let rgn = if st.confirm {
                round_region(width, height, s)
            } else {
                menu_region(&m, st.sub_open, s)
            };
            if !rgn.is_null() {
                unsafe {
                    SetWindowRgn(menu, rgn, 1);
                }
            }
            if let Ok(mut g) = MENU.lock() {
                g.x = nx;
                g.y = ny;
                g.w = width;
                g.h = height;
            }
        }
        unsafe {
            InvalidateRect(menu, ptr::null(), 0);
            UpdateWindow(menu);
        }
    }

    fn ui_close_menu() {
        if let Ok(mut st) = MENU.lock() {
            st.open = false;
            st.sub_open = false;
            st.confirm = false;
            st.hover_main = -1;
            st.hover_sub = -1;
            st.hover_confirm = -1;
        }
        let host = HOST_HWND.load(Ordering::Acquire);
        let menu = MENU_HWND.load(Ordering::Acquire);
        unsafe {
            if host != 0 {
                KillTimer(host as HWND, TIMER_MENU_FOCUS);
            }
            if menu != 0 {
                ShowWindow(menu as HWND, SW_HIDE);
            }
        }
    }

    fn ui_menu_action(code: usize) {
        let target = match MENU.lock() {
            Ok(g) => g.target,
            Err(_) => 0,
        };
        if target == 0 {
            return;
        }
        let target = target as HWND;
        unsafe {
            if IsWindow(target) == 0 {
                return;
            }
        }
        if code >= ACT_OPACITY_BASE {
            apply_opacity(target, (code - ACT_OPACITY_BASE) as u32);
            return;
        }
        match code {
            ACT_PIN => toggle_topmost(target),
            ACT_FOCUS => toggle_focus(target as isize),
            ACT_CENTER => center_window(target),
            ACT_REVEAL => reveal_process(target),
            ACT_MAXIMIZE => unsafe {
                ShowWindow(target, SW_MAXIMIZE);
            },
            ACT_MINIMIZE => unsafe {
                ShowWindow(target, SW_MINIMIZE);
            },
            ACT_KILL => kill_process(target),
            _ => {}
        }
    }

    /// 菜单打开期间轮询失焦：目标窗口销毁 / 隐藏或前台切换时关闭菜单（含二级菜单）。
    fn check_menu_focus() {
        let (open, target, open_fg) = match MENU.lock() {
            Ok(g) => (g.open, g.target, g.fg),
            Err(_) => return,
        };
        let host = HOST_HWND.load(Ordering::Acquire);
        if !open {
            unsafe {
                if host != 0 {
                    KillTimer(host as HWND, TIMER_MENU_FOCUS);
                }
            }
            return;
        }
        let menu_hwnd = MENU_HWND.load(Ordering::Acquire);
        let still_valid = unsafe {
            let th = target as HWND;
            if target == 0 || IsWindow(th) == 0 || IsWindowVisible(th) == 0 {
                false
            } else {
                let fg = GetForegroundWindow();
                fg.is_null() || fg == th || fg as isize == open_fg || fg == menu_hwnd as HWND
            }
        };
        if !still_valid {
            ui_close_menu();
        }
    }

    unsafe extern "system" fn host_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_APP_ARRANGE => {
                ui_apply_arrange();
                0
            }
            WM_APP_MENU => {
                ui_show_menu();
                0
            }
            WM_APP_MENU_REFRESH => {
                ui_refresh_menu();
                0
            }
            WM_APP_MENU_CLOSE => {
                ui_close_menu();
                0
            }
            WM_APP_MENU_ACT => {
                ui_menu_action(wparam);
                0
            }
            WM_APP_QUIT => {
                deactivate_focus();
                if let Ok(mut g) = REVEAL.lock() {
                    *g = None;
                }
                unsafe {
                    KillTimer(hwnd, TIMER_REVEAL);
                }
                unsafe {
                    for h in [
                        BAR_HWND.load(Ordering::Acquire),
                        MENU_HWND.load(Ordering::Acquire),
                        MASK_HWND.load(Ordering::Acquire),
                        HOST_HWND.load(Ordering::Acquire),
                    ] {
                        if h != 0 {
                            DestroyWindow(h as HWND);
                        }
                    }
                    PostQuitMessage(0);
                }
                0
            }
            WM_TIMER => {
                match wparam {
                    TIMER_FOCUS => update_focus_mask(),
                    TIMER_MENU_FOCUS => check_menu_focus(),
                    TIMER_PLACE => run_pending_place(),
                    TIMER_REVEAL => reveal_tick(),
                    _ => {}
                }
                0
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    unsafe extern "system" fn bar_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_PAINT => {
                paint_bar(hwnd);
                0
            }
            WM_ERASEBKGND => 1,
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    unsafe extern "system" fn menu_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_PAINT => {
                paint_menu(hwnd);
                0
            }
            WM_ERASEBKGND => 1,
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    unsafe extern "system" fn mask_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_PAINT => {
                paint_mask(hwnd);
                0
            }
            WM_ERASEBKGND => 1,
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    unsafe fn register_class(
        name: &str,
        proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
        hmod: *mut c_void,
    ) {
        let cn = wide(name);
        unsafe {
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hmod,
                hIcon: ptr::null_mut(),
                hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
                hbrBackground: ptr::null_mut(),
                lpszMenuName: ptr::null(),
                lpszClassName: cn.as_ptr(),
            };
            let _ = RegisterClassW(&wc);
        }
    }

    unsafe fn create_window(class: &str, ex_style: u32, style: u32, hmod: *mut c_void) -> HWND {
        let cn = wide(class);
        let title = wide("WanxWindowTool");
        unsafe {
            CreateWindowExW(
                ex_style,
                cn.as_ptr(),
                title.as_ptr(),
                style,
                0,
                0,
                1,
                1,
                ptr::null_mut(),
                ptr::null_mut(),
                hmod,
                ptr::null(),
            )
        }
    }

    fn ui_thread_main(ready: std::sync::mpsc::SyncSender<Result<(), String>>) {
        unsafe {
            let hmod = GetModuleHandleW(ptr::null());
            let dpi = GetDpiForSystem();
            let s = dpi_to_scale(dpi);
            DPI_MILLI.store((s * 1000.0).round() as u32, Ordering::Relaxed);
            register_class("WanxWindowToolHost", host_proc, hmod);
            register_class("WanxWindowToolBar", bar_proc, hmod);
            register_class("WanxWindowToolMenu", menu_proc, hmod);
            register_class("WanxWindowToolMask", mask_proc, hmod);
            let host = create_window(
                "WanxWindowToolHost",
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                WS_POPUP,
                hmod,
            );
            let bar = create_window(
                "WanxWindowToolBar",
                WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT,
                WS_POPUP,
                hmod,
            );
            let menu = create_window(
                "WanxWindowToolMenu",
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                WS_POPUP,
                hmod,
            );
            let mask = create_window(
                "WanxWindowToolMask",
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
                WS_POPUP,
                hmod,
            );
            if host.is_null() || bar.is_null() || menu.is_null() || mask.is_null() {
                for h in [host, bar, menu, mask] {
                    if !h.is_null() {
                        DestroyWindow(h);
                    }
                }
                let _ = ready.send(Err("无法创建窗口工具覆盖层窗口".into()));
                return;
            }
            HOST_HWND.store(host as isize, Ordering::Release);
            BAR_HWND.store(bar as isize, Ordering::Release);
            MENU_HWND.store(menu as isize, Ordering::Release);
            MASK_HWND.store(mask as isize, Ordering::Release);
            // 排布条整窗不透明（靠 WS_EX_TRANSPARENT 穿透鼠标），遮罩用半透明黑。
            SetLayeredWindowAttributes(bar, 0, 255, LWA_ALPHA);
            SetLayeredWindowAttributes(mask, 0, MASK_ALPHA, LWA_ALPHA);
            let _ = ready.send(Ok(()));
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            HOST_HWND.store(0, Ordering::Release);
            BAR_HWND.store(0, Ordering::Release);
            MENU_HWND.store(0, Ordering::Release);
            MASK_HWND.store(0, Ordering::Release);
        }
    }

    fn hook_thread_main(ready: std::sync::mpsc::SyncSender<Result<u32, String>>) {
        unsafe {
            let hmod = GetModuleHandleW(ptr::null());
            let hook = windows_sys::Win32::UI::WindowsAndMessaging::SetWindowsHookExW(
                WH_MOUSE_LL,
                Some(mouse_proc),
                hmod,
                0,
            );
            if hook.is_null() {
                let _ = ready.send(Err("安装窗口工具鼠标钩子失败".into()));
                return;
            }
            let tid = GetCurrentThreadId();
            HOOK_TID.store(tid, Ordering::Release);
            let _ = ready.send(Ok(tid));
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            UnhookWindowsHookEx(hook);
            // 钩子线程退出：清理进行中的状态并通知 UI 收起覆盖层。
            STATE.with(|c| {
                *c.borrow_mut() = HookState::default();
            });
            ui_hide_arrange();
            hook_close_menu();
        }
    }

    pub struct WindowService {
        ui_thread: Option<std::thread::JoinHandle<()>>,
        hook_thread: Option<std::thread::JoinHandle<()>>,
    }

    impl WindowService {
        pub fn start(settings: WindowSettings) -> Result<Self, String> {
            apply_settings(&settings);
            let (ui_tx, ui_rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
            let ui_thread = std::thread::Builder::new()
                .name("wanx-window-ui".into())
                .spawn(move || ui_thread_main(ui_tx))
                .map_err(|e| format!("无法启动窗口工具界面线程：{e}"))?;
            match ui_rx.recv_timeout(Duration::from_secs(3)) {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    let _ = ui_thread.join();
                    return Err(e);
                }
                Err(_) => {
                    let _ = ui_thread.join();
                    return Err("窗口工具界面线程启动超时".into());
                }
            }
            let (hk_tx, hk_rx) = std::sync::mpsc::sync_channel::<Result<u32, String>>(1);
            let hook_thread = match std::thread::Builder::new()
                .name("wanx-window-hook".into())
                .spawn(move || hook_thread_main(hk_tx))
            {
                Ok(t) => t,
                Err(e) => {
                    post_to_ui(WM_APP_QUIT);
                    let _ = ui_thread.join();
                    return Err(format!("无法启动窗口工具钩子线程：{e}"));
                }
            };
            match hk_rx.recv_timeout(Duration::from_secs(3)) {
                Ok(Ok(_)) => Ok(Self {
                    ui_thread: Some(ui_thread),
                    hook_thread: Some(hook_thread),
                }),
                Ok(Err(e)) => {
                    post_to_ui(WM_APP_QUIT);
                    let _ = ui_thread.join();
                    let _ = hook_thread.join();
                    Err(e)
                }
                Err(_) => {
                    post_to_ui(WM_APP_QUIT);
                    let _ = ui_thread.join();
                    let _ = hook_thread.join();
                    Err("窗口工具钩子线程启动超时".into())
                }
            }
        }

        pub fn update(&self, settings: WindowSettings) {
            apply_settings(&settings);
        }

        /// 估算窗口工具当前常驻内存（覆盖层窗口与状态缓冲），供工具箱显示。
        pub fn memory_estimate_bytes(&self) -> u64 {
            // 三个隐藏覆盖层窗口 + 钩子 / UI 线程栈与状态。
            3 * 4096 + 64 * 1024
        }
    }

    impl Drop for WindowService {
        fn drop(&mut self) {
            let tid = HOOK_TID.swap(0, Ordering::AcqRel);
            if tid != 0 {
                unsafe {
                    PostThreadMessageW(tid, WM_QUIT, 0, 0);
                }
            }
            if let Some(h) = self.hook_thread.take() {
                let _ = h.join();
            }
            // 钩子线程已退出：收起覆盖层并关闭 UI 线程（遮罩与定时器在 UI 线程退出时清理）。
            post_to_ui(WM_APP_QUIT);
            if let Some(h) = self.ui_thread.take() {
                let _ = h.join();
            }
            if let Ok(mut g) = CFG.write() {
                *g = None;
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        static TEST_LOCK: Mutex<()> = Mutex::new(());

        fn always_down_trigger() -> Trigger {
            let mut t = parse_trigger("alt-win").expect("默认快捷键解析失败");
            t.modifiers = 0;
            t.vk = None;
            t
        }

        #[test]
        fn hook_move_during_drag_and_resize_is_not_swallowed() {
            let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            unsafe {
                let hmod = GetModuleHandleW(ptr::null());
                register_class("WanxWindowToolTestTarget", DefWindowProcW, hmod);
                let h = create_window("WanxWindowToolTestTarget", 0, WS_POPUP, hmod);
                assert!(!h.is_null(), "创建测试窗口失败");
                SetWindowPos(
                    h,
                    ptr::null_mut(),
                    100,
                    100,
                    300,
                    200,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                let cfg = WinCfg {
                    arrange_enabled: false,
                    arrange_trigger: None,
                    assist_enabled: true,
                    assist_trigger: Some(always_down_trigger()),
                    layouts: Vec::new(),
                    dark: true,
                    accent: 0x60a5fa,
                };
                *CFG.write().unwrap() = Some(cfg);
                // 拖动：钩子移动事件不得返回 true（否则系统不会移动光标），窗口随坐标位移。
                STATE.with(|c| {
                    let mut st = c.borrow_mut();
                    *st = HookState::default();
                    st.left_down = true;
                    st.drag = Some(MoveDrag {
                        target: h as isize,
                        dx: 50,
                        dy: 40,
                    });
                });
                assert!(
                    !on_mouse_move((180, 120)),
                    "拖动时必须放行鼠标移动事件，否则光标停在原地"
                );
                let r = window_rect(h).expect("读取窗口矩形失败");
                assert_eq!((r.x, r.y, r.w, r.h), (130, 80, 300, 200));
                assert!(!on_mouse_move((200, 150)));
                let r = window_rect(h).expect("读取窗口矩形失败");
                assert_eq!((r.x, r.y, r.w, r.h), (150, 110, 300, 200));
                // 缩放：同样不得吞掉移动事件，并按九宫格锚点应用尺寸变化。
                STATE.with(|c| {
                    let mut st = c.borrow_mut();
                    *st = HookState::default();
                    st.right_down = true;
                    st.resize = Some(ResizeDrag {
                        target: h as isize,
                        start: r,
                        start_pt: (200, 150),
                        edges: resize_edges(0.1, 0.1),
                    });
                });
                assert!(
                    !on_mouse_move((150, 130)),
                    "缩放时必须放行鼠标移动事件，否则光标停在原地"
                );
                let r2 = window_rect(h).expect("读取窗口矩形失败");
                assert_eq!((r2.x, r2.y, r2.w, r2.h), (100, 90, 350, 220));
                STATE.with(|c| *c.borrow_mut() = HookState::default());
                *CFG.write().unwrap() = None;
                DestroyWindow(h);
            }
        }

        #[test]
        fn menu_kill_click_enters_confirm_and_cancel_restores_menu() {
            let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let s = 1.0;
            let m = menu_metrics(s);
            let kill_ix = m
                .items
                .iter()
                .position(|it| it.action == MenuAction::Kill)
                .expect("菜单缺少结束进程项");
            *MENU.lock().unwrap() = MenuState {
                open: true,
                target: 1,
                x: 0,
                y: 0,
                w: m.main_w,
                h: m.main_h,
                hover_main: -1,
                hover_sub: -1,
                sub_open: false,
                confirm: false,
                hover_confirm: -1,
                fg: 0,
            };
            let ky = (m.items[kill_ix].y0 + m.items[kill_ix].y1) / 2;
            assert!(hook_menu_click((m.main_w / 2, ky)));
            {
                let st = MENU.lock().unwrap();
                assert!(st.open && st.confirm, "点击结束进程应进入二次确认");
            }
            let cm = confirm_metrics(s);
            let cancel_x = cm.cancel.0 + cm.cancel.2 / 2;
            let cancel_y = cm.cancel.1 + cm.cancel.3 / 2;
            assert!(hook_menu_click((cancel_x, cancel_y)));
            {
                let st = MENU.lock().unwrap();
                assert!(st.open && !st.confirm, "取消后应回到主菜单");
            }
            // 再次进入确认并点击「结束进程」：菜单关闭且确认状态清除。
            assert!(hook_menu_click((m.main_w / 2, ky)));
            let kill_x = cm.kill.0 + cm.kill.2 / 2;
            let kill_y = cm.kill.1 + cm.kill.3 / 2;
            assert!(hook_menu_click((kill_x, kill_y)));
            {
                let st = MENU.lock().unwrap();
                assert!(!st.open && !st.confirm, "确认结束后菜单应关闭");
            }
            *MENU.lock().unwrap() = MenuState::default();
            STATE.with(|c| *c.borrow_mut() = HookState::default());
        }

        #[test]
        fn menu_metrics_compact_main_and_submenu() {
            let m = menu_metrics(1.0);
            assert_eq!(m.main_w, 176, "一级菜单宽度应缩小");
            assert!(m.sub_h < m.main_h, "二级菜单高度应低于主菜单");
            assert_eq!(m.height(false), m.main_h);
            assert_eq!(m.height(true), m.main_h);
            let pcts: Vec<u32> = m.sub_items.iter().map(|x| x.2).collect();
            assert_eq!(pcts, vec![100, 10, 20, 30, 40, 50, 60, 70, 80, 90]);
        }

        #[test]
        fn menu_rows_opacity_label_and_confirm_layout() {
            let labels: Vec<&str> = MENU_ROWS
                .iter()
                .filter_map(|r| match r {
                    MenuRowDef::Item(_, l) => Some(*l),
                    MenuRowDef::Sep => None,
                })
                .collect();
            assert!(labels.contains(&"窗口透明度"));
            assert!(!labels.contains(&"窗口不透明度"));
            assert!(labels.contains(&"结束进程"));
            let cm = confirm_metrics(1.0);
            assert_eq!((cm.w, cm.h), (CONFIRM_W, CONFIRM_H));
            let cx = cm.cancel.0 + cm.cancel.2 / 2;
            let cy = cm.cancel.1 + cm.cancel.3 / 2;
            assert_eq!(confirm_hit(&cm, cx, cy), ConfirmHit::Cancel);
            let kx = cm.kill.0 + cm.kill.2 / 2;
            let ky = cm.kill.1 + cm.kill.3 / 2;
            assert_eq!(confirm_hit(&cm, kx, ky), ConfirmHit::Kill);
            assert_eq!(confirm_hit(&cm, cm.w + 5, 5), ConfirmHit::Outside);
        }

        #[test]
        fn menu_hit_outside_below_submenu() {
            let m = menu_metrics(1.0);
            assert!(matches!(menu_hit(&m, 10, 10, false), MenuHit::Main(_)));
            assert!(matches!(
                menu_hit(&m, m.main_w + 5, 10, false),
                MenuHit::Outside
            ));
            assert!(matches!(
                menu_hit(&m, m.main_w + 5, 10, true),
                MenuHit::Sub(0)
            ));
            assert!(matches!(
                menu_hit(&m, m.main_w + 5, m.sub_h + 2, true),
                MenuHit::Outside
            ));
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod platform {
    use super::*;

    pub struct WindowService;

    impl WindowService {
        pub fn start(_settings: WindowSettings) -> Result<Self, String> {
            Err("窗口工具仅支持 Windows".into())
        }
        pub fn update(&self, _settings: WindowSettings) {}
        pub fn memory_estimate_bytes(&self) -> u64 {
            0
        }
    }
}

pub use platform::WindowService;
