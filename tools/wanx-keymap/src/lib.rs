//! WanxTools 键盘工具：按键映射（单键 / 多键组合）与按键回显。

mod echo;
pub mod service;
pub mod settings;

pub use echo::{
    configure as configure_key_echo, shutdown as shutdown_key_echo, start as start_key_echo,
};
pub use service::{
    KeymapService, last_keyboard_device, memory_estimate_bytes, set_capture_mode,
    set_keyboard_raw_input_enabled, set_printscreen_intercept, take_captured_key,
};
pub use settings::{
    ComboMapping, DEVICE_ALL, DEVICE_EXTERNAL, DEVICE_INTERNAL, KeymapSettings,
    KEY_ECHO_DURATION_DEFAULT_MS, KEY_ECHO_DURATION_MAX_MS, KEY_ECHO_DURATION_MIN_MS,
    KEY_ECHO_DURATION_STEP_MS, KEY_ECHO_POSITIONS, KEY_ECHO_SIZE_DEFAULT, KEY_ECHO_SIZE_MAX,
    KEY_ECHO_SIZE_MIN, KEY_ECHO_SIZE_STEP, KEY_ECHO_TRANSPARENCY_DEFAULT,
    KEY_ECHO_TRANSPARENCY_MAX, KEY_ECHO_TRANSPARENCY_MIN, KEY_ECHO_TRANSPARENCY_STEP,
    SingleMapping, build_combo, build_single, key_to_vk,
    normalize_device, normalize_key, parse_combo, vk_to_key,
};

/// 工具注册表 id。
pub const TOOL_ID: &str = "key_mapping";

/// 功能名称（英文名）文件夹：`data/key_mapping`。
pub const FEATURE_DIR: &str = "key_mapping";
