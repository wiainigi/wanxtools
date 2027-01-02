//! WanxTools 截图工具：屏幕截图、标注编辑、长截图、钉图（含系统 OCR 文字层）、GIF / 视频录制与二维码识别。
//!
//! 运行模型：主进程挂载 [`ShotService`] 后启动独立线程，负责覆盖层窗口（选区、放大镜、工具栏、
//! 弹窗）、钉图窗口、录制工具栏以及录制控制；主进程通过全局快捷键触发。

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

mod annot;
mod chotu;
pub mod dict;
pub mod g2p;
mod g2p_table;
pub mod lvdou;
mod gdi;
mod ocr;
mod settings;
mod stitch;
mod theme;
pub mod translate;
pub mod tts;

#[cfg(target_os = "windows")]
mod audio;
#[cfg(target_os = "windows")]
mod clipboard_fallback;
#[cfg(target_os = "windows")]
mod explorer;
#[cfg(target_os = "windows")]
mod overlay;
#[cfg(target_os = "windows")]
mod picker;
#[cfg(target_os = "windows")]
mod qr;
#[cfg(target_os = "windows")]
mod record;

pub use settings::{
    ColorMode, DrawStyle, LineStyle, PRESET_COLORS, Quality, SaveFormat, ShotSettings,
};

/// 工具注册表中的工具 ID。
pub const TOOL_ID: &str = "screenshot_tool";
/// 截图翻译快捷键路由项（隐藏的独立快捷键配置，设置页在截图工具内展示）。
pub const TRANSLATE_TOOL_ID: &str = "screenshot_translate";
/// 快速贴图快捷键路由项：框选后直接贴图，跳过工具栏编辑。
pub const QUICK_PIN_TOOL_ID: &str = "screenshot_quick_pin";
/// 文件贴图快捷键路由项：把资源管理器中选中的图片文件直接贴到屏幕上。
pub const FILE_PIN_TOOL_ID: &str = "screenshot_file_pin";
/// 上一个贴图快捷键路由项：再次贴出贴图历史中的最后一张图片。
pub const LAST_PIN_TOOL_ID: &str = "screenshot_last_pin";
/// 屏幕标注快捷键路由项（设置页在屏幕工具内展示）。
pub const ANNOTATION_TOOL_ID: &str = "screen_annotation";
/// 翻译工具快捷键路由项（独立工具，Alt+A 呼出面板）。
pub const TRANSLATE_PANEL_TOOL_ID: &str = "translate_tool";

/// 主进程 → 截图线程消息。
pub(crate) const WM_APP_TRIGGER: u32 = 0x8000 + 0x310;
pub(crate) const WM_APP_STOP_REC: u32 = 0x8000 + 0x311;
pub(crate) const WM_APP_SHUTDOWN: u32 = 0x8000 + 0x312;
pub(crate) const WM_APP_SETTINGS: u32 = 0x8000 + 0x313;
pub(crate) const WM_APP_FOLDER_DONE: u32 = 0x8000 + 0x314;
pub(crate) const WM_APP_PIN_FOLDER_DONE: u32 = 0x8000 + 0x315;
/// 文件贴图触发：从资源管理器当前选中项中查找图片文件并贴图。
pub(crate) const WM_APP_PIN_FILE: u32 = 0x8000 + 0x316;
/// 上一个贴图触发：贴出贴图历史中的最后一张图片。
pub(crate) const WM_APP_PIN_LAST: u32 = 0x8000 + 0x317;
/// 翻译面板后台模型推理完成：`wparam` = 面板窗口句柄，`lparam` = `Box<(u64, Result<Vec<String>, String>)>`。
pub(crate) const WM_APP_TRANSLATE_DONE: u32 = 0x8000 + 0x326;
/// 屏幕标注文字编辑提交：wp = 13 提交 / 27 取消。
pub(crate) const WM_APP_ANNOT_TEXT_COMMIT: u32 = 0x8000 + 0x327;
/// 屏幕标注保存对话框结束。
pub(crate) const WM_APP_ANNOT_SAVE_DONE: u32 = 0x8000 + 0x328;
/// 翻译面板输入框按 Esc 请求关闭面板：`wparam` = 面板窗口句柄。
pub(crate) const WM_APP_TRANSLATE_CLOSE: u32 = 0x8000 + 0x329;

