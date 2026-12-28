//! 鼠标特效叠加层：每屏虚拟桌面一个透明点击穿透窗口，GPU 加速绘制。
//!
//! 架构：
//! - 输入钩子（`hook`）只做轻量采集，把移动 / 按键 / OSD 事件投递到共享队列并唤醒；
//! - 叠加层线程独占窗口与 D3D11 / Direct2D / DirectComposition 资源，空闲时阻塞等待，
//!   仅在有输入或动画进行时渲染（Present 与垂直同步节流）；
//! - 所有视觉效果状态在 `scene`（纯数据、可单测），Windows 绘制在 `win` / `paint`。

#[cfg(target_os = "windows")]
mod paint;
mod scene;
#[cfg(target_os = "windows")]
mod win;

use crate::settings::MouseSettings;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// 点击按键类别（决定点击特效颜色）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickButton {
    Left,
    Middle,
    Right,
    Other,
}

/// HUD 类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsdKind {
    Brightness,
    Volume,
}

/// 光标所在显示器的物理坐标矩形与工作区。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorBox {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub work_left: i32,
    pub work_top: i32,
    pub work_right: i32,
    pub work_bottom: i32,
}

pub(crate) enum OverlayInput {
    Move {
        x: i32,
        y: i32,
    },
    ButtonDown {
        button: ClickButton,
        x: i32,
        y: i32,
    },
    Osd {
        kind: OsdKind,
        value: i32,
        muted: bool,
        monitor: MonitorBox,
    },
    /// 热键直接触发寻找鼠标（光标屏幕坐标）。
    Find {
        x: i32,
        y: i32,
    },
}

const MAX_INPUT_QUEUE: usize = 512;

/// 钩子线程、工作线程与叠加层线程共享的控制块。
pub(crate) struct OverlayShared {
    hwnd: AtomicIsize,
    input: Mutex<VecDeque<(f64, OverlayInput)>>,
    wake_pending: AtomicBool,
    pending_settings: Mutex<Option<MouseSettings>>,
    visuals_active: AtomicBool,
    paused: AtomicBool,
    stop: AtomicBool,
    /// 叠加层图形资源（交换链、D3D/D2D 设备等）当前占用估算字节；释放后为 0。
    gfx_bytes: AtomicU64,
}

impl OverlayShared {
    fn new(settings: MouseSettings) -> Self {
        let visuals = settings.visuals_active();
        Self {
            hwnd: AtomicIsize::new(0),
            input: Mutex::new(VecDeque::new()),
            wake_pending: AtomicBool::new(false),
            pending_settings: Mutex::new(Some(settings)),
            visuals_active: AtomicBool::new(visuals),
            paused: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            gfx_bytes: AtomicU64::new(0),
        }
    }

