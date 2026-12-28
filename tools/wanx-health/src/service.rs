//! 健康工作服务：单线程定时检测久坐 / 连续使用 / 护眼并弹出温馨提醒卡片。
//!
//! 提醒卡片为屏幕右下角置顶小窗，支持手动点击「×」关闭，30 秒倒计时自动关闭。

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use std::thread::JoinHandle;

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

fn store_settings(settings: &HealthSettings) {
    SEDENTARY_ENABLED.store(settings.sedentary_enabled, Ordering::Relaxed);
    SEDENTARY_MINUTES.store(settings.sedentary_minutes, Ordering::Relaxed);
    CONTINUOUS_ENABLED.store(settings.continuous_enabled, Ordering::Relaxed);
    CONTINUOUS_MINUTES.store(settings.continuous_minutes, Ordering::Relaxed);
    EYE_ENABLED.store(settings.eye_enabled, Ordering::Relaxed);
    EYE_MINUTES.store(settings.eye_minutes, Ordering::Relaxed);
    set_message(&SEDENTARY_MESSAGE, &settings.sedentary_message);
    set_message(&CONTINUOUS_MESSAGE, &settings.continuous_message);
    set_message(&EYE_MESSAGE, &settings.eye_message);
    SUPPRESS_FULLSCREEN.store(settings.suppress_in_fullscreen, Ordering::Relaxed);
    THEME_DARK.store(settings.theme_dark, Ordering::Relaxed);
    THEME_ACCENT.store(settings.theme_accent & 0x00ff_ffff, Ordering::Relaxed);
    #[cfg(target_os = "windows")]
    platform::theme_changed();
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use crate::settings::{CONTINUOUS_IDLE_RESET_SECS, REMINDER_AUTO_CLOSE_SECS, SEDENTARY_BREAK_RESET_SECS};
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering as AtomicOrdering};
    use std::sync::mpsc;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, CLEARTYPE_QUALITY, CreateFontW, CreatePen, CreateRoundRectRgn,
        CreateSolidBrush, DEFAULT_CHARSET, DT_LEFT, DT_NOPREFIX, DT_WORDBREAK, DeleteObject,
        DrawTextW, EndPaint, FillRect, FW_SEMIBOLD, GetMonitorInfoW, GetStockObject,
        InvalidateRect, MONITORINFO, MonitorFromWindow, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
        PS_SOLID, RoundRect, SelectObject, SetBkMode, SetTextColor, SetWindowRgn, HOLLOW_BRUSH,
        TRANSPARENT,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClassNameW,
        GetClientRect, GetForegroundWindow, GetMessageW, GetWindowRect, HWND_TOPMOST, IDC_ARROW,
        IsWindowVisible, KillTimer, LoadCursorW, MSG, PostQuitMessage, PostThreadMessageW,
        RegisterClassW, SPI_GETWORKAREA, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
        SWP_SHOWWINDOW, SetTimer, SetWindowPos, ShowWindow, SystemParametersInfoW,
        TranslateMessage, UnregisterClassW, WM_DESTROY, WM_LBUTTONDOWN, WM_PAINT, WM_QUIT,
        WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    const WM_APP_QUIT: u32 = 0x8000 + 7;
    const WM_APP_PREVIEW: u32 = 0x8000 + 8;
    /// 弹窗圆角直径（GDI RoundRect / 窗口区域均使用该值）。
    const POPUP_ROUND: i32 = 24;
    const TIMER_TICK: usize = 1;
    const WIN_W: i32 = 372;
    const WIN_H: i32 = 140;
    const MARGIN: i32 = 16;

    static HOOK_TID: AtomicU32 = AtomicU32::new(0);
    static WINDOW_HWND: AtomicIsize = AtomicIsize::new(0);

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
        let accent = if raw_accent == 0 { 0x60a5fa } else { raw_accent };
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

    #[derive(Debug, Clone, Copy)]
    struct Reminder {
        kind: ReminderKind,
        minutes: u32,
    }

    #[derive(Debug, Clone, Copy)]
    struct ActiveReminder {
        kind: ReminderKind,
        minutes: u32,
        remaining: u32,
    }

    struct UiState {
        sedentary_acc: u64,
        continuous_acc: u64,
        eye_acc: u64,
        current: Option<ActiveReminder>,
        queue: VecDeque<Reminder>,
        seq: u32,
    }

    thread_local! {
        static STATE: RefCell<UiState> = RefCell::new(UiState {
            sedentary_acc: 0,
            continuous_acc: 0,
            eye_acc: 0,
            current: None,
            queue: VecDeque::new(),
            seq: 0,
        });
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 当前无输入时长（秒）。
    fn idle_seconds() -> u64 {
        unsafe {
            let mut info: LASTINPUTINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<LASTINPUTINFO>() as u32;
            if GetLastInputInfo(&mut info) == 0 {
                return 0;
            }
            let now = GetTickCount();
            let idle_ms = now.wrapping_sub(info.dwTime);
            (idle_ms / 1000) as u64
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

    fn position_window(hwnd: HWND) {
        unsafe {
            let mut rc: RECT = std::mem::zeroed();
            let ok = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                &mut rc as *mut RECT as *mut c_void,
                0,
            );
            let (right, bottom) = if ok != 0 {
                (rc.right, rc.bottom)
            } else {
                (1920, 1080)
            };
            let x = (right - WIN_W - MARGIN).max(0);
            let y = (bottom - WIN_H - MARGIN).max(0);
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
            RoundRect(hdc, 1, 1, rc.right - 1, rc.bottom - 1, POPUP_ROUND, POPUP_ROUND);
            SelectObject(hdc, old_brush);
            SelectObject(hdc, old_pen);
            DeleteObject(pen);

            let (title, body, remaining) = STATE.with(|cell| {
                let st = cell.borrow();
                if let Some(cur) = st.current {
                    let (t, b) = reminder_copy(cur.kind, cur.minutes, st.seq);
                    (t, b, cur.remaining)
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
            let old =             SelectObject(hdc, title_font);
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
            let old =             SelectObject(hdc, body_font);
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
            let old =             SelectObject(hdc, close_font);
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
            let old =             SelectObject(hdc, tip_font);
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

    fn pop_next(hwnd: HWND) {
        let (show, hide) = STATE.with(|cell| {
            let mut st = cell.borrow_mut();
            if let Some(next) = st.queue.pop_front() {
                st.current = Some(ActiveReminder {
                    kind: next.kind,
                    minutes: next.minutes,
                    remaining: REMINDER_AUTO_CLOSE_SECS,
                });
                (true, false)
            } else {
                (false, true)
            }
        });
        if show {
            position_window(hwnd);
            unsafe {
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                InvalidateRect(hwnd, ptr::null(), 1);
            }
        } else if hide {
            unsafe {
                ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    /// 当前前台窗口是否覆盖整个显示器（全屏程序 / 全屏视频 / 游戏）。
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
                let name = String::from_utf16_lossy(&cls[..n as usize]);
                if matches!(
                    name.as_str(),
                    "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
                ) {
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
        let idle = idle_seconds();
        let suppress_fullscreen =
            SUPPRESS_FULLSCREEN.load(AtomicOrdering::Relaxed) && foreground_is_fullscreen();
        let sedentary_on = SEDENTARY_ENABLED.load(AtomicOrdering::Relaxed);
        let sedentary_min = SEDENTARY_MINUTES.load(AtomicOrdering::Relaxed) as u64;
        let continuous_on = CONTINUOUS_ENABLED.load(AtomicOrdering::Relaxed);
        let continuous_min = CONTINUOUS_MINUTES.load(AtomicOrdering::Relaxed) as u64;
        let eye_on = EYE_ENABLED.load(AtomicOrdering::Relaxed);
        let eye_min = EYE_MINUTES.load(AtomicOrdering::Relaxed) as u64;

        let outcome = STATE.with(|cell| {
            let mut st = cell.borrow_mut();
            // 久坐累计：离开（无输入）达到阈值时视为起身休息并清零。
            if idle >= SEDENTARY_BREAK_RESET_SECS {
                st.sedentary_acc = 0;
            } else {
                st.sedentary_acc += 1;
            }
            // 连续使用：无输入达到阈值时视为中断并清零。
            if idle >= CONTINUOUS_IDLE_RESET_SECS {
                st.continuous_acc = 0;
            } else {
                st.continuous_acc += 1;
            }
            // 护眼：按墙上时间累计。
            st.eye_acc += 1;

            if sedentary_on && st.sedentary_acc >= sedentary_min * 60 {
                let minutes = (st.sedentary_acc / 60) as u32;
                st.sedentary_acc = 0;
                if !suppress_fullscreen {
                    st.queue.push_back(Reminder {
                        kind: ReminderKind::Sedentary,
                        minutes,
                    });
                }
            }
            if continuous_on && st.continuous_acc >= continuous_min * 60 {
                let minutes = (st.continuous_acc / 60) as u32;
                st.continuous_acc = 0;
                if !suppress_fullscreen {
                    st.queue.push_back(Reminder {
                        kind: ReminderKind::Continuous,
                        minutes,
                    });
                }
            }
            if eye_on && st.eye_acc >= eye_min * 60 {
                let minutes = (st.eye_acc / 60) as u32;
                st.eye_acc = 0;
                if !suppress_fullscreen {
                    st.queue.push_back(Reminder {
                        kind: ReminderKind::Eye,
                        minutes,
                    });
                }
            }

            let mut paint = false;
            let mut show_new = false;
            let mut hide = false;
            if let Some(cur) = st.current.as_mut() {
                if cur.remaining > 1 {
                    cur.remaining -= 1;
                    paint = true;
                } else {
                    st.current = None;
                    hide = true;
                }
            }
            // 全屏程序运行时不弹出新提醒；已有的提醒也立即收起。
            if suppress_fullscreen && st.current.is_some() {
                st.current = None;
                paint = false;
                hide = true;
            }
            if st.current.is_none() && !suppress_fullscreen {
                if let Some(next) = st.queue.pop_front() {
                    st.seq = st.seq.wrapping_add(1);
                    st.current = Some(ActiveReminder {
                        kind: next.kind,
                        minutes: next.minutes,
                        remaining: REMINDER_AUTO_CLOSE_SECS,
                    });
                    show_new = true;
                    paint = true;
                    hide = false;
                }
            }
            (show_new, paint, hide)
        });

        let (show_new, paint_now, hide) = outcome;
        if show_new {
            position_window(hwnd);
            unsafe {
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                InvalidateRect(hwnd, ptr::null(), 1);
            }
        } else if paint_now {
            unsafe {
                InvalidateRect(hwnd, ptr::null(), 1);
            }
        } else if hide {
            unsafe {
                ShowWindow(hwnd, SW_HIDE);
            }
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
                WM_TIMER => {
                    if wparam == TIMER_TICK {
                        tick(hwnd);
                    }
                    0
                }
                WM_APP_PREVIEW => {
                    STATE.with(|cell| {
                        let mut st = cell.borrow_mut();
                        st.seq = st.seq.wrapping_add(1);
                        st.current = Some(ActiveReminder {
                            kind: ReminderKind::Sedentary,
                            minutes: 40,
                            remaining: REMINDER_AUTO_CLOSE_SECS,
                        });
                    });
                    position_window(hwnd);
                    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    InvalidateRect(hwnd, ptr::null(), 1);
                    0
                }
                WM_LBUTTONDOWN => {
                    let x = (lparam & 0xFFFF) as i32;
                    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                    if x >= WIN_W - 46 && y <= 42 {
                        STATE.with(|cell| {
                            let mut st = cell.borrow_mut();
                            st.current = None;
                        });
                        pop_next(hwnd);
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
        HOOK_TID.store(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }, AtomicOrdering::Release);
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
            let rgn = CreateRoundRectRgn(
                0,
                0,
                WIN_W + 1,
                WIN_H + 1,
                POPUP_ROUND,
                POPUP_ROUND,
            );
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
            KillTimer(hwnd, TIMER_TICK);
            WINDOW_HWND.store(0, AtomicOrdering::Release);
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
                windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                    hwnd,
                    WM_APP_PREVIEW,
                    0,
                    0,
                );
            }
        }
    }

    pub struct HealthService {
        thread: Option<JoinHandle<()>>,
    }

    impl HealthService {
        pub fn start(settings: HealthSettings) -> Result<Self, String> {
            store_settings(&settings);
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
            store_settings(&settings);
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