/// 截图引擎控制器窗口句柄（供全局快捷键钩子线程低延迟直接投递触发消息）。
static FAST_CTRL: AtomicIsize = AtomicIsize::new(0);

pub(crate) fn set_fast_ctrl(hwnd: isize) {
    FAST_CTRL.store(hwnd, Ordering::Release);
}

/// 供全局键盘钩子回调直接调用：绕过主循环轮询，立即通知截图线程开始截图。
pub fn trigger_fast() {
    post_ctrl(WM_APP_TRIGGER, 0);
}

/// 供全局键盘钩子回调直接调用：进入截图翻译模式。
pub fn trigger_fast_translate() {
    post_ctrl(WM_APP_TRIGGER, 1);
}

/// 供全局键盘钩子回调直接调用：进入快速贴图模式（框选后直接贴图，跳过工具栏）。
pub fn trigger_fast_quick_pin() {
    post_ctrl(WM_APP_TRIGGER, 2);
}

/// 供全局键盘钩子回调直接调用：把资源管理器中选中的图片文件直接贴图。
pub fn trigger_fast_file_pin() {
    post_ctrl(WM_APP_PIN_FILE, 0);
}

/// 供全局键盘钩子回调直接调用：贴出贴图历史中的最后一张图片。
pub fn trigger_fast_last_pin() {
    post_ctrl(WM_APP_PIN_LAST, 0);
}

/// 供全局键盘钩子回调直接调用：切换屏幕标注工具栏。
pub fn trigger_fast_annotation() {
    post_ctrl(WM_APP_TRIGGER, 3);
}

/// 供全局键盘钩子回调直接调用：呼出 / 隐藏翻译工具面板。
pub fn trigger_fast_translate_panel() {
    post_ctrl(WM_APP_TRIGGER, 4);
}

fn post_ctrl(msg: u32, wp: usize) {
    #[cfg(target_os = "windows")]
    {
        let hwnd = FAST_CTRL.load(Ordering::Acquire);
        if hwnd != 0 {
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                    hwnd as *mut core::ffi::c_void,
                    msg,
                    wp,
                    0,
                );
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = (msg, wp);
}

/// 诊断日志：debug 构建输出到 stderr；若设置环境变量 `WANX_SHOT_LOG=<文件路径>` 则同时追加到文件（各构建通用）。
pub(crate) fn engine_log(msg: impl AsRef<str>) {
    let msg = msg.as_ref();
    #[cfg(debug_assertions)]
    eprintln!("[WanxShot] {msg}");
    use std::io::Write;
    use std::sync::OnceLock;
    static LOG_PATH: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();
    if let Some(path) = LOG_PATH.get_or_init(|| {
        std::env::var_os("WANX_SHOT_LOG")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
    }) {
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(f, "{msg}");
        }
    }
}

pub type PersistHook = Box<dyn Fn(ShotSettings) + Send + Sync>;

/// 截图服务与后台线程共享的可变状态。
pub(crate) struct Shared {
    pub settings: Mutex<ShotSettings>,
    /// 主题强调色（0xRRGGBB）。
    pub accent: AtomicU32,
    /// 当前是否为深色主题（false 表示浅色主题），用于标注工具栏与翻译面板配色。
    pub theme_dark: AtomicBool,
    /// 截图线程控制器窗口句柄。
    pub ctrl_hwnd: AtomicIsize,
    /// 是否正在录制 GIF / 视频（供托盘单击停止录制判断）。
    pub recording: AtomicBool,
    /// 截图引擎当前常驻内存估算（字节，由引擎线程在状态变化后更新）。
    pub mem_bytes: AtomicU64,
    pub persist: Mutex<Option<PersistHook>>,
}

