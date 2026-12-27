//! WanxTools 统计工具：统计鼠标（点击、滚轮、移动距离、拖拽、点击热区）、键盘按键
//! （按键次数、打字速度、按键分类、布局热力图）、前台应用使用时长，
//!
//! 数据目录（程序运行目录下）：
//! - 鼠标：`data/statistics/mouse/stats.json`
//! - 键盘：`data/statistics/keyboard/stats.json`
//! - 应用：`data/statistics/apps/stats.json`
//!
//! 钩子线程只做原子计数，后台工作线程定时汇入内存快照并落盘，
//! 设置界面通过共享快照读取实时数据。

pub mod apps;
pub mod chart;
pub mod data;
mod hook;
pub mod keys;
pub mod settings;

pub use apps::{
    AppDay, AppReport, AppReportKind, AppStats, app_report, apps_file, load_apps, save_apps,
};
pub use chart::{
    ChartRange, MouseDayPoint, axis_scale, format_axis_value, mouse_series, x_label_indices,
};
pub use data::{
    HEAT_CELLS, HEAT_COLS, HEAT_ROWS, KeyboardDay, KeyboardStats, MouseCounts, MouseStats,
    StatsSnapshot, data_root, keyboard_file, load_keyboard, load_mouse, load_snapshot, mouse_file,
    save_keyboard, save_mouse,
};
pub use hook::StatsService;
pub use keys::{KEYBOARD_LAYOUT, KeyCap, KeyCategory, key_category, key_label};
pub use settings::StatsSettings;

/// 工具注册表 id。
pub const TOOL_ID: &str = "stats_tool";

/// 功能名称（英文名）文件夹：`data/statistics`。
pub const FEATURE_DIR: &str = "statistics";
/// 统计对象类别（英文名）：鼠标。
pub const MOUSE_DIR: &str = "mouse";
/// 统计对象类别（英文名）：键盘。
pub const KEYBOARD_DIR: &str = "keyboard";

/// 实时快照是否有新计数；主循环轮询后据此通知设置界面重绘。
pub fn changed_pending() -> bool {
    hook::changed_pending()
}

/// 取走「快照已更新」标记。
pub fn take_changed() -> bool {
    hook::take_changed()
}
