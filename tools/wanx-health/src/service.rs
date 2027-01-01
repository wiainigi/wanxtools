//! 健康工作服务：单线程定时检测久坐 / 连续使用 / 护眼并弹出温馨提醒卡片。
//!
//! 提醒卡片为屏幕右下角置顶小窗，支持手动点击「×」关闭，30 秒倒计时自动关闭。
//! 计时基于单调时钟按真实经过时间推进；全屏或锁屏期间冻结计时并收起弹窗，恢复后从冻结点继续。

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::settings::{self, HealthSettings};

static SEDENTARY_ENABLED: AtomicBool = AtomicBool::new(true);
static SEDENTARY_MINUTES: AtomicU32 = AtomicU32::new(crate::settings::SEDENTARY_DEFAULT_MINUTES);
static CONTINUOUS_ENABLED: AtomicBool = AtomicBool::new(true);
static CONTINUOUS_MINUTES: AtomicU32 = AtomicU32::new(crate::settings::CONTINUOUS_DEFAULT_MINUTES);
static EYE_ENABLED: AtomicBool = AtomicBool::new(true);
static EYE_MINUTES: AtomicU32 = AtomicU32::new(crate::settings::EYE_DEFAULT_MINUTES);
/// 全屏程序运行期间暂停提醒。
static SUPPRESS_FULLSCREEN: AtomicBool = AtomicBool::new(true);
/// 提醒弹窗运行时主题：深色 / 浅色与强调色（`RRGGBB`）。
static THEME_DARK: AtomicBool = AtomicBool::new(true);
static THEME_ACCENT: AtomicU32 = AtomicU32::new(0x60a5fa);
/// 三类提醒的自定义提示文案（空串表示使用默认文案）。
static SEDENTARY_MESSAGE: Mutex<String> = Mutex::new(String::new());
static CONTINUOUS_MESSAGE: Mutex<String> = Mutex::new(String::new());
static EYE_MESSAGE: Mutex<String> = Mutex::new(String::new());

/// 配置变更位掩码：仅发生变化的类型才重置累计器与清理队列，主题变更不重置计时。
const DIFF_SEDENTARY: u32 = 1 << 0;
const DIFF_CONTINUOUS: u32 = 1 << 1;
const DIFF_EYE: u32 = 1 << 2;
const DIFF_FULLSCREEN_SUPPRESS: u32 = 1 << 3;

fn set_message(slot: &Mutex<String>, text: &str) {
    if let Ok(mut guard) = slot.lock() {
        *guard = text.to_string();
    }
}

/// 读取自定义提示文案；为空时回退到默认文案。
fn custom_message(slot: &Mutex<String>, default: &str) -> String {
    let text = slot
        .lock()
        .map(|g| g.trim().to_string())
        .unwrap_or_default();
    if text.is_empty() {
        default.to_string()
    } else {
        text
    }
}

