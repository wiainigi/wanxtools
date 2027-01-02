//! WanxTools 键盘工具：按键映射（单键 / 多键组合）、按键回显与快捷键定义。

mod echo;
pub mod hotkey;
pub mod service;
pub mod settings;

pub use echo::{
    configure as configure_key_echo, foreground_app, set_hotkey_defs as set_key_echo_hotkey_defs,
    shutdown as shutdown_key_echo, start as start_key_echo,
};
pub use service::{
    KeymapService, last_keyboard_device, memory_estimate_bytes, set_capture_mode,
    set_keyboard_raw_input_enabled, set_printscreen_intercept, take_captured_key,
};
pub use settings::{
    ComboMapping, DEFS_POPUP_TRANSPARENCY_DEFAULT, DEFS_POPUP_TRANSPARENCY_MAX,
    DEFS_POPUP_TRANSPARENCY_MIN, DEFS_POPUP_TRANSPARENCY_STEP, DEVICE_ALL, DEVICE_EXTERNAL,
    DEVICE_INTERNAL, KEY_ECHO_DURATION_DEFAULT_MS, KEY_ECHO_DURATION_MAX_MS,
    KEY_ECHO_DURATION_MIN_MS, KEY_ECHO_DURATION_STEP_MS, KEY_ECHO_POS_X_DEFAULT,
    KEY_ECHO_POS_Y_DEFAULT, KEY_ECHO_SIZE_DEFAULT, KEY_ECHO_SIZE_MAX, KEY_ECHO_SIZE_MIN,
    KEY_ECHO_SIZE_STEP, KEY_ECHO_TRANSPARENCY_DEFAULT, KEY_ECHO_TRANSPARENCY_MAX,
    KEY_ECHO_TRANSPARENCY_MIN, KEY_ECHO_TRANSPARENCY_STEP, KeyEchoAlign, KeymapSettings,
    SingleMapping, build_combo, build_single, key_echo_align, key_echo_align_x,
    key_echo_x_for_align, key_to_vk, legacy_echo_pos_to_norm, normalize_device, normalize_key,
    parse_combo, vk_to_key,
};

/// 工具注册表 id。
pub const TOOL_ID: &str = "key_mapping";

/// 功能名称（英文名）文件夹：`data/key_mapping`。
pub const FEATURE_DIR: &str = "key_mapping";