impl Shared {
    pub fn settings(&self) -> ShotSettings {
        self.settings.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn accent(&self) -> u32 {
        self.accent.load(Ordering::Relaxed)
    }

    pub fn theme_dark(&self) -> bool {
        self.theme_dark.load(Ordering::Relaxed)
    }

    /// 当前主题色板（深色 / 浅色 + 强调色）。
    pub fn palette(&self) -> theme::ShotPalette {
        theme::ShotPalette::for_dark(self.theme_dark())
    }

    pub fn recording(&self) -> bool {
        self.recording.load(Ordering::Acquire)
    }

    pub fn set_recording(&self, on: bool) {
        self.recording.store(on, Ordering::Release);
    }

    /// 保存新的配置（如放大镜颜色模式），并通知主进程持久化。
    pub fn update_settings(&self, next: ShotSettings) {
        let mut next = next;
        next.clamp();
        if let Ok(mut g) = self.settings.lock() {
            *g = next.clone();
        }
        if let Ok(g) = self.persist.lock() {
            if let Some(hook) = g.as_ref() {
                hook(next);
            }
        }
    }
}

/// 截图工具后台服务句柄（由主进程持有）。
pub struct ShotService {
    #[cfg(target_os = "windows")]
    pub(crate) shared: Arc<Shared>,
    #[cfg(target_os = "windows")]
    join: Option<std::thread::JoinHandle<()>>,
    #[cfg(not(target_os = "windows"))]
    _marker: (),
}

impl ShotService {
    /// 启动截图服务线程。
    ///
    /// - `settings`：初始配置；
    /// - `accent`：当前主题强调色（0xRRGGBB）；
    /// - `dark`：当前是否为深色主题（false 为浅色）；
    /// - `persist`：配置变化（如 Shift 切换颜色模式）时回调，用于写回 config.json。
    #[cfg(target_os = "windows")]
    pub fn start(
        settings: ShotSettings,
        accent: u32,
        dark: bool,
        persist: PersistHook,
    ) -> Result<Self, String> {
        let mut settings = settings;
        settings.clamp();
        let shared = Arc::new(Shared {
            settings: Mutex::new(settings),
            accent: AtomicU32::new(accent & 0x00ff_ffff),
            theme_dark: AtomicBool::new(dark),
            ctrl_hwnd: AtomicIsize::new(0),
            recording: AtomicBool::new(false),
            mem_bytes: AtomicU64::new(0),
            persist: Mutex::new(Some(persist)),
        });
        let join = overlay::spawn_engine(shared.clone())?;
        Ok(Self {
            shared,
            join: Some(join),
        })
    }

    #[cfg(not(target_os = "windows"))]
    pub fn start(
        _settings: ShotSettings,
        _accent: u32,
        _dark: bool,
        _persist: PersistHook,
    ) -> Result<Self, String> {
        Ok(Self { _marker: () })
    }

    /// 估算截图工具当前常驻内存（截图会话缓冲、贴图、录制缓冲与已加载的翻译模型等），
    /// 供工具箱显示。
    pub fn memory_estimate_bytes(&self) -> u64 {
        #[cfg(target_os = "windows")]
        {
            self.shared.mem_bytes.load(Ordering::Acquire) + translate::memory_estimate_bytes()
        }
        #[cfg(not(target_os = "windows"))]
        {
            0
        }
    }

    /// 触发一次截图（全局快捷键命中时调用；正在截图或录制时忽略）。
    #[cfg(target_os = "windows")]
    pub fn trigger(&self) {
        self.trigger_mode(0, WM_APP_TRIGGER);
    }

    /// 触发一次截图翻译（进入截图界面，工具栏仅保留 保存 / 取消 / 确定）。
    #[cfg(target_os = "windows")]
    pub fn trigger_translate(&self) {
        self.trigger_mode(1, WM_APP_TRIGGER);
    }

    /// 触发快速贴图：框选后直接贴图，跳过工具栏标注步骤。
    #[cfg(target_os = "windows")]
    pub fn trigger_quick_pin(&self) {
        self.trigger_mode(2, WM_APP_TRIGGER);
    }

