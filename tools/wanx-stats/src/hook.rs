//! 统计服务：全局低层键盘 / 鼠标钩子计数 + 后台落盘线程。
//!
//! - 钩子线程只做原子自增（按键按下、鼠标左 / 中 / 右键按下、滚轮格数），
//!   绝不进行磁盘或锁等待，避免拖慢系统输入；
//! - 后台工作线程每 500ms 汇总一次增量到共享快照，约每 2 秒原子写盘一次；
//! - 退出或手动 flush 时立即汇总并落盘。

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
    use crate::chart::{format_date, today_epoch_day};
    use std::ptr;
    use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64};
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
    use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT,
        PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL,
        WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEWHEEL, WM_QUIT,
        WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    /// VK_PROCESSKEY：输入法组合过程产生的虚拟键，不计入按键统计。
    const VK_PROCESSKEY: u32 = 0xE5;
    /// 每格滚轮增量。
    const WHEEL_DELTA: i32 = 120;
    /// 鼠标四个计数槽位：左键 / 中键 / 右键 / 滚轮。
    const MOUSE_SLOTS: usize = 4;
    const KEY_SLOTS: usize = 256;

    static MOUSE_ENABLED: AtomicBool = AtomicBool::new(false);
    static KEYBOARD_ENABLED: AtomicBool = AtomicBool::new(false);
    static HOOK_TID: AtomicU32 = AtomicU32::new(0);

    static DELTA_MOUSE: [AtomicU64; MOUSE_SLOTS] = [const { AtomicU64::new(0) }; MOUSE_SLOTS];
    static DELTA_KEYS: [AtomicU64; KEY_SLOTS] = [const { AtomicU64::new(0) }; KEY_SLOTS];
    /// 每个虚拟键当前是否处于按下状态，用于过滤长按自动重复。
    static KEY_DOWN: [AtomicBool; KEY_SLOTS] = [const { AtomicBool::new(false) }; KEY_SLOTS];
    /// 不足一格的滚轮余量（仅钩子线程读写）。
    static WHEEL_REMAINDER: AtomicI32 = AtomicI32::new(0);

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
                    post_quit_hook();
                    let _ = hook_thread.join();
                    return Err(e);
                }
                Err(_) => {
                    MOUSE_ENABLED.store(false, Ordering::Relaxed);
                    KEYBOARD_ENABLED.store(false, Ordering::Relaxed);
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
    }

    impl Drop for StatsService {
        fn drop(&mut self) {
            // 先停钩子，确保不再产生增量；再让工作线程做最后一次汇总与落盘。
            MOUSE_ENABLED.store(false, Ordering::Relaxed);
            KEYBOARD_ENABLED.store(false, Ordering::Relaxed);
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
        for down in KEY_DOWN.iter() {
            down.store(false, Ordering::Relaxed);
        }
        WHEEL_REMAINDER.store(0, Ordering::Relaxed);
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
            let hmod = GetModuleHandleW(ptr::null());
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
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {}
            if !kbd_hook.is_null() {
                UnhookWindowsHookEx(kbd_hook);
            }
            if !mouse_hook.is_null() {
                UnhookWindowsHookEx(mouse_hook);
            }
        }
        HOOK_TID.store(0, Ordering::Release);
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
                        if !was_down
                            && KEYBOARD_ENABLED.load(Ordering::Relaxed)
                            && kb.vkCode != VK_PROCESSKEY
                        {
                            DELTA_KEYS[vk].fetch_add(1, Ordering::Relaxed);
                        }
                    } else if wp == WM_KEYUP as u32 || wp == WM_SYSKEYUP as u32 {
                        KEY_DOWN[vk].store(false, Ordering::Relaxed);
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
            if n_code >= HC_ACTION as i32 && MOUSE_ENABLED.load(Ordering::Relaxed) {
                match w_param as u32 {
                    w if w == WM_LBUTTONDOWN as u32 => {
                        DELTA_MOUSE[0].fetch_add(1, Ordering::Relaxed);
                    }
                    w if w == WM_MBUTTONDOWN as u32 => {
                        DELTA_MOUSE[1].fetch_add(1, Ordering::Relaxed);
                    }
                    w if w == WM_RBUTTONDOWN as u32 => {
                        DELTA_MOUSE[2].fetch_add(1, Ordering::Relaxed);
                    }
                    w if w == WM_MOUSEWHEEL as u32 => {
                        let mh = &*(l_param as *const MSLLHOOKSTRUCT);
                        let delta = ((mh.mouseData >> 16) as u16 as i16) as i32;
                        if delta != 0 {
                            let acc = WHEEL_REMAINDER
                                .load(Ordering::Relaxed)
                                .saturating_add(delta.unsigned_abs() as i32);
                            let notches = acc / WHEEL_DELTA;
                            WHEEL_REMAINDER.store(acc % WHEEL_DELTA, Ordering::Relaxed);
                            if notches > 0 {
                                DELTA_MOUSE[3].fetch_add(notches as u64, Ordering::Relaxed);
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
        let mouse_delta = [
            DELTA_MOUSE[0].swap(0, Ordering::Relaxed),
            DELTA_MOUSE[1].swap(0, Ordering::Relaxed),
            DELTA_MOUSE[2].swap(0, Ordering::Relaxed),
            DELTA_MOUSE[3].swap(0, Ordering::Relaxed),
        ];
        let mouse_changed = mouse_delta.iter().any(|&n| n > 0);
        let Ok(mut guard) = shared.lock() else {
            return (false, false);
        };
        if mouse_changed {
            let day = format_date(today_epoch_day());
            let counts = MouseCounts {
                left: mouse_delta[0],
                middle: mouse_delta[1],
                right: mouse_delta[2],
                wheel: mouse_delta[3],
            };
            guard.mouse.record(&day, &counts);
        }
        let mut keyboard_changed = false;
        for vk in 0..KEY_SLOTS {
            let n = DELTA_KEYS[vk].swap(0, Ordering::Relaxed);
            if n > 0 {
                guard.keyboard.record(&key_label(vk as u32), n);
                keyboard_changed = true;
            }
        }
        drop(guard);
        if mouse_changed || keyboard_changed {
            SNAPSHOT_CHANGED.store(true, Ordering::Release);
        }
        (mouse_changed, keyboard_changed)
    }

    fn persist(
        root: &std::path::Path,
        shared: &Arc<Mutex<StatsSnapshot>>,
        dirty_mouse: &mut bool,
        dirty_keyboard: &mut bool,
    ) {
        if !*dirty_mouse && !*dirty_keyboard {
            return;
        }
        let snapshot = match shared.lock() {
            Ok(g) => g.clone(),
            Err(_) => return,
        };
        if *dirty_mouse {
            match save_mouse(root, &snapshot.mouse) {
                Ok(()) => *dirty_mouse = false,
                Err(e) => eprintln!("[WanxTools] 鼠标统计保存失败：{e}"),
            }
        }
        if *dirty_keyboard {
            match save_keyboard(root, &snapshot.keyboard) {
                Ok(()) => *dirty_keyboard = false,
                Err(e) => eprintln!("[WanxTools] 键盘统计保存失败：{e}"),
            }
        }
    }

    fn worker_loop(rx: Receiver<WorkerMsg>, root: PathBuf, shared: Arc<Mutex<StatsSnapshot>>) {
        let mut dirty_mouse = false;
        let mut dirty_keyboard = false;
        let mut last_write = Instant::now();
        let flush = |shared: &Arc<Mutex<StatsSnapshot>>,
                     dirty_mouse: &mut bool,
                     dirty_keyboard: &mut bool,
                     last_write: &mut Instant| {
            let (m, k) = drain(shared);
            *dirty_mouse |= m;
            *dirty_keyboard |= k;
            persist(&root, shared, dirty_mouse, dirty_keyboard);
            *last_write = Instant::now();
        };
        loop {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(WorkerMsg::Flush(ack)) => {
                    flush(
                        &shared,
                        &mut dirty_mouse,
                        &mut dirty_keyboard,
                        &mut last_write,
                    );
                    let _ = ack.send(());
                }
                Ok(WorkerMsg::Shutdown(ack)) => {
                    flush(
                        &shared,
                        &mut dirty_mouse,
                        &mut dirty_keyboard,
                        &mut last_write,
                    );
                    let _ = ack.send(());
                    break;
                }
                Err(RecvTimeoutError::Timeout) => {
                    let (m, k) = drain(&shared);
                    dirty_mouse |= m;
                    dirty_keyboard |= k;
                    if (dirty_mouse || dirty_keyboard)
                        && last_write.elapsed() >= Duration::from_secs(2)
                    {
                        persist(&root, &shared, &mut dirty_mouse, &mut dirty_keyboard);
                        last_write = Instant::now();
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    flush(
                        &shared,
                        &mut dirty_mouse,
                        &mut dirty_keyboard,
                        &mut last_write,
                    );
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
    }
}

pub use platform::StatsService;
