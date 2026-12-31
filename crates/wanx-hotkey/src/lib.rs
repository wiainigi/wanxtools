//! 主进程全局键盘与鼠标钩子。
//!
//! 工具启用且配置了快捷键时，把 `(Hotkey, tool_id)` 注册进路由表；
//! 低层键盘钩子命中快捷键、低层鼠标钩子命中面板外点击时，
//! 均通过 mpsc 通知 GPUI 主循环。

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, RwLock};
use wanx_core::Hotkey;

pub type RouteTable = Arc<RwLock<Vec<(Hotkey, String)>>>;

/// 低延迟热键回调：在钩子线程直接调用，返回 `true` 表示已处理、不再投递到主循环。
/// 参数为命中的工具 ID。
pub type FastHook = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// 全局设置需要检测「点击外部」的面板窗口句柄。
pub fn set_watched_hwnd(hwnd: isize) {
    #[cfg(target_os = "windows")]
    windows::set_watched_hwnd(hwnd);
    #[cfg(not(target_os = "windows"))]
    let _ = hwnd;
}

/// 显示面板后短时间内忽略「点击外部」事件，避免触发显示的同一次鼠标点击
/// 因低层鼠标钩子投递延迟而被误判为面板外点击。
pub fn suppress_click_outside(ms: u64) {
    #[cfg(target_os = "windows")]
    windows::suppress_click_outside(ms);
    #[cfg(not(target_os = "windows"))]
    let _ = ms;
}

/// 按住「点击外部」检测：期间即使点击面板外也不投递 `ClickOutside`。
/// 用于面板之上打开系统对话框（如文件夹选择框）时，避免操作对话框导致面板被隐藏。
pub fn set_click_outside_hold(hold: bool) {
    #[cfg(target_os = "windows")]
    windows::set_click_outside_hold(hold);
    #[cfg(not(target_os = "windows"))]
    let _ = hold;
}

/// 被全局热键钩子吞掉的按键回调：参数为虚拟键码与是否按下。
/// 供按键回显等旁路功能感知被热键抢占的按键（如默认启动器快捷键 Alt+Space）。
pub fn set_key_observer(f: impl Fn(u32, bool) + Send + Sync + 'static) {
    *KEY_OBSERVER.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(f));
}

static KEY_OBSERVER: Mutex<Option<Arc<dyn Fn(u32, bool) + Send + Sync>>> = Mutex::new(None);

fn notify_key_observer(vk: u32, down: bool) {
    if let Ok(guard) = KEY_OBSERVER.lock() {
        if let Some(f) = guard.as_ref() {
            f(vk, down);
        }
    }
}

/// 快捷键录制模式：开启后键盘钩子不拦截已注册热键，也不触发工具，让按键正常送达设置窗口。
pub fn set_capture_mode(active: bool) {
    #[cfg(target_os = "windows")]
    windows::set_capture_mode(active);
    #[cfg(not(target_os = "windows"))]
    let _ = active;
}

#[derive(Debug, Clone)]
pub enum HookEvent {
    Hotkey { tool_id: String, shortcut: String },
    ClickOutside,
}

pub struct HotkeyHook {
    rx: Receiver<HookEvent>,
    routes: RouteTable,
    fast: Arc<Mutex<Option<FastHook>>>,
    #[cfg(target_os = "windows")]
    stop: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(target_os = "windows")]
    thread: Option<std::thread::JoinHandle<()>>,
}

impl HotkeyHook {
    pub fn start() -> Result<Self, String> {
        let routes: RouteTable = Arc::new(RwLock::new(Vec::new()));
        let (tx, rx) = mpsc::channel();
        let fast: Arc<Mutex<Option<FastHook>>> = Arc::new(Mutex::new(None));
        #[cfg(target_os = "windows")]
        {
            use std::sync::atomic::AtomicBool;
            let stop = Arc::new(AtomicBool::new(false));
            let stop_flag = stop.clone();
            let routes_thread = routes.clone();
            let fast_thread = fast.clone();
            let thread = std::thread::Builder::new()
                .name("wanx-hotkey".into())
                .spawn(move || windows::run_hook(routes_thread, tx, stop_flag, fast_thread))
                .map_err(|e| format!("无法启动键盘钩子线程：{e}"))?;
            Ok(Self {
                rx,
                routes,
                fast,
                stop,
                thread: Some(thread),
            })
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (routes.clone(), tx, &fast);
            Ok(Self { rx, routes, fast })
        }
    }

