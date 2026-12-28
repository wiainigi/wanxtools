//! WanxTools 健康工作工具：久坐提醒、连续使用提醒与护眼提醒。

pub mod service;
pub mod settings;

pub use service::{HealthService, preview_reminder};
pub use settings::{
    CONTINUOUS_DEFAULT_MINUTES, CONTINUOUS_MAX_MINUTES, CONTINUOUS_MIN_MINUTES,
    DEFAULT_CONTINUOUS_MESSAGE, DEFAULT_EYE_MESSAGE, DEFAULT_SEDENTARY_MESSAGE,
    EYE_DEFAULT_MINUTES, EYE_MAX_MINUTES, EYE_MIN_MINUTES, HealthSettings,
    REMINDER_AUTO_CLOSE_SECS, SEDENTARY_DEFAULT_MINUTES, SEDENTARY_MAX_MINUTES,
    SEDENTARY_MIN_MINUTES,
};

/// 工具注册表 id。
pub const TOOL_ID: &str = "health_tool";

/// 功能名称（英文名）文件夹：`data/health_work`。
pub const FEATURE_DIR: &str = "health_work";
