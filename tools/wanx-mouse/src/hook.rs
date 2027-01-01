//! 全局低层鼠标钩子、滚轮手势分发与后台系统调节线程。
//!
//! 钩子线程（本线程消息循环收到 `WH_MOUSE_LL` 回调）只做轻量采集：
//! - 移动 / 按键事件转发到叠加层共享队列（不吞掉事件）；
//! - 边缘滚轮判定（含 Ctrl 快速档），命中后投递 `(动作, 步数, 步进, 坐标)` 给工作线程并吞掉该滚轮；
//! - 前台为全屏应用时暂停拦截与特效。
//! 工作线程负责 WMI 亮度 / Core Audio 音量调用、静音边界语义、HUD 推送与暂停状态轮询。

use crate::{
    ClickButton, FIND_HOTKEY_WINDOW_DEFAULT_MS, FIND_HOTKEY_WINDOW_MAX_MS,
    FIND_HOTKEY_WINDOW_MIN_MS, MouseSettings,
};

#[cfg(target_os = "windows")]
mod win {
    use super::*;
    use crate::gesture::{ScreenRect, accumulate_steps, edge_action};
    use crate::overlay::OverlayHandle;
    use crate::system::{SystemController, monitor_box_at};
    use crate::{EdgeAction, OsdKind, OverlayEngine, VolumeMemoryPersist};
    use std::cell::RefCell;
    use std::ptr;
    use std::sync::atomic::{AtomicI8, AtomicI32, AtomicU8, AtomicU32, Ordering};
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use std::time::Instant;
    use windows_sys::Win32::Foundation::{
        GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetClassNameW, GetCursorPos, GetForegroundWindow, GetMessageW,
        GetWindowRect, HC_ACTION, IsWindowVisible, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT,
        PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL,
        WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT,
        WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    /// 叠加层需要的移动事件（轨迹 / 荧光笔 / 寻找鼠标）。
    const FLAG_MOVE_EVENTS: u8 = 1 << 2;
    /// 叠加层需要的按键事件（点击特效 / 寻找鼠标点击消失）。
    const FLAG_CLICK_EVENTS: u8 = 1 << 3;
    /// 虚拟键 VK_CONTROL。
    const VK_CONTROL_KEY: i32 = 0x11;

    /// 当前启用的手势与事件标志位（来源：配置）。
    static FLAGS: AtomicU8 = AtomicU8::new(0);
    /// 快速档步进（Ctrl 按住时使用）。
    static FAST_STEP: AtomicI32 = AtomicI32::new(1);
    /// 命令发送端：钩子线程写入，工作线程读取。
    static TX: Mutex<Option<mpsc::Sender<WheelCommand>>> = Mutex::new(None);
    /// 不足一格的滚轮余量。
    static ACCUM: AtomicI32 = AtomicI32::new(0);
    /// 上一次命中的动作（-1 无，0 亮度，1 音量）；动作切换时清空余量。
    static LAST_ACTION: AtomicI8 = AtomicI8::new(-1);
    /// 钩子线程 id，用于投递 WM_QUIT。
    static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);
    /// 寻找鼠标热键虚拟键码（0 表示关闭）、连按次数与连按时间窗口（毫秒）。
    static FIND_HOTKEY_VK: AtomicU32 = AtomicU32::new(0);
    static FIND_HOTKEY_CLICKS: AtomicU8 = AtomicU8::new(2);
    static FIND_HOTKEY_WINDOW_MS: AtomicU32 = AtomicU32::new(FIND_HOTKEY_WINDOW_DEFAULT_MS as u32);

    thread_local! {
        /// 低层钩子回调在当前（钩子）线程访问的叠加层句柄。
        static HOOK_OVERLAY: RefCell<Option<OverlayHandle>> = const { RefCell::new(None) };
        /// 低层钩子回调在当前线程读取的配置快照（仅滚轮事件时用于暂停判定）。
        static HOOK_CFG: RefCell<Option<Arc<Mutex<MouseSettings>>>> = const { RefCell::new(None) };
        /// 热键连按检测状态（按键抬起时计数）。
        static HOTKEY_TAP: RefCell<HotkeyTap> = const { RefCell::new(HotkeyTap {
            down: false,
            vk: 0,
            taps: Vec::new(),
        }) };
    }