    /// 注册低延迟热键回调（在钩子线程执行，应尽量短小，如直接 PostMessage）。
    pub fn set_fast_hook(&self, hook: FastHook) {
        if let Ok(mut g) = self.fast.lock() {
            *g = Some(hook);
        }
    }

    pub fn routes(&self) -> RouteTable {
        self.routes.clone()
    }

    pub fn set_routes(&self, routes: Vec<(Hotkey, String)>) {
        if let Ok(mut guard) = self.routes.write() {
            *guard = routes;
        }
    }

    /// 设置需要检测「点击外部」的面板窗口句柄（如快速启动器）。
    pub fn set_watched_hwnd(&self, hwnd: isize) {
        #[cfg(target_os = "windows")]
        windows::set_watched_hwnd(hwnd);
        #[cfg(not(target_os = "windows"))]
        let _ = hwnd;
    }

    pub fn try_recv(&self) -> Option<HookEvent> {
        match self.rx.try_recv() {
            Ok(ev) => Some(ev),
            Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => None,
        }
    }
}

impl Drop for HotkeyHook {
    fn drop(&mut self) {
        #[cfg(target_os = "windows")]
        {
            use std::sync::atomic::Ordering;
            self.stop.store(true, Ordering::Relaxed);
            windows::post_quit();
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }
}

#[cfg(target_os = "windows")]
mod windows {
    use super::*;
    use std::ptr;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
    use wanx_core::modifier_vks;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetMessageW, GetWindowRect, HC_ACTION, IsWindowVisible, KBDLLHOOKSTRUCT,
        MOUSEHOOKSTRUCT, MSG, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
        WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_LBUTTONDOWN, WM_QUIT, WM_RBUTTONDOWN,
        WM_SYSKEYDOWN,
    };

