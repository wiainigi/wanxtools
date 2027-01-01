//! 按键回显：按键时在屏幕指定区域显示键帽样式浮窗，支持组合键、多条堆叠动画与渐隐。
//!
//! - 每个回显项为独立分层小窗（置顶、不抢焦点、鼠标穿透），键帽外观带主题色边框；
//! - 最多同时显示 5 条；新按键出现在归一化「位置」锚点处，旧按键向远离屏幕边缘的方向堆叠；
//! - 达到回显时长后渐隐消失；超过 5 条时最旧一条在 500ms 内渐隐销毁；
//! - 位置（归一化坐标）、回显时长、键帽大小与主题色由键盘工具配置控制。

#[cfg(target_os = "windows")]
mod platform {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
    use std::sync::mpsc;
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, CLEARTYPE_QUALITY, CombineRgn, CreateFontW, CreatePen, CreateRoundRectRgn,
        CreateSolidBrush, DEFAULT_CHARSET, DT_END_ELLIPSIS, DeleteObject, DrawTextW, EndPaint,
        FW_SEMIBOLD, GetDC, GetMonitorInfoW, HDC, HRGN, InvalidateRect, MONITOR_DEFAULTTONEAREST,
        MONITORINFO, MonitorFromPoint, MonitorFromWindow, PAINTSTRUCT, PS_SOLID, RGN_OR, ReleaseDC,
        RoundRect, SelectObject, SetBkMode, SetTextColor, SetWindowRgn, TRANSPARENT,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GetClassNameW, GetCursorPos, GetForegroundWindow, GetMessageW, GetSystemMetrics,
        GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, HWND_TOPMOST, IDC_ARROW,
        IsZoomed, KillTimer, LWA_ALPHA, LoadCursorW, MSG, PostMessageW, PostQuitMessage,
        RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_NOSIZE,
        SWP_SHOWWINDOW, SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, SetWindowPos,
        ShowWindow, SystemParametersInfoW, TranslateMessage, UnregisterClassW, WM_CREATE,
        WM_DESTROY, WM_DISPLAYCHANGE, WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_LAYERED,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    };

    const WM_APP: u32 = 0x8000;
    const WM_APP_ECHO: u32 = WM_APP + 1;
    const WM_APP_QUIT: u32 = WM_APP + 2;
    const WM_APP_RECONFIGURE: u32 = WM_APP + 3;
    /// 窗口池数量：最多同时显示 5 条，另留 3 个槽位供被顶替的旧键帽渐隐。
    const POOL: usize = 8;
    const MAX_ACTIVE: usize = 5;
    const TIMER_ID: usize = 1;
    const TICK_MS: u32 = 15;
    const SLIDE_MS: f32 = 150.0;
    const FADE_IN_MS: f32 = 90.0;
    const FADE_OUT_MS: f32 = 260.0;
    const EVICT_FADE_MS: f32 = 500.0;
    const GAP: f32 = 8.0;
    /// 主键帽与快捷键定义键帽之间的间距。
    const KEYCAP_GAP: f32 = 6.0;
    /// 快捷键定义键帽的最大宽度（超出部分省略号截断）。
    const DEF_CAP_MAX_W: f32 = 340.0;
    const BASE_H: f32 = 56.0;

    static ENABLED: AtomicBool = AtomicBool::new(false);
    /// 「位置」元素中心的归一化坐标（千分比 0..1000，相对屏幕工作区）。
    static POS_X_PERMILLE: AtomicU32 = AtomicU32::new(860);
    static POS_Y_PERMILLE: AtomicU32 = AtomicU32::new(140);
    static DURATION_MS: AtomicU32 = AtomicU32::new(2000);
    static SIZE_PX: AtomicU32 = AtomicU32::new(56);
    static THEME_DARK: AtomicBool = AtomicBool::new(true);
    static THEME_ACCENT: AtomicU32 = AtomicU32::new(0x60a5fa);
    /// 回显透明度百分比（0=完全不透明，90=最透明）。
    static TRANSPARENCY_PCT: AtomicU32 = AtomicU32::new(20);
    /// 全屏避让：前景窗口处于全屏时不显示按键回显（默认开启）。
    static AVOID_FULLSCREEN: AtomicBool = AtomicBool::new(true);
    /// 快捷键定义显示开关：键帽后并排显示快捷键作用键帽（默认开启）。
    static SHOW_DEFS: AtomicBool = AtomicBool::new(true);
    /// 用户自定义快捷键定义集合（按软件区分；查询优先级见 `hotkey::lookup_def`）。
    static DEFS: Mutex<Vec<crate::hotkey::AppHotkeyDef>> = Mutex::new(Vec::new());
    /// 前台窗口 → exe 名缓存：`(hwnd, pid, exe)`，避免每次按键都打开进程查询。
    static FG_CACHE: Mutex<(isize, u32, Option<String>)> = Mutex::new((0, 0, None));
    static HWND_VALUE: AtomicIsize = AtomicIsize::new(0);
    static THREAD: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

    static PENDING: Mutex<VecDeque<(String, Option<String>)>> = Mutex::new(VecDeque::new());
    /// 回显线程最新一次估算的内存字节（由回显线程状态变化时更新）。
    static ECHO_MEM_BYTES: AtomicU64 = AtomicU64::new(0);

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn rgb_to_colorref(rgb: u32) -> u32 {
        let r = (rgb >> 16) & 0xff;
        let g = (rgb >> 8) & 0xff;
        let b = rgb & 0xff;
        r | (g << 8) | (b << 16)
    }

    /// 与目标 ASCII 字符串逐 UTF-16 单元比较，避免每次构造 `String`。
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

    /// 桌面 / 任务栏等外壳窗口（虽铺满屏幕但不属于全屏程序）。
    unsafe fn is_desktop_shell_class(buf: &[u16]) -> bool {
        utf16_eq(buf, "Progman")
            || utf16_eq(buf, "WorkerW")
            || utf16_eq(buf, "Shell_TrayWnd")
            || utf16_eq(buf, "Shell_SecondaryTrayWnd")
    }

    /// 将 Windows 虚拟键码转换为回显用的可读按键名。
    fn echo_key_label(vk: u32) -> String {
        if vk == 0 || vk > 0xFF {
            return format!("VK_{vk:02X}");
        }
        let vk = vk as u8;
        match vk {
            0x08 => "Backspace".into(),
            0x09 => "Tab".into(),
            0x0D => "Enter".into(),
            0x10 => "Shift".into(),
            0x11 => "Ctrl".into(),
            0x12 => "Alt".into(),
            0x13 => "Pause".into(),
            0x14 => "CapsLock".into(),
            0x1B => "Esc".into(),
            0x20 => "Space".into(),
            0x21 => "PageUp".into(),
            0x22 => "PageDown".into(),
            0x23 => "End".into(),
            0x24 => "Home".into(),
            0x25 => "←".into(),
            0x26 => "↑".into(),
            0x27 => "→".into(),
            0x28 => "↓".into(),
            0x2C => "PrintScreen".into(),
            0x2D => "Insert".into(),
            0x2E => "Delete".into(),
            0x30..=0x39 => ((b'0' + (vk - 0x30)) as char).to_string(),
            0x41..=0x5A => ((b'A' + (vk - 0x41)) as char).to_string(),
            0x5B => "LWin".into(),
            0x5C => "RWin".into(),
            0x5D => "Menu".into(),
            0x60..=0x69 => format!("Num{}", vk - 0x60),
            0x6A => "Num*".into(),
            0x6B => "Num+".into(),
            0x6C => "NumEnter".into(),
            0x6D => "Num-".into(),
            0x6E => "Num.".into(),
            0x6F => "Num/".into(),
            0x70..=0x87 => format!("F{}", vk - 0x70 + 1),
            0x90 => "NumLock".into(),
            0x91 => "ScrollLock".into(),
            0xA0 => "LShift".into(),
            0xA1 => "RShift".into(),
            0xA2 => "LCtrl".into(),
            0xA3 => "RCtrl".into(),
            0xA4 => "LAlt".into(),
            0xA5 => "RAlt".into(),
            0xBA => ";".into(),
            0xBB => "=".into(),
            0xBC => ",".into(),
            0xBD => "-".into(),
            0xBE => ".".into(),
            0xBF => "/".into(),
            0xC0 => "`".into(),
            0xDB => "[".into(),
            0xDC => "\\".into(),
            0xDD => "]".into(),
            0xDE => "'".into(),
            _ => format!("VK_{vk:02X}"),
        }
    }

    fn echo_combo_label(vk: u32, ctrl: bool, alt: bool, shift: bool, win: bool) -> String {
        let raw = echo_key_label(vk);
        let base: &str = match raw.as_str() {
            "LShift" | "RShift" => "Shift",
            "LCtrl" | "RCtrl" => "Ctrl",
            "LAlt" | "RAlt" => "Alt",
            "LWin" | "RWin" => "Win",
            other => other,
        };
        let is_ctrl = base == "Ctrl";
        let is_alt = base == "Alt";
        let is_shift = base == "Shift";
        let is_win = base == "Win";
        fn push_part(out: &mut String, part: &str) {
            if !out.is_empty() {
                out.push_str(" + ");
            }
            out.push_str(part);
        }
        let mut out = String::with_capacity(24);
        if ctrl || is_ctrl {
            push_part(&mut out, "Ctrl");
        }
        if alt || is_alt {
            push_part(&mut out, "Alt");
        }
        if shift || is_shift {
            push_part(&mut out, "Shift");
        }
        if win || is_win {
            push_part(&mut out, "Win");
        }
        if !(is_ctrl || is_alt || is_shift || is_win) {
            push_part(&mut out, base);
        }
        out
    }

    /// 构造当前按键组合的规范化按键名列表（顺序：Ctrl、Alt、Shift、Win、主键），
    /// 用于快捷键定义匹配；左右修饰键合并为通用名。
    fn echo_combo_keys(vk: u32, ctrl: bool, alt: bool, shift: bool, win: bool) -> Vec<String> {
        let base = crate::settings::vk_to_key(crate::settings::normalize_vk(vk));
        let is_modifier = matches!(base.as_str(), "ctrl" | "alt" | "shift" | "win");
        let mut out: Vec<String> = Vec::with_capacity(5);
        for (flag, name) in [(ctrl, "ctrl"), (alt, "alt"), (shift, "shift"), (win, "win")] {
            if flag || (is_modifier && base == name) {
                out.push(name.to_string());
            }
        }
        if !is_modifier {
            out.push(base);
        }
        out
    }

    /// 更新回显开关、归一化位置、时长、大小与主题；运行中则通知回显线程立即重排与重绘。
    #[allow(clippy::too_many_arguments)]
    pub fn configure(
        enabled: bool,
        pos_x: f32,
        pos_y: f32,
        duration_ms: u32,
        size_px: u32,
        transparency_pct: u32,
        avoid_fullscreen: bool,
        show_defs: bool,
        theme_dark: bool,
        theme_accent: u32,
    ) {
        ENABLED.store(enabled, Ordering::Relaxed);
        let norm = |v: f32| {
            if v.is_finite() {
                ((v.clamp(0.0, 1.0) * 1000.0).round() as u32).min(1000)
            } else {
                0
            }
        };
        POS_X_PERMILLE.store(norm(pos_x), Ordering::Relaxed);
        POS_Y_PERMILLE.store(norm(pos_y), Ordering::Relaxed);
        DURATION_MS.store(duration_ms.clamp(1000, 5000), Ordering::Relaxed);
        SIZE_PX.store(size_px.clamp(32, 96), Ordering::Relaxed);
        TRANSPARENCY_PCT.store(transparency_pct.min(90), Ordering::Relaxed);
        AVOID_FULLSCREEN.store(avoid_fullscreen, Ordering::Relaxed);
        SHOW_DEFS.store(show_defs, Ordering::Relaxed);
        THEME_DARK.store(theme_dark, Ordering::Relaxed);
        THEME_ACCENT.store(theme_accent, Ordering::Relaxed);
        let raw = HWND_VALUE.load(Ordering::Acquire);
        if raw != 0 {
            unsafe {
                PostMessageW(raw as HWND, WM_APP_RECONFIGURE, 0, 0);
            }
        }
    }

    /// 更新快捷键定义集合（按键回显在键帽后显示定义时查询）。
    pub fn set_hotkey_defs(defs: Vec<crate::hotkey::AppHotkeyDef>) {
        if let Ok(mut guard) = DEFS.lock() {
            *guard = defs;
        }
        // 前台软件可能属于新导入的软件定义，清空缓存让下一次按键重新查询。
        if let Ok(mut cache) = FG_CACHE.lock() {
            *cache = (0, 0, None);
        }
    }

    /// 查询前台窗口所属软件的 exe 文件名（带 `(hwnd, pid)` 缓存）。
    pub(crate) unsafe fn foreground_app() -> Option<String> {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() {
                return None;
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(fg, &mut pid);
            if pid == 0 {
                return None;
            }
            if let Ok(g) = FG_CACHE.lock() {
                if g.0 == fg as isize && g.1 == pid {
                    return g.2.clone();
                }
            }
            let exe = query_process_image(pid);
            if let Ok(mut cache) = FG_CACHE.lock() {
                *cache = (fg as isize, pid, exe.clone());
            }
            exe
        }
    }

    /// 通过进程 id 查询可执行文件名并规范化为软件标识。
    unsafe fn query_process_image(pid: u32) -> Option<String> {
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return None;
            }
            let mut buf = [0u16; 512];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len);
            CloseHandle(handle);
            if ok == 0 || len as usize > buf.len() {
                return None;
            }
            let path = String::from_utf16_lossy(&buf[..len as usize]);
            Some(crate::hotkey::normalize_app_name(&path))
        }
    }

    /// 按键回显定义查询：按当前前台软件查定义（软件自定义 → windows 覆盖 → 内置表）。
    fn lookup_echo_def(keys: &[String]) -> Option<String> {
        let app = unsafe { foreground_app() }?;
        let defs = DEFS.lock().ok()?;
        crate::hotkey::lookup_def(&defs, &app, keys)
    }

    /// 按透明度百分比换算实际窗口 alpha：0% 完全不透明，90% 仅保留 10% 不透明度。
    fn echo_alpha(base: u8) -> u8 {
        let pct = TRANSPARENCY_PCT.load(Ordering::Relaxed).min(90) as f32;
        let factor = 1.0 - pct / 100.0;
        ((base as f32) * factor).round().clamp(0.0, 255.0) as u8
    }

    /// 启动回显窗口线程（幂等）。
    pub fn start() {
        let Ok(mut guard) = THREAD.lock() else {
            return;
        };
        if guard.is_some() {
            return;
        }
        let (tx, rx) = mpsc::sync_channel::<isize>(1);
        let handle = std::thread::Builder::new()
            .name("wanx-key-echo".into())
            .spawn(move || unsafe { run(tx) });
        match handle {
            Ok(h) => {
                if let Ok(raw) = rx.recv_timeout(Duration::from_secs(2)) {
                    HWND_VALUE.store(raw, Ordering::Release);
                }
                *guard = Some(h);
            }
            Err(e) => eprintln!("[WanxTools] 按键回显窗口线程启动失败：{e}"),
        }
    }

    /// 入队已构造好的文案并通知回显线程（调用方已完成开关 / 全屏 / 句柄检查）。
    fn enqueue_label(raw: isize, label: String, def: Option<String>) {
        if let Ok(mut q) = PENDING.lock() {
            if q.len() >= 32 {
                q.pop_front();
            }
            q.push_back((label, def));
        }
        unsafe {
            PostMessageW(raw as HWND, WM_APP_ECHO, 0, 0);
        }
    }

    /// 键盘钩子 / 全局热键回调调用：记录物理按键状态，并在首次按下时显示键帽回显。
    pub fn handle_key(vk: u32, down: bool, show: bool) {
        if !down {
            if let Ok(mut held) = ECHO_DOWN.lock() {
                if held.iter().any(|k| *k == vk) {
                    held.retain(|k| *k != vk);
                }
            }
            return;
        }
        let fresh = match ECHO_DOWN.lock() {
            Ok(mut held) => {
                if held.iter().any(|k| *k == vk) {
                    false
                } else {
                    held.push(vk);
                    true
                }
            }
            Err(_) => false,
        };
        if !fresh || !show {
            return;
        }
        // 与 show_label 的前置判断一致：关闭 / 无窗口 / 全屏避让时不构造任何文案。
        if !ENABLED.load(Ordering::Relaxed) {
            return;
        }
        let raw = HWND_VALUE.load(Ordering::Acquire);
        if raw == 0 {
            return;
        }
        if suppressed_by_fullscreen() {
            return;
        }
        // 优先使用本模块维护的按下集合判断修饰键：低级键盘钩子内部调用
        // GetAsyncKeyState 对部分组合键（如 Alt+Space）并不可靠。
        // 不再克隆按下集合，直接在锁内借用判断。
        let (ctrl, alt, shift, win) = {
            let guard = ECHO_DOWN.lock().ok();
            let held: &[u32] = guard.as_deref().map(|v| v.as_slice()).unwrap_or(&[]);
            let tracked = |keys: &[u32]| keys.iter().any(|vk| held.contains(vk));
            unsafe {
                let ctrl = tracked(&[0x11, 0xA2, 0xA3])
                    || GetAsyncKeyState(0x11) < 0
                    || GetAsyncKeyState(0xA2) < 0
                    || GetAsyncKeyState(0xA3) < 0;
                let alt = tracked(&[0x12, 0xA4, 0xA5])
                    || GetAsyncKeyState(0x12) < 0
                    || GetAsyncKeyState(0xA4) < 0
                    || GetAsyncKeyState(0xA5) < 0;
                let shift = tracked(&[0x10, 0xA0, 0xA1])
                    || GetAsyncKeyState(0x10) < 0
                    || GetAsyncKeyState(0xA0) < 0
                    || GetAsyncKeyState(0xA1) < 0;
                let win = tracked(&[0x5B, 0x5C])
                    || GetAsyncKeyState(0x5B) < 0
                    || GetAsyncKeyState(0x5C) < 0;
                (ctrl, alt, shift, win)
            }
        };
        let label = echo_combo_label(vk, ctrl, alt, shift, win);
        // 快捷键定义：按当前前台软件查询作用描述，键帽后并排显示；无定义时仅显示按键。
        let def = if SHOW_DEFS.load(Ordering::Relaxed) {
            let keys = echo_combo_keys(vk, ctrl, alt, shift, win);
            lookup_echo_def(&keys)
        } else {
            None
        };
        enqueue_label(raw, label, def);
    }

    /// 关闭并回收回显窗口线程。
    pub fn shutdown() {
        let Ok(mut guard) = THREAD.lock() else {
            return;
        };
        let Some(handle) = guard.take() else {
            return;
        };
        let raw = HWND_VALUE.swap(0, Ordering::AcqRel);
        if raw != 0 {
            unsafe {
                PostMessageW(raw as HWND, WM_APP_QUIT, 0, 0);
            }
        }
        let _ = handle.join();
    }

    struct Anim {
        from: f32,
        to: f32,
        start: Instant,
        dur_ms: f32,
    }

    impl Anim {
        fn at(v: f32) -> Self {
            Self {
                from: v,
                to: v,
                start: Instant::now(),
                dur_ms: SLIDE_MS,
            }
        }

        fn current(&self, now: Instant) -> f32 {
            let t = (now.saturating_duration_since(self.start).as_secs_f32() * 1000.0
                / self.dur_ms.max(1.0))
            .clamp(0.0, 1.0);
            let e = 1.0 - (1.0 - t).powi(3);
            self.from + (self.to - self.from) * e
        }

        fn retarget(&mut self, now: Instant, to: f32) {
            let cur = self.current(now);
            if (cur - to).abs() < 0.5 {
                self.from = to;
                self.to = to;
                return;
            }
            self.from = cur;
            self.to = to;
            self.start = now;
        }
    }

    struct EchoItem {
        slot: usize,
        label: String,
        /// 主键帽宽度（仅按键键帽部分）。
        key_w: i32,
        /// 快捷键定义键帽：`Some(文本)` 且 `def_w > 0` 时在主键帽后并排显示。
        def: Option<String>,
        def_w: i32,
        w: i32,
        h: i32,
        born: Instant,
        y_anim: Anim,
        x: f32,
        cur_x: f32,
        cur_y: f32,
        evict: bool,
        evict_start: Option<Instant>,
        alpha: u8,
        /// 最近一次写入窗口的实际 alpha（含透明度换算），用于配置变更后强制刷新。
        applied_alpha: u8,
    }

    struct EchoState {
        items: Vec<EchoItem>,
        /// 堆叠顺序：`order[0]` 为最新（最靠近屏幕边缘）的回显项索引。
        order: Vec<usize>,
        hwnds: Vec<HWND>,
        timer_running: bool,
        last_tick: Option<Instant>,
    }

    thread_local! {
        static STATE: RefCell<EchoState> = RefCell::new(EchoState {
            items: Vec::new(),
            order: Vec::new(),
            hwnds: Vec::new(),
            timer_running: false,
            last_tick: None,
        });
    }

    fn echo_state_mem_bytes(st: &EchoState) -> u64 {
        let mut bytes = st.items.capacity() as u64 * std::mem::size_of::<EchoItem>() as u64;
        for it in &st.items {
            bytes += it.label.capacity() as u64;
        }
        bytes += st.order.capacity() as u64 * std::mem::size_of::<usize>() as u64;
        bytes += st.hwnds.capacity() as u64 * std::mem::size_of::<HWND>() as u64;
        bytes
    }

    /// 估算按键回显当前常驻内存（回显项、隐藏窗口池与待显示队列）。
    pub(crate) fn memory_estimate_bytes() -> u64 {
        let mut bytes = ECHO_MEM_BYTES.load(Ordering::Relaxed) + POOL as u64 * 4096;
        if let Ok(g) = ECHO_DOWN.lock() {
            bytes += g.capacity() as u64 * std::mem::size_of::<u32>() as u64;
        }
        if let Ok(g) = PENDING.lock() {
            bytes += g.capacity() as u64 * std::mem::size_of::<(String, Option<String>)>() as u64
                + g.iter().map(|(s, _)| s.capacity() as u64).sum::<u64>();
        }
        bytes
    }

    /// 当前物理按下的按键集合（全局，而非线程局部）：按键钩子与全局热键钩子运行在不同
    /// 线程，全局热键（如 Alt+Space）被其他钩子吞掉时由回调直接通知这里，必须共享状态。
    /// 同时用于过滤长按自动重复与推断修饰键状态。
    static ECHO_DOWN: Mutex<Vec<u32>> = Mutex::new(Vec::new());

    /// 当前工作激活显示器的工作区：优先取前台窗口所在显示器，前台为桌面 / 任务栏或不可用时
    /// 退回光标所在显示器。多屏场景下按键回显因此始终出现在用户正在操作的那块屏幕上。
    unsafe fn active_monitor_work_area() -> Option<(f32, f32, f32, f32)> {
        unsafe {
            let fg = GetForegroundWindow();
            let mut hmon = ptr::null_mut();
            if !fg.is_null() {
                let mut buf = [0u16; 64];
                let n = GetClassNameW(fg, buf.as_mut_ptr(), buf.len() as i32);
                let desktop = n > 0 && is_desktop_shell_class(&buf[..n as usize]);
                if !desktop {
                    hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
                }
            }
            if hmon.is_null() {
                let mut pt = POINT { x: 0, y: 0 };
                if GetCursorPos(&mut pt) != 0 {
                    hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
                }
            }
            if hmon.is_null() {
                return None;
            }
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut mi) == 0 {
                return None;
            }
            let rc = mi.rcWork;
            Some((
                rc.left as f32,
                rc.top as f32,
                rc.right as f32,
                rc.bottom as f32,
            ))
        }
    }

    /// 判断窗口矩形（`left, top, right, bottom`）是否覆盖整个显示器；最大化窗口不计为全屏
    /// （最大化窗口矩形会超出显示器边界，须单独排除）。
    fn window_covers_monitor(
        win: (i32, i32, i32, i32),
        mon: (i32, i32, i32, i32),
        zoomed: bool,
    ) -> bool {
        if zoomed {
            return false;
        }
        win.0 <= mon.0 && win.1 <= mon.1 && win.2 >= mon.2 && win.3 >= mon.3
    }

    /// 前景窗口是否为全屏窗口（真全屏或无边框全屏）；桌面 / 任务栏等外壳窗口不计入。
    unsafe fn foreground_is_fullscreen() -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() {
                return false;
            }
            let mut buf = [0u16; 64];
            let n = GetClassNameW(fg, buf.as_mut_ptr(), buf.len() as i32);
            if n > 0 && is_desktop_shell_class(&buf[..n as usize]) {
                return false;
            }
            let mut rc: RECT = std::mem::zeroed();
            if GetWindowRect(fg, &mut rc) == 0 {
                return false;
            }
            let hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
            if hmon.is_null() {
                return false;
            }
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut mi) == 0 {
                return false;
            }
            let mon = mi.rcMonitor;
            window_covers_monitor(
                (rc.left, rc.top, rc.right, rc.bottom),
                (mon.left, mon.top, mon.right, mon.bottom),
                IsZoomed(fg) != 0,
            )
        }
    }

    /// 全屏避让生效：开关开启且当前前景窗口为全屏。
    fn suppressed_by_fullscreen() -> bool {
        AVOID_FULLSCREEN.load(Ordering::Relaxed) && unsafe { foreground_is_fullscreen() }
    }

    unsafe fn work_area() -> (f32, f32, f32, f32) {
        unsafe {
            if let Some(wa) = active_monitor_work_area() {
                return wa;
            }
            // 兜底：主显示器工作区 / 主屏尺寸。
            let mut rc: RECT = std::mem::zeroed();
            let ok =
                SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut rc as *mut RECT as *mut c_void, 0);
            if ok != 0 {
                (
                    rc.left as f32,
                    rc.top as f32,
                    rc.right as f32,
                    rc.bottom as f32,
                )
            } else {
                (
                    0.0,
                    0.0,
                    GetSystemMetrics(SM_CXSCREEN) as f32,
                    GetSystemMetrics(SM_CYSCREEN) as f32,
                )
            }
        }
    }

    fn measure_text(label: &str, font_h: i32) -> i32 {
        unsafe {
            let hdc = GetDC(ptr::null_mut());
            if hdc.is_null() {
                return (label.chars().count() as i32) * 12;
            }
            let face = wide("Microsoft YaHei UI");
            let font = CreateFontW(
                font_h,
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
            let old = SelectObject(hdc, font);
            let text = wide(label);
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            DrawTextW(
                hdc,
                text.as_ptr(),
                -1,
                &mut rc,
                windows_sys::Win32::Graphics::Gdi::DT_CALCRECT
                    | windows_sys::Win32::Graphics::Gdi::DT_SINGLELINE
                    | windows_sys::Win32::Graphics::Gdi::DT_NOPREFIX,
            );
            SelectObject(hdc, old);
            DeleteObject(font);
            ReleaseDC(ptr::null_mut(), hdc);
            (rc.right - rc.left).max(1)
        }
    }

    /// 单个键帽宽度：文本宽度 + 内边距，最小为键帽高度（近似方形）。
    fn keycap_width(text: &str, scale: f32, h: i32) -> i32 {
        let font_h = -((24.0 * scale).round().max(12.0) as i32);
        let tw = measure_text(text, font_h);
        let pad = (38.0 * scale).round() as i32;
        (tw + pad).max(h)
    }

    /// 计算回显项尺寸：`(总宽, 高, 主键帽宽, 定义键帽宽)`。
    /// 有快捷键定义时为「主键帽 + 间距 + 定义键帽」并排（样式与主键帽一致）。
    fn item_metrics(label: &str, def: Option<&str>, scale: f32) -> (i32, i32, i32, i32) {
        let h = (BASE_H * scale).round().max(24.0) as i32;
        let key_w = keycap_width(label, scale, h);
        if let Some(text) = def.filter(|d| !d.is_empty()) {
            let def_w = keycap_width(text, scale, h).min((DEF_CAP_MAX_W * scale).round() as i32);
            let gap = (KEYCAP_GAP * scale).round() as i32;
            (key_w + gap + def_w, h, key_w, def_w)
        } else {
            (key_w, h, key_w, 0)
        }
    }

    /// 计算某项在堆叠中的目标位置（`slot` 为 0 表示最新，落在「位置」元素锚点处）。
    /// - 水平方向以「位置」元素实际矩形为基准：左 / 中 / 右三分区决定键帽左缘、中心或右缘与
    ///   「位置」对齐，随「位置」连续移动而不吸附到固定点，并可贴齐屏幕左右边缘；
    /// - 垂直方向将「位置」元素的移动行程映射到键帽工作区行程，可贴齐上下边缘，
    ///   再按所在上下半屏向远离边缘的方向堆叠，整体约束在工作区内。
    fn target_pos(slot: usize, w: i32, h: i32, scale: f32) -> (f32, f32) {
        let work = unsafe { work_area() };
        let nx = POS_X_PERMILLE.load(Ordering::Relaxed) as f32 / 1000.0;
        let ny = POS_Y_PERMILLE.load(Ordering::Relaxed) as f32 / 1000.0;
        let size_px = SIZE_PX.load(Ordering::Relaxed);
        target_pos_in(work, slot, w, h, scale, nx, ny, size_px)
    }

    /// `target_pos` 的纯计算版本：在给定工作区（可为任意显示器）内计算槽位目标位置。
    fn target_pos_in(
        work: (f32, f32, f32, f32),
        slot: usize,
        w: i32,
        h: i32,
        scale: f32,
        nx: f32,
        ny: f32,
        size_px: u32,
    ) -> (f32, f32) {
        let (left, top, right, bottom) = work;
        let work_w = (right - left).max(0.0);
        let gap = (GAP * scale).round();
        let step = h as f32 + gap;

        let marker_ratio = crate::settings::key_echo_marker_width_ratio(size_px);
        let x = left + crate::settings::key_echo_x_for_align(nx, w as f32, work_w, marker_ratio);

        // 「位置」元素中心行程 [mh/2, H - mh/2] 线性映射到键帽中心行程 [h/2, H - h/2]。
        let (_, marker_h) = crate::settings::key_echo_marker_size(size_px);
        let marker_center_y = ny * crate::settings::KEY_ECHO_SCREEN_H;
        let t = ((marker_center_y - marker_h * 0.5)
            / (crate::settings::KEY_ECHO_SCREEN_H - marker_h).max(1.0))
        .clamp(0.0, 1.0);
        let base_min = top;
        let base_max = (bottom - h as f32).max(base_min);
        let cy = base_min + t * (base_max - base_min) + h as f32 * 0.5;

        let tail = (MAX_ACTIVE.saturating_sub(1) as f32) * step;
        let lower_half = t >= 0.5;
        let (y_min, y_max) = if lower_half {
            ((base_min + tail).min(base_max), base_max)
        } else {
            (base_min, (base_max - tail).max(base_min))
        };
        let first_y = (cy - h as f32 * 0.5).clamp(y_min, y_max);
        let y = if lower_half {
            first_y - slot as f32 * step
        } else {
            first_y + slot as f32 * step
        };
        (x.round(), y.round())
    }

    fn allocate_slot(st: &mut EchoState) -> Option<usize> {
        for slot in 0..POOL {
            if !st.items.iter().any(|i| i.slot == slot) {
                return Some(slot);
            }
        }
        // 槽位耗尽时直接移除最旧的淡出项腾出槽位。
        if let Some(ix) = st
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.evict)
            .min_by_key(|(_, i)| i.alpha)
            .map(|(ix, _)| ix)
        {
            let slot = st.items.remove(ix).slot;
            st.order.retain(|&o| o != ix);
            for o in st.order.iter_mut() {
                if *o > ix {
                    *o -= 1;
                }
            }
            return Some(slot);
        }
        None
    }

    fn relayout_targets(st: &mut EchoState, now: Instant) {
        let scale = (SIZE_PX.load(Ordering::Relaxed) as f32 / BASE_H).max(0.4);
        let order = st.order.clone();
        let mut targets: Vec<(usize, f32, f32)> = Vec::new();
        for (slot_ix, &item_ix) in order.iter().enumerate() {
            if let Some(item) = st.items.get(item_ix) {
                let (x, y) = target_pos(slot_ix, item.w, item.h, scale);
                targets.push((item_ix, x, y));
            }
        }
        for (item_ix, x, y) in targets {
            if let Some(item) = st.items.get_mut(item_ix) {
                item.x = x;
                item.y_anim.retarget(now, y);
            }
        }
    }

    fn push_item(
        st: &mut EchoState,
        label: String,
        def: Option<String>,
        now: Instant,
    ) -> Option<(HWND, i32, i32, i32, i32, f32, i32, i32)> {
        let scale = (SIZE_PX.load(Ordering::Relaxed) as f32 / BASE_H).max(0.4);
        let Some(slot) = allocate_slot(st) else {
            return None;
        };
        let (w, h, key_w, def_w) = item_metrics(&label, def.as_deref(), scale);
        // 新项出现在第 0 槽位（靠屏幕边缘）；插入到堆叠最前。
        st.items.push(EchoItem {
            slot,
            label: label.clone(),
            key_w,
            def,
            def_w,
            w,
            h,
            born: now,
            y_anim: Anim::at(0.0),
            x: 0.0,
            cur_x: -99999.0,
            cur_y: -99999.0,
            evict: false,
            evict_start: None,
            alpha: 0,
            applied_alpha: 0,
        });
        let new_ix = st.items.len() - 1;
        st.order.insert(0, new_ix);
        // 超过最大同时显示数量：标记最旧的活跃项在 500ms 内渐隐。
        let mut active = 0usize;
        for &ix in st.order.iter() {
            if let Some(item) = st.items.get_mut(ix) {
                if !item.evict {
                    active += 1;
                    if active > MAX_ACTIVE {
                        item.evict = true;
                        item.evict_start = Some(now);
                    }
                }
            }
        }
        // 新项直接落在最新位置。
        let (new_x, new_y) = target_pos(0, w, h, scale);
        if let Some(item) = st.items.get_mut(new_ix) {
            item.x = new_x;
            item.cur_x = new_x;
            item.y_anim = Anim::at(new_y);
            item.cur_y = new_y;
            item.alpha = 1;
        }
        let hwnd = st.hwnds.get(slot).copied().unwrap_or(ptr::null_mut());
        relayout_targets(st, now);
        if hwnd.is_null() {
            None
        } else {
            Some((hwnd, new_x as i32, new_y as i32, w, h, scale, key_w, def_w))
        }
    }

    /// 计算回显窗口的可见区域：单个键帽为一个圆角矩形；
    /// 带快捷键定义时为主键帽与定义键帽两个圆角矩形的并集。
    unsafe fn keycap_region(w: i32, h: i32, key_w: i32, def_w: i32, scale: f32) -> HRGN {
        unsafe {
            let r = ((12.0 * scale).round() as i32).max(4);
            if def_w <= 0 {
                return CreateRoundRectRgn(0, 0, w + 1, h + 1, r * 2, r * 2);
            }
            let gap = (KEYCAP_GAP * scale).round() as i32;
            let rgn1 = CreateRoundRectRgn(0, 0, key_w + 1, h + 1, r * 2, r * 2);
            let rgn2 =
                CreateRoundRectRgn(key_w + gap, 0, key_w + gap + def_w + 1, h + 1, r * 2, r * 2);
            if rgn1.is_null() {
                return rgn2;
            }
            if rgn2.is_null() {
                return rgn1;
            }
            CombineRgn(rgn1, rgn1, rgn2, RGN_OR);
            DeleteObject(rgn2);
            rgn1
        }
    }

    /// 在 `STATE` 借用释放后执行窗口显示与立即重绘，避免 `UpdateWindow` 同步触发
    /// `WM_PAINT` 重入并再次借用 `STATE`（release 模式 panic=abort 会直接闪退）。
    unsafe fn reveal_item(
        hwnd: HWND,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        scale: f32,
        key_w: i32,
        def_w: i32,
    ) {
        unsafe {
            let rgn = keycap_region(w, h, key_w, def_w, scale);
            if !rgn.is_null() {
                SetWindowRgn(hwnd, rgn, 1);
            }
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            SetLayeredWindowAttributes(hwnd, 0, echo_alpha(1).max(1), LWA_ALPHA);
            ShowWindow(hwnd, 4); // SW_SHOWNOACTIVATE
            InvalidateRect(hwnd, ptr::null(), 1);
            windows_sys::Win32::Graphics::Gdi::UpdateWindow(hwnd);
        }
    }

    fn tick(hwnd0: HWND, state: &mut EchoState, now: Instant, force: bool) {
        let duration_ms = DURATION_MS.load(Ordering::Relaxed) as f32;
        // 全屏避让：显示期间前台切入全屏时，让仍在显示的回显在 500ms 内渐隐，避免遮挡全屏内容。
        if !state.items.is_empty() && suppressed_by_fullscreen() {
            for item in state.items.iter_mut() {
                if !item.evict {
                    item.evict = true;
                    item.evict_start = Some(now);
                }
            }
        }
        let mut remove: Vec<usize> = Vec::new();
        let mut any_left = false;
        for ix in 0..state.items.len() {
            let item = &mut state.items[ix];
            let age_ms = now.saturating_duration_since(item.born).as_secs_f32() * 1000.0;
            let mut alpha_f = (age_ms / FADE_IN_MS).clamp(0.0, 1.0);
            if item.evict {
                let since = item
                    .evict_start
                    .map(|t| now.saturating_duration_since(t).as_secs_f32() * 1000.0)
                    .unwrap_or(0.0);
                alpha_f = alpha_f.min((1.0 - since / EVICT_FADE_MS).clamp(0.0, 1.0));
                if since >= EVICT_FADE_MS {
                    remove.push(ix);
                    continue;
                }
            } else if age_ms >= duration_ms {
                let since = age_ms - duration_ms;
                alpha_f = alpha_f.min((1.0 - since / FADE_OUT_MS).clamp(0.0, 1.0));
                if since >= FADE_OUT_MS {
                    remove.push(ix);
                    continue;
                }
            }
            any_left = true;
            let alpha = (alpha_f * 255.0).clamp(0.0, 255.0).round() as u8;
            let y = item.y_anim.current(now);
            let moved =
                force || (y - item.cur_y).abs() >= 0.5 || (item.x - item.cur_x).abs() >= 0.5;
            let eff_alpha = echo_alpha(alpha);
            let alpha_changed = force || eff_alpha != item.applied_alpha;
            item.cur_y = y;
            item.cur_x = item.x;
            item.alpha = alpha;
            item.applied_alpha = eff_alpha;
            let hwnd = state
                .hwnds
                .get(item.slot)
                .copied()
                .unwrap_or(ptr::null_mut());
            if !hwnd.is_null() {
                if moved {
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            HWND_TOPMOST,
                            item.x.round() as i32,
                            y.round() as i32,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                }
                if alpha_changed {
                    unsafe {
                        SetLayeredWindowAttributes(hwnd, 0, eff_alpha.max(1), LWA_ALPHA);
                    }
                }
            }
        }
        if !remove.is_empty() {
            for ix in remove.into_iter().rev() {
                let item = state.items.remove(ix);
                state.order.retain(|&o| o != ix);
                for o in state.order.iter_mut() {
                    if *o > ix {
                        *o -= 1;
                    }
                }
                if let Some(hwnd) = state.hwnds.get(item.slot).copied() {
                    if !hwnd.is_null() {
                        unsafe {
                            ShowWindow(hwnd, 0);
                        }
                    }
                }
            }
            relayout_targets(state, now);
        }
        let still_animating = !state.items.is_empty();
        if !still_animating && state.timer_running && !hwnd0.is_null() {
            unsafe {
                KillTimer(hwnd0, TIMER_ID);
            }
            state.timer_running = false;
        } else if still_animating && any_left {
            state.last_tick = Some(now);
        }
    }

    fn ensure_timer(st: &mut EchoState, hwnd0: HWND) {
        if !st.timer_running && !hwnd0.is_null() {
            unsafe {
                SetTimer(hwnd0, TIMER_ID, TICK_MS, None);
            }
            st.timer_running = true;
            st.last_tick = Some(Instant::now());
        }
    }

    /// 绘制一个键帽：主题色边框底座 + 内层键帽面 + 居中文本（`ellipsize` 时超宽省略）。
    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_keycap(
        hdc: HDC,
        x0: i32,
        x1: i32,
        h: i32,
        border_px: i32,
        scale: f32,
        accent: u32,
        face_col: u32,
        text_col: u32,
        text: &str,
        ellipsize: bool,
    ) {
        unsafe {
            let pen = CreatePen(PS_SOLID, border_px, accent);
            let old_pen = SelectObject(hdc, pen);
            let outer = CreateSolidBrush(accent);
            let old_brush = SelectObject(hdc, outer);
            RoundRect(
                hdc,
                x0,
                0,
                x1,
                h,
                (16.0 * scale) as i32,
                (16.0 * scale) as i32,
            );
            SelectObject(hdc, old_brush);
            DeleteObject(outer);

            let inset = (border_px as f32 + 1.0 * scale).round() as i32;
            let inner_pen = CreatePen(PS_SOLID, 1, face_col);
            let old_pen2 = SelectObject(hdc, inner_pen);
            let face = CreateSolidBrush(face_col);
            let old_brush2 = SelectObject(hdc, face);
            let bottom_inset = ((5.0 * scale).round() as i32).max(inset + 2);
            RoundRect(
                hdc,
                x0 + inset,
                inset,
                x1 - inset,
                h - bottom_inset,
                (12.0 * scale) as i32,
                (12.0 * scale) as i32,
            );
            SelectObject(hdc, old_brush2);
            DeleteObject(face);
            SelectObject(hdc, old_pen2);
            DeleteObject(inner_pen);
            SelectObject(hdc, old_pen);
            DeleteObject(pen);

            // 文本
            let face_name = wide("Microsoft YaHei UI");
            let font_h = -((24.0 * scale).round().max(12.0) as i32);
            let font = CreateFontW(
                font_h,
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
                face_name.as_ptr(),
            );
            let old_font = SelectObject(hdc, font);
            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, text_col);
            let t = wide(text);
            let mut area = RECT {
                left: x0 + inset,
                top: inset,
                right: x1 - inset,
                bottom: h - bottom_inset,
            };
            let mut flags = windows_sys::Win32::Graphics::Gdi::DT_CENTER
                | windows_sys::Win32::Graphics::Gdi::DT_VCENTER
                | windows_sys::Win32::Graphics::Gdi::DT_SINGLELINE
                | windows_sys::Win32::Graphics::Gdi::DT_NOPREFIX;
            if ellipsize {
                flags |= DT_END_ELLIPSIS;
            }
            DrawTextW(hdc, t.as_ptr(), -1, &mut area, flags);
            SelectObject(hdc, old_font);
            DeleteObject(font);
        }
    }

    unsafe fn paint(hwnd: HWND, slot: usize) {
        unsafe {
            // 必须先 BeginPaint 验证更新区域：即使当前槽位没有回显项（窗口隐藏/刚销毁），
            // 也不能直接返回，否则未验证的无效区域会导致 WM_PAINT 被反复投递，消息循环空转。
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let Some((label, def, key_w, def_w, h)) = STATE.with(|cell| {
                let st = cell.borrow();
                st.items
                    .iter()
                    .find(|i| i.slot == slot)
                    .map(|i| (i.label.clone(), i.def.clone(), i.key_w, i.def_w, i.h))
            }) else {
                EndPaint(hwnd, &ps);
                return;
            };
            let scale = (SIZE_PX.load(Ordering::Relaxed) as f32 / BASE_H).max(0.4);
            let dark = THEME_DARK.load(Ordering::Relaxed);
            let accent = rgb_to_colorref(THEME_ACCENT.load(Ordering::Relaxed));
            let face_col = if dark { 0x0030_221c } else { 0x00ff_ffff };
            let text_col = if dark { 0x00ee_e8e6 } else { 0x0029_231f };
            let border_px = ((2.0 * scale).round() as i32).max(1);

            // 主键帽（按键名）。
            draw_keycap(
                hdc, 0, key_w, h, border_px, scale, accent, face_col, text_col, &label, false,
            );
            // 快捷键定义键帽：样式与按键一致，在主键帽后并排显示。
            if def_w > 0 {
                let gap = (KEYCAP_GAP * scale).round() as i32;
                let x0 = key_w + gap;
                if let Some(text) = def.as_deref() {
                    draw_keycap(
                        hdc,
                        x0,
                        x0 + def_w,
                        h,
                        border_px,
                        scale,
                        accent,
                        face_col,
                        text_col,
                        text,
                        true,
                    );
                }
            }
            EndPaint(hwnd, &ps);
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            let slot = GetWindowLongPtrW(hwnd, -21) as usize; // GWLP_USERDATA
            match msg {
                WM_CREATE => {
                    // WM_CREATE 的 lparam 是 CREATESTRUCTW 指针，槽位在 lpCreateParams 中。
                    let cs = &*(lparam as *const CREATESTRUCTW);
                    SetWindowLongPtrW(hwnd, -21, cs.lpCreateParams as isize);
                    0
                }
                WM_APP_ECHO => {
                    let now = Instant::now();
                    let mut revealed: Vec<(HWND, i32, i32, i32, i32, f32, i32, i32)> = Vec::new();
                    STATE.with(|cell| {
                        let mut st = cell.borrow_mut();
                        let hwnd0 = st.hwnds.first().copied().unwrap_or(ptr::null_mut());
                        for (label, def) in PENDING
                            .lock()
                            .map(|mut q| q.drain(..).collect::<Vec<_>>())
                            .unwrap_or_default()
                        {
                            if let Some(show) = push_item(&mut st, label, def, now) {
                                revealed.push(show);
                            }
                        }
                        st.last_tick = Some(now);
                        ensure_timer(&mut st, hwnd0);
                        ECHO_MEM_BYTES.store(echo_state_mem_bytes(&st), Ordering::Relaxed);
                    });
                    for (hwnd, x, y, w, h, scale, key_w, def_w) in revealed {
                        reveal_item(hwnd, x, y, w, h, scale, key_w, def_w);
                    }
                    0
                }
                WM_APP_RECONFIGURE => {
                    let now = Instant::now();
                    STATE.with(|cell| {
                        let mut st = cell.borrow_mut();
                        relayout_targets(&mut st, now);
                        let hwnd0 = st.hwnds.first().copied().unwrap_or(ptr::null_mut());
                        tick(hwnd0, &mut st, now, true);
                        for &h in &st.hwnds {
                            if !h.is_null() {
                                InvalidateRect(h, ptr::null(), 1);
                            }
                        }
                    });
                    0
                }
                WM_DISPLAYCHANGE => {
                    // 显示器布局 / 分辨率变化后按当前活动屏幕重新布局，避免回显留在屏幕外。
                    let now = Instant::now();
                    STATE.with(|cell| {
                        let mut st = cell.borrow_mut();
                        relayout_targets(&mut st, now);
                        let hwnd0 = st.hwnds.first().copied().unwrap_or(ptr::null_mut());
                        tick(hwnd0, &mut st, now, true);
                    });
                    0
                }
                WM_TIMER => {
                    if wparam == TIMER_ID {
                        let now = Instant::now();
                        STATE.with(|cell| {
                            let mut st = cell.borrow_mut();
                            let hwnd0 = st.hwnds.first().copied().unwrap_or(ptr::null_mut());
                            tick(hwnd0, &mut st, now, false);
                            ECHO_MEM_BYTES.store(echo_state_mem_bytes(&st), Ordering::Relaxed);
                        });
                    }
                    0
                }
                WM_PAINT => {
                    paint(hwnd, slot.min(POOL.saturating_sub(1)));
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

    unsafe fn run(tx: mpsc::SyncSender<isize>) {
        unsafe {
            let hmod = GetModuleHandleW(ptr::null());
            let class_name = wide("WanxKeyEchoWindow");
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
            let title = wide("WanxKeyEcho");
            let mut hwnds: Vec<HWND> = Vec::new();
            for slot in 0..POOL {
                let hwnd = CreateWindowExW(
                    WS_EX_TOPMOST
                        | WS_EX_TOOLWINDOW
                        | WS_EX_NOACTIVATE
                        | WS_EX_LAYERED
                        | WS_EX_TRANSPARENT,
                    class_name.as_ptr(),
                    title.as_ptr(),
                    WS_POPUP,
                    0,
                    0,
                    10,
                    10,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    hmod,
                    slot as *const c_void,
                );
                if hwnd.is_null() {
                    break;
                }
                SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA);
                hwnds.push(hwnd);
            }
            if hwnds.is_empty() {
                let _ = tx.send(0);
                UnregisterClassW(class_name.as_ptr(), hmod);
                return;
            }
            STATE.with(|cell| {
                cell.borrow_mut().hwnds = hwnds.clone();
            });
            let main_hwnd = hwnds[0];
            let _ = tx.send(main_hwnd as isize);
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            for hwnd in hwnds {
                DestroyWindow(hwnd);
            }
            UnregisterClassW(class_name.as_ptr(), hmod);
        }
    }

    #[cfg(all(test, target_os = "windows"))]
    mod tests {
        use super::*;

        #[test]
        fn echo_combo_keys_lists_modifiers_then_base_key() {
            assert_eq!(
                echo_combo_keys(0x43, true, false, true, false),
                ["ctrl", "shift", "c"]
            );
            assert_eq!(echo_combo_keys(0x11, false, false, false, false), ["ctrl"]);
            // 左右修饰键合并为通用名。
            assert_eq!(echo_combo_keys(0xA2, false, false, false, false), ["ctrl"]);
            assert_eq!(echo_combo_keys(0x5B, false, false, false, false), ["win"]);
            assert_eq!(echo_combo_keys(0x70, false, false, false, false), ["f1"]);
        }

        #[test]
        fn item_metrics_appends_def_keycap_with_same_style() {
            // 无定义：单键帽，总宽即键帽宽。
            let (w, h, key_w, def_w) = item_metrics("Ctrl + C", None, 1.0);
            assert_eq!((w, def_w), (key_w, 0));
            assert!(h >= 24 && key_w >= h);
            // 有定义：主键帽 + 间距 + 定义键帽，键帽尺寸一致（高度相同）。
            let (w2, h2, key_w2, def_w2) = item_metrics("Ctrl + C", Some("复制"), 1.0);
            let gap = (KEYCAP_GAP * 1.0).round() as i32;
            assert_eq!(w2, key_w2 + gap + def_w2);
            assert_eq!(h2, h);
            assert!(def_w2 >= h);
            // 空定义退化为单键帽。
            let (w3, _, _, def_w3) = item_metrics("Ctrl + C", Some(""), 1.0);
            assert_eq!((w3, def_w3), (w, 0));
        }

        /// 多屏：回显坐标始终落在活动显示器的工作区内（含副屏偏移、上下半屏堆叠与左右贴边）。
        #[test]
        fn target_pos_stays_within_secondary_monitor_work_area() {
            let work = (1920.0, 0.0, 4480.0, 1400.0);
            let (w, h) = (120, 56);
            for ny in [0.14_f32, 0.86_f32] {
                for slot in 0..5usize {
                    let (x, y) = target_pos_in(work, slot, w, h, 1.0, 0.86, ny, 56);
                    assert!(
                        x >= work.0 && x + w as f32 <= work.2,
                        "slot={slot} ny={ny} x={x} 应在副屏工作区内"
                    );
                    assert!(
                        y >= work.1 && y + h as f32 <= work.3,
                        "slot={slot} ny={ny} y={y} 应在副屏工作区内"
                    );
                }
            }
            // 左 / 右三分区贴边也留在副屏内。
            let (x, _) = target_pos_in(work, 0, w, h, 1.0, 0.05, 0.14, 56);
            assert!(x >= work.0 && x + w as f32 <= work.2, "左对齐 x={x}");
            let (x, _) = target_pos_in(work, 0, w, h, 1.0, 0.95, 0.14, 56);
            assert!(x >= work.0 && x + w as f32 <= work.2, "右对齐 x={x}");
        }

        #[test]
        fn fullscreen_detection_matches_covering_windows_only() {
            let mon = (0, 0, 1920, 1080);
            // 覆盖整个显示器的非最大化窗口视为全屏（含边框略超出显示器的情况）。
            assert!(window_covers_monitor((0, 0, 1920, 1080), mon, false));
            assert!(window_covers_monitor((-8, -8, 1928, 1088), mon, false));
            // 最大化窗口的矩形同样覆盖显示器，但不算全屏。
            assert!(!window_covers_monitor((-8, -8, 1928, 1088), mon, true));
            // 未铺满（如普通窗口 / 非全屏视频）或仅覆盖副屏时不算全屏。
            assert!(!window_covers_monitor((100, 100, 1200, 900), mon, false));
            assert!(!window_covers_monitor((1920, 0, 3840, 1080), mon, false));
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod platform {
    #[allow(clippy::too_many_arguments)]
    pub fn configure(
        _enabled: bool,
        _pos_x: f32,
        _pos_y: f32,
        _duration_ms: u32,
        _size_px: u32,
        _transparency_pct: u32,
        _avoid_fullscreen: bool,
        _show_defs: bool,
        _theme_dark: bool,
        _theme_accent: u32,
    ) {
    }
    pub fn set_hotkey_defs(_defs: Vec<crate::hotkey::AppHotkeyDef>) {}
    pub fn start() {}
    pub fn show_label(_label: &str) {}
    pub fn handle_key(_vk: u32, _down: bool, _show: bool) {}
    pub fn shutdown() {}
    pub(crate) fn memory_estimate_bytes() -> u64 {
        0
    }
}

pub(crate) use platform::memory_estimate_bytes;
pub use platform::{configure, handle_key, set_hotkey_defs, shutdown, start};

/// 查询前台窗口所属软件的 exe 文件名（小写化，如 `chrome.exe`）；
/// 无前台窗口或查询失败时返回 None。供「显示快捷键」弹窗按前台软件取定义。
pub fn foreground_app() -> Option<String> {
    #[cfg(target_os = "windows")]
    unsafe {
        platform::foreground_app()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}