    struct HotkeyTap {
        down: bool,
        vk: u32,
        taps: Vec<Instant>,
    }

    /// 记录一次热键按下并判断在 `window_ms` 内是否已连按达到 `need` 次（滑动时间窗）。
    fn register_hotkey_tap(
        taps: &mut Vec<Instant>,
        now: Instant,
        window_ms: u128,
        need: u8,
    ) -> bool {
        taps.retain(|t| now.saturating_duration_since(*t).as_millis() <= window_ms);
        taps.push(now);
        if taps.len() >= need.max(2) as usize {
            taps.clear();
            true
        } else {
            false
        }
    }

    fn sync_find_hotkey(settings: &MouseSettings) {
        FIND_HOTKEY_VK.store(settings.find_hotkey_vk(), Ordering::Relaxed);
        FIND_HOTKEY_CLICKS.store(settings.find_hotkey_clicks.clamp(2, 3), Ordering::Relaxed);
        FIND_HOTKEY_WINDOW_MS.store(
            settings
                .find_hotkey_window_ms
                .clamp(FIND_HOTKEY_WINDOW_MIN_MS, FIND_HOTKEY_WINDOW_MAX_MS) as u32,
            Ordering::Relaxed,
        );
    }

    /// 左右修饰键统一为通用虚拟键，便于热键匹配。
    fn normalize_vk(vk: u32) -> u32 {
        match vk {
            0xA0 | 0xA1 => 0x10, // Shift
            0xA2 | 0xA3 => 0x11, // Ctrl
            0xA4 | 0xA5 => 0x12, // Alt
            0x5C => 0x5B,        // 右 Win
            other => other,
        }
    }

    #[derive(Clone, Copy)]
    struct WheelCommand {
        action: EdgeAction,
        steps: i32,
        /// 单步进百分比（微调档 1，或按住 Ctrl 的快速档）。
        step: i32,
        x: i32,
        y: i32,
    }

    fn event_flags(settings: &MouseSettings) -> u8 {
        let mut flags = settings.flags();
        if settings.trail_enabled || settings.highlighter_enabled || settings.find_cursor_enabled {
            flags |= FLAG_MOVE_EVENTS;
        }
        if settings.click_effect_enabled || settings.find_cursor_enabled {
            flags |= FLAG_CLICK_EVENTS;
        }
        flags
    }

    pub fn start(
        settings: MouseSettings,
        persist: VolumeMemoryPersist,
    ) -> Result<MouseService, String> {
        FLAGS.store(event_flags(&settings), Ordering::Relaxed);
        FAST_STEP.store(settings.fast_step.max(1), Ordering::Relaxed);
        ACCUM.store(0, Ordering::Relaxed);
        LAST_ACTION.store(-1, Ordering::Relaxed);
        sync_find_hotkey(&settings);

        let cfg = Arc::new(Mutex::new(settings.clone()));

        // 叠加层失败不阻断滚轮手势：降级为无视觉调节。
        let (overlay_engine, overlay_handle) = match OverlayEngine::start(settings.clone()) {
            Ok(engine) => {
                let handle = engine.handle();
                (Some(engine), Some(handle))
            }
            Err(e) => {
                eprintln!("[WanxTools] 鼠标工具：{e}");
                (None, None)
            }
        };

        let (cmd_tx, cmd_rx) = mpsc::channel::<WheelCommand>();
        let worker = std::thread::Builder::new()
            .name("wanx-mouse-worker".into())
            .spawn({
                let cfg = cfg.clone();
                let overlay = overlay_handle.clone();
                move || worker_loop(cmd_rx, cfg, overlay, persist)
            })
            .map_err(|e| format!("无法启动鼠标工具处理线程：{e}"))?;

        let (init_tx, init_rx) = mpsc::channel::<Result<(), String>>();
        let hook = match std::thread::Builder::new()
            .name("wanx-mouse-hook".into())
            .spawn({
                let cfg = cfg.clone();
                let overlay = overlay_handle.clone();
                move || hook_thread(cmd_tx, cfg, overlay, init_tx)
            }) {
            Ok(h) => h,
            Err(e) => {
                FLAGS.store(0, Ordering::Relaxed);
                let _ = worker.join();
                return Err(format!("无法启动鼠标钩子线程：{e}"));
            }
        };

        match init_rx.recv() {
            Ok(Ok(())) => Ok(MouseService {
                hook: Some(hook),
                worker: Some(worker),
                overlay: overlay_engine,
                overlay_handle,
                cfg,
            }),
            Ok(Err(e)) => {
                let _ = hook.join();
                let _ = worker.join();
                Err(e)
            }
            Err(_) => {
                let _ = hook.join();
                let _ = worker.join();
                Err("鼠标钩子线程异常退出".into())
            }
        }
    }

