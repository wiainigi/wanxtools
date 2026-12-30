//! WanxTools 鼠标工具（独立 crate，启用时挂载到主进程）。
//!
//! 手势与视觉：
//! - 屏幕顶部 / 底部边缘滚轮调节亮度 / 音量（默认 1% 微调，按住 Ctrl 为快速档），
//!   音量触底静音、静音后上滚从 0 开始；
//! - 全屏应用自动暂停，调节时在对应屏幕边缘显示 HUD；
//! - GPU 加速透明叠加层：点击 / 轨迹特效、荧光笔、寻找鼠标（摇动触发、点击立即扩散消失）。
//!
//! 手势识别与事件采集在低层鼠标钩子中完成（仅做轻量判定与入队），
//! WMI / Core Audio 调用在独立工作线程执行，D3D11 + Direct2D 渲染在独立叠加层线程执行。

pub mod gesture;
mod hook;
mod overlay;
pub mod settings;
mod system;

pub use gesture::{
    EDGE_BAND_PX, EdgeAction, FLAG_BOTTOM_VOLUME, FLAG_TOP_BRIGHTNESS, ScreenRect, WHEEL_DELTA,
    accumulate_steps, edge_action,
};
pub use hook::MouseService;
pub use overlay::{ClickButton, MonitorBox, OsdKind, OverlayEngine, OverlayHandle};
pub use settings::{
    BRIGHTNESS_STEP, CLICK_PARTICLES_MAX, CLICK_PARTICLES_MIN, CLICK_PARTICLES_STEP,
    CLICK_RADIUS_MAX, CLICK_RADIUS_MIN, CLICK_RADIUS_STEP, ClickEffectStyle, FAST_STEP_MAX,
    FAST_STEP_MIN, FIND_EXPAND_RADIUS_MAX, FIND_EXPAND_RADIUS_MIN, FIND_EXPAND_RADIUS_STEP,
    FIND_FOCUS_RADIUS_MAX, FIND_FOCUS_RADIUS_MIN, FIND_FOCUS_RADIUS_STEP,
    FIND_HOTKEY_WINDOW_DEFAULT_MS, FIND_HOTKEY_WINDOW_MAX_MS, FIND_HOTKEY_WINDOW_MIN_MS,
    FIND_HOTKEY_WINDOW_STEP_MS, FIND_RING_ALPHA_STEP, FIND_SHAKE_DISTANCE_MAX,
    FIND_SHAKE_DISTANCE_MIN, FIND_SHAKE_DISTANCE_STEP, HIGHLIGHTER_ALPHA_MAX,
    HIGHLIGHTER_ALPHA_MIN, HIGHLIGHTER_ALPHA_STEP, HIGHLIGHTER_RADIUS_MAX, HIGHLIGHTER_RADIUS_MIN,
    HIGHLIGHTER_RADIUS_STEP, MouseSettings, TRAIL_LIFETIME_MAX_MS, TRAIL_LIFETIME_MIN_MS,
    TrailStyle, VOLUME_STEP, normalize_hex,
};

/// 工具注册表 id。
pub const TOOL_ID: &str = "mouse_tool";

/// 音量记忆值变化回调：参数为最新的记忆音量百分比（0–100）。
/// 工作线程在开启音量记忆或滚轮调节音量后触发，宿主据此写回配置文件。
pub type VolumeMemoryPersist = Box<dyn Fn(i32) + Send + Sync>;
