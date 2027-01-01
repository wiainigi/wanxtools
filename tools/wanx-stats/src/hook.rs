//! 统计服务：全局低层键盘 / 鼠标钩子计数 + 后台落盘线程。
//!
//! - 钩子线程只做原子累计（按键、鼠标点击、滚轮方向、移动距离、拖拽、点击热区），
//!   绝不进行磁盘或锁等待，避免拖慢系统输入；
//! - 后台工作线程每 500ms 汇总一次增量到共享快照，累计打字活跃时长，
//!   每秒采样前台应用，约每 2 秒原子写盘一次；
//! - 退出或手动 flush 时立即汇总并落盘；

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::data::{
    MouseCounts, StatsSnapshot, data_root, load_snapshot, save_keyboard, save_mouse,
};
use crate::keys::key_label;
use crate::settings::StatsSettings;

static SNAPSHOT_CHANGED: AtomicBool = AtomicBool::new(false);

pub(crate) fn changed_pending() -> bool {
    SNAPSHOT_CHANGED.load(Ordering::Acquire)
}

pub(crate) fn take_changed() -> bool {
    SNAPSHOT_CHANGED.swap(false, Ordering::AcqRel)
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use crate::apps::save_apps;
    use std::cell::RefCell;
    use crate::chart::{format_date, today_epoch_day};
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64};
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
    use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::{
        GetCurrentThreadId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::Input::{
        GetRawInputData, MOUSE_MOVE_ABSOLUTE, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT,
        RIDEV_INPUTSINK, RIM_TYPEMOUSE, RegisterRawInputDevices,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindowThreadProcessId, HC_ACTION,
        KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, PostThreadMessageW, RegisterClassW, SM_CXSCREEN,
        SM_CYSCREEN, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, UnregisterClassW,
        WH_KEYBOARD_LL, WH_MOUSE_LL, WM_INPUT, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP,
        WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN, WM_SYSKEYDOWN,
        WM_SYSKEYUP, WNDCLASSW,
    };

    /// VK_PROCESSKEY：输入法组合过程产生的虚拟键，不计入按键统计。
    const VK_PROCESSKEY: u32 = 0xE5;
    /// 每格滚轮增量。
    const WHEEL_DELTA: i32 = 120;
    /// 鼠标计数槽位：左键 / 中键 / 右键 / 滚轮 / 上滚 / 下滚 / 移动距离 / 拖拽。
    const MOUSE_SLOTS: usize = 8;
    const SLOT_LEFT: usize = 0;
    const SLOT_MIDDLE: usize = 1;
    const SLOT_RIGHT: usize = 2;
    const SLOT_WHEEL: usize = 3;
    const SLOT_WHEEL_UP: usize = 4;
    const SLOT_WHEEL_DOWN: usize = 5;
    const SLOT_MOVE_PX: usize = 6;
    const SLOT_DRAGS: usize = 7;
    const KEY_SLOTS: usize = 256;
    /// 判定一次拖拽所需的移动距离（像素）。
    const DRAG_THRESHOLD: i32 = 5;
    const HEAT_CELLS: usize = crate::data::HEAT_CELLS;
    /// 注入按键标志：键盘回显忽略由本程序 SendInput 产生的按键。

    static MOUSE_ENABLED: AtomicBool = AtomicBool::new(false);
    static KEYBOARD_ENABLED: AtomicBool = AtomicBool::new(false);
    static APP_ENABLED: AtomicBool = AtomicBool::new(false);
    static HOOK_TID: AtomicU32 = AtomicU32::new(0);

    static DELTA_MOUSE: [AtomicU64; MOUSE_SLOTS] = [const { AtomicU64::new(0) }; MOUSE_SLOTS];
    static DELTA_KEYS: [AtomicU64; KEY_SLOTS] = [const { AtomicU64::new(0) }; KEY_SLOTS];
    static DELTA_HEAT: [AtomicU64; HEAT_CELLS] = [const { AtomicU64::new(0) }; HEAT_CELLS];
    /// 每个虚拟键当前是否处于按下状态，用于过滤长按自动重复。
    static KEY_DOWN: [AtomicBool; KEY_SLOTS] = [const { AtomicBool::new(false) }; KEY_SLOTS];
    /// 鼠标原始输入是否可用：可用时移动距离来自未经系统加速 / 缩放放大的原始位移计数。
    static RAW_ACTIVE: AtomicBool = AtomicBool::new(false);
    /// 原始鼠标移动累计（单位：千分之一 96-DPI 逻辑像素）。
    static RAW_MICRO_PX: AtomicU64 = AtomicU64::new(0);
    /// 不足一格的滚轮余量（仅钩子线程读写）。
    static WHEEL_REMAINDER: AtomicI32 = AtomicI32::new(0);

    static LAST_X: AtomicI32 = AtomicI32::new(0);
    static LAST_Y: AtomicI32 = AtomicI32::new(0);
    static LAST_VALID: AtomicBool = AtomicBool::new(false);
    static DRAG_DOWN: AtomicBool = AtomicBool::new(false);
    static DRAG_COUNTED: AtomicBool = AtomicBool::new(false);
    static DRAG_START_X: AtomicI32 = AtomicI32::new(0);
    static DRAG_START_Y: AtomicI32 = AtomicI32::new(0);
    static SCREEN_W: AtomicI32 = AtomicI32::new(1920);
    static SCREEN_H: AtomicI32 = AtomicI32::new(1080);
    /// 上一个汇总周期内是否出现过按键（用于累计打字活跃时长）。
    static KEY_ACTIVITY: AtomicBool = AtomicBool::new(false);

    enum WorkerMsg {
        Flush(SyncSender<()>),
        Shutdown(SyncSender<()>),
    }

    pub struct StatsService {
        worker_tx: mpsc::Sender<WorkerMsg>,
        shared: Arc<Mutex<StatsSnapshot>>,
        hook_thread: Option<JoinHandle<()>>,
        worker_thread: Option<JoinHandle<()>>,
    }

    impl StatsService {
        pub fn start(settings: StatsSettings) -> Result<Self, String> {
            reset_counters();
            MOUSE_ENABLED.store(settings.mouse_enabled, Ordering::Relaxed);
            KEYBOARD_ENABLED.store(settings.keyboard_enabled, Ordering::Relaxed);
            APP_ENABLED.store(settings.app_stats_enabled, Ordering::Relaxed);

            let root = data_root();
            let shared = Arc::new(Mutex::new(load_snapshot(&root)));

            let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);
            let hook_thread = std::thread::Builder::new()
                .name("wanx-stats-hook".into())
                .spawn(move || hook_loop(ready_tx))
                .map_err(|e| format!("无法启动统计钩子线程：{e}"))?;

            match ready_rx.recv_timeout(Duration::from_secs(3)) {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    MOUSE_ENABLED.store(false, Ordering::Relaxed);
                    KEYBOARD_ENABLED.store(false, Ordering::Relaxed);
                    APP_ENABLED.store(false, Ordering::Relaxed);
                    post_quit_hook();
                    let _ = hook_thread.join();
                    return Err(e);
                }
                Err(_) => {
                    MOUSE_ENABLED.store(false, Ordering::Relaxed);
                    KEYBOARD_ENABLED.store(false, Ordering::Relaxed);
                    APP_ENABLED.store(false, Ordering::Relaxed);
                    post_quit_hook();
                    let _ = hook_thread.join();
                    return Err("统计钩子线程启动超时".into());
                }
            }

            let (worker_tx, worker_rx) = mpsc::channel::<WorkerMsg>();
            let worker_shared = shared.clone();
            let worker_thread = std::thread::Builder::new()
                .name("wanx-stats-worker".into())
                .spawn(move || worker_loop(worker_rx, root, worker_shared))
                .map_err(|e| format!("无法启动统计落盘线程：{e}"))?;

            Ok(Self {
                worker_tx,
                shared,
                hook_thread: Some(hook_thread),
                worker_thread: Some(worker_thread),
            })
        }

        /// 运行时更新开关：立即生效（关闭后不再累计新事件）。
        pub fn update(&self, settings: StatsSettings) {
            MOUSE_ENABLED.store(settings.mouse_enabled, Ordering::Relaxed);
            KEYBOARD_ENABLED.store(settings.keyboard_enabled, Ordering::Relaxed);
            APP_ENABLED.store(settings.app_stats_enabled, Ordering::Relaxed);
        }

        /// 读取实时内存快照（界面展示用）。
        pub fn snapshot(&self) -> StatsSnapshot {
            self.shared.lock().map(|g| g.clone()).unwrap_or_default()
        }

        /// 立即把钩子中的待汇总增量写入磁盘（退出前调用）。
        pub fn flush_now(&self) {
            let (ack_tx, ack_rx) = mpsc::sync_channel::<()>(1);
            if self.worker_tx.send(WorkerMsg::Flush(ack_tx)).is_ok() {
                let _ = ack_rx.recv_timeout(Duration::from_secs(2));
            }
        }

        /// 估算统计快照数据当前占用内存（字节），供工具箱显示。
        pub fn memory_estimate_bytes(&self) -> u64 {
            let Ok(snap) = self.shared.lock() else {
                return 0;
            };
            // 映射表按每个条目（键字符串 + 值 + 树节点开销）粗估。
            let entry = (std::mem::size_of::<String>() + 64) as u64;
            let mut bytes = std::mem::size_of::<StatsSnapshot>() as u64;
            bytes +=
                snap.mouse.days.len() as u64 * (entry + std::mem::size_of::<MouseCounts>() as u64);
            bytes += snap.mouse.heat.capacity() as u64 * std::mem::size_of::<u64>() as u64;
            for k in snap.keyboard.keys.keys() {
                bytes += entry + k.capacity() as u64;
            }
            for (day, d) in &snap.keyboard.days {
                bytes += entry
                    + day.capacity() as u64
                    + std::mem::size_of::<crate::data::KeyboardDay>() as u64;
                for k in d.keys.keys() {
                    bytes += entry + k.capacity() as u64;
                }
            }
            for k in snap.apps.total_apps.keys() {
                bytes += entry + k.capacity() as u64;
            }
            for (day, d) in &snap.apps.days {
                bytes += entry
                    + day.capacity() as u64
                    + std::mem::size_of::<crate::apps::AppDay>() as u64;
                for k in d.apps.keys() {
                    bytes += entry + k.capacity() as u64;
                }
            }
            bytes
        }
    }

    impl Drop for StatsService {
        fn drop(&mut self) {
            // 先停钩子，确保不再产生增量；再让工作线程做最后一次汇总与落盘。
            MOUSE_ENABLED.store(false, Ordering::Relaxed);
            KEYBOARD_ENABLED.store(false, Ordering::Relaxed);
            APP_ENABLED.store(false, Ordering::Relaxed);
            post_quit_hook();
            if let Some(t) = self.hook_thread.take() {
                let _ = t.join();
            }
            let (ack_tx, ack_rx) = mpsc::sync_channel::<()>(1);
            if self.worker_tx.send(WorkerMsg::Shutdown(ack_tx)).is_ok() {
                let _ = ack_rx.recv_timeout(Duration::from_secs(2));
            }
            if let Some(t) = self.worker_thread.take() {
                let _ = t.join();
            }
        }
    }

    fn reset_counters() {
        for slot in DELTA_MOUSE.iter() {
            slot.store(0, Ordering::Relaxed);
        }
        for slot in DELTA_KEYS.iter() {
            slot.store(0, Ordering::Relaxed);
        }
        for slot in DELTA_HEAT.iter() {
            slot.store(0, Ordering::Relaxed);
        }
        for down in KEY_DOWN.iter() {
            down.store(false, Ordering::Relaxed);
        }
        WHEEL_REMAINDER.store(0, Ordering::Relaxed);
        LAST_X.store(0, Ordering::Relaxed);
        LAST_Y.store(0, Ordering::Relaxed);
        LAST_VALID.store(false, Ordering::Relaxed);
        DRAG_DOWN.store(false, Ordering::Relaxed);
        DRAG_COUNTED.store(false, Ordering::Relaxed);
        DRAG_START_X.store(0, Ordering::Relaxed);
        DRAG_START_Y.store(0, Ordering::Relaxed);
        SCREEN_W.store(1920, Ordering::Relaxed);
        SCREEN_H.store(1080, Ordering::Relaxed);
        KEY_ACTIVITY.store(false, Ordering::Relaxed);
        RAW_ACTIVE.store(false, Ordering::Relaxed);
        RAW_MICRO_PX.store(0, Ordering::Relaxed);
        HOOK_TID.store(0, Ordering::Relaxed);
        SNAPSHOT_CHANGED.store(false, Ordering::Release);
    }

    fn post_quit_hook() {
        let tid = HOOK_TID.load(Ordering::Acquire);
        if tid != 0 {
            unsafe {
                PostThreadMessageW(tid, WM_QUIT, 0, 0);
            }
        }
    }

    fn hook_loop(ready: SyncSender<Result<(), String>>) {
        HOOK_TID.store(unsafe { GetCurrentThreadId() }, Ordering::Release);
        unsafe {
            let sw = GetSystemMetrics(SM_CXSCREEN).max(1);
            let sh = GetSystemMetrics(SM_CYSCREEN).max(1);
            SCREEN_W.store(sw, Ordering::Relaxed);
            SCREEN_H.store(sh, Ordering::Relaxed);
            let hmod = GetModuleHandleW(ptr::null());
            let raw_hwnd = install_raw_input(hmod);
            if raw_hwnd.is_null() {
                RAW_ACTIVE.store(false, Ordering::Relaxed);
            }
            let kbd_hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard), hmod, 0);
            let mouse_hook = SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse), hmod, 0);
            if kbd_hook.is_null() && mouse_hook.is_null() {
                HOOK_TID.store(0, Ordering::Release);
                let _ = ready.send(Err("无法安装统计所需的全局键盘/鼠标钩子".into()));
                return;
            }
            if kbd_hook.is_null() {
                eprintln!("[WanxTools] 统计工具：键盘钩子安装失败，仅统计鼠标");
            }
            if mouse_hook.is_null() {
                eprintln!("[WanxTools] 统计工具：鼠标钩子安装失败，仅统计键盘");
            }
            let _ = ready.send(Ok(()));
            // 低层钩子回调投递到安装线程的消息队列，必须运行消息循环。
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if !raw_hwnd.is_null() {
                DestroyWindow(raw_hwnd);
            }
            if !kbd_hook.is_null() {
                UnhookWindowsHookEx(kbd_hook);
            }
            if !mouse_hook.is_null() {
                UnhookWindowsHookEx(mouse_hook);
            }
        }
        HOOK_TID.store(0, Ordering::Release);
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 创建消息窗口并注册鼠标原始输入（RIDEV_INPUTSINK），失败返回空句柄回退光标位移。
    unsafe fn install_raw_input(hmod: *mut c_void) -> HWND {
        unsafe {
            let class_name = wide("WanxStatsRawInput");
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(raw_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hmod,
                hIcon: ptr::null_mut(),
                hCursor: ptr::null_mut(),
                hbrBackground: ptr::null_mut(),
                lpszMenuName: ptr::null(),
                lpszClassName: class_name.as_ptr(),
            };
            let _ = RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                class_name.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                -3isize as HWND,
                ptr::null_mut(),
                hmod,
                ptr::null(),
            );
            if hwnd.is_null() {
                UnregisterClassW(class_name.as_ptr(), hmod);
                return ptr::null_mut();
            }
            let dev = RAWINPUTDEVICE {
                usUsagePage: 0x01,
                usUsage: 0x02,
                dwFlags: RIDEV_INPUTSINK,
                hwndTarget: hwnd,
            };
            let ok = RegisterRawInputDevices(&dev, 1, std::mem::size_of::<RAWINPUTDEVICE>() as u32);
            if ok == 0 {
                DestroyWindow(hwnd);
                UnregisterClassW(class_name.as_ptr(), hmod);
                return ptr::null_mut();
            }
            hwnd
        }
    }

    thread_local! {
        /// WM_INPUT 读取缓冲：复用容量，避免高速鼠标移动时每次消息都堆分配。
        static INPUT_BUF: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    }

    unsafe extern "system" fn raw_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            if msg == WM_INPUT {
                let mut size: u32 = 0;
                let hdr_size = std::mem::size_of::<RAWINPUTHEADER>() as u32;
                GetRawInputData(
                    lparam as windows_sys::Win32::UI::Input::HRAWINPUT,
                    RID_INPUT,
                    ptr::null_mut(),
                    &mut size,
                    hdr_size,
                );
                if size as usize >= std::mem::size_of::<RAWINPUT>() {
                    // 复用钩子线程的缓冲区，避免每次 WM_INPUT 都重新分配与清零。
                    INPUT_BUF.with(|cell| {
                        let mut buf = cell.borrow_mut();
                        buf.clear();
                        buf.resize(size as usize, 0);
                        let got = GetRawInputData(
                            lparam as windows_sys::Win32::UI::Input::HRAWINPUT,
                            RID_INPUT,
                            buf.as_mut_ptr() as *mut c_void,
                            &mut size,
                            hdr_size,
                        );
                        if got != u32::MAX
                            && got as usize >= std::mem::size_of::<RAWINPUT>()
                        {
                            let raw = &*(buf.as_ptr() as *const RAWINPUT);
                            if raw.header.dwType == RIM_TYPEMOUSE {
                                let m = &raw.data.mouse;
                                if (m.usFlags & MOUSE_MOVE_ABSOLUTE) == 0 {
                                    let dx = m.lLastX as f64;
                                    let dy = m.lLastY as f64;
                                    if dx != 0.0 || dy != 0.0 {
                                        // 原始计数与系统鼠标速度 / 指针加速无关；
                                        // 按 1000 DPI 估算物理位移：1 count = 1/1000 英寸 = 0.0254mm，
                                        // 换算为 96-DPI 逻辑像素（0.264583mm/px）：px = count × 0.096。
                                        let dist = (dx * dx + dy * dy).sqrt();
                                        let micro = (dist * 0.096 * 1000.0).round() as u64;
                                        RAW_MICRO_PX.fetch_add(micro, Ordering::Relaxed);
                                        RAW_ACTIVE.store(true, Ordering::Relaxed);
                                    }
                                }
                            }
                        }
                    });
                }
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }

    unsafe extern "system" fn low_level_keyboard(
        n_code: i32,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        unsafe {
            if n_code >= HC_ACTION as i32 {
                let kb = &*(l_param as *const KBDLLHOOKSTRUCT);
                let vk = kb.vkCode as usize;
                if vk < KEY_SLOTS {
                    let wp = w_param as u32;
                    if wp == WM_KEYDOWN as u32 || wp == WM_SYSKEYDOWN as u32 {
                        let was_down = KEY_DOWN[vk].swap(true, Ordering::Relaxed);
                        if !was_down && kb.vkCode != VK_PROCESSKEY {
                            if KEYBOARD_ENABLED.load(Ordering::Relaxed) {
                                DELTA_KEYS[vk].fetch_add(1, Ordering::Relaxed);
                                KEY_ACTIVITY.store(true, Ordering::Relaxed);
                            }
                        }
                    } else if wp == WM_KEYUP as u32 || wp == WM_SYSKEYUP as u32 {
                        KEY_DOWN[vk].store(false, Ordering::Relaxed);
                    }
                }
            }
            CallNextHookEx(ptr::null_mut(), n_code, w_param, l_param)
        }
    }

    /// 把屏幕坐标换算到点击热区网格并累加计数。
    fn push_heat(x: i32, y: i32) {
        let sw = SCREEN_W.load(Ordering::Relaxed).max(1) as i64;
        let sh = SCREEN_H.load(Ordering::Relaxed).max(1) as i64;
        let cols = crate::data::HEAT_COLS as i64;
        let rows = crate::data::HEAT_ROWS as i64;
        let col = ((x.max(0) as i64 * cols) / sw).clamp(0, cols - 1) as usize;
        let row = ((y.max(0) as i64 * rows) / sh).clamp(0, rows - 1) as usize;
        DELTA_HEAT[row * crate::data::HEAT_COLS + col].fetch_add(1, Ordering::Relaxed);
    }

    unsafe extern "system" fn low_level_mouse(
        n_code: i32,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        unsafe {
            if n_code >= HC_ACTION as i32 && MOUSE_ENABLED.load(Ordering::Relaxed) {
                let mh = &*(l_param as *const MSLLHOOKSTRUCT);
                let x = mh.pt.x;
                let y = mh.pt.y;
                match w_param as u32 {
                    w if w == WM_MOUSEMOVE as u32 => {
                        // 原始输入可用时不使用屏幕光标位移（避免系统指针加速 / 缩放放大距离）。
                        if LAST_VALID.swap(true, Ordering::Relaxed)
                            && !RAW_ACTIVE.load(Ordering::Relaxed)
                        {
                            let dx = (x - LAST_X.load(Ordering::Relaxed)) as f64;
                            let dy = (y - LAST_Y.load(Ordering::Relaxed)) as f64;
                            let dist = (dx * dx + dy * dy).sqrt();
                            if dist >= 0.5 {
                                DELTA_MOUSE[SLOT_MOVE_PX]
                                    .fetch_add(dist.round() as u64, Ordering::Relaxed);
                            }
                        }
                        LAST_X.store(x, Ordering::Relaxed);
                        LAST_Y.store(y, Ordering::Relaxed);
                        if DRAG_DOWN.load(Ordering::Relaxed)
                            && !DRAG_COUNTED.load(Ordering::Relaxed)
                        {
                            let dx = x - DRAG_START_X.load(Ordering::Relaxed);
                            let dy = y - DRAG_START_Y.load(Ordering::Relaxed);
                            if dx * dx + dy * dy >= DRAG_THRESHOLD * DRAG_THRESHOLD {
                                DRAG_COUNTED.store(true, Ordering::Relaxed);
                                DELTA_MOUSE[SLOT_DRAGS].fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                    w if w == WM_LBUTTONDOWN as u32 => {
                        DELTA_MOUSE[SLOT_LEFT].fetch_add(1, Ordering::Relaxed);
                        DRAG_DOWN.store(true, Ordering::Relaxed);
                        DRAG_COUNTED.store(false, Ordering::Relaxed);
                        DRAG_START_X.store(x, Ordering::Relaxed);
                        DRAG_START_Y.store(y, Ordering::Relaxed);
                        push_heat(x, y);
                    }
                    w if w == WM_LBUTTONUP as u32 => {
                        DRAG_DOWN.store(false, Ordering::Relaxed);
                        DRAG_COUNTED.store(false, Ordering::Relaxed);
                    }
                    w if w == WM_MBUTTONDOWN as u32 => {
                        DELTA_MOUSE[SLOT_MIDDLE].fetch_add(1, Ordering::Relaxed);
                        push_heat(x, y);
                    }
                    w if w == WM_RBUTTONDOWN as u32 => {
                        DELTA_MOUSE[SLOT_RIGHT].fetch_add(1, Ordering::Relaxed);
                        push_heat(x, y);
                    }
                    w if w == WM_MOUSEWHEEL as u32 => {
                        let delta = ((mh.mouseData >> 16) as u16 as i16) as i32;
                        if delta != 0 {
                            let acc = WHEEL_REMAINDER
                                .load(Ordering::Relaxed)
                                .saturating_add(delta.unsigned_abs() as i32);
                            let notches = acc / WHEEL_DELTA;
                            WHEEL_REMAINDER.store(acc % WHEEL_DELTA, Ordering::Relaxed);
                            if notches > 0 {
                                let n = notches as u64;
                                DELTA_MOUSE[SLOT_WHEEL].fetch_add(n, Ordering::Relaxed);
                                if delta > 0 {
                                    DELTA_MOUSE[SLOT_WHEEL_UP].fetch_add(n, Ordering::Relaxed);
                                } else {
                                    DELTA_MOUSE[SLOT_WHEEL_DOWN].fetch_add(n, Ordering::Relaxed);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            CallNextHookEx(ptr::null_mut(), n_code, w_param, l_param)
        }
    }

    /// 把原子增量汇总进共享快照；返回是否有新数据。
    fn drain(shared: &Arc<Mutex<StatsSnapshot>>) -> (bool, bool) {
        let raw_px = (RAW_MICRO_PX.swap(0, Ordering::Relaxed) + 500) / 1000;
        let mouse_delta = [
            DELTA_MOUSE[SLOT_LEFT].swap(0, Ordering::Relaxed),
            DELTA_MOUSE[SLOT_MIDDLE].swap(0, Ordering::Relaxed),
            DELTA_MOUSE[SLOT_RIGHT].swap(0, Ordering::Relaxed),
            DELTA_MOUSE[SLOT_WHEEL].swap(0, Ordering::Relaxed),
            DELTA_MOUSE[SLOT_WHEEL_UP].swap(0, Ordering::Relaxed),
            DELTA_MOUSE[SLOT_WHEEL_DOWN].swap(0, Ordering::Relaxed),
            DELTA_MOUSE[SLOT_MOVE_PX].swap(0, Ordering::Relaxed) + raw_px,
            DELTA_MOUSE[SLOT_DRAGS].swap(0, Ordering::Relaxed),
        ];
        let mut heat_delta: Vec<(usize, u64)> = Vec::new();
        for (ix, slot) in DELTA_HEAT.iter().enumerate() {
            let n = slot.swap(0, Ordering::Relaxed);
            if n > 0 {
                heat_delta.push((ix, n));
            }
        }
        let mouse_changed = mouse_delta.iter().any(|&n| n > 0) || !heat_delta.is_empty();
        let day = format_date(today_epoch_day());
        let Ok(mut guard) = shared.lock() else {
            return (false, false);
        };
        if mouse_changed {
            let counts = MouseCounts {
                left: mouse_delta[0],
                middle: mouse_delta[1],
                right: mouse_delta[2],
                wheel: mouse_delta[3],
                wheel_up: mouse_delta[4],
                wheel_down: mouse_delta[5],
                move_px: mouse_delta[6],
                drags: mouse_delta[7],
            };
            guard.mouse.record(&day, &counts);
            for (cell, n) in heat_delta {
                guard.mouse.record_heat(cell, n);
            }
        }
        let mut keyboard_changed = false;
        for vk in 0..KEY_SLOTS {
            let n = DELTA_KEYS[vk].swap(0, Ordering::Relaxed);
            if n > 0 {
                guard.keyboard.record_on(&day, &key_label(vk as u32), n);
                keyboard_changed = true;
            }
        }
        drop(guard);
        if mouse_changed || keyboard_changed {
            SNAPSHOT_CHANGED.store(true, Ordering::Release);
        }
        (mouse_changed, keyboard_changed)
    }

    /// 采样当前前台窗口所属进程名（如 `Code.exe`）；取不到时返回 `None`。
    fn sample_foreground_app() -> Option<String> {
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() {
                return None;
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == 0 {
                return None;
            }
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return None;
            }
            let mut buf = [0u16; 520];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len);
            CloseHandle(handle);
            if ok == 0 || len == 0 {
                return None;
            }
            let path = String::from_utf16_lossy(&buf[..len as usize]);
            let name = path.rsplit(['\\', '/']).next().unwrap_or(&path).trim();
            if name.is_empty() {
                None
            } else {
                Some(name.to_string())
            }
        }
    }

    struct WorkerState {
        root: PathBuf,
        shared: Arc<Mutex<StatsSnapshot>>,
        dirty_mouse: bool,
        dirty_keyboard: bool,
        dirty_apps: bool,
        last_write: Instant,
        last_tick: Instant,
        last_sample: Instant,
        last_app: Option<String>,
        day: String,
        day_epoch: i64,
    }

    impl WorkerState {
        fn new(root: PathBuf, shared: Arc<Mutex<StatsSnapshot>>) -> Self {
            let now = Instant::now();
            let epoch = today_epoch_day();
            Self {
                root,
                shared,
                dirty_mouse: false,
                dirty_keyboard: false,
                dirty_apps: false,
                last_write: now,
                last_tick: now,
                last_sample: now,
                last_app: None,
                day: format_date(epoch),
                day_epoch: epoch,
            }
        }

        fn tick(&mut self) {
            let now = Instant::now();
            let epoch = today_epoch_day();
            if epoch != self.day_epoch {
                self.day_epoch = epoch;
                self.day = format_date(epoch);
            }
            let elapsed = now.duration_since(self.last_tick);
            self.last_tick = now;

            let (m, k) = drain(&self.shared);
            self.dirty_mouse |= m;
            self.dirty_keyboard |= k;

            if KEY_ACTIVITY.swap(false, Ordering::Relaxed) {
                let ms = (elapsed.as_millis() as u64).clamp(1, 1000);
                if let Ok(mut guard) = self.shared.lock() {
                    guard.keyboard.add_active_ms(&self.day, ms);
                }
                SNAPSHOT_CHANGED.store(true, Ordering::Release);
                self.dirty_keyboard = true;
            }

            if now.duration_since(self.last_sample) >= Duration::from_secs(1) {
                let secs = now.duration_since(self.last_sample).as_secs().max(1);
                self.last_sample = now;
                if APP_ENABLED.load(Ordering::Relaxed) {
                    if let Some(app) = sample_foreground_app() {
                        let switched = self
                            .last_app
                            .as_deref()
                            .is_some_and(|prev| prev != app.as_str());
                        if self.last_app.as_deref() != Some(app.as_str()) {
                            self.last_app = Some(app.clone());
                        }
                        if let Ok(mut guard) = self.shared.lock() {
                            guard.apps.record(&self.day, &app, secs, switched);
                        }
                        SNAPSHOT_CHANGED.store(true, Ordering::Release);
                        self.dirty_apps = true;
                    }
                }
            }
        }

        fn persist(&mut self) {
            if !self.dirty_mouse && !self.dirty_keyboard && !self.dirty_apps {
                return;
            }
            let snapshot = match self.shared.lock() {
                Ok(g) => g.clone(),
                Err(_) => return,
            };
            if self.dirty_mouse {
                match save_mouse(&self.root, &snapshot.mouse) {
                    Ok(()) => self.dirty_mouse = false,
                    Err(e) => eprintln!("[WanxTools] 鼠标统计保存失败：{e}"),
                }
            }
            if self.dirty_keyboard {
                match save_keyboard(&self.root, &snapshot.keyboard) {
                    Ok(()) => self.dirty_keyboard = false,
                    Err(e) => eprintln!("[WanxTools] 键盘统计保存失败：{e}"),
                }
            }
            if self.dirty_apps {
                match save_apps(&self.root, &snapshot.apps) {
                    Ok(()) => self.dirty_apps = false,
                    Err(e) => eprintln!("[WanxTools] 应用统计保存失败：{e}"),
                }
            }
            self.last_write = Instant::now();
        }

        fn flush(&mut self) {
            self.tick();
            self.persist();
        }
    }

    fn worker_loop(rx: Receiver<WorkerMsg>, root: PathBuf, shared: Arc<Mutex<StatsSnapshot>>) {
        let mut st = WorkerState::new(root, shared);
        loop {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(WorkerMsg::Flush(ack)) => {
                    st.flush();
                    let _ = ack.send(());
                }
                Ok(WorkerMsg::Shutdown(ack)) => {
                    st.flush();
                    let _ = ack.send(());
                    break;
                }
                Err(RecvTimeoutError::Timeout) => {
                    st.tick();
                    if (st.dirty_mouse || st.dirty_keyboard || st.dirty_apps)
                        && st.last_write.elapsed() >= Duration::from_secs(2)
                    {
                        st.persist();
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    st.flush();
                    break;
                }
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod platform {
    use super::*;

    pub struct StatsService;

    impl StatsService {
        pub fn start(_settings: StatsSettings) -> Result<Self, String> {
            Err("统计工具仅支持 Windows".into())
        }
        pub fn update(&self, _settings: StatsSettings) {}
        pub fn snapshot(&self) -> StatsSnapshot {
            StatsSnapshot::default()
        }
        pub fn flush_now(&self) {}
        pub fn memory_estimate_bytes(&self) -> u64 {
            0
        }
    }
}

pub use platform::StatsService;
