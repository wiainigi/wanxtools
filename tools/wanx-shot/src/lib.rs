//! WanxTools 截图工具：屏幕截图、标注编辑、长截图、钉图（含系统 OCR 文字层）、GIF / 视频录制与二维码识别。
//!
//! 运行模型：主进程挂载 [`ShotService`] 后启动独立线程，负责覆盖层窗口（选区、放大镜、工具栏、
//! 弹窗）、钉图窗口、录制工具栏以及录制控制；主进程通过全局快捷键触发。

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

mod annot;
mod gdi;
mod ocr;
mod settings;
mod stitch;
pub mod translate;

#[cfg(target_os = "windows")]
mod audio;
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

/// 主进程 → 截图线程消息。
pub(crate) const WM_APP_TRIGGER: u32 = 0x8000 + 0x310;
pub(crate) const WM_APP_STOP_REC: u32 = 0x8000 + 0x311;
pub(crate) const WM_APP_SHUTDOWN: u32 = 0x8000 + 0x312;
pub(crate) const WM_APP_SETTINGS: u32 = 0x8000 + 0x313;
pub(crate) const WM_APP_FOLDER_DONE: u32 = 0x8000 + 0x314;
pub(crate) const WM_APP_PIN_FOLDER_DONE: u32 = 0x8000 + 0x315;

/// 截图引擎控制器窗口句柄（供全局快捷键钩子线程低延迟直接投递触发消息）。
static FAST_CTRL: AtomicIsize = AtomicIsize::new(0);

pub(crate) fn set_fast_ctrl(hwnd: isize) {
    FAST_CTRL.store(hwnd, Ordering::Release);
}

/// 供全局键盘钩子回调直接调用：绕过主循环轮询，立即通知截图线程开始截图。
pub fn trigger_fast() {
    trigger_fast_mode(false);
}

/// 供全局键盘钩子回调直接调用：进入截图翻译模式。
pub fn trigger_fast_translate() {
    trigger_fast_mode(true);
}

fn trigger_fast_mode(translate: bool) {
    #[cfg(target_os = "windows")]
    {
        let hwnd = FAST_CTRL.load(Ordering::Acquire);
        if hwnd != 0 {
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                    hwnd as *mut core::ffi::c_void,
                    WM_APP_TRIGGER,
                    translate as usize,
                    0,
                );
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = translate;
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
    /// 截图线程控制器窗口句柄。
    pub ctrl_hwnd: AtomicIsize,
    /// 是否正在录制 GIF / 视频（供托盘单击停止录制判断）。
    pub recording: AtomicBool,
    pub persist: Mutex<Option<PersistHook>>,
}

impl Shared {
    pub fn settings(&self) -> ShotSettings {
        self.settings.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn accent(&self) -> u32 {
        self.accent.load(Ordering::Relaxed)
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
    /// - `persist`：配置变化（如 Shift 切换颜色模式）时回调，用于写回 config.json。
    #[cfg(target_os = "windows")]
    pub fn start(
        settings: ShotSettings,
        accent: u32,
        persist: PersistHook,
    ) -> Result<Self, String> {
        let mut settings = settings;
        settings.clamp();
        let shared = Arc::new(Shared {
            settings: Mutex::new(settings),
            accent: AtomicU32::new(accent & 0x00ff_ffff),
            ctrl_hwnd: AtomicIsize::new(0),
            recording: AtomicBool::new(false),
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
        _persist: PersistHook,
    ) -> Result<Self, String> {
        Ok(Self { _marker: () })
    }

    /// 触发一次截图（全局快捷键命中时调用；正在截图或录制时忽略）。
    #[cfg(target_os = "windows")]
    pub fn trigger(&self) {
        self.trigger_mode(false);
    }

    /// 触发一次截图翻译（进入截图界面，工具栏仅保留 保存 / 取消 / 确定）。
    #[cfg(target_os = "windows")]
    pub fn trigger_translate(&self) {
        self.trigger_mode(true);
    }

    #[cfg(target_os = "windows")]
    fn trigger_mode(&self, translate: bool) {
        let hwnd = self.shared.ctrl_hwnd.load(Ordering::Acquire);
        if hwnd != 0 {
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                    hwnd as *mut core::ffi::c_void,
                    WM_APP_TRIGGER,
                    translate as usize,
                    0,
                );
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    pub fn trigger_translate(&self) {}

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

    /// 配置变化：更新截图开关 / 录制默认值 / 颜色模式 / 主题色。
    #[cfg(target_os = "windows")]
    pub fn update(&self, settings: ShotSettings, accent: Option<u32>) {
        let mut settings = settings;
        settings.clamp();
        if let Ok(mut g) = self.shared.settings.lock() {
            *g = settings;
        }
        if let Some(a) = accent {
            self.shared.accent.store(a & 0x00ff_ffff, Ordering::Relaxed);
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
    pub fn update(&self, _settings: ShotSettings, _accent: Option<u32>) {}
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