    fn wake(&self) {
        let hwnd = self.hwnd.load(Ordering::Acquire);
        if hwnd != 0 && !self.wake_pending.swap(true, Ordering::AcqRel) {
            #[cfg(target_os = "windows")]
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                    hwnd as *mut core::ffi::c_void,
                    win::WM_APP_WAKE,
                    0,
                    0,
                );
            }
        }
    }

    fn enqueue(&self, event: OverlayInput) {
        if !self.visuals_active.load(Ordering::Acquire) || self.paused.load(Ordering::Acquire) {
            return;
        }
        let now = crate::overlay::now_secs();
        let Ok(mut q) = self.input.try_lock() else {
            return;
        };
        if q.len() >= MAX_INPUT_QUEUE {
            // 队列满时丢弃最早的一条移动事件，避免高频采样阻塞点击。
            if let Some(pos) = q
                .iter()
                .position(|(_, e)| matches!(e, OverlayInput::Move { .. }))
            {
                q.remove(pos);
            } else {
                q.pop_front();
            }
        }
        q.push_back((now, event));
        drop(q);
        self.wake();
    }

    pub(crate) fn push_move(&self, x: i32, y: i32) {
        self.enqueue(OverlayInput::Move { x, y });
    }

    pub(crate) fn push_button_down(&self, button: ClickButton, x: i32, y: i32) {
        self.enqueue(OverlayInput::ButtonDown { button, x, y });
    }

    pub(crate) fn push_find(&self, x: i32, y: i32) {
        self.enqueue(OverlayInput::Find { x, y });
    }

    pub(crate) fn push_osd(&self, kind: OsdKind, value: i32, muted: bool, monitor: MonitorBox) {
        if !self.visuals_active.load(Ordering::Acquire) || self.paused.load(Ordering::Acquire) {
            return;
        }
        let Ok(mut q) = self.input.try_lock() else {
            return;
        };
        if q.len() >= MAX_INPUT_QUEUE {
            // OSD 优先级高于普通移动事件：丢弃最早的移动事件腾出位置。
            if let Some(pos) = q
                .iter()
                .position(|(_, e)| matches!(e, OverlayInput::Move { .. }))
            {
                q.remove(pos);
            } else {
                return;
            }
        }
        q.push_back((
            now_secs(),
            OverlayInput::Osd {
                kind,
                value,
                muted,
                monitor,
            },
        ));
        drop(q);
        self.wake();
    }

    pub(crate) fn update_settings(&self, settings: MouseSettings) {
        if let Ok(mut g) = self.pending_settings.lock() {
            *g = Some(settings.clone());
        }
        self.visuals_active
            .store(settings.visuals_active(), Ordering::Release);
        if !settings.visuals_active() && self.paused.load(Ordering::Acquire) {
            // 无需额外动作；保持唤醒以清空上一帧视觉。
        }
        self.wake();
    }

    pub(crate) fn set_paused(&self, paused: bool) {
        if self.paused.swap(paused, Ordering::AcqRel) != paused {
            self.wake();
        }
    }

    pub(crate) fn take_pending_settings(&self) -> Option<MouseSettings> {
        self.pending_settings.lock().ok().and_then(|mut g| g.take())
    }

    /// 取出待处理输入并追加到调用方复用缓冲（清空后填充），避免每次唤醒分配新 `Vec`。
    pub(crate) fn take_input(&self, out: &mut Vec<(f64, OverlayInput)>) {
        out.clear();
        if let Ok(mut q) = self.input.lock() {
            out.extend(q.drain(..));
        }
    }

    pub(crate) fn input_is_empty(&self) -> bool {
        self.input.lock().map(|q| q.is_empty()).unwrap_or(true)
    }

    pub(crate) fn set_hwnd(&self, hwnd: isize) {
        self.hwnd.store(hwnd, Ordering::Release);
    }

    pub(crate) fn clear_wake_pending(&self) {
        self.wake_pending.store(false, Ordering::Release);
    }

    pub(crate) fn stop_requested(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    pub(crate) fn request_stop(&self) {
        self.stop.store(true, Ordering::Release);
        self.wake();
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub(crate) fn visuals_active(&self) -> bool {
        self.visuals_active.load(Ordering::Acquire)
    }

    pub(crate) fn set_gfx_bytes(&self, bytes: u64) {
        self.gfx_bytes.store(bytes, Ordering::Release);
    }
}

/// 线程安全的叠加层句柄，供钩子、系统控制工作线程与主线程共享。
#[derive(Clone)]
pub struct OverlayHandle {
    shared: Arc<OverlayShared>,
}

impl OverlayHandle {
    pub(crate) fn shared(&self) -> &Arc<OverlayShared> {
        &self.shared
    }

    pub fn update_settings(&self, settings: MouseSettings) {
        self.shared.update_settings(settings);
    }

    pub fn set_paused(&self, paused: bool) {
        self.shared.set_paused(paused);
    }

    pub fn show_osd(&self, kind: OsdKind, value: i32, muted: bool, monitor: MonitorBox) {
        self.shared.push_osd(kind, value, muted, monitor);
    }

    /// 估算叠加层图形资源当前占用字节；空闲释放后为 0。
    pub fn memory_estimate_bytes(&self) -> u64 {
        self.shared.gfx_bytes.load(Ordering::Acquire)
    }
}

/// 叠加层线程所有者；Drop 时停止线程并 join。
pub struct OverlayEngine {
    handle: OverlayHandle,
    join: Option<JoinHandle<()>>,
}

impl OverlayEngine {
    pub fn start(settings: MouseSettings) -> Result<Self, String> {
        #[cfg(target_os = "windows")]
        {
            let shared = Arc::new(OverlayShared::new(settings));
            let handle = OverlayHandle {
                shared: shared.clone(),
            };
            let join = win::spawn(shared)?;
            Ok(Self {
                handle,
                join: Some(join),
            })
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = settings;
            Err("仅 Windows 支持鼠标叠加特效".into())
        }
    }

    pub fn handle(&self) -> OverlayHandle {
        self.handle.clone()
    }
}

impl Drop for OverlayEngine {
    fn drop(&mut self) {
        self.handle.shared.request_stop();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn now_secs() -> f64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}
