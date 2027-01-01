//! 窗口工具：窗口排布（拖动窗口到屏幕顶部选择布局）与窗口辅助
//! （任意拖动 / 任意缩放 / 窗口扩展菜单）。
//!
//! 模块划分：
//! - [`settings`]：触发快捷键解析、九套窗口布局定义与工具配置序列化；
//! - [`geometry`]：布局示意条命中、九宫格缩放与窗口定位等纯计算；
//! - `service`：Windows 下的低层鼠标钩子与自绘覆盖层（排布条、扩展菜单、聚焦遮罩）。

pub mod geometry;
mod service;
pub mod settings;

pub use service::WindowService;
pub use settings::{
    ARRANGE_HOTKEY_DEFAULT, ASSIST_HOTKEY_DEFAULT, LayoutKind, Trigger, WindowSettings,
    parse_trigger, trigger_display, trigger_from_keys, trigger_label,
};

/// 工具注册表 id。
pub const TOOL_ID: &str = "window_tool";

/// 功能名称（英文名）文件夹：`data/window_tool`。
pub const FEATURE_DIR: &str = "window_tool";