/// 写入运行时配置，返回发生变化的提醒类型位掩码。
fn store_settings(settings: &HealthSettings) -> u32 {
    let old_sed_en = SEDENTARY_ENABLED.swap(settings.sedentary_enabled, Ordering::Relaxed);
    let old_sed_min = SEDENTARY_MINUTES.swap(settings.sedentary_minutes, Ordering::Relaxed);
    let old_con_en = CONTINUOUS_ENABLED.swap(settings.continuous_enabled, Ordering::Relaxed);
    let old_con_min = CONTINUOUS_MINUTES.swap(settings.continuous_minutes, Ordering::Relaxed);
    let old_eye_en = EYE_ENABLED.swap(settings.eye_enabled, Ordering::Relaxed);
    let old_eye_min = EYE_MINUTES.swap(settings.eye_minutes, Ordering::Relaxed);
    set_message(&SEDENTARY_MESSAGE, &settings.sedentary_message);
    set_message(&CONTINUOUS_MESSAGE, &settings.continuous_message);
    set_message(&EYE_MESSAGE, &settings.eye_message);
    let old_fullscreen =
        SUPPRESS_FULLSCREEN.swap(settings.suppress_in_fullscreen, Ordering::Relaxed);
    THEME_DARK.store(settings.theme_dark, Ordering::Relaxed);
    THEME_ACCENT.store(settings.theme_accent & 0x00ff_ffff, Ordering::Relaxed);

    let mut diff = 0;
    if old_sed_en != settings.sedentary_enabled || old_sed_min != settings.sedentary_minutes {
        diff |= DIFF_SEDENTARY;
    }
    if old_con_en != settings.continuous_enabled || old_con_min != settings.continuous_minutes {
        diff |= DIFF_CONTINUOUS;
    }
    if old_eye_en != settings.eye_enabled || old_eye_min != settings.eye_minutes {
        diff |= DIFF_EYE;
    }
    if old_fullscreen != settings.suppress_in_fullscreen {
        diff |= DIFF_FULLSCREEN_SUPPRESS;
    }
    #[cfg(target_os = "windows")]
    platform::theme_changed();
    diff
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use crate::settings::{
        CONTINUOUS_IDLE_PAUSE_SECS, CONTINUOUS_IDLE_RESET_SECS, REMINDER_AUTO_CLOSE_SECS,
        SEDENTARY_BREAK_RESET_SECS, SEDENTARY_IDLE_PAUSE_SECS,
    };
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::ffi::c_void;
    use std::path::PathBuf;
    use std::ptr;
    use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering as AtomicOrdering};
    use std::sync::mpsc;
    use std::time::{SystemTime, UNIX_EPOCH};

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, CLEARTYPE_QUALITY, CreateFontW, CreatePen, CreateRoundRectRgn,
        CreateSolidBrush, DEFAULT_CHARSET, DT_LEFT, DT_NOPREFIX, DT_WORDBREAK, DeleteObject,
        DrawTextW, EndPaint, FW_SEMIBOLD, FillRect, GetMonitorInfoW, GetStockObject, HMONITOR,
        HOLLOW_BRUSH,
        InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
        MonitorFromPoint, MonitorFromWindow, PAINTSTRUCT, PS_SOLID, RoundRect, ScreenToClient,
        SelectObject, SetBkMode, SetTextColor, SetWindowRgn, TRANSPARENT,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::RemoteDesktop::{
        NOTIFY_FOR_THIS_SESSION, ProcessIdToSessionId, WTSGetActiveConsoleSessionId,
        WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
    };
    use windows_sys::Win32::System::SystemInformation::GetTickCount64;
    use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClassNameW,
        GetClientRect, GetCursorPos, GetForegroundWindow, GetMessageW, GetWindowRect, HWND_TOPMOST,
        HTCLIENT, IDC_ARROW, IDC_HAND, IsWindowVisible, KillTimer, LoadCursorW, MSG, PostMessageW,
        PostQuitMessage, PostThreadMessageW, RegisterClassW, SPI_GETWORKAREA, SW_HIDE,
        SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetCursor, SetTimer, SetWindowPos,
        ShowWindow, SystemParametersInfoW, TranslateMessage, UnregisterClassW, WM_DESTROY,
        WM_LBUTTONDOWN, WM_PAINT, WM_QUIT, WM_SETCURSOR, WM_TIMER, WM_WTSSESSION_CHANGE,
        WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
        WTS_CONSOLE_CONNECT, WTS_CONSOLE_DISCONNECT, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
    };

    const WM_APP_QUIT: u32 = 0x8000 + 7;
    const WM_APP_PREVIEW: u32 = 0x8000 + 8;
    const WM_APP_RECONFIGURE: u32 = 0x8000 + 9;
    /// 弹窗圆角直径（GDI RoundRect / 窗口区域均使用该值）。
    const POPUP_ROUND: i32 = 24;
    const TIMER_TICK: usize = 1;
    const WIN_W: i32 = 372;
    const WIN_H: i32 = 140;
    const MARGIN: i32 = 16;
    /// 关闭按钮命中区域（与绘制区域共用基准，略放大便于点击）。
    const CLOSE_HIT_X: i32 = WIN_W - 46;
    const CLOSE_HIT_Y: i32 = 42;
    /// 相邻两次 tick 超过该间隔视为系统休眠/严重拥塞，忽略该段时长而非补算。
    const MAX_TICK_GAP: Duration = Duration::from_secs(5);
    /// 排队提醒上限与最长有效期，防止提醒风暴与过期提醒集中弹出。
    const MAX_QUEUE_LEN: usize = 3;
    const REMINDER_MAX_AGE: Duration = Duration::from_secs(60);
    /// 计时状态写盘周期与跨重启恢复的有效期，避免关机很久后重启误恢复旧计时。
    const STATE_SAVE_INTERVAL: Duration = Duration::from_secs(30);
    const STATE_RESUME_MAX_AGE_SECS: u64 = 5 * 60;

    static HOOK_TID: AtomicU32 = AtomicU32::new(0);
    static WINDOW_HWND: AtomicIsize = AtomicIsize::new(0);
    /// 会话锁定 / 断开时冻结计时，由 WM_WTSSESSION_CHANGE 维护。
    static SESSION_LOCKED: AtomicBool = AtomicBool::new(false);

    /// 主题变化后让已创建的提醒窗口重绘。
    pub(super) fn theme_changed() {
        let hwnd = WINDOW_HWND.load(AtomicOrdering::Acquire) as HWND;
        if !hwnd.is_null() {
            unsafe {
                InvalidateRect(hwnd, ptr::null(), 1);
            }
        }
    }

    /// 把 `RRGGBB` 转为 GDI 的 `COLORREF`（`0x00BBGGRR`）。
    fn cref(rgb: u32) -> u32 {
        ((rgb & 0x0000ff) << 16) | (rgb & 0x00ff00) | ((rgb >> 16) & 0xff)
    }

    /// 按比例混合两个 `RRGGBB` 颜色（`t = 0` 返回 `a`，`t = 1` 返回 `b`）。
    fn mix(a: u32, b: u32, t: f32) -> u32 {
        let ch = |shift: u32| {
            let av = ((a >> shift) & 0xff) as f32;
            let bv = ((b >> shift) & 0xff) as f32;
            ((av + (bv - av) * t).round().clamp(0.0, 255.0) as u32) << shift
        };
        ch(0) | ch(8) | ch(16)
    }

    /// 提醒卡片配色（均为 `COLORREF`）：背景、边框、标题、正文、关闭按钮、倒计时提示。
    struct ThemeColors {
        bg: u32,
        border: u32,
        title: u32,
        body: u32,
        close: u32,
        tip: u32,
    }

    fn theme_colors() -> ThemeColors {
        let raw_accent = THEME_ACCENT.load(AtomicOrdering::Relaxed) & 0x00ff_ffff;
        let accent = if raw_accent == 0 {
            0x60a5fa
        } else {
            raw_accent
        };
        if THEME_DARK.load(AtomicOrdering::Relaxed) {
            let bg = mix(0x1c1c24, accent, 0.10);
            ThemeColors {
                bg: cref(bg),
                border: cref(mix(bg, accent, 0.55)),
                title: cref(mix(accent, 0xffffff, 0.40)),
                body: cref(0xe2e2ec),
                close: cref(mix(accent, 0xffffff, 0.45)),
                tip: cref(mix(bg, 0xffffff, 0.55)),
            }
        } else {
            let bg = mix(0xffffff, accent, 0.06);
            ThemeColors {
                bg: cref(bg),
                border: cref(mix(0xffffff, accent, 0.42)),
                title: cref(mix(accent, 0x000000, 0.25)),
                body: cref(0x33333d),
                close: cref(mix(accent, 0x000000, 0.10)),
                tip: cref(mix(bg, 0x33333d, 0.55)),
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ReminderKind {
        Sedentary,
        Continuous,
        Eye,
    }

    impl ReminderKind {
        fn enabled(self) -> bool {
            match self {
                Self::Sedentary => SEDENTARY_ENABLED.load(AtomicOrdering::Relaxed),
                Self::Continuous => CONTINUOUS_ENABLED.load(AtomicOrdering::Relaxed),
                Self::Eye => EYE_ENABLED.load(AtomicOrdering::Relaxed),
            }
        }

        fn diff_flag(self) -> u32 {
            match self {
                Self::Sedentary => DIFF_SEDENTARY,
                Self::Continuous => DIFF_CONTINUOUS,
                Self::Eye => DIFF_EYE,
            }
        }
    }

    #[derive(Debug, Clone, Copy)]
    struct Reminder {
        kind: ReminderKind,
        minutes: u32,
        created_at: Instant,
    }

    #[derive(Debug, Clone, Copy)]
    struct ActiveReminder {
        kind: ReminderKind,
        minutes: u32,
        shown_at: Instant,
        /// 示例弹窗不参与真实提醒的周期重置。
        is_preview: bool,
    }

    /// 有效工作时长累计器：仅在启用、未暂停且有输入活动时按真实经过时间推进。
    #[derive(Debug, Default)]
    struct Accumulator {
        elapsed: Duration,
    }

    impl Accumulator {
        fn advance(&mut self, dt: Duration, active: bool) {
            if active {
                self.elapsed += dt;
            }
        }

        fn reset(&mut self) {
            self.elapsed = Duration::ZERO;
        }
    }

    #[derive(Debug, Default)]
    struct PopupAction {
        show: bool,
        paint: bool,
        hide: bool,
    }

    impl PopupAction {
        fn apply(self, hwnd: HWND) {
            unsafe {
                if self.show {
                    position_window(hwnd);
                    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    InvalidateRect(hwnd, ptr::null(), 1);
                } else if self.paint {
                    InvalidateRect(hwnd, ptr::null(), 1);
                } else if self.hide && IsWindowVisible(hwnd) != 0 {
                    ShowWindow(hwnd, SW_HIDE);
                }
            }
        }
    }

    struct UiState {
        sedentary: Accumulator,
        continuous: Accumulator,
        eye: Accumulator,
        current: Option<ActiveReminder>,
        queue: VecDeque<Reminder>,
        seq: u32,
        last_tick: Option<Instant>,
        last_save: Option<Instant>,
        /// 上一 tick 的暂停状态，用于识别进入/退出暂停的边界。
        paused: bool,
    }

    thread_local! {
        static STATE: RefCell<UiState> = RefCell::new(UiState {
            sedentary: Accumulator::default(),
            continuous: Accumulator::default(),
            eye: Accumulator::default(),
            current: None,
            queue: VecDeque::new(),
            seq: 0,
            last_tick: None,
            last_save: None,
            paused: false,
        });
    }

    #[derive(serde::Serialize, serde::Deserialize, Default)]
    struct PersistedState {
        saved_at: u64,
        sedentary_secs: u64,
        continuous_secs: u64,
        eye_secs: u64,
    }

    fn unix_now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    }

    /// 状态文件：`<运行目录>/data/health_work/state.json`，与项目其他工具的数据目录一致。
    fn state_file() -> Option<PathBuf> {
        let dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| std::env::current_dir().ok())?;
        Some(dir.join("data").join(crate::FEATURE_DIR).join("state.json"))
    }

    fn load_state() -> Option<PersistedState> {
        let path = state_file()?;
        let state: PersistedState =
            serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
        if unix_now().saturating_sub(state.saved_at) > STATE_RESUME_MAX_AGE_SECS {
            return None;
        }
        Some(state)
    }

    fn save_state(st: &UiState) {
        let Some(path) = state_file() else { return };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let state = PersistedState {
            saved_at: unix_now(),
            sedentary_secs: st.sedentary.elapsed.as_secs(),
            continuous_secs: st.continuous.elapsed.as_secs(),
            eye_secs: st.eye.elapsed.as_secs(),
        };
        if let Ok(json) = serde_json::to_string(&state) {
            let _ = std::fs::write(path, json);
        }
    }

    fn restore_state() {
        if let Some(saved) = load_state() {
            STATE.with(|cell| {
                let mut st = cell.borrow_mut();
                st.sedentary.elapsed = Duration::from_secs(saved.sedentary_secs);
                st.continuous.elapsed = Duration::from_secs(saved.continuous_secs);
                st.eye.elapsed = Duration::from_secs(saved.eye_secs);
                st.last_save = Some(Instant::now());
            });
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 当前无输入时长（秒），使用 64 位 tick 避免 32 位回绕误差。
    fn idle_seconds() -> u64 {
        unsafe {
            let mut info: LASTINPUTINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<LASTINPUTINFO>() as u32;
            if GetLastInputInfo(&mut info) == 0 {
                return 0;
            }
            let now = GetTickCount64();
            let delta = now.wrapping_sub(info.dwTime as u64);
            if delta > u32::MAX as u64 {
                0
            } else {
                delta / 1000
            }
        }
    }

    fn reminder_copy(kind: ReminderKind, _minutes: u32, seq: u32) -> (String, String) {
        match kind {
            ReminderKind::Sedentary => {
                let title = if seq % 2 == 0 {
                    "起来动一动吧～"
                } else {
                    "久坐小提醒"
                };
                let body = custom_message(&SEDENTARY_MESSAGE, settings::DEFAULT_SEDENTARY_MESSAGE);
                (title.to_string(), body)
            }
            ReminderKind::Continuous => {
                let title = if seq % 2 == 0 {
                    "让眼睛和大脑歇一会儿～"
                } else {
                    "连续使用提醒"
                };
                let body =
                    custom_message(&CONTINUOUS_MESSAGE, settings::DEFAULT_CONTINUOUS_MESSAGE);
                (title.to_string(), body)
            }
            ReminderKind::Eye => {
                let title = "护眼小提醒";
                let body = custom_message(&EYE_MESSAGE, settings::DEFAULT_EYE_MESSAGE);
                (title.to_string(), body)
            }
        }
    }

    /// 弹窗跟随前台窗口所在显示器；无前台程序时回退主显示器。
    fn popup_monitor() -> HMONITOR {
        unsafe {
            let fg = GetForegroundWindow();
            if !fg.is_null() && IsWindowVisible(fg) != 0 {
                let mut cls = [0u16; 64];
                let n = GetClassNameW(fg, cls.as_mut_ptr(), cls.len() as i32);
                if n > 0 {
                    let name = String::from_utf16_lossy(&cls[..n as usize]);
                    if !matches!(
                        name.as_str(),
                        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
                    ) {
                        let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
                        if !mon.is_null() {
                            return mon;
                        }
                    }
                }
            }
            MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
        }
    }

    fn position_window(hwnd: HWND) {
        unsafe {
            let mon = popup_monitor();
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            let (right, bottom) = if !mon.is_null() && GetMonitorInfoW(mon, &mut mi) != 0 {
                (mi.rcWork.right, mi.rcWork.bottom)
            } else {
                let mut rc: RECT = std::mem::zeroed();
                if SystemParametersInfoW(
                    SPI_GETWORKAREA,
                    0,
                    &mut rc as *mut RECT as *mut c_void,
                    0,
                ) != 0
                {
                    (rc.right, rc.bottom)
                } else {
                    (1920, 1080)
                }
            };
            // 多显示器坐标系允许负值，不做 max(0) 截断。
            let x = right - WIN_W - MARGIN;
            let y = bottom - WIN_H - MARGIN;
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                x,
                y,
                WIN_W,
                WIN_H,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    fn paint(hwnd: HWND) {
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            // 按运行时主题取色（深色 / 浅色与主题强调色）。
            let colors = theme_colors();
            let bg = CreateSolidBrush(colors.bg);
            FillRect(hdc, &rc, bg);
            DeleteObject(bg);
            // 圆角边框：使用与窗口区域一致的大圆角描边，避免直边 FrameRect 在圆角处被区域裁掉。
            let pen = CreatePen(PS_SOLID, 1, colors.border);
            let old_pen = SelectObject(hdc, pen);
            let old_brush = SelectObject(hdc, GetStockObject(HOLLOW_BRUSH));
            RoundRect(
                hdc,
                1,
                1,
                rc.right - 1,
                rc.bottom - 1,
                POPUP_ROUND,
                POPUP_ROUND,
            );
            SelectObject(hdc, old_brush);
            SelectObject(hdc, old_pen);
            DeleteObject(pen);

            let (title, body, remaining) = STATE.with(|cell| {
                let st = cell.borrow();
                if let Some(cur) = st.current {
                    let (t, b) = reminder_copy(cur.kind, cur.minutes, st.seq);
                    let elapsed = Instant::now()
                        .saturating_duration_since(cur.shown_at)
                        .as_secs();
                    let remaining = (REMINDER_AUTO_CLOSE_SECS as u64).saturating_sub(elapsed);
                    (t, b, remaining)
                } else {
                    (String::new(), String::new(), 0)
                }
            });

            let face = wide("Microsoft YaHei UI");
            SetBkMode(hdc, TRANSPARENT as i32);
            // 标题
            let title_font = CreateFontW(
                -24,
                0,
                0,
                0,
                FW_SEMIBOLD as i32,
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
            let old = SelectObject(hdc, title_font);
            SetTextColor(hdc, colors.title);
            let title_w = wide(&title);
            let mut title_rc = RECT {
                left: 20,
                top: 16,
                right: rc.right - 46,
                bottom: 48,
            };
            DrawTextW(
                hdc,
                title_w.as_ptr(),
                title_w.len() as i32 - 1,
                &mut title_rc,
                DT_LEFT | DT_NOPREFIX,
            );
            SelectObject(hdc, old);
            DeleteObject(title_font);

            // 正文
            let body_font = CreateFontW(
                -18,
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
            let old = SelectObject(hdc, body_font);
            SetTextColor(hdc, colors.body);
            let body_w = wide(&body);
            let mut body_rc = RECT {
                left: 20,
                top: 54,
                right: rc.right - 20,
                bottom: rc.bottom - 28,
            };
            DrawTextW(
                hdc,
                body_w.as_ptr(),
                body_w.len() as i32 - 1,
                &mut body_rc,
                DT_LEFT | DT_NOPREFIX | DT_WORDBREAK,
            );
            SelectObject(hdc, old);
            DeleteObject(body_font);

            // 关闭按钮「×」
            let close_font = CreateFontW(
                -26,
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
            let old = SelectObject(hdc, close_font);
            SetTextColor(hdc, colors.close);
            let close_w = wide("×");
            let mut close_rc = RECT {
                left: rc.right - 40,
                top: 6,
                right: rc.right - 10,
                bottom: 40,
            };
            DrawTextW(
                hdc,
                close_w.as_ptr(),
                close_w.len() as i32 - 1,
                &mut close_rc,
                DT_LEFT | DT_NOPREFIX,
            );
            SelectObject(hdc, old);
            DeleteObject(close_font);

            // 倒计时提示
            let tip_font = CreateFontW(
                -15,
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
            let old = SelectObject(hdc, tip_font);
            SetTextColor(hdc, colors.tip);
            let tip = format!("{remaining} 秒后自动关闭 · 点右上角 × 可立即关闭");
            let tip_w = wide(&tip);
            let mut tip_rc = RECT {
                left: 20,
                top: rc.bottom - 26,
                right: rc.right - 20,
                bottom: rc.bottom - 4,
            };
            DrawTextW(
                hdc,
                tip_w.as_ptr(),
                tip_w.len() as i32 - 1,
                &mut tip_rc,
                DT_LEFT | DT_NOPREFIX,
            );
            SelectObject(hdc, old);
            DeleteObject(tip_font);

            EndPaint(hwnd, &ps);
        }
    }

    fn reset_counter(st: &mut UiState, kind: ReminderKind) {
        match kind {
            ReminderKind::Sedentary => st.sedentary.reset(),
            ReminderKind::Continuous => st.continuous.reset(),
            ReminderKind::Eye => st.eye.reset(),
        }
    }

    /// 入队提醒：同类去重、容量上限，避免提醒风暴。
    fn enqueue(st: &mut UiState, kind: ReminderKind, minutes: u32, now: Instant) {
        if !kind.enabled() || st.queue.len() >= MAX_QUEUE_LEN {
            return;
        }
        if st.queue.iter().any(|r| r.kind == kind) {
            return;
        }
        if st.current.is_some_and(|c| c.kind == kind) {
            return;
        }
        st.queue.push_back(Reminder {
            kind,
            minutes,
            created_at: now,
        });
    }

    /// 统一的弹窗推进逻辑：`tick`、`WM_LBUTTONDOWN`、`WM_APP_RECONFIGURE`、`WM_APP_PREVIEW` 共用。
    fn advance_popup(st: &mut UiState, now: Instant, allow_show: bool) -> PopupAction {
        st.queue
            .retain(|r| now.saturating_duration_since(r.created_at) <= REMINDER_MAX_AGE);

        let mut action = PopupAction::default();
        if let Some(cur) = st.current {
            if !allow_show {
                st.current = None;
                action.hide = true;
            } else if now.saturating_duration_since(cur.shown_at)
                >= Duration::from_secs(REMINDER_AUTO_CLOSE_SECS as u64)
            {
                // 已展示完毕：重置该类型累计器，下一周期从完整间隔重新开始。
                if !cur.is_preview {
                    reset_counter(st, cur.kind);
                }
                st.current = None;
            } else {
                action.paint = true;
            }
        }

        if st.current.is_none() && allow_show {
            if let Some(next) = st.queue.pop_front() {
                st.seq = st.seq.wrapping_add(1);
                st.current = Some(ActiveReminder {
                    kind: next.kind,
                    minutes: next.minutes,
                    shown_at: now,
                    is_preview: false,
                });
                action.show = true;
                action.paint = false;
                action.hide = false;
            } else {
                action.hide = true;
            }
        } else if st.current.is_none() && !allow_show {
            action.hide = true;
        }
        action
    }

    /// 与目标 ASCII 字符串逐 UTF-16 单元比较。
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

    /// 当前前台窗口是否覆盖整个显示器（全屏程序 / 全屏视频 / 游戏）。
    /// 弹窗定位与全屏判定共用前台显示器，避免多屏误抑制。
    fn foreground_is_fullscreen() -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() || IsWindowVisible(fg) == 0 {
                return false;
            }
            // 桌面与任务栏本身也铺满屏幕，但不属于「全屏程序」。
            let mut cls = [0u16; 64];
            let n = GetClassNameW(fg, cls.as_mut_ptr(), cls.len() as i32);
            if n > 0 {
                // 直接在 UTF-16 缓冲上比较，避免每秒一次的字符串分配。
                let name = &cls[..n as usize];
                if utf16_eq(name, "Progman")
                    || utf16_eq(name, "WorkerW")
                    || utf16_eq(name, "Shell_TrayWnd")
                    || utf16_eq(name, "Shell_SecondaryTrayWnd")
                {
                    return false;
                }
            }
            let mut rc: RECT = std::mem::zeroed();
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

    fn tick(hwnd: HWND) {
        let now = Instant::now();
        let idle = idle_seconds();
        // 仅在全屏抑制开启时才查询前景窗口，关闭时不做无谓的 Win32 调用。
        let paused = SESSION_LOCKED.load(AtomicOrdering::Acquire)
            || (SUPPRESS_FULLSCREEN.load(AtomicOrdering::Relaxed) && foreground_is_fullscreen());

        let action = STATE.with(|cell| {
            let mut st = cell.borrow_mut();
            let dt = st
                .last_tick
                .map(|t| now.saturating_duration_since(t))
                .unwrap_or(Duration::ZERO);
            st.last_tick = Some(now);
            // 休眠/严重拥塞导致的大跳变不补算，避免出现虚假超时或过期提醒。
            let dt = if dt > MAX_TICK_GAP {
                Duration::ZERO
            } else {
                dt
            };

            let entering_pause = paused && !st.paused;
            st.paused = paused;
            if paused {
                // 冻结三类计时；进入暂停时清空队列与当前弹窗，退出后从冻结点继续。
                if entering_pause {
                    st.queue.clear();
                    st.current = None;
                }
                return PopupAction {
                    show: false,
                    paint: false,
                    hide: entering_pause,
                };
            }

            let sedentary_on = SEDENTARY_ENABLED.load(AtomicOrdering::Relaxed);
            let continuous_on = CONTINUOUS_ENABLED.load(AtomicOrdering::Relaxed);
            let eye_on = EYE_ENABLED.load(AtomicOrdering::Relaxed);

            // 久坐：短暂离席（>= 3 分钟）暂停累计，>= 10 分钟清零重算。
            if !sedentary_on || idle >= SEDENTARY_BREAK_RESET_SECS {
                st.sedentary.reset();
            } else {
                st.sedentary
                    .advance(dt, idle < SEDENTARY_IDLE_PAUSE_SECS);
            }
            // 连续使用：短暂离开（>= 1 分钟）暂停累计，>= 2 分钟清零重算。
            if !continuous_on || idle >= CONTINUOUS_IDLE_RESET_SECS {
                st.continuous.reset();
            } else {
                st.continuous
                    .advance(dt, idle < CONTINUOUS_IDLE_PAUSE_SECS);
            }
            // 护眼：按固定时间间隔累计，仅受全屏/锁屏暂停影响。
            if !eye_on {
                st.eye.reset();
            } else {
                st.eye.advance(dt, true);
            }

            if sedentary_on
                && st.sedentary.elapsed
                    >= Duration::from_secs(
                        SEDENTARY_MINUTES.load(AtomicOrdering::Relaxed) as u64 * 60,
                    )
            {
                let minutes = (st.sedentary.elapsed.as_secs() / 60) as u32;
                st.sedentary.reset();
                enqueue(&mut st, ReminderKind::Sedentary, minutes, now);
            }
            if continuous_on
                && st.continuous.elapsed
                    >= Duration::from_secs(
                        CONTINUOUS_MINUTES.load(AtomicOrdering::Relaxed) as u64 * 60,
                    )
            {
                let minutes = (st.continuous.elapsed.as_secs() / 60) as u32;
                st.continuous.reset();
                enqueue(&mut st, ReminderKind::Continuous, minutes, now);
            }
            if eye_on
                && st.eye.elapsed
                    >= Duration::from_secs(EYE_MINUTES.load(AtomicOrdering::Relaxed) as u64 * 60)
            {
                let minutes = (st.eye.elapsed.as_secs() / 60) as u32;
                st.eye.reset();
                enqueue(&mut st, ReminderKind::Eye, minutes, now);
            }

            let should_save = st
                .last_save
                .map(|t| now.saturating_duration_since(t) >= STATE_SAVE_INTERVAL)
                .unwrap_or(true);
            if should_save {
                save_state(&st);
                st.last_save = Some(now);
            }

            advance_popup(&mut st, now, true)
        });
        action.apply(hwnd);
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            match msg {
                WM_TIMER => {
                    if wparam == TIMER_TICK {
                        tick(hwnd);
                    }
                    0
                }
                WM_WTSSESSION_CHANGE => {
                    match wparam as u32 {
                        WTS_SESSION_LOCK | WTS_CONSOLE_DISCONNECT => {
                            SESSION_LOCKED.store(true, AtomicOrdering::Release);
                            let action = STATE.with(|cell| {
                                let mut st = cell.borrow_mut();
                                st.paused = true;
                                st.queue.clear();
                                st.current = None;
                                PopupAction {
                                    show: false,
                                    paint: false,
                                    hide: true,
                                }
                            });
                            action.apply(hwnd);
                        }
                        WTS_SESSION_UNLOCK | WTS_CONSOLE_CONNECT => {
                            SESSION_LOCKED.store(false, AtomicOrdering::Release);
                            STATE.with(|cell| {
                                let mut st = cell.borrow_mut();
                                st.paused = SUPPRESS_FULLSCREEN.load(AtomicOrdering::Relaxed)
                                    && foreground_is_fullscreen();
                                st.last_tick = Some(Instant::now());
                            });
                        }
                        _ => {}
                    }
                    0
                }
                WM_APP_RECONFIGURE => {
                    let diff = wparam as u32;
                    let now = Instant::now();
                    let action = STATE.with(|cell| {
                        let mut st = cell.borrow_mut();
                        // 清理已关闭或间隔变更的排队提醒。
                        st.queue.retain(|r| {
                            diff & r.kind.diff_flag() == 0 && r.kind.enabled()
                        });
                        if let Some(cur) = st.current {
                            if diff & cur.kind.diff_flag() != 0 || !cur.kind.enabled() {
                                st.current = None;
                            }
                        }
                        if diff & DIFF_SEDENTARY != 0 {
                            st.sedentary.reset();
                        }
                        if diff & DIFF_CONTINUOUS != 0 {
                            st.continuous.reset();
                        }
                        if diff & DIFF_EYE != 0 {
                            st.eye.reset();
                        }
                        if diff & DIFF_FULLSCREEN_SUPPRESS != 0 {
                            st.paused = SESSION_LOCKED.load(AtomicOrdering::Acquire)
                                || (SUPPRESS_FULLSCREEN.load(AtomicOrdering::Relaxed)
                                    && foreground_is_fullscreen());
                            if st.paused {
                                st.queue.clear();
                                st.current = None;
                            }
                        }
                        st.last_tick = Some(now);
                        let allow_show = !st.paused;
                        advance_popup(&mut st, now, allow_show)
                    });
                    action.apply(hwnd);
                    0
                }
                WM_APP_PREVIEW => {
                    let now = Instant::now();
                    let action = STATE.with(|cell| {
                        let mut st = cell.borrow_mut();
                        if st.paused {
                            return PopupAction::default();
                        }
                        // 把当前真实提醒放回队列前端，示例结束后仍会显示，不丢失。
                        if let Some(cur) = st.current.take() {
                            if st.queue.len() >= MAX_QUEUE_LEN {
                                st.queue.pop_back();
                            }
                            st.queue.push_front(Reminder {
                                kind: cur.kind,
                                minutes: cur.minutes,
                                created_at: now,
                            });
                        }
                        st.seq = st.seq.wrapping_add(1);
                        st.current = Some(ActiveReminder {
                            kind: ReminderKind::Sedentary,
                            minutes: 40,
                            shown_at: now,
                            is_preview: true,
                        });
                        PopupAction {
                            show: true,
                            paint: false,
                            hide: false,
                        }
                    });
                    action.apply(hwnd);
                    0
                }
                WM_SETCURSOR => {
                    let in_close = if (lparam & 0xFFFF) as u32 == HTCLIENT {
                        let mut pt: POINT = std::mem::zeroed();
                        if GetCursorPos(&mut pt) != 0 && ScreenToClient(hwnd, &mut pt) != 0 {
                            pt.x >= CLOSE_HIT_X && pt.y <= CLOSE_HIT_Y
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if in_close {
                        SetCursor(LoadCursorW(ptr::null_mut(), IDC_HAND));
                        return 1;
                    }
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
                WM_LBUTTONDOWN => {
                    let x = (lparam & 0xFFFF) as i32;
                    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                    if x >= CLOSE_HIT_X && y <= CLOSE_HIT_Y {
                        let action = STATE.with(|cell| {
                            let mut st = cell.borrow_mut();
                            if let Some(cur) = st.current.take() {
                                // 手动关闭真实提醒视为一次确认，重置该类型累计器。
                                if !cur.is_preview {
                                    reset_counter(&mut st, cur.kind);
                                }
                            }
                            let allow_show = !st.paused;
                            advance_popup(&mut st, Instant::now(), allow_show)
                        });
                        action.apply(hwnd);
                    }
                    0
                }
                WM_PAINT => {
                    paint(hwnd);
                    0
                }
                WM_APP_QUIT => {
                    PostQuitMessage(0);
                    0
                }
                WM_DESTROY => {
                    PostQuitMessage(0);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }

    fn service_loop(ready: mpsc::SyncSender<Result<(), String>>) {
        HOOK_TID.store(unsafe { GetCurrentThreadId() }, AtomicOrdering::Release);
        unsafe {
            let hmod = GetModuleHandleW(ptr::null());
            let class_name = wide("WanxHealthReminderWindow");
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
            let title = wide("WanxHealthReminder");
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                WIN_W,
                WIN_H,
                ptr::null_mut(),
                ptr::null_mut(),
                hmod,
                ptr::null(),
            );
            if hwnd.is_null() {
                HOOK_TID.store(0, AtomicOrdering::Release);
                let _ = ready.send(Err("无法创建健康提醒窗口".into()));
                UnregisterClassW(class_name.as_ptr(), hmod);
                return;
            }
            WINDOW_HWND.store(hwnd as isize, AtomicOrdering::Release);
            restore_state();

            // 监听本会话的锁屏/解锁；启动时若已处于断开会话则先冻结。
            let mut my_session = 0u32;
            if ProcessIdToSessionId(GetCurrentProcessId(), &mut my_session) == 0 {
                my_session = 0;
            }
            let active_console = WTSGetActiveConsoleSessionId();
            SESSION_LOCKED.store(my_session != active_console, AtomicOrdering::Release);
            let session_notify_ok =
                WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) != 0;

            let rgn = CreateRoundRectRgn(0, 0, WIN_W + 1, WIN_H + 1, POPUP_ROUND, POPUP_ROUND);
            if !rgn.is_null() {
                SetWindowRgn(hwnd, rgn, 1);
            }
            SetTimer(hwnd, TIMER_TICK, 1000, None);
            let _ = ready.send(Ok(()));
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if session_notify_ok {
                WTSUnRegisterSessionNotification(hwnd);
            }
            STATE.with(|cell| save_state(&cell.borrow()));
            KillTimer(hwnd, TIMER_TICK);
            WINDOW_HWND.store(0, AtomicOrdering::Release);
            SESSION_LOCKED.store(false, AtomicOrdering::Release);
            DestroyWindow(hwnd);
            UnregisterClassW(class_name.as_ptr(), hmod);
        }
        HOOK_TID.store(0, AtomicOrdering::Release);
    }

    /// 显示一条示例提醒弹窗（在服务线程消息循环中处理）。
    pub fn preview() {
        let hwnd = WINDOW_HWND.load(AtomicOrdering::Acquire) as HWND;
        if !hwnd.is_null() {
            unsafe {
                PostMessageW(hwnd, WM_APP_PREVIEW, 0, 0);
            }
        }
    }

    /// 通知服务线程应用配置变更（清理队列、重置累计器、重算暂停状态）。
    fn post_reconfigure(diff: u32) {
        let hwnd = WINDOW_HWND.load(AtomicOrdering::Acquire) as HWND;
        if !hwnd.is_null() {
            unsafe {
                PostMessageW(hwnd, WM_APP_RECONFIGURE, diff as WPARAM, 0);
            }
        }
    }

    pub struct HealthService {
        thread: Option<JoinHandle<()>>,
    }

    impl HealthService {
        pub fn start(settings: HealthSettings) -> Result<Self, String> {
            let _ = store_settings(&settings);
            let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);
            let thread = std::thread::Builder::new()
                .name("wanx-health".into())
                .spawn(move || service_loop(ready_tx))
                .map_err(|e| format!("无法启动健康工作线程：{e}"))?;
            match ready_rx.recv_timeout(std::time::Duration::from_secs(3)) {
                Ok(Ok(())) => Ok(Self {
                    thread: Some(thread),
                }),
                Ok(Err(e)) => {
                    let _ = thread.join();
                    Err(e)
                }
                Err(_) => {
                    post_quit();
                    let _ = thread.join();
                    Err("健康工作线程启动超时".into())
                }
            }
        }

        pub fn update(&self, settings: HealthSettings) {
            let diff = store_settings(&settings);
            if diff != 0 {
                post_reconfigure(diff);
            }
        }
    }

    impl Drop for HealthService {
        fn drop(&mut self) {
            post_quit();
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    fn post_quit() {
        let tid = HOOK_TID.load(AtomicOrdering::Acquire);
        if tid != 0 {
            unsafe {
                PostThreadMessageW(tid, WM_QUIT, 0, 0);
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod platform {
    use super::*;

    pub fn preview() {}

    pub struct HealthService;

    impl HealthService {
        pub fn start(_settings: HealthSettings) -> Result<Self, String> {
            Err("健康工作工具仅支持 Windows".into())
        }
        pub fn update(&self, _settings: HealthSettings) {}
    }
}

/// 显示一条健康提醒弹窗示例（仅在 Windows 下生效）。
pub fn preview_reminder() {
    platform::preview();
}

pub use platform::HealthService;