    pub fn update(service: &MouseService, settings: MouseSettings) {
        if let Ok(mut g) = service.cfg.lock() {
            *g = settings.clone();
        }
        FLAGS.store(event_flags(&settings), Ordering::Relaxed);
        FAST_STEP.store(settings.fast_step.max(1), Ordering::Relaxed);
        ACCUM.store(0, Ordering::Relaxed);
        LAST_ACTION.store(-1, Ordering::Relaxed);
        sync_find_hotkey(&settings);
        if let Some(handle) = &service.overlay_handle {
            handle.update_settings(settings);
        }
    }

    pub fn stop(service: &mut MouseService) {
        FLAGS.store(0, Ordering::Relaxed);
        let tid = HOOK_THREAD_ID.load(Ordering::Relaxed);
        if tid != 0 {
            unsafe {
                PostThreadMessageW(tid, WM_QUIT, 0, 0);
            }
        }
        if let Some(handle) = service.hook.take() {
            let _ = handle.join();
        }
        // 钩子线程退出时丢弃命令发送端，工作线程随之结束。
        if let Some(handle) = service.worker.take() {
            let _ = handle.join();
        }
        service.overlay_handle = None;
        // 叠加层线程最后停止（钩子与工作线程已不再引用其句柄）。
        service.overlay = None;
    }

