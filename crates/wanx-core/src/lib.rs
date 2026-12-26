pub mod autostart;
pub mod cache;
pub mod config;
pub mod hotkey;

pub use cache::{
    CacheMigration, ensure_cache_root_writable, migrate_cache_root, resolve_cache_root, same_path,
    sanitize_root_input, validate_cache_move,
};
pub use config::{
    Config, ConfigSaver, DEFAULT_TOOL, GeneralConfig, TOOL_REGISTRY, ThemeConfig, ThemeMode,
    ToolConfig, ToolMeta, UiState, tool_meta,
};
pub use hotkey::{
    Hotkey, MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_WIN, modifier_vks, normalize_hotkey, parse_hotkey,
};
