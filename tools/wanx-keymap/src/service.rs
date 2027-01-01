//! 按键映射服务：全局键盘钩子拦截映射按键，并通过 SendInput 注入目标按键。

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::settings::{KeymapSettings, key_to_vk};

/// 按键检测（录制）模式：开启时钩子透传所有按键，方便设置页自动检测按键。
#[cfg(target_os = "windows")]
static CAPTURE: AtomicBool = AtomicBool::new(false);
/// 检测模式下拦截 PrintScreen 按键（避免触发系统截图）并记录给设置页。
#[cfg(target_os = "windows")]
static PRINTSCREEN_INTERCEPT: AtomicBool = AtomicBool::new(false);
/// 检测模式下由钩子捕获的按键名（如 `printscreen`），等待设置页取走。
static CAPTURED_KEY: Mutex<Option<String>> = Mutex::new(None);

/// 进入 / 退出按键检测模式（设置页录制时有已有映射时不拦截按键）。
pub fn set_capture_mode(active: bool) {
    #[cfg(target_os = "windows")]
    CAPTURE.store(active, Ordering::SeqCst);
    #[cfg(not(target_os = "windows"))]
    let _ = active;
}

/// 开启 / 关闭 PrintScreen 按键拦截：仅在按键映射检测期间开启，
/// 由底层钩子吞掉该键并记录，避免直接触发 Windows 截图。
pub fn set_printscreen_intercept(active: bool) {
    #[cfg(target_os = "windows")]
    {
        PRINTSCREEN_INTERCEPT.store(active, Ordering::SeqCst);
        clear_captured_key();
        platform::ps_set_intercept(active);
    }
    #[cfg(not(target_os = "windows"))]
    let _ = active;
}

/// 暂停 / 恢复进程内的键盘原始输入注册。
///
/// Windows 在本进程注册了键盘 Raw Input 且自有窗口位于前台时，会跳过本进程的
/// `WH_KEYBOARD_LL` 钩子（影响 Win+V 替换、按键映射等）。在自有窗口位于前台期间
/// 调用 `enabled = false` 临时撤销键盘 Raw Input，离开前台后调用 `enabled = true`
/// 恢复。键盘工具未启动时该调用无效果。
pub fn set_keyboard_raw_input_enabled(enabled: bool) {
    #[cfg(target_os = "windows")]
    platform::set_raw_input_enabled(enabled);
    #[cfg(not(target_os = "windows"))]
    let _ = enabled;
}

/// 取出检测模式中被钩子捕获的系统级按键（如 `printscreen`）。
pub fn take_captured_key() -> Option<String> {
    CAPTURED_KEY.lock().ok().and_then(|mut slot| slot.take())
}

fn clear_captured_key() {
    if let Ok(mut slot) = CAPTURED_KEY.lock() {
        *slot = None;
    }
}

/// 最近一次按键所属键盘：`internal`（本机笔记本键盘）或 `external`（外部键盘）。
pub fn last_keyboard_device() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        platform::last_keyboard_device()
    }
    #[cfg(not(target_os = "windows"))]
    {
        crate::settings::DEVICE_EXTERNAL
    }
}

fn device_code(device: &str) -> u8 {
    match device {
        crate::settings::DEVICE_INTERNAL => 1,
        crate::settings::DEVICE_EXTERNAL => 2,
        _ => 0,
    }
}

struct Compiled {
    /// (源虚拟键, 目标虚拟键, 键盘归属：0 全部 / 1 本机 / 2 外部)
    singles: Vec<(u32, u32, u8)>,
    combos: Vec<(Vec<u32>, Vec<u32>, u8)>,
    /// 单键映射预索引：`single_lookup[虚拟键][设备 0/1/2]` → 目标虚拟键（0 表示无映射），
    /// 避免每次按键都线性扫描 `singles`。
    single_lookup: [[u32; 3]; 256],
}

static RULES: Mutex<Compiled> = Mutex::new(Compiled {
    singles: Vec::new(),
    combos: Vec::new(),
    single_lookup: [[0; 3]; 256],
});

/// 已启用映射规则条数：为 0 时钩子热路径直接放行，不取锁也不访问线程状态。
static RULE_COUNT: AtomicU32 = AtomicU32::new(0);