    fn worker_loop(
        rx: mpsc::Receiver<WheelCommand>,
        cfg: Arc<Mutex<MouseSettings>>,
        overlay: Option<OverlayHandle>,
        persist: VolumeMemoryPersist,
    ) {
        let mut controller: Option<SystemController> = None;
        let (initial_enabled, initial_pct) = cfg
            .lock()
            .map(|g| (g.volume_memory_enabled, g.volume_memory_pct.clamp(0, 100)))
            .unwrap_or((false, 50));
        // 音量记忆：`memory_pct` 为工作线程内的权威记忆值，配置字段用于重启后恢复与界面展示。
        // 启动时已开启则沿用配置中的记忆值；运行中由关闭切到开启时重新记录当时的系统音量。
        let mut memory_enabled = initial_enabled;
        let mut memory_pct = initial_pct;
        update_pause(&cfg, overlay.as_ref());
        loop {
            match rx.recv_timeout(Duration::from_millis(250)) {
                Ok(cmd) => {
                    let controller = controller.get_or_insert_with(SystemController::new);
                    // 音量记忆开启时先确保当前音量处于记忆值，再在其基础上加减滚轮步进，
                    // 避免外部改动尚未纠正时滚轮以错误音量为基准。
                    if memory_enabled && cmd.action == EdgeAction::Volume {
                        controller.enforce_volume_memory(memory_pct);
                    }
                    if let Some(osd) = controller.adjust(cmd.action, cmd.steps, cmd.step) {
                        // 滚轮调节出的新音量即新的记忆值，写回共享配置并通知宿主落盘。
                        if memory_enabled && osd.kind == OsdKind::Volume {
                            let next = osd.value.clamp(0, 100);
                            if next != memory_pct {
                                memory_pct = next;
                                remember_volume_pct(&cfg, &persist, next);
                            }
                        }
                        let show_osd = cfg.lock().map(|g| g.show_osd).unwrap_or(false);
                        if show_osd {
                            if let Some(handle) = &overlay {
                                let monitor = monitor_box_at(cmd.x, cmd.y);
                                handle.show_osd(osd.kind, osd.value, osd.muted, monitor);
                            }
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            let (enabled, paused) = cfg
                .lock()
                .map(|g| (g.volume_memory_enabled, should_pause(&g)))
                .unwrap_or((false, false));
            if enabled && !memory_enabled {
                // 由关闭切到开启：以当前系统音量为记忆值并写回配置；读取失败时沿用配置中的记忆值。
                let controller = controller.get_or_insert_with(SystemController::new);
                if let Some(current) = controller.current_volume_pct() {
                    memory_pct = current.clamp(0, 100);
                    remember_volume_pct(&cfg, &persist, memory_pct);
                }
            }
            memory_enabled = enabled;
            if enabled && !paused {
                // 定时核对默认播放设备与当前音量：新设备接入或外部修改音量时强制恢复记忆值。
                // 全屏暂停时与滚轮手势一致：不拦截外部音量变化。
                let controller = controller.get_or_insert_with(SystemController::new);
                controller.enforce_volume_memory(memory_pct);
            }
            update_pause(&cfg, overlay.as_ref());
        }
    }

    /// 写入新的记忆音量到共享配置，并在值变化时通知宿主落盘。
    fn remember_volume_pct(
        cfg: &Arc<Mutex<MouseSettings>>,
        persist: &VolumeMemoryPersist,
        pct: i32,
    ) {
        let pct = pct.clamp(0, 100);
        let changed = match cfg.lock() {
            Ok(mut g) => {
                let changed = g.volume_memory_pct != pct;
                g.volume_memory_pct = pct;
                changed
            }
            Err(_) => false,
        };
        if changed {
            persist(pct);
        }
    }

    /// 重新评估前台全屏 / 排除名单状态并同步到叠加层。
    fn update_pause(cfg: &Arc<Mutex<MouseSettings>>, overlay: Option<&OverlayHandle>) {
        let Some(handle) = overlay else { return };
        let paused = cfg.lock().map(|g| should_pause(&g)).unwrap_or(false);
        handle.set_paused(paused);
    }

    fn hook_thread(
        cmd_tx: mpsc::Sender<WheelCommand>,
        cfg: Arc<Mutex<MouseSettings>>,
        overlay: Option<OverlayHandle>,
        init_tx: mpsc::Sender<Result<(), String>>,
    ) {
        HOOK_THREAD_ID.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);
        HOOK_OVERLAY.with(|cell| *cell.borrow_mut() = overlay);
        HOOK_CFG.with(|cell| *cell.borrow_mut() = Some(cfg));
        if let Ok(mut guard) = TX.lock() {
            *guard = Some(cmd_tx);
        }
        let hmod = unsafe { GetModuleHandleW(ptr::null()) };
        let hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse), hmod, 0) };
        // 键盘钩子用于寻找鼠标热键连按检测；安装失败不影响鼠标手势。
        let key_hook =
            unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard), hmod, 0) };
        if hook.is_null() {
            if !key_hook.is_null() {
                unsafe {
                    UnhookWindowsHookEx(key_hook);
                }
            }
            let code = unsafe { GetLastError() };
            if let Ok(mut guard) = TX.lock() {
                *guard = None;
            }
            HOOK_OVERLAY.with(|cell| *cell.borrow_mut() = None);
            HOOK_CFG.with(|cell| *cell.borrow_mut() = None);
            HOOK_THREAD_ID.store(0, Ordering::Relaxed);
            FLAGS.store(0, Ordering::Relaxed);
            let _ = init_tx.send(Err(format!("安装鼠标钩子失败（Win32 错误 {code}）")));
            return;
        }
        let _ = init_tx.send(Ok(()));
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {}
            UnhookWindowsHookEx(hook);
            if !key_hook.is_null() {
                UnhookWindowsHookEx(key_hook);
            }
        }
        HOOK_OVERLAY.with(|cell| *cell.borrow_mut() = None);
        HOOK_CFG.with(|cell| *cell.borrow_mut() = None);
        if let Ok(mut guard) = TX.lock() {
            *guard = None;
        }
        HOOK_THREAD_ID.store(0, Ordering::Relaxed);
        FLAGS.store(0, Ordering::Relaxed);
    }

    unsafe fn with_overlay(f: impl FnOnce(&OverlayHandle)) {
        HOOK_OVERLAY.with(|cell| {
            if let Some(handle) = cell.borrow().as_ref() {
                f(handle);
            }
        });
    }

    /// 低层键盘钩子：仅检测寻找鼠标热键的快速连按，不拦截任何按键。
    unsafe extern "system" fn low_level_keyboard(
        n_code: i32,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        unsafe {
            if n_code == HC_ACTION as i32 {
                let target = FIND_HOTKEY_VK.load(Ordering::Relaxed);
                if target != 0 {
                    let kb = &*(l_param as *const KBDLLHOOKSTRUCT);
                    let vk = normalize_vk(kb.vkCode);
                    if vk == target {
                        let msg = w_param as u32;
                        let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
                        let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
                        if down || up {
                            HOTKEY_TAP.with(|cell| {
                                let mut st = cell.borrow_mut();
                                if down {
                                    // 忽略长按自动重复：只在真正按下（抬起后的首次按下）计数。
                                    if st.down {
                                        return;
                                    }
                                    st.down = true;
                                    if st.vk != vk {
                                        st.vk = vk;
                                        st.taps.clear();
                                    }
                                    let now = Instant::now();
                                    let window_ms =
                                        FIND_HOTKEY_WINDOW_MS.load(Ordering::Relaxed) as u128;
                                    let need = FIND_HOTKEY_CLICKS.load(Ordering::Relaxed).max(2);
                                    if register_hotkey_tap(&mut st.taps, now, window_ms, need) {
                                        let mut pt = POINT { x: 0, y: 0 };
                                        if GetCursorPos(&mut pt) != 0 {
                                            with_overlay(|ov| ov.shared().push_find(pt.x, pt.y));
                                        }
                                    }
                                } else if up && st.down {
                                    st.down = false;
                                }
                            });
                        }
                    }
                }
            }
            CallNextHookEx(ptr::null_mut(), n_code, w_param, l_param)
        }
    }

    unsafe extern "system" fn low_level_mouse(
        n_code: i32,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        unsafe {
            if n_code == HC_ACTION as i32 {
                let flags = FLAGS.load(Ordering::Relaxed);
                match w_param as u32 {
                    WM_MOUSEMOVE => {
                        if flags & FLAG_MOVE_EVENTS != 0 {
                            let mh = &*(l_param as *const MSLLHOOKSTRUCT);
                            with_overlay(|ov| ov.shared().push_move(mh.pt.x, mh.pt.y));
                        }
                    }
                    WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
                        if flags & FLAG_CLICK_EVENTS != 0 {
                            let mh = &*(l_param as *const MSLLHOOKSTRUCT);
                            let button = match w_param as u32 {
                                WM_LBUTTONDOWN => ClickButton::Left,
                                WM_RBUTTONDOWN => ClickButton::Right,
                                _ => ClickButton::Middle,
                            };
                            with_overlay(|ov| {
                                ov.shared().push_button_down(button, mh.pt.x, mh.pt.y)
                            });
                        }
                    }
                    WM_MOUSEWHEEL => {
                        if flags != 0 {
                            let mh = &*(l_param as *const MSLLHOOKSTRUCT);
                            let delta = ((mh.mouseData >> 16) as u16 as i16) as i32;
                            let action = if delta != 0 {
                                action_at(mh.pt, flags)
                            } else {
                                None
                            };
                            if let Some(action) = action {
                                if !pause_now() {
                                    let step = if ctrl_down() {
                                        FAST_STEP.load(Ordering::Relaxed).max(1)
                                    } else {
                                        1
                                    };
                                    let action_id: i8 = match action {
                                        EdgeAction::Brightness => 0,
                                        EdgeAction::Volume => 1,
                                    };
                                    if LAST_ACTION.swap(action_id, Ordering::Relaxed) != action_id {
                                        ACCUM.store(0, Ordering::Relaxed);
                                    }
                                    let mut accum = ACCUM.load(Ordering::Relaxed);
                                    let steps = accumulate_steps(&mut accum, delta);
                                    ACCUM.store(accum, Ordering::Relaxed);
                                    if steps != 0 {
                                        if let Ok(guard) = TX.lock() {
                                            if let Some(tx) = guard.as_ref() {
                                                let _ = tx.send(WheelCommand {
                                                    action,
                                                    steps,
                                                    step,
                                                    x: mh.pt.x,
                                                    y: mh.pt.y,
                                                });
                                            }
                                        }
                                    }
                                    // 边缘手势生效期间吞掉滚轮事件，避免同时滚动下层窗口。
                                    return 1;
                                }
                            } else {
                                ACCUM.store(0, Ordering::Relaxed);
                                LAST_ACTION.store(-1, Ordering::Relaxed);
                            }
                        }
                    }
                    _ => {}
                }
            }
            CallNextHookEx(ptr::null_mut(), n_code, w_param, l_param)
        }
    }

    /// 当前是否按住 Ctrl（快速档）。
    unsafe fn ctrl_down() -> bool {
        unsafe { GetAsyncKeyState(VK_CONTROL_KEY) < 0 }
    }

    /// 依据系统光标坐标所属显示器的物理矩形判断是否位于顶部 / 底部边缘。
    fn action_at(pt: windows_sys::Win32::Foundation::POINT, flags: u8) -> Option<EdgeAction> {
        unsafe {
            let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            if monitor.is_null() {
                return None;
            }
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(monitor, &mut info) == 0 {
                return None;
            }
            let rect = ScreenRect {
                left: info.rcMonitor.left,
                top: info.rcMonitor.top,
                right: info.rcMonitor.right,
                bottom: info.rcMonitor.bottom,
            };
            edge_action(rect, flags, pt.x, pt.y)
        }
    }

    /// 滚轮命中边缘时立即评估暂停状态并同步到叠加层；返回是否应放行滚轮。
    fn pause_now() -> bool {
        let cfg = HOOK_CFG.with(|cell| cell.borrow().as_ref().map(std::sync::Arc::clone));
        let Some(cfg) = cfg else { return false };
        let paused = cfg.lock().map(|g| should_pause(&g)).unwrap_or(false);
        unsafe {
            with_overlay(|ov| ov.set_paused(paused));
        }
        paused
    }

    /// 前台为全屏应用时返回 true（暂停拦截与特效）。
    pub(crate) fn should_pause(settings: &MouseSettings) -> bool {
        if !settings.pause_on_fullscreen {
            return false;
        }
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() {
                return false;
            }
            is_fullscreen(hwnd)
        }
    }

    /// 与 ASCII 目标串忽略大小写比较（类名均为 ASCII，逐 UTF-16 单元比较）。
    fn utf16_eq_ignore_ascii_case(buf: &[u16], target_lower: &str) -> bool {
        let mut enc = target_lower.encode_utf16();
        for &c in buf {
            let lower = if (0x41..=0x5A).contains(&c) { c + 32 } else { c };
            match enc.next() {
                Some(t) if t == lower => {}
                _ => return false,
            }
        }
        enc.next().is_none()
    }

    /// 判断前台窗口是否覆盖其所在显示器的完整物理区域（排除桌面 / 任务栏外壳窗口）。
    unsafe fn is_fullscreen(hwnd: HWND) -> bool {
        unsafe {
            if IsWindowVisible(hwnd) == 0 {
                return false;
            }
            let mut class_buf = [0u16; 64];
            let n = GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32);
            if n > 0 {
                // 直接在 UTF-16 缓冲上做 ASCII 小写比较，避免每次滚轮都分配字符串。
                let cls = &class_buf[..n as usize];
                if utf16_eq_ignore_ascii_case(cls, "progman")
                    || utf16_eq_ignore_ascii_case(cls, "workerw")
                    || utf16_eq_ignore_ascii_case(cls, "shell_traywnd")
                    || utf16_eq_ignore_ascii_case(cls, "shell_secondarytraywnd")
                {
                    return false;
                }
            }
            let mut rc = RECT::default();
            if GetWindowRect(hwnd, &mut rc) == 0 {
                return false;
            }
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            if monitor.is_null() {
                return false;
            }
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(monitor, &mut info) == 0 {
                return false;
            }
            let m = info.rcMonitor;
            rc.left <= m.left && rc.top <= m.top && rc.right >= m.right && rc.bottom >= m.bottom
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn hotkey_window_uses_sliding_span() {
            let base = Instant::now();
            // 三连按必须在同一 1000ms 窗口内：t=0、600、1200 不触发。
            let mut taps = Vec::new();
            assert!(!register_hotkey_tap(&mut taps, base, 1000, 3));
            assert!(!register_hotkey_tap(
                &mut taps,
                base + Duration::from_millis(600),
                1000,
                3
            ));
            assert!(!register_hotkey_tap(
                &mut taps,
                base + Duration::from_millis(1200),
                1000,
                3
            ));
            // 时间跨度超过 1000ms 后最早的敲击滑出窗口，因此 2300/2500 仍不足三次。
            assert!(!register_hotkey_tap(
                &mut taps,
                base + Duration::from_millis(2300),
                1000,
                3
            ));
            assert!(!register_hotkey_tap(
                &mut taps,
                base + Duration::from_millis(2500),
                1000,
                3
            ));
            // 2300/2500/2700 三次落在同一 1000ms 窗口内触发。
            assert!(register_hotkey_tap(
                &mut taps,
                base + Duration::from_millis(2700),
                1000,
                3
            ));
        }

        #[test]
        fn event_flags_gate_overlay_events() {
            let mut s = MouseSettings::default();
            let f = event_flags(&s);
            assert_eq!(f & FLAG_MOVE_EVENTS, FLAG_MOVE_EVENTS);
            assert_eq!(f & FLAG_CLICK_EVENTS, FLAG_CLICK_EVENTS);
            s.trail_enabled = false;
            s.highlighter_enabled = false;
            s.find_cursor_enabled = false;
            s.click_effect_enabled = false;
            let f = event_flags(&s);
            assert_eq!(f & FLAG_MOVE_EVENTS, 0);
            assert_eq!(f & FLAG_CLICK_EVENTS, 0);
            assert_eq!(f & 0b11, 0b11);
        }
    }
}

