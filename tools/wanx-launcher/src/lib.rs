//! WanxTools 快速启动器工具（独立 crate，启用时挂载到主进程）。
//!
//! 默认 `Alt + Space` 唤出居中无边框面板：大输入框 + 胶囊选项卡 + 结果列表。

pub mod cache;
pub mod calc;
pub mod index;
pub mod mft;
pub mod pinyin;
mod quota;
pub mod settings;
pub mod view;

pub use index::{
    BuiltinCommand, LauncherAction, LauncherItem, StartMenuApp, build_index,
    contains_ignore_ascii_case, filter_items, history_items, icon_for_render, icons_dirty_pending,
    mark_icons_dirty, quick_matches_target, search_files, start_menu_apps, take_icons_dirty,
};
pub use pinyin::{
    full_pinyin as pinyin_full, initials as pinyin_initials, matches_pinyin as pinyin_matches,
};
pub use settings::{
    CustomCommand, HISTORY_MAX, LAUNCHER_TRANSPARENCY_DEFAULT, LAUNCHER_TRANSPARENCY_MAX,
    LAUNCHER_TRANSPARENCY_MIN, LaunchHistoryEntry, LauncherSettings, LauncherTab, QuickDirItem,
    QuickLaunchItem, USAGE_MAX, UsageStat, default_placeholder,
};
pub use view::{LauncherCommand, LauncherView, file_work_pending};

pub const TOOL_ID: &str = "quick_launcher";