fn lock_rules() -> std::sync::MutexGuard<'static, Compiled> {
    RULES.lock().unwrap_or_else(|e| e.into_inner())
}

fn install_rules(settings: &KeymapSettings) {
    let mut compiled = Compiled {
        singles: Vec::new(),
        combos: Vec::new(),
        single_lookup: [[0; 3]; 256],
    };
    for m in &settings.singles {
        if !m.enabled {
            continue;
        }
        if let (Some(from), Some(to)) = (key_to_vk(&m.from), key_to_vk(&m.to)) {
            compiled.singles.push((from, to, device_code(&m.device)));
        }
    }
    for m in &settings.combos {
        if !m.enabled || m.from.len() < 2 || m.to.is_empty() {
            continue;
        }
        let from: Option<Vec<u32>> = m.from.iter().map(|k| key_to_vk(k)).collect();
        let to: Option<Vec<u32>> = m.to.iter().map(|k| key_to_vk(k)).collect();
        if let (Some(from), Some(to)) = (from, to) {
            compiled.combos.push((from, to, device_code(&m.device)));
        }
    }
    // 按原始规则顺序填充预索引，先到先得，保持与线性首匹配一致的语义。
    for &(from, to, code) in &compiled.singles {
        if from >= 256 {
            continue;
        }
        for d in 0..3u8 {
            if compiled.single_lookup[from as usize][d as usize] == 0
                && (code == 0 || d == 0 || code == d)
            {
                compiled.single_lookup[from as usize][d as usize] = to;
            }
        }
    }
    let count = (compiled.singles.len() + compiled.combos.len()) as u32;
    let mut guard = lock_rules();
    *guard = compiled;
    RULE_COUNT.store(count, Ordering::Relaxed);
}