    static CURRENT_TX: Mutex<Option<mpsc::Sender<HookEvent>>> = Mutex::new(None);
    static CURRENT_ROUTES: Mutex<Option<RouteTable>> = Mutex::new(None);
    static CURRENT_FAST: Mutex<Option<Arc<Mutex<Option<FastHook>>>>> = Mutex::new(None);
    static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);
    static WATCHED_HWND: AtomicIsize = AtomicIsize::new(0);
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    static SUPPRESS_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
    static HOLD_CLICK_OUTSIDE: AtomicBool = AtomicBool::new(false);
    static CAPTURE_MODE: AtomicBool = AtomicBool::new(false);

    pub fn set_capture_mode(active: bool) {
        CAPTURE_MODE.store(active, Ordering::SeqCst);
    }

    fn now_ms() -> u64 {
        let start = START.get_or_init(std::time::Instant::now);
        start.elapsed().as_millis() as u64
    }

    pub fn suppress_click_outside(ms: u64) {
        SUPPRESS_UNTIL_MS.store(now_ms().saturating_add(ms), Ordering::Relaxed);
    }

    pub fn set_click_outside_hold(hold: bool) {
        HOLD_CLICK_OUTSIDE.store(hold, Ordering::SeqCst);
    }

    pub fn set_watched_hwnd(hwnd: isize) {
        WATCHED_HWND.store(hwnd, Ordering::Relaxed);
    }

    pub fn post_quit() {
        let tid = HOOK_THREAD_ID.load(Ordering::Relaxed);
        if tid != 0 {
            unsafe {
                PostThreadMessageW(tid, WM_QUIT, 0, 0);
            }
        }
    }

    pub fn run_hook(
        routes: RouteTable,
        tx: mpsc::Sender<HookEvent>,
        stop: Arc<AtomicBool>,
        fast: Arc<Mutex<Option<FastHook>>>,
    ) {
        HOOK_THREAD_ID.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);
        *CURRENT_ROUTES.lock().unwrap() = Some(routes);
        *CURRENT_TX.lock().unwrap() = Some(tx);
        *CURRENT_FAST.lock().unwrap() = Some(fast);

        unsafe {
            let hmod = GetModuleHandleW(ptr::null());
            let kbd_hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard), hmod, 0);
            let mouse_hook = SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse), hmod, 0);
            if kbd_hook.is_null() {
                eprintln!("[WanxTools] SetWindowsHookExW(WH_KEYBOARD_LL) 失败");
            }
            if mouse_hook.is_null() {
                eprintln!("[WanxTools] SetWindowsHookExW(WH_MOUSE_LL) 失败");
            }
            if !kbd_hook.is_null() || !mouse_hook.is_null() {
                // 低层钩子回调投递到安装线程的消息队列，必须运行消息循环。
                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                }
                if !kbd_hook.is_null() {
                    UnhookWindowsHookEx(kbd_hook);
                }
                if !mouse_hook.is_null() {
                    UnhookWindowsHookEx(mouse_hook);
                }
            }
        }
        HOOK_THREAD_ID.store(0, Ordering::Relaxed);
        *CURRENT_FAST.lock().unwrap() = None;
        *CURRENT_TX.lock().unwrap() = None;
        *CURRENT_ROUTES.lock().unwrap() = None;
    }

    unsafe extern "system" fn low_level_keyboard(
        n_code: i32,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        unsafe {
            if n_code < HC_ACTION as i32 || CAPTURE_MODE.load(Ordering::Relaxed) {
                return CallNextHookEx(ptr::null_mut(), n_code, w_param, l_param);
            }
            if w_param == WM_KEYDOWN as usize || w_param == WM_SYSKEYDOWN as usize {
                let kb = &*(l_param as *const KBDLLHOOKSTRUCT);
                let vk = kb.vkCode;
                if !is_modifier_vk(vk) {
                    let mut modifiers = 0u8;
                    for (bit, m_vk) in modifier_vks() {
                        if (GetAsyncKeyState(m_vk as i32) as u16 & 0x8000) != 0 {
                            modifiers |= bit;
                        }
                    }
                    if modifiers & wanx_core::MOD_SHIFT == 0
                        && ((GetAsyncKeyState(0xA0) as u16 & 0x8000) != 0
                            || (GetAsyncKeyState(0xA1) as u16 & 0x8000) != 0)
                    {
                        modifiers |= wanx_core::MOD_SHIFT;
                    }

                    let routes_guard = CURRENT_ROUTES.lock().ok();
                    let tx_guard = CURRENT_TX.lock().ok();
                    let routes_ref = routes_guard.as_ref().and_then(|g| g.as_ref());
                    let tx_ref = tx_guard.as_ref().and_then(|g| g.as_ref());
                    if let (Some(routes), Some(tx)) = (routes_ref, tx_ref) {
                        if let Ok(list) = routes.read() {
                            for (hotkey, tool_id) in list.iter() {
                                if hotkey.modifiers == modifiers && hotkey.vk() == Some(vk) {
                                    // 若该工具注册了低延迟回调，直接在钩子线程触发，
                                    // 避免等待主循环 50ms 轮询与 GPUI 调度造成可感知延迟。
                                    let fast_cb = CURRENT_FAST
                                        .lock()
                                        .ok()
                                        .and_then(|g| g.as_ref().cloned())
                                        .and_then(|cell| cell.lock().ok().and_then(|g| g.clone()));
                                    let handled =
                                        fast_cb.as_ref().map(|cb| cb(tool_id)).unwrap_or(false);
                                    if !handled {
                                        let _ = tx.send(HookEvent::Hotkey {
                                            tool_id: tool_id.clone(),
                                            shortcut: hotkey.canonical(),
                                        });
                                    }
                                    // 通知旁路观察者（如按键回显）：该按键即将被吞掉，不调用链中其它钩子。
                                    notify_key_observer(vk, true);
                                    // 拦截按键，避免 Alt+Space 弹出系统菜单或向输入框输入空格。
                                    return 1;
                                }
                            }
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
            if n_code >= HC_ACTION as i32
                && (w_param == WM_LBUTTONDOWN as usize || w_param == WM_RBUTTONDOWN as usize)
            {
                let hwnd = WATCHED_HWND.load(Ordering::Relaxed);
                if hwnd != 0
                    && now_ms() >= SUPPRESS_UNTIL_MS.load(Ordering::Relaxed)
                    && !HOLD_CLICK_OUTSIDE.load(Ordering::SeqCst)
                {
                    let target = hwnd as HWND;
                    if IsWindowVisible(target) != 0 {
                        let mh = &*(l_param as *const MOUSEHOOKSTRUCT);
                        let mut rect: RECT = std::mem::zeroed();
                        if GetWindowRect(target, &mut rect) != 0 {
                            let inside = mh.pt.x >= rect.left
                                && mh.pt.x < rect.right
                                && mh.pt.y >= rect.top
                                && mh.pt.y < rect.bottom;
                            if !inside {
                                if let Ok(guard) = CURRENT_TX.lock() {
                                    if let Some(tx) = guard.as_ref() {
                                        let _ = tx.send(HookEvent::ClickOutside);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            CallNextHookEx(ptr::null_mut(), n_code, w_param, l_param)
        }
    }

    fn is_modifier_vk(vk: u32) -> bool {
        matches!(
            vk,
            0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0 | 0xA1 | 0xA2 | 0xA3 | 0xA4 | 0xA5
        )
    }
}
