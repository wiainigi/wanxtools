//! WanxTools 剪贴板工具：记录剪贴板中的文本、图片、视频地址与目录路径，
//! 提供分组选项卡、自定义短语、搜索与快捷呼出面板。

pub mod service;
pub mod settings;
pub mod store;

pub use service::{
    ClipboardService, memory_estimate_bytes, take_open_settings_request,
    take_panel_size_request,
};
pub use settings::{
    ClipboardSettings, MAX_ITEMS_DEFAULT, MAX_ITEMS_MAX, MAX_ITEMS_MIN, PANEL_H_DEFAULT,
    PANEL_H_MAX, PANEL_H_MIN, PANEL_W_DEFAULT, PANEL_W_MAX, PANEL_W_MIN,
};
pub use store::{
    ClipGroup, ClipItem, ClipKind, add_group, add_item_copy, add_named_phrase, add_phrase,
    clear_history, data_root, delete_group, ensure_layout, export_group_txt, export_item_txt,
    history_count, load_groups, load_items, push_capture, remove_item, remove_items, rename_group,
    timestamp_now, update_phrase,
};

/// 工具注册表 id。
pub const TOOL_ID: &str = "clipboard_tool";

/// 功能名称（英文名）文件夹：`data/clipboard`。
pub const FEATURE_DIR: &str = "clipboard";

/// 默认分组 ID 与名称。
pub const DEFAULT_GROUP_ID: &str = "default";
pub const DEFAULT_GROUP_NAME: &str = "剪切板";
/// 旧版本默认分组名称：读取时自动迁移为新名称。
pub const LEGACY_DEFAULT_GROUP_NAME: &str = "默认";
