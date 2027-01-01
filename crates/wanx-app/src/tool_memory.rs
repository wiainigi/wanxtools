//! 工具箱卡片的「工具即时内存占用」估算。
//!
//! 所有工具挂载在同一主进程内，无法从系统直接取得单个工具的精确私有内存；这里按各工具
//! 当前存活的 GPUI 窗口数、后台服务常驻开销与运行时数据 / 缓存估算其占用，并随工具启停、
//! 待办对象窗口数量、贴图 / 截图会话、鼠标叠加层激活、剪贴板 / 启动器缓存等状态变化。

use gpui::App;
use std::collections::HashMap;

use crate::host::HostWindows;
use wanx_core::Config;

const MB: u64 = 1024 * 1024;
/// 单个 GPUI 顶层窗口的常驻内存估算（独立 D3D 设备、交换链、图集与渲染管线等）。
const GPUI_WINDOW_BYTES: u64 = 33 * MB;
/// 已启用工具服务的基础常驻开销（钩子 / 后台线程、隐藏消息窗口、配置快照等）。
const TOOL_BASE_BYTES: u64 = 4 * MB;

/// 计算所有已启用工具的即时内存估算（字节），键为工具 ID；未启用工具不包含在结果中。
pub(crate) fn compute_tool_memory(
    host: &HostWindows,
    cfg: &Config,
    cx: &App,
) -> HashMap<String, u64> {
    let mut out = HashMap::new();
    for meta in cfg.ordered_tools() {
        if !cfg.tool(meta.id).enabled {
            continue;
        }
        let bytes = match meta.id {
            wanx_launcher::TOOL_ID => estimate_launcher(host, cx),
            wanx_mouse::TOOL_ID => estimate_mouse(host),
            wanx_stats::TOOL_ID => estimate_stats(host),
            wanx_health::TOOL_ID => TOOL_BASE_BYTES + 128 * 1024,
            wanx_keymap::TOOL_ID => TOOL_BASE_BYTES + wanx_keymap::memory_estimate_bytes(),
            wanx_window::TOOL_ID => TOOL_BASE_BYTES + estimate_window(host),
            wanx_clipboard::TOOL_ID => TOOL_BASE_BYTES + wanx_clipboard::memory_estimate_bytes(),
            wanx_todo::TOOL_ID => estimate_todo(host),
            wanx_shot::TOOL_ID => estimate_shot(host),
            _ => TOOL_BASE_BYTES,
        };
        out.insert(meta.id.to_string(), bytes);
    }
    out
}

fn estimate_launcher(host: &HostWindows, cx: &App) -> u64 {
    let handle = host.launcher_view.lock().ok().and_then(|g| *g);
    let mut bytes = TOOL_BASE_BYTES + GPUI_WINDOW_BYTES;
    if let Some(handle) = handle {
        if let Ok(view) = handle.read(cx) {
            bytes = bytes.saturating_add(view.memory_estimate_bytes() as u64);
        }
    }
    bytes
        .saturating_add(wanx_launcher::index::memory_estimate_bytes() as u64)
        .saturating_add(wanx_launcher::pinyin::memory_estimate_bytes() as u64)
}

fn estimate_mouse(host: &HostWindows) -> u64 {
    let overlay = host
        .mouse_service
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.memory_estimate_bytes()))
        .unwrap_or(0);
    TOOL_BASE_BYTES.saturating_add(overlay)
}

fn estimate_stats(host: &HostWindows) -> u64 {
    let data = host
        .stats_service
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.memory_estimate_bytes()))
        .unwrap_or(0);
    TOOL_BASE_BYTES.saturating_add(data)
}

fn estimate_shot(host: &HostWindows) -> u64 {
    let engine = host
        .shot_service
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.memory_estimate_bytes()))
        .unwrap_or(0);
    TOOL_BASE_BYTES.saturating_add(engine)
}

fn estimate_window(host: &HostWindows) -> u64 {
    host.window_service
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.memory_estimate_bytes()))
        .unwrap_or(0)
}

fn estimate_todo(host: &HostWindows) -> u64 {
    let (capsule, popup, items, editors) = host.todo_view_counts();
    let windows = capsule as u64 + popup as u64 + items as u64 + editors as u64;
    let shared_arc = host.todo_shared.lock().ok().and_then(|g| g.clone());
    let data = shared_arc
        .and_then(|arc| arc.lock().ok().map(|s| s.memory_estimate_bytes()))
        .unwrap_or(0);
    TOOL_BASE_BYTES
        .saturating_add(windows * GPUI_WINDOW_BYTES)
        .saturating_add(data)
}