    /// 触发文件贴图：把资源管理器中选中的图片文件直接贴到屏幕上。
    #[cfg(target_os = "windows")]
    pub fn trigger_file_pin(&self) {
        self.trigger_mode(0, WM_APP_PIN_FILE);
    }

    /// 触发上一个贴图：把贴图历史中的最后一张图片再次贴到屏幕上。
    #[cfg(target_os = "windows")]
    pub fn trigger_last_pin(&self) {
        self.trigger_mode(0, WM_APP_PIN_LAST);
    }

    #[cfg(target_os = "windows")]
    fn trigger_mode(&self, wp: usize, msg: u32) {
        let hwnd = self.shared.ctrl_hwnd.load(Ordering::Acquire);
        if hwnd != 0 {
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                    hwnd as *mut core::ffi::c_void,
                    msg,
                    wp,
                    0,
                );
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    pub fn trigger_translate(&self) {}

    #[cfg(not(target_os = "windows"))]
    pub fn trigger_quick_pin(&self) {}

    #[cfg(not(target_os = "windows"))]
    pub fn trigger_file_pin(&self) {}

    #[cfg(not(target_os = "windows"))]
    pub fn trigger_last_pin(&self) {}

    /// 全局快捷键切换屏幕标注；未挂载时忽略。
    #[cfg(target_os = "windows")]
    pub fn trigger_annotation(&self) {
        self.trigger_mode(3, WM_APP_TRIGGER);
    }

    /// 全局快捷键呼出翻译工具面板；未挂载时忽略。
    #[cfg(target_os = "windows")]
    pub fn trigger_translate_panel(&self) {
        self.trigger_mode(4, WM_APP_TRIGGER);
    }

    #[cfg(not(target_os = "windows"))]
    pub fn trigger_annotation(&self) {}

    #[cfg(not(target_os = "windows"))]
    pub fn trigger_translate_panel(&self) {}

    /// 托盘单击：若正在录制（且工具栏隐藏时）则停止录制，返回是否已处理。
    #[cfg(target_os = "windows")]
    pub fn stop_recording_from_tray(&self) -> bool {
        if !self.shared.recording() {
            return false;
        }
        let hwnd = self.shared.ctrl_hwnd.load(Ordering::Acquire);
        if hwnd != 0 {
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                    hwnd as *mut core::ffi::c_void,
                    WM_APP_STOP_REC,
                    0,
                    0,
                );
            }
        }
        true
    }

    #[cfg(not(target_os = "windows"))]
    pub fn stop_recording_from_tray(&self) -> bool {
        false
    }

    /// 配置变化：更新截图开关 / 录制默认值 / 颜色模式 / 主题色与深浅主题。
    #[cfg(target_os = "windows")]
    pub fn update(&self, settings: ShotSettings, accent: Option<u32>, dark: Option<bool>) {
        let mut settings = settings;
        settings.clamp();
        if let Ok(mut g) = self.shared.settings.lock() {
            *g = settings;
        }
        if let Some(a) = accent {
            self.shared.accent.store(a & 0x00ff_ffff, Ordering::Relaxed);
        }
        if let Some(d) = dark {
            self.shared.theme_dark.store(d, Ordering::Relaxed);
        }
        let hwnd = self.shared.ctrl_hwnd.load(Ordering::Acquire);
        if hwnd != 0 {
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                    hwnd as *mut core::ffi::c_void,
                    WM_APP_SETTINGS,
                    0,
                    0,
                );
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    pub fn update(&self, _settings: ShotSettings, _accent: Option<u32>, _dark: Option<bool>) {}
}

impl Drop for ShotService {
    fn drop(&mut self) {
        #[cfg(target_os = "windows")]
        {
            let hwnd = self.shared.ctrl_hwnd.load(Ordering::Acquire);
            if hwnd != 0 {
                unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                        hwnd as *mut core::ffi::c_void,
                        WM_APP_SHUTDOWN,
                        0,
                        0,
                    );
                }
            }
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }
}