/// 估算按键工具当前常驻内存（映射规则表、按键回显窗口与待显示队列等），供工具箱显示。
pub fn memory_estimate_bytes() -> u64 {
    let mut bytes: u64 = 512 * 1024;
    if let Ok(g) = RULES.try_lock() {
        bytes += (std::mem::size_of::<Compiled>()
            + g.singles.capacity() * std::mem::size_of::<(u32, u32, u8)>()
            + g.combos.capacity() * std::mem::size_of::<(Vec<u32>, Vec<u32>, u8)>())
            as u64;
        for (from, to, _) in &g.combos {
            bytes += (from.capacity() + to.capacity()) as u64 * std::mem::size_of::<u32>() as u64;
        }
    }
    bytes + crate::echo::memory_estimate_bytes()
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::{AtomicIsize, AtomicU8, AtomicU32};
    use std::sync::mpsc;

    use crate::settings::{normalize_vk, vk_to_key};
    use windows_sys::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD, REG_VALUE_TYPE,
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, MapVirtualKeyW, RegisterHotKey,
        SendInput, UnregisterHotKey,
    };
    use windows_sys::Win32::UI::Input::{
        GetRawInputData, GetRawInputDeviceInfoW, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE,
        RAWINPUTHEADER, RID_INPUT, RIDEV_INPUTSINK, RIDEV_REMOVE, RIDI_DEVICENAME,
        RIM_TYPEKEYBOARD, RegisterRawInputDevices,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GetMessageW, HC_ACTION, HWND_BROADCAST, KBDLLHOOKSTRUCT, MSG, PostMessageW,
        PostThreadMessageW, RegisterClassW, SMTO_ABORTIFHUNG, SendMessageTimeoutW,
        SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, UnregisterClassW, WH_KEYBOARD_LL,
        WM_HOTKEY, WM_INPUT, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SETTINGCHANGE, WM_SYSKEYDOWN,
        WM_SYSKEYUP, WNDCLASSW,
    };

    /// LLKHF_INJECTED：本服务注入的按键不参与映射，避免递归。
    const LLKHF_INJECTED: u32 = 0x10;
    /// 虚拟键 VK_SNAPSHOT（PrintScreen）。
    const VK_SNAPSHOT_KEY: u32 = 0x2C;
    /// 已经吞掉 PrintScreen 按下事件：抬起事件也必须吞掉，避免系统在抬起时触发截图。
    static PRINTSCREEN_SWALLOW_UP: AtomicBool = AtomicBool::new(false);
    /// 专用 PrintScreen 拦截线程窗口句柄（不依赖按键映射服务是否启用）。
    static PS_WINDOW: std::sync::Mutex<isize> = std::sync::Mutex::new(0);
    const WM_APP_PS_SET: u32 = 0x8000 + 1;
    const PS_HOTKEY_ID: i32 = 0x5758;
    static HOOK_TID: AtomicU32 = AtomicU32::new(0);
    /// 键盘原始输入的目标窗口句柄（0 表示未注册）。
    static RAW_INPUT_HWND: AtomicIsize = AtomicIsize::new(0);
    /// 最近一次键盘输入所属设备：0 未知 / 1 本机 / 2 外部。
    static LAST_DEVICE: AtomicU8 = AtomicU8::new(0);

    struct HookState {
        pressed: Vec<u32>,
        /// 单键映射按下状态：`single_active[虚拟键]` 为按下时注入的目标键（0 表示未占用）。
        single_active: [u32; 256],
        /// 组合键已抑制的物理按键位图（0..256）。
        suppressed: [u64; 4],
        combo_fired: bool,
    }

    impl HookState {
        fn new() -> Self {
            Self {
                pressed: Vec::new(),
                single_active: [0; 256],
                suppressed: [0; 4],
                combo_fired: false,
            }
        }

        #[inline]
        fn set_suppressed(&mut self, vk: u32) {
            if vk < 256 {
                self.suppressed[(vk >> 6) as usize] |= 1u64 << (vk & 63);
            }
        }

        #[inline]
        fn clear_suppressed(&mut self, vk: u32) -> bool {
            if vk >= 256 {
                return false;
            }
            let slot = &mut self.suppressed[(vk >> 6) as usize];
            let bit = 1u64 << (vk & 63);
            let had = (*slot & bit) != 0;
            *slot &= !bit;
            had
        }

        #[inline]
        fn suppressed_empty(&self) -> bool {
            self.suppressed.iter().all(|s| *s == 0)
        }
    }

    thread_local! {
        static STATE: RefCell<HookState> = RefCell::new(HookState::new());
        /// Raw Input 设备句柄 → 键盘归属（1 本机 / 2 外部）缓存，仅钩子线程访问。
        static DEVICE_CACHE: RefCell<HashMap<isize, u8>> = RefCell::new(HashMap::new());
    }

    /// 最近一次按键所属键盘类别。
    pub(super) fn last_keyboard_device() -> &'static str {
        match LAST_DEVICE.load(Ordering::Relaxed) {
            1 => crate::settings::DEVICE_INTERNAL,
            _ => crate::settings::DEVICE_EXTERNAL,
        }
    }

    enum DownAction {
        Pass,
        Swallow,
        InjectKey(u32),
        InjectCombo(Vec<u32>, Vec<u32>),
    }

    fn same_set(a: &[u32], b: &[u32]) -> bool {
        a.len() == b.len() && a.iter().all(|k| b.contains(k))
    }

    fn on_down(vk: u32, device: u8) -> bool {
        if RULE_COUNT.load(Ordering::Relaxed) == 0 {
            return false;
        }
        let action = STATE.with(|cell| {
            let mut st = cell.borrow_mut();
            let rules = lock_rules();
            let target = if vk < 256 && (device as usize) < 3 {
                rules.single_lookup[vk as usize][device as usize]
            } else {
                rules
                    .singles
                    .iter()
                    .find(|(from, _, code)| {
                        *from == vk && (*code == 0 || device == 0 || *code == device)
                    })
                    .map(|(_, to, _)| *to)
                    .unwrap_or(0)
            };
            if target != 0 {
                if vk < 256 && st.single_active[vk as usize] != 0 {
                    return DownAction::Swallow;
                }
                if vk < 256 {
                    st.single_active[vk as usize] = target;
                }
                return DownAction::InjectKey(target);
            }
            if !st.pressed.contains(&vk) {
                st.pressed.push(vk);
            }
            let combo = if rules.combos.is_empty() {
                None
            } else {
                rules.combos.iter().find_map(|(from, to, code)| {
                    (same_set(from, &st.pressed) && (*code == 0 || device == 0 || *code == device))
                        .then(|| (from.clone(), to.clone()))
                })
            };
            if let Some((source, target)) = combo {
                if st.combo_fired {
                    return DownAction::Swallow;
                }
                st.combo_fired = true;
                for &k in &source {
                    st.set_suppressed(k);
                }
                return DownAction::InjectCombo(source, target);
            }
            if st.combo_fired
                && !rules.combos.is_empty()
                && rules
                    .combos
                    .iter()
                    .any(|(from, _, _)| from.contains(&vk) && same_set(from, &st.pressed))
            {
                return DownAction::Swallow;
            }
            DownAction::Pass
        });
        match action {
            DownAction::Pass => false,
            DownAction::Swallow => true,
            DownAction::InjectKey(key) => {
                unsafe { send_key(key, false) };
                true
            }
            DownAction::InjectCombo(source, target) => {
                unsafe { inject_combo(&source, &target) };
                true
            }
        }
    }

    fn on_up(vk: u32) -> bool {
        let action = STATE.with(|cell| {
            let mut st = cell.borrow_mut();
            let target = if vk < 256 {
                st.single_active[vk as usize]
            } else {
                0
            };
            if target != 0 {
                st.single_active[vk as usize] = 0;
                return (true, Some(target));
            }
            if RULE_COUNT.load(Ordering::Relaxed) == 0
                && st.pressed.is_empty()
                && st.suppressed_empty()
                && !st.combo_fired
            {
                return (false, None);
            }
            st.pressed.retain(|k| *k != vk);
            let suppressed = st.clear_suppressed(vk);
            if st.suppressed_empty() {
                st.combo_fired = false;
            }
            (suppressed, None)
        });
        match action {
            (true, Some(target)) => {
                unsafe { send_key(target, true) };
                true
            }
            (swallow, _) => swallow,
        }
    }

    unsafe fn send_key(vk: u32, up: bool) {
        unsafe {
            let scan = MapVirtualKeyW(vk, 0) as u16;
            let mut input: INPUT = std::mem::zeroed();
            input.r#type = INPUT_KEYBOARD;
            input.Anonymous.ki = KEYBDINPUT {
                wVk: vk as u16,
                wScan: scan,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            };
            SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
        }
    }

    /// 注入一次组合键：先释放物理上已按下的源按键（其真实抬起后续被吞掉），
    /// 再依次按下目标按键并反向抬起。
    unsafe fn inject_combo(source: &[u32], target: &[u32]) {
        unsafe {
            for vk in source.iter().rev() {
                send_key(*vk, true);
            }
            for vk in target {
                send_key(*vk, false);
            }
            for vk in target.iter().rev() {
                send_key(*vk, true);
            }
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
                let wp = w_param as u32;
                // 按键回显：显示真实物理按键（检测弹窗打开时不显示，避免干扰录制）。
                if kb.flags & LLKHF_INJECTED == 0 {
                    let down = wp == WM_KEYDOWN as u32 || wp == WM_SYSKEYDOWN as u32;
                    let up = wp == WM_KEYUP as u32 || wp == WM_SYSKEYUP as u32;
                    if down || up {
                        let show = !CAPTURE.load(Ordering::SeqCst);
                        crate::echo::handle_key(kb.vkCode, down, show);
                    }
                }
                // 检测期间拦截 PrintScreen 并记录，避免直接进入 Windows 截图。
                // 按下被吞掉后，对应抬起也必须吞掉：部分系统在 PrintScreen 抬起时才唤起截图。
                if kb.vkCode == VK_SNAPSHOT_KEY {
                    let is_down = wp == WM_KEYDOWN as u32 || wp == WM_SYSKEYDOWN as u32;
                    let is_up = wp == WM_KEYUP as u32 || wp == WM_SYSKEYUP as u32;
                    if PRINTSCREEN_INTERCEPT.load(Ordering::SeqCst) {
                        if is_down {
                            PRINTSCREEN_SWALLOW_UP.store(true, Ordering::SeqCst);
                            if let Ok(mut slot) = CAPTURED_KEY.lock() {
                                *slot = Some(vk_to_key(kb.vkCode));
                            }
                        } else if is_up {
                            PRINTSCREEN_SWALLOW_UP.store(false, Ordering::SeqCst);
                        }
                        return 1;
                    }
                    if PRINTSCREEN_SWALLOW_UP.load(Ordering::SeqCst) {
                        if is_up {
                            PRINTSCREEN_SWALLOW_UP.store(false, Ordering::SeqCst);
                        }
                        return 1;
                    }
                }
                if !CAPTURE.load(Ordering::SeqCst) && kb.flags & LLKHF_INJECTED == 0 {
                    let raw = kb.vkCode;
                    let vk = normalize_vk(raw);
                    let swallow = if wp == WM_KEYDOWN as u32 || wp == WM_SYSKEYDOWN as u32 {
                        on_down(vk, LAST_DEVICE.load(Ordering::Relaxed))
                    } else if wp == WM_KEYUP as u32 || wp == WM_SYSKEYUP as u32 {
                        on_up(vk)
                    } else {
                        false
                    };
                    if swallow {
                        return 1;
                    }
                }
            }
            CallNextHookEx(ptr::null_mut(), n_code, w_param, l_param)
        }
    }

    /// 把 Raw Input 设备路径分类为 1 本机（ACPI / PS2 内置键盘）或 2 外部键盘。
    unsafe fn classify_keyboard(device: HANDLE) -> u8 {
        if device.is_null() {
            return 0;
        }
        DEVICE_CACHE.with(|cache| {
            if let Some(code) = cache.borrow().get(&(device as isize)) {
                return *code;
            }
            let code = unsafe {
                let mut buf = [0u16; 512];
                let mut size = (buf.len() * 2) as u32;
                let n = GetRawInputDeviceInfoW(
                    device,
                    RIDI_DEVICENAME,
                    buf.as_mut_ptr() as *mut c_void,
                    &mut size,
                );
                if n == u32::MAX || n == 0 {
                    2
                } else {
                    let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
                    let name = String::from_utf16_lossy(&buf[..len]).to_ascii_lowercase();
                    // 笔记本内置键盘一般挂在 ACPI / PS2 总线下（如 `\\?\ACPI#PNP0303#...`），
                    // 其余 HID / USB 等外接键盘统一归为外部键盘。
                    if name.contains("acpi#") || name.contains("acpi\\") || name.contains("pnp03") {
                        1
                    } else {
                        2
                    }
                }
            };
            cache.borrow_mut().insert(device as isize, code);
            code
        })
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 创建消息窗口并注册键盘原始输入，用于识别最近一次按键来自本机还是外部键盘。
    /// 见顶层 `set_keyboard_raw_input_enabled`：撤销 / 恢复键盘原始输入注册。
    ///
    /// Windows 在本进程注册键盘 Raw Input 且自有窗口位于前台时，会跳过本进程的
    /// `WH_KEYBOARD_LL` 钩子；需要在前台为自有窗口期间临时撤销该注册。
    pub(super) fn set_raw_input_enabled(enabled: bool) {
        let raw = RAW_INPUT_HWND.load(Ordering::Acquire);
        if raw == 0 {
            return;
        }
        let dev = if enabled {
            RAWINPUTDEVICE {
                usUsagePage: 0x01,
                usUsage: 0x06,
                dwFlags: RIDEV_INPUTSINK,
                hwndTarget: raw as HWND,
            }
        } else {
            RAWINPUTDEVICE {
                usUsagePage: 0x01,
                usUsage: 0x06,
                dwFlags: RIDEV_REMOVE,
                hwndTarget: ptr::null_mut(),
            }
        };
        unsafe {
            let _ = RegisterRawInputDevices(&dev, 1, std::mem::size_of::<RAWINPUTDEVICE>() as u32);
        }
    }

    unsafe fn install_raw_input(hmod: *mut c_void) -> HWND {
        unsafe {
            let class_name = wide("WanxKeymapRawInput");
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
                usUsage: 0x06,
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
                    lparam as HRAWINPUT,
                    RID_INPUT,
                    ptr::null_mut(),
                    &mut size,
                    hdr_size,
                );
                if size as usize >= std::mem::size_of::<RAWINPUT>() {
                    let mut buf = vec![0u8; size as usize];
                    let got = GetRawInputData(
                        lparam as HRAWINPUT,
                        RID_INPUT,
                        buf.as_mut_ptr() as *mut c_void,
                        &mut size,
                        hdr_size,
                    );
                    if got != u32::MAX && got as usize >= std::mem::size_of::<RAWINPUT>() {
                        let raw = &*(buf.as_ptr() as *const RAWINPUT);
                        if raw.header.dwType == RIM_TYPEKEYBOARD {
                            let wp = raw.data.keyboard.Message;
                            if wp == WM_KEYDOWN || wp == WM_SYSKEYDOWN {
                                let code = classify_keyboard(raw.header.hDevice);
                                if code != 0 {
                                    LAST_DEVICE.store(code, Ordering::Relaxed);
                                }
                            }
                        }
                    }
                }
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }

    unsafe extern "system" fn ps_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            match msg {
                WM_APP_PS_SET => {
                    if wparam != 0 {
                        // 抢注 PrintScreen 全局热键：系统会优先把该键分发给本窗口，
                        // 从根源上避免 Windows 11 截图工具响应 PrintScreen。
                        let ok = RegisterHotKey(hwnd, PS_HOTKEY_ID, 0, VK_SNAPSHOT_KEY as u32);
                        let _ = ok;
                    } else {
                        UnregisterHotKey(hwnd, PS_HOTKEY_ID);
                    }
                    0
                }
                WM_HOTKEY => {
                    if wparam as i32 == PS_HOTKEY_ID {
                        if let Ok(mut slot) = CAPTURED_KEY.lock() {
                            *slot = Some(vk_to_key(VK_SNAPSHOT_KEY));
                        }
                    }
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }

    unsafe extern "system" fn ps_keyboard_hook(
        n_code: i32,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        unsafe {
            if n_code >= HC_ACTION as i32 {
                let kb = &*(l_param as *const KBDLLHOOKSTRUCT);
                if kb.vkCode == VK_SNAPSHOT_KEY {
                    let wp = w_param as u32;
                    let is_down = wp == WM_KEYDOWN as u32 || wp == WM_SYSKEYDOWN as u32;
                    let is_up = wp == WM_KEYUP as u32 || wp == WM_SYSKEYUP as u32;
                    if PRINTSCREEN_INTERCEPT.load(Ordering::SeqCst) {
                        if is_down {
                            PRINTSCREEN_SWALLOW_UP.store(true, Ordering::SeqCst);
                            if let Ok(mut slot) = CAPTURED_KEY.lock() {
                                *slot = Some(vk_to_key(kb.vkCode));
                            }
                        } else if is_up {
                            PRINTSCREEN_SWALLOW_UP.store(false, Ordering::SeqCst);
                        }
                        return 1;
                    }
                    if PRINTSCREEN_SWALLOW_UP.load(Ordering::SeqCst) {
                        if is_up {
                            PRINTSCREEN_SWALLOW_UP.store(false, Ordering::SeqCst);
                        }
                        return 1;
                    }
                }
            }
            CallNextHookEx(ptr::null_mut(), n_code, w_param, l_param)
        }
    }

    /// 启动独立于按键映射服务的 PrintScreen 拦截线程（含热键窗口与低级钩子）。
    fn ps_loop(ready: mpsc::SyncSender<isize>) {
        unsafe {
            let hmod = GetModuleHandleW(ptr::null());
            let class_name = wide("WanxKeymapPrintScreenWindow");
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(ps_wnd_proc),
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
                let _ = ready.send(0);
                UnregisterClassW(class_name.as_ptr(), hmod);
                return;
            }
            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(ps_keyboard_hook), hmod, 0);
            let _ = ready.send(hwnd as isize);
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if !hook.is_null() {
                UnhookWindowsHookEx(hook);
            }
            DestroyWindow(hwnd);
            UnregisterClassW(class_name.as_ptr(), hmod);
        }
    }

    /// 本次检测期间是否改动过系统 PrtSc 截图设置：`Some(prev)` 表示已把
    /// `PrintScreenKeyForSnippingEnabled` 临时改为 0，`prev` 为原值（`None` 表示原先不存在）。
    static PS_SNIPPING_BACKUP: std::sync::Mutex<Option<Option<u32>>> = std::sync::Mutex::new(None);

    /// 临时关闭 / 恢复 Windows 11「使用 Print Screen 键打开屏幕截图」。
    /// 关闭时记录用户原值，检测结束后原样恢复。
    fn apply_snipping_setting(disable: bool) {
        let mut guard = PS_SNIPPING_BACKUP.lock().unwrap_or_else(|e| e.into_inner());
        let sub = wide("Control Panel\\Keyboard");
        let name = wide("PrintScreenKeyForSnippingEnabled");
        unsafe {
            let mut key: HKEY = ptr::null_mut();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                sub.as_ptr(),
                0,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                &mut key,
            ) != 0
            {
                return;
            }
            let mut changed = false;
            if disable {
                if guard.is_none() {
                    let mut data: u32 = 0;
                    let mut size = std::mem::size_of::<u32>() as u32;
                    let mut ty: REG_VALUE_TYPE = 0;
                    let q = RegQueryValueExW(
                        key,
                        name.as_ptr(),
                        ptr::null(),
                        &mut ty,
                        &mut data as *mut u32 as *mut u8,
                        &mut size,
                    );
                    let prev = if q == 0 && ty == REG_DWORD && size == 4 {
                        Some(data)
                    } else {
                        None
                    };
                    // 本来就关闭时无需改动。
                    if prev != Some(0) {
                        let zero: u32 = 0;
                        let ok = RegSetValueExW(
                            key,
                            name.as_ptr(),
                            0,
                            REG_DWORD,
                            &zero as *const u32 as *const u8,
                            std::mem::size_of::<u32>() as u32,
                        );
                        if ok == 0 {
                            *guard = Some(prev);
                            changed = true;
                        }
                    }
                }
            } else if let Some(prev) = guard.take() {
                match prev {
                    Some(v) => {
                        RegSetValueExW(
                            key,
                            name.as_ptr(),
                            0,
                            REG_DWORD,
                            &v as *const u32 as *const u8,
                            std::mem::size_of::<u32>() as u32,
                        );
                    }
                    None => {
                        RegDeleteValueW(key, name.as_ptr());
                    }
                }
                changed = true;
            }
            RegCloseKey(key);
            if changed {
                // 通知外壳设置已变更，让 explorer 立即重新读取该开关。
                let mut result: usize = 0;
                SendMessageTimeoutW(
                    HWND_BROADCAST,
                    WM_SETTINGCHANGE,
                    0,
                    sub.as_ptr() as isize,
                    SMTO_ABORTIFHUNG,
                    200,
                    &mut result,
                );
            }
        }
    }

    pub(super) fn ps_set_intercept(active: bool) {
        // Windows 11 默认开启「使用 Print Screen 键打开屏幕截图」，PrtSc 会在到达低级键盘钩子
        // 之前被系统直接拿去唤起截图工具，钩子与 RegisterHotKey 都无法抢到。检测期间临时把
        // 该用户设置关闭（结束后恢复原值），PrtSc 才回到普通按键通道被本程序捕获。
        apply_snipping_setting(active);
        let hwnd = {
            let mut guard = PS_WINDOW.lock().unwrap_or_else(|e| e.into_inner());
            if *guard == 0 {
                let (tx, rx) = mpsc::sync_channel::<isize>(1);
                let _ = std::thread::Builder::new()
                    .name("wanx-keymap-printscreen".into())
                    .spawn(move || ps_loop(tx));
                *guard = rx.recv_timeout(Duration::from_secs(2)).unwrap_or(0);
            }
            *guard
        };
        if hwnd != 0 {
            unsafe {
                PostMessageW(hwnd as HWND, WM_APP_PS_SET, if active { 1 } else { 0 }, 0);
            }
        }
    }

    fn hook_loop(ready: mpsc::SyncSender<Result<(), String>>) {
        HOOK_TID.store(unsafe { GetCurrentThreadId() }, Ordering::Release);
        unsafe {
            let hmod = GetModuleHandleW(ptr::null());
            let raw_hwnd = install_raw_input(hmod);
            RAW_INPUT_HWND.store(raw_hwnd as isize, Ordering::Release);
            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard), hmod, 0);
            if hook.is_null() {
                if !raw_hwnd.is_null() {
                    DestroyWindow(raw_hwnd);
                }
                RAW_INPUT_HWND.store(0, Ordering::Release);
                HOOK_TID.store(0, Ordering::Release);
                let _ = ready.send(Err("无法安装按键映射所需的全局键盘钩子".into()));
                return;
            }
            let _ = ready.send(Ok(()));
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            UnhookWindowsHookEx(hook);
            if !raw_hwnd.is_null() {
                DestroyWindow(raw_hwnd);
            }
            RAW_INPUT_HWND.store(0, Ordering::Release);
        }
        HOOK_TID.store(0, Ordering::Release);
    }

    fn post_quit() {
        let tid = HOOK_TID.load(Ordering::Acquire);
        if tid != 0 {
            unsafe {
                PostThreadMessageW(tid, WM_QUIT, 0, 0);
            }
        }
    }

    pub struct KeymapService {
        thread: Option<JoinHandle<()>>,
    }

    impl KeymapService {
        pub fn start(settings: KeymapSettings) -> Result<Self, String> {
            install_rules(&settings);
            crate::echo::set_hotkey_defs(settings.hotkey_defs.clone());
            crate::echo::configure(
                settings.key_echo_enabled,
                settings.key_echo_pos_x,
                settings.key_echo_pos_y,
                settings.key_echo_duration_ms,
                settings.key_echo_size_px,
                settings.key_echo_transparency,
                settings.key_echo_avoid_fullscreen,
                settings.key_echo_show_defs,
                settings.theme_dark,
                settings.theme_accent,
            );
            crate::echo::start();
            // 全局热键钩子（如 Alt+Space 启动器）会吞掉按键，注册观察者让回显也能显示这些组合键。
            wanx_hotkey::set_key_observer(|vk, down| crate::echo::handle_key(vk, down, true));
            let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);
            let thread = std::thread::Builder::new()
                .name("wanx-keymap-hook".into())
                .spawn(move || hook_loop(ready_tx))
                .map_err(|e| format!("无法启动按键映射钩子线程：{e}"))?;
            match ready_rx.recv_timeout(Duration::from_secs(3)) {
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
                    Err("按键映射钩子线程启动超时".into())
                }
            }
        }

        pub fn update(&self, settings: KeymapSettings) {
            install_rules(&settings);
            crate::echo::set_hotkey_defs(settings.hotkey_defs.clone());
            crate::echo::configure(
                settings.key_echo_enabled,
                settings.key_echo_pos_x,
                settings.key_echo_pos_y,
                settings.key_echo_duration_ms,
                settings.key_echo_size_px,
                settings.key_echo_transparency,
                settings.key_echo_avoid_fullscreen,
                settings.key_echo_show_defs,
                settings.theme_dark,
                settings.theme_accent,
            );
        }
    }

    impl Drop for KeymapService {
        fn drop(&mut self) {
            apply_snipping_setting(false);
            crate::echo::shutdown();
            post_quit();
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn read_snipping_raw() -> Option<u32> {
            unsafe {
                let sub = wide("Control Panel\\Keyboard");
                let name = wide("PrintScreenKeyForSnippingEnabled");
                let mut key: HKEY = ptr::null_mut();
                if RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    sub.as_ptr(),
                    0,
                    KEY_QUERY_VALUE,
                    &mut key,
                ) != 0
                {
                    return None;
                }
                let mut data: u32 = 0;
                let mut size = std::mem::size_of::<u32>() as u32;
                let mut ty: REG_VALUE_TYPE = 0;
                let q = RegQueryValueExW(
                    key,
                    name.as_ptr(),
                    ptr::null(),
                    &mut ty,
                    &mut data as *mut u32 as *mut u8,
                    &mut size,
                );
                RegCloseKey(key);
                if q == 0 && ty == REG_DWORD && size == 4 {
                    Some(data)
                } else {
                    None
                }
            }
        }

        #[test]
        fn snipping_setting_disabled_during_detection_and_restored() {
            let original = read_snipping_raw();
            apply_snipping_setting(true);
            let during = read_snipping_raw();
            apply_snipping_setting(false);
            let after = read_snipping_raw();
            assert_eq!(
                during,
                Some(0),
                "检测期间应写入 PrintScreenKeyForSnippingEnabled=0"
            );
            assert_eq!(after, original, "检测结束后应恢复用户原设置");
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod platform {
    use super::*;

    pub struct KeymapService;

    impl KeymapService {
        pub fn start(_settings: KeymapSettings) -> Result<Self, String> {
            Err("按键映射工具仅支持 Windows".into())
        }
        pub fn update(&self, _settings: KeymapSettings) {}
    }
}

pub use platform::KeymapService;