pub struct MouseService {
    #[cfg(target_os = "windows")]
    hook: Option<std::thread::JoinHandle<()>>,
    #[cfg(target_os = "windows")]
    worker: Option<std::thread::JoinHandle<()>>,
    #[cfg(target_os = "windows")]
    overlay: Option<crate::OverlayEngine>,
    #[cfg(target_os = "windows")]
    overlay_handle: Option<crate::OverlayHandle>,
    #[cfg(target_os = "windows")]
    cfg: std::sync::Arc<std::sync::Mutex<MouseSettings>>,
    #[cfg(not(target_os = "windows"))]
    _priv: (),
}

impl MouseService {
    /// 启动鼠标工具：叠加层、低层鼠标钩子与后台处理线程。
    /// `persist` 用于把音量记忆值变化写回配置。
    pub fn start(
        settings: MouseSettings,
        persist: crate::VolumeMemoryPersist,
    ) -> Result<Self, String> {
        #[cfg(target_os = "windows")]
        {
            win::start(settings, persist)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (settings, persist);
            Ok(Self { _priv: () })
        }
    }

    /// 更新配置（运行时立即生效：手势开关、快速档步进、视觉特效与暂停策略）。
    pub fn update(&self, settings: MouseSettings) {
        #[cfg(target_os = "windows")]
        win::update(self, settings);
        #[cfg(not(target_os = "windows"))]
        let _ = settings;
    }

    /// 估算鼠标工具当前常驻内存（叠加层图形资源等），供工具箱显示；未激活图形资源时为 0。
    pub fn memory_estimate_bytes(&self) -> u64 {
        #[cfg(target_os = "windows")]
        {
            self.overlay_handle
                .as_ref()
                .map(|h| h.memory_estimate_bytes())
                .unwrap_or(0)
        }
        #[cfg(not(target_os = "windows"))]
        {
            0
        }
    }
}

impl Drop for MouseService {
    fn drop(&mut self) {
        #[cfg(target_os = "windows")]
        win::stop(self);
    }
}

#[cfg(target_os = "windows")]
const _: () = {
    fn _assert_send<T: Send>() {}
    fn _assert() {
        _assert_send::<MouseService>();
    }
};
