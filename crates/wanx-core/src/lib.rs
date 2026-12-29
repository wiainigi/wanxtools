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

/// 剪贴板历史采集的临时抑制窗口（毫秒时间戳）。工具内部为读取选中项而临时改写剪贴板时，
/// 通过 [`suppress_clipboard_capture`] 让剪贴板历史跳过这些中间变化，避免污染用户历史。
static CLIPBOARD_CAPTURE_SUPPRESS_UNTIL_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 在接下来 `ms` 毫秒内暂停剪贴板历史采集（仅抑制新变化，不影响已有历史）。
pub fn suppress_clipboard_capture(ms: u64) {
    let until = now_epoch_ms().saturating_add(ms);
    let _ =
        CLIPBOARD_CAPTURE_SUPPRESS_UNTIL_MS.fetch_max(until, std::sync::atomic::Ordering::AcqRel);
}

/// 当前是否处于剪贴板历史采集抑制窗口内。
pub fn clipboard_capture_suppressed() -> bool {
    now_epoch_ms() < CLIPBOARD_CAPTURE_SUPPRESS_UNTIL_MS.load(std::sync::atomic::Ordering::Acquire)
}
