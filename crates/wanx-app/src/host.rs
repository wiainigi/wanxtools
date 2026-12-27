//! 主进程窗口句柄登记、工具挂载/销毁与事件路由。

use crate::settings_view::SettingsView;
use gpui::{
    App, AppContext, Bounds, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind,
    WindowOptions, px,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use wanx_launcher::{
    LaunchHistoryEntry, LauncherCommand, LauncherSettings, LauncherView, QuickLaunchItem,
};
use wanx_clipboard::{ClipboardService, ClipboardSettings};
use wanx_health::{HealthService, HealthSettings};
use wanx_keymap::{KeymapService, KeymapSettings};
use wanx_mouse::MouseSettings;
use wanx_shot::{ShotService, ShotSettings};
use wanx_stats::{StatsService, StatsSettings, StatsSnapshot};
use wanx_ui::{Palette, win32};

pub const SETTINGS_WIDTH: f32 = 1040.0;
pub const SETTINGS_HEIGHT: f32 = 680.0;
/// 快速启动器占显示器工作区的比例：宽 1/2、高 3/5。
pub const LAUNCHER_WIDTH_RATIO: f32 = 0.5;
pub const LAUNCHER_HEIGHT_RATIO: f32 = 0.6;

#[derive(Clone, Default)]
pub struct HostWindows {
    pub settings_view: Arc<Mutex<Option<WindowHandle<SettingsView>>>>,
    pub launcher_view: Arc<Mutex<Option<WindowHandle<LauncherView>>>>,
    pub settings_hwnd: Arc<Mutex<Option<isize>>>,
    pub launcher_hwnd: Arc<Mutex<Option<isize>>>,
    pub launcher_opacity: Arc<Mutex<f32>>,
    /// 工具刚挂载完成时立即显示（避免 mount 异步创建窗口与 show 的竞态）。
    pub pending_show: Arc<AtomicBool>,
    /// 快速启动器当前是否处于显示状态（配合窗口 IsWindowVisible 判断切换显隐）。
    pub launcher_shown: Arc<AtomicBool>,
    /// 仅在状态变更后请求一次兜底帧唤醒，避免空闲时持续重绘。
    repaint_dirty: Arc<AtomicBool>,
    /// 已挂载的鼠标工具服务；None 表示未启用或挂载失败。
    pub mouse_service: Arc<Mutex<Option<wanx_mouse::MouseService>>>,
    /// 已挂载的统计工具服务；None 表示未启用或挂载失败。
    pub stats_service: Arc<Mutex<Option<StatsService>>>,
    /// 已挂载的截图工具服务；None 表示未启用或挂载失败。
    pub shot_service: Arc<Mutex<Option<ShotService>>>,
    /// 已挂载的健康工作服务；None 表示未启用或挂载失败。
    pub health_service: Arc<Mutex<Option<HealthService>>>,
    /// 已挂载的按键映射服务；None 表示未启用或挂载失败。
    pub keymap_service: Arc<Mutex<Option<KeymapService>>>,
    /// 已挂载的剪贴板服务；None 表示未启用或挂载失败。
    pub clipboard_service: Arc<Mutex<Option<ClipboardService>>>,
}

impl HostWindows {
    pub fn set_settings(&self, view: WindowHandle<SettingsView>, hwnd: Option<isize>) {
        if let Ok(mut g) = self.settings_view.lock() {
            *g = Some(view);
        }
        if let Ok(mut g) = self.settings_hwnd.lock() {
            *g = hwnd;
        }
    }

    pub fn set_launcher(&self, view: WindowHandle<LauncherView>, hwnd: Option<isize>) {
        if let Ok(mut g) = self.launcher_view.lock() {
            *g = Some(view);
        }
        if let Ok(mut g) = self.launcher_hwnd.lock() {
            *g = hwnd;
        }
    }

    pub fn launcher_mounted(&self) -> bool {
        self.launcher_view
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|_| true))
            .unwrap_or(false)
    }

    pub(crate) fn settings_hwnd(&self) -> Option<isize> {
        self.settings_hwnd.lock().ok().and_then(|g| *g)
    }

    pub(crate) fn launcher_hwnd(&self) -> Option<isize> {
        self.launcher_hwnd.lock().ok().and_then(|g| *g)
    }

    /// 标记存在未完成的 UI 变更，供定时兜底重绘检查。
    pub fn mark_repaint(&self) {
        self.repaint_dirty.store(true, Ordering::Release);
    }

    /// 是否存在待处理的兜底重绘标记（不改变状态）。
    pub fn repaint_pending(&self) -> bool {
        self.repaint_dirty.load(Ordering::Acquire)
    }
}

#[derive(Clone)]
pub enum HostEvent {
    Hotkey {
        tool_id: String,
    },
    ClickOutside,
    Launcher(LauncherCommand),
    /// 仅主题/色板变化：不重建任何工具索引。
    UpdateAppearance {
        palette: Palette,
        opacity: f32,
    },
    /// 仅启动器不透明度变化：直接修改窗口分层属性。
    SetOpacity(f32),
    /// 启动器工具配置变化；reindex 为 true 时刷新应用索引并重建基础条目。
    SyncLauncher {
        settings: LauncherSettings,
        palette: Palette,
        reindex: bool,
    },
    /// 托盘左键双击：显示并激活主设置窗口。
    TrayShowMain,
    /// 托盘左键单击：若截图工具正在录制则停止录制（不显示主窗口）。
    TrayClick,
    /// 托盘右键菜单「退出」：落盘配置、清理托盘后退出进程。
    TrayQuit,
    /// 托盘图标显隐设置变化。
    SetTrayVisible(bool),
    /// 鼠标工具配置变化：运行时更新已挂载的滚轮手势开关。
    SyncMouse {
        settings: MouseSettings,
    },
    /// 统计工具配置变化：运行时更新已挂载的鼠标 / 键盘统计开关。
    SyncStats {
        settings: StatsSettings,
    },
    /// 截图工具配置变化：更新已挂载服务的开关、颜色模式、录制默认值与主题色。
    SyncShot {
        settings: ShotSettings,
        accent: Option<u32>,
    },
    /// 截图覆盖层内切换颜色模式（Shift）后请求主程序写盘。
    PersistShot {
        settings: ShotSettings,
    },
    /// 健康工作配置变化：运行时更新提醒开关与间隔。
    SyncHealth {
        settings: HealthSettings,
    },
    /// 按键映射配置变化：运行时更新映射规则。
    SyncKeymap {
        settings: KeymapSettings,
    },
    /// 剪贴板配置变化：运行时更新最大数量、Win+V 替换开关并刷新面板。
    SyncClipboard {
        settings: ClipboardSettings,
    },
}

/// 挂载快速启动器到主进程。仅在工具启用时调用。
pub fn mount_launcher(
    windows: &HostWindows,
    cx: &mut App,
    settings: LauncherSettings,
    palette: Palette,
    launcher_tx: mpsc::Sender<LauncherCommand>,
) {
    if windows.launcher_mounted() {
        return;
    }
    if let Ok(mut g) = windows.launcher_opacity.lock() {
        *g = settings.opacity;
    }
    let win_launcher = windows.clone();
    let (lw, lh) = win32::launcher_logical_size(LAUNCHER_WIDTH_RATIO, LAUNCHER_HEIGHT_RATIO);
    let bounds = Bounds::centered(None, gpui::size(px(lw), px(lh)), cx);
    let open = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            kind: WindowKind::PopUp,
            titlebar: None,
            focus: false,
            // 挂载时保持隐藏，仅通过快捷键或显式显隐请求显示，避免启用工具时闪现窗口。
            show: false,
            // 透明窗口背景：根容器 8px 圆角外不再透出白色窗口底色。
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        move |window, cx| {
            window.set_background_appearance(WindowBackgroundAppearance::Transparent);
            if let Some(hwnd) = win32::window_hwnd(window) {
                win32::apply_round_borderless(hwnd);
                if let Ok(mut g) = win_launcher.launcher_hwnd.lock() {
                    *g = Some(hwnd as isize);
                }
                wanx_hotkey::set_watched_hwnd(hwnd as isize);
            }
            let wh = win_launcher.clone();
            window.on_window_should_close(cx, move |_w, _cx| {
                hide_launcher(&wh);
                false
            });
            cx.new(LauncherView::new(settings, palette, launcher_tx))
        },
    );

    let win_init = windows.clone();
    cx.spawn(async move |cx| {
        let Ok(l_view) = open.await else {
            return;
        };
        let _ = cx.update(|cx| {
            let hwnd = win_init.launcher_hwnd();
            win_init.set_launcher(l_view, hwnd);
            if let Some(h) = hwnd {
                wanx_hotkey::set_watched_hwnd(h);
            }
            // 仅在挂载完成后执行待处理的显示请求，然后隐藏至快捷键唤出。
            if win_init.pending_show.swap(false, Ordering::AcqRel) {
                show_launcher(&win_init, cx);
            } else {
                hide_launcher(&win_init);
            }
        });
    })
    .detach();
}

/// 卸载快速启动器：隐藏并销毁窗口、清空句柄与点击外部监控目标。
pub fn unmount_launcher(windows: &HostWindows, cx: &mut App) {
    hide_launcher(windows);
    windows.pending_show.store(false, Ordering::Release);
    windows.launcher_shown.store(false, Ordering::Release);
    wanx_hotkey::set_watched_hwnd(0);
    let handle = windows.launcher_view.lock().ok().and_then(|mut g| g.take());
    if let Ok(mut g) = windows.launcher_hwnd.lock() {
        *g = None;
    }
    if let Some(handle) = handle {
        let _ = handle.update(cx, |_, window, _cx| {
            window.remove_window();
        });
    }
}

pub fn show_launcher(windows: &HostWindows, cx: &mut App) {
    let Some(hwnd) = windows.launcher_hwnd() else {
        windows.pending_show.store(true, Ordering::Release);
        return;
    };
    let hwnd = hwnd as *mut core::ffi::c_void;
    let opacity = windows.launcher_opacity.lock().map(|g| *g).unwrap_or(0.94);
    wanx_hotkey::suppress_click_outside(300);
    // 1. 隐藏状态下先移动到光标所在显示器并写入精确物理尺寸。
    //    跨 DPI 移动时 Windows 会以 WM_DPICHANGED 的建议矩形覆盖首次 SetWindowPos，
    //    place_hidden 内部会二次写入以保证最终尺寸严格等于目标值。
    let (x, y, w, h) = win32::launcher_target_rect(LAUNCHER_WIDTH_RATIO, LAUNCHER_HEIGHT_RATIO);
    win32::place_hidden(hwnd, x, y, w, h);
    // 2. 在窗口仍隐藏时先重置视图、聚焦输入并请求布局，使首次呈现即使用最新尺寸与内容。
    if let Ok(guard) = windows.launcher_view.lock() {
        if let Some(handle) = guard.as_ref() {
            let _ = handle.update(cx, |view: &mut LauncherView, window, cx| {
                view.on_show(window, cx);
            });
        }
    }
    // 3. 显示置顶并获取前景焦点，随后再应用分层透明度。
    win32::show_ready(hwnd, true);
    win32::set_window_opacity(hwnd, opacity);
    win32::request_repaint(hwnd);
    windows.launcher_shown.store(true, Ordering::Release);
    windows.mark_repaint();
}

pub fn toggle_launcher(windows: &HostWindows, cx: &mut App) {
    let shown = windows.launcher_shown.load(Ordering::Acquire);
    let visible = windows
        .launcher_hwnd()
        .map(|h| win32::is_visible(h as *mut core::ffi::c_void))
        .unwrap_or(false);
    if shown || visible {
        hide_launcher(windows);
        return;
    }
    show_launcher(windows, cx);
}

pub fn hide_launcher(windows: &HostWindows) {
    if let Some(hwnd) = windows.launcher_hwnd() {
        let hwnd = hwnd as *mut core::ffi::c_void;
        win32::hide(hwnd);
    }
    windows.launcher_shown.store(false, Ordering::Release);
}

pub fn poll_launcher_files(windows: &HostWindows, cx: &mut App) {
    // 空闲时仅一次原子读取，避免每 50ms 访问 GPUI 实体与互斥锁。
    if !wanx_launcher::file_work_pending() {
        return;
    }
    let pending = windows
        .launcher_view
        .lock()
        .ok()
        .and_then(|g| g.as_ref().and_then(|h| h.read(cx).ok()))
        .map(|view| view.has_file_work())
        .unwrap_or(false);
    if !pending {
        return;
    }
    if let Ok(guard) = windows.launcher_view.lock() {
        if let Some(handle) = guard.as_ref() {
            let _ = handle.update(cx, |view: &mut LauncherView, _window, cx| {
                view.poll_file_results(cx);
                if view.has_file_work() {
                    windows.mark_repaint();
                }
            });
        }
    }
}

pub fn show_settings(windows: &HostWindows) {
    if let Some(hwnd) = windows.settings_hwnd() {
        win32::show_centered(
            hwnd as *mut core::ffi::c_void,
            SETTINGS_WIDTH,
            SETTINGS_HEIGHT,
            false,
        );
        win32::request_repaint(hwnd as *mut core::ffi::c_void);
        windows.mark_repaint();
    }
}

pub fn hide_settings(windows: &HostWindows) {
    if let Some(hwnd) = windows.settings_hwnd() {
        win32::hide(hwnd as *mut core::ffi::c_void);
    }
}

/// 后台图标提取完成一批后通知可见窗口重绘，使已就绪图标及时替换占位徽标。
pub fn notify_icons_updated(windows: &HostWindows, cx: &mut App) {
    let launcher_visible = windows
        .launcher_hwnd()
        .map(|h| win32::is_visible(h as *mut core::ffi::c_void))
        .unwrap_or(false);
    if launcher_visible {
        if let Ok(guard) = windows.launcher_view.lock() {
            if let Some(handle) = guard.as_ref() {
                let _ = handle.update(cx, |_view, _window, cx| cx.notify());
            }
        }
    }
    let settings_visible = windows
        .settings_hwnd()
        .map(|h| win32::is_visible(h as *mut core::ffi::c_void))
        .unwrap_or(false);
    if settings_visible {
        if let Ok(guard) = windows.settings_view.lock() {
            if let Some(handle) = guard.as_ref() {
                let _ = handle.update(cx, |_view, _window, cx| cx.notify());
            }
        }
    }
}

/// 兜底帧唤醒：仅在 mark_repaint 标记后触发一次异步失效，空闲时不产生重绘开销。
pub fn tick_repaint(windows: &HostWindows) {
    if !windows.repaint_dirty.swap(false, Ordering::AcqRel) {
        return;
    }
    if let Some(hwnd) = windows.settings_hwnd() {
        win32::request_repaint_async(hwnd as *mut core::ffi::c_void);
    }
    if let Some(hwnd) = windows.launcher_hwnd() {
        win32::request_repaint_async(hwnd as *mut core::ffi::c_void);
    }
}

/// 系统主题偏好变化时通知设置界面重新解析外观（仅「跟随系统」模式生效）。
pub fn refresh_system_theme(windows: &HostWindows, cx: &mut App) {
    if let Ok(guard) = windows.settings_view.lock() {
        if let Some(handle) = guard.as_ref() {
            let _ = handle.update(cx, |view: &mut SettingsView, _window, cx| {
                view.refresh_system_theme(cx);
            });
        }
    }
}

pub fn update_appearance(windows: &HostWindows, cx: &mut App, palette: Palette) {
    if let Ok(guard) = windows.launcher_view.lock() {
        if let Some(handle) = guard.as_ref() {
            let _ = handle.update(cx, |view: &mut LauncherView, _window, cx| {
                view.update_appearance(palette, true, cx);
            });
        }
    }
}

pub fn set_opacity(windows: &HostWindows, opacity: f32) {
    let opacity = opacity.clamp(0.35, 1.0);
    let changed = match windows.launcher_opacity.lock() {
        Ok(mut g) => {
            let old = *g;
            if (old - opacity).abs() < 0.001 {
                false
            } else {
                *g = opacity;
                true
            }
        }
        Err(_) => false,
    };
    if changed {
        if let Some(hwnd) = windows.launcher_hwnd() {
            let hwnd = hwnd as *mut core::ffi::c_void;
            // GPUI 0.3 的 Windows vsync 线程会对所有已注册窗口持续发送 RDW_INVALIDATE。
            // 此时若对隐藏的启动器窗口调用 SetLayeredWindowAttributes，主线程会陷入
            // WM_PAINT / ValidateRect 的持续循环（CPU 约 90%~100%）。
            // 因此隐藏期间只缓存目标透明度，在 show_launcher 中窗口可见时统一应用。
            if win32::is_visible(hwnd) {
                win32::set_window_opacity(hwnd, opacity);
            }
        }
    }
}

/// 启动器搜索结果收藏到快速启动：由设置页更新配置、持久化并同步回启动器。
pub fn add_quick_item(windows: &HostWindows, cx: &mut App, item: QuickLaunchItem) {
    if let Ok(guard) = windows.settings_view.lock() {
        if let Some(handle) = guard.as_ref() {
            let _ = handle.update(cx, |view: &mut SettingsView, _window, cx| {
                view.add_quick_from_launcher(item, cx);
            });
        }
    }
}

/// 启动器宫格拖动排序后，把新的顺序同步回设置界面并持久化。
pub fn reorder_quick_items(windows: &HostWindows, cx: &mut App, order: Vec<String>) {
    if let Ok(guard) = windows.settings_view.lock() {
        if let Some(handle) = guard.as_ref() {
            let _ = handle.update(cx, |view: &mut SettingsView, _window, cx| {
                view.apply_quick_items_order(order, cx);
            });
        }
    }
}

/// 启动器记录一次启动历史：由设置页写入配置、持久化并同步回启动器。
pub fn record_launch_history(windows: &HostWindows, cx: &mut App, entry: LaunchHistoryEntry) {
    if let Ok(guard) = windows.settings_view.lock() {
        if let Some(handle) = guard.as_ref() {
            let _ = handle.update(cx, |view: &mut SettingsView, _window, cx| {
                view.record_launch_history(entry, cx);
            });
        }
    }
}

/// 启动器清空启动历史：由设置页写入配置、持久化并同步回启动器。
pub fn clear_launch_history(windows: &HostWindows, cx: &mut App) {
    if let Ok(guard) = windows.settings_view.lock() {
        if let Some(handle) = guard.as_ref() {
            let _ = handle.update(cx, |view: &mut SettingsView, _window, cx| {
                view.clear_launch_history(cx);
            });
        }
    }
}

pub fn sync_launcher(
    windows: &HostWindows,
    cx: &mut App,
    settings: LauncherSettings,
    palette: Palette,
    reindex: bool,
) {
    set_opacity(windows, settings.opacity);
    let visible = windows
        .launcher_hwnd()
        .map(|h| win32::is_visible(h as *mut core::ffi::c_void))
        .unwrap_or(false);
    if let Ok(guard) = windows.launcher_view.lock() {
        if let Some(handle) = guard.as_ref() {
            let _ = handle.update(cx, |view: &mut LauncherView, _window, cx| {
                // 隐藏时不重建索引与重绘，配置已缓存在 view 中，on_show 时统一刷新。
                view.update_settings(settings, palette, reindex, visible, cx);
                if visible && view.has_file_work() {
                    windows.mark_repaint();
                }
            });
        }
    }
}

/// 挂载鼠标工具：安装全局滚轮手势钩子。已挂载时忽略重复请求。
pub fn mount_mouse(windows: &HostWindows, settings: MouseSettings) {
    let Ok(mut guard) = windows.mouse_service.lock() else {
        return;
    };
    if guard.is_some() {
        return;
    }
    match wanx_mouse::MouseService::start(settings) {
        Ok(service) => *guard = Some(service),
        Err(e) => eprintln!("[WanxTools] 鼠标工具启动失败：{e}"),
    }
}

/// 卸载鼠标工具：移除全局鼠标钩子并停止后台处理线程。
pub fn unmount_mouse(windows: &HostWindows) {
    if let Ok(mut guard) = windows.mouse_service.lock() {
        // 显式取出后 Drop，等待钩子线程退出并释放静态发送端。
        let service = guard.take();
        drop(guard);
        drop(service);
    }
}

/// 鼠标工具配置变化：更新已挂载服务的开关；未挂载时不处理。
pub fn sync_mouse(windows: &HostWindows, settings: MouseSettings) {
    if let Ok(guard) = windows.mouse_service.lock() {
        if let Some(service) = guard.as_ref() {
            service.update(settings);
        }
    }
}

/// 挂载统计工具：安装全局键盘 / 鼠标统计钩子并启动落盘线程。已挂载时忽略重复请求。
pub fn mount_stats(windows: &HostWindows, settings: StatsSettings) {
    let Ok(mut guard) = windows.stats_service.lock() else {
        return;
    };
    if guard.is_some() {
        return;
    }
    match StatsService::start(settings) {
        Ok(service) => *guard = Some(service),
        Err(e) => eprintln!("[WanxTools] 统计工具启动失败：{e}"),
    }
}

/// 卸载统计工具：停止钩子、汇总并落盘。
pub fn unmount_stats(windows: &HostWindows) {
    if let Ok(mut guard) = windows.stats_service.lock() {
        let service = guard.take();
        drop(guard);
        drop(service);
    }
}

/// 统计工具开关变化：更新已挂载服务的计数开关；未挂载时不处理。
pub fn sync_stats(windows: &HostWindows, settings: StatsSettings) {
    if let Ok(guard) = windows.stats_service.lock() {
        if let Some(service) = guard.as_ref() {
            service.update(settings);
        }
    }
}

/// 挂载截图工具：启动独立截图引擎线程（覆盖层 / 钉图 / 录制控制）。已挂载时忽略重复请求。
pub fn mount_shot(
    windows: &HostWindows,
    settings: ShotSettings,
    accent: u32,
    tx: mpsc::Sender<HostEvent>,
) {
    let Ok(mut guard) = windows.shot_service.lock() else {
        return;
    };
    if guard.is_some() {
        return;
    }
    let persist: wanx_shot::PersistHook = Box::new(move |next| {
        let _ = tx.send(HostEvent::PersistShot { settings: next });
    });
    match ShotService::start(settings, accent, persist) {
        Ok(service) => *guard = Some(service),
        Err(e) => eprintln!("[WanxTools] 截图工具启动失败：{e}"),
    }
}

/// 卸载截图工具：关闭覆盖层 / 钉图 / 录制并等待引擎线程退出。
pub fn unmount_shot(windows: &HostWindows) {
    if let Ok(mut guard) = windows.shot_service.lock() {
        let service = guard.take();
        drop(guard);
        drop(service);
    }
}

/// 截图工具配置变化：同步到已挂载服务（含主题强调色）。
pub fn sync_shot(windows: &HostWindows, settings: ShotSettings, accent: Option<u32>) {
    if let Ok(guard) = windows.shot_service.lock() {
        if let Some(service) = guard.as_ref() {
            service.update(settings, accent);
        }
    }
}

/// 全局快捷键触发截图；未挂载时忽略。
pub fn trigger_shot(windows: &HostWindows) {
    if let Ok(guard) = windows.shot_service.lock() {
        if let Some(service) = guard.as_ref() {
            service.trigger();
        }
    }
}

/// 全局快捷键触发截图翻译；未挂载时忽略。
pub fn trigger_shot_translate(windows: &HostWindows) {
    if let Ok(guard) = windows.shot_service.lock() {
        if let Some(service) = guard.as_ref() {
            service.trigger_translate();
        }
    }
}

/// 全局快捷键触发快速贴图；未挂载时忽略。
pub fn trigger_shot_quick_pin(windows: &HostWindows) {
    if let Ok(guard) = windows.shot_service.lock() {
        if let Some(service) = guard.as_ref() {
            service.trigger_quick_pin();
        }
    }
}

/// 全局快捷键触发文件贴图；未挂载时忽略。
pub fn trigger_shot_file_pin(windows: &HostWindows) {
    if let Ok(guard) = windows.shot_service.lock() {
        if let Some(service) = guard.as_ref() {
            service.trigger_file_pin();
        }
    }
}

/// 全局快捷键触发上一个贴图；未挂载时忽略。
pub fn trigger_shot_last_pin(windows: &HostWindows) {
    if let Ok(guard) = windows.shot_service.lock() {
        if let Some(service) = guard.as_ref() {
            service.trigger_last_pin();
        }
    }
}

/// 剪贴板面板点击设置按钮后打开设置页的剪贴板设置弹窗。
pub fn open_clipboard_settings(windows: &HostWindows, cx: &mut App) {
    if let Ok(guard) = windows.settings_view.lock() {
        if let Some(handle) = guard.as_ref() {
            let _ = handle.update(cx, |view: &mut SettingsView, window, cx| {
                view.open_clipboard_settings(window, cx);
            });
        }
    }
}

/// 托盘左键单击：若正在录制则停止录制，返回是否已处理。
pub fn tray_click(windows: &HostWindows) -> bool {
    let Ok(guard) = windows.shot_service.lock() else {
        return false;
    };
    guard
        .as_ref()
        .map(|service| service.stop_recording_from_tray())
        .unwrap_or(false)
}

/// 把截图覆盖层内修改的配置（Shift 切换颜色模式）写回设置页配置并落盘。
pub fn persist_shot(windows: &HostWindows, cx: &mut App, settings: ShotSettings) {
    if let Ok(guard) = windows.settings_view.lock() {
        if let Some(handle) = guard.as_ref() {
            let _ = handle.update(cx, |view: &mut SettingsView, _window, cx| {
                view.persist_shot_settings(settings, cx);
            });
        }
    }
}

/// 立即汇总并落盘统计数据（进程退出前调用）。
pub fn flush_stats(windows: &HostWindows) {
    if let Ok(guard) = windows.stats_service.lock() {
        if let Some(service) = guard.as_ref() {
            service.flush_now();
        }
    }
}

/// 读取统计工具的实时内存快照；未挂载时返回 None。
pub fn stats_snapshot(windows: &HostWindows) -> Option<StatsSnapshot> {
    let guard = windows.stats_service.lock().ok()?;
    guard.as_ref().map(StatsService::snapshot)
}

/// 统计快照有新计数时通知设置界面（仅统计页可见时重绘）。
pub fn notify_stats_changed(windows: &HostWindows, cx: &mut App) {
    let settings_visible = windows
        .settings_hwnd()
        .map(|h| win32::is_visible(h as *mut core::ffi::c_void))
        .unwrap_or(false);
    if !settings_visible {
        return;
    }
    if let Ok(guard) = windows.settings_view.lock() {
        if let Some(handle) = guard.as_ref() {
            let _ = handle.update(cx, |view, _window, cx| view.on_stats_changed(cx));
        }
    }
}

// ───────────────────────────── 健康工作 ─────────────────────────────

/// 挂载健康工作服务：启动提醒定时线程。
pub fn mount_health(windows: &HostWindows, settings: HealthSettings) {
    let Ok(mut guard) = windows.health_service.lock() else {
        return;
    };
    if guard.is_some() {
        return;
    }
    match HealthService::start(settings) {
        Ok(service) => *guard = Some(service),
        Err(e) => eprintln!("[WanxTools] 健康工作工具启动失败：{e}"),
    }
}

/// 卸载健康工作服务：停止提醒线程。
pub fn unmount_health(windows: &HostWindows) {
    if let Ok(mut guard) = windows.health_service.lock() {
        let service = guard.take();
        drop(guard);
        drop(service);
    }
}

/// 健康工作配置变化：更新已挂载服务的提醒参数。
pub fn sync_health(windows: &HostWindows, settings: HealthSettings) {
    if let Ok(guard) = windows.health_service.lock() {
        if let Some(service) = guard.as_ref() {
            service.update(settings);
        }
    }
}

// ───────────────────────────── 按键映射 ─────────────────────────────

/// 挂载按键映射服务：安装全局键盘映射钩子。
pub fn mount_keymap(windows: &HostWindows, settings: KeymapSettings) {
    let Ok(mut guard) = windows.keymap_service.lock() else {
        return;
    };
    if guard.is_some() {
        return;
    }
    match KeymapService::start(settings) {
        Ok(service) => *guard = Some(service),
        Err(e) => eprintln!("[WanxTools] 按键映射工具启动失败：{e}"),
    }
}

/// 卸载按键映射服务：移除钩子线程。
pub fn unmount_keymap(windows: &HostWindows) {
    if let Ok(mut guard) = windows.keymap_service.lock() {
        let service = guard.take();
        drop(guard);
        drop(service);
    }
}

/// 按键映射配置变化：更新已挂载服务的映射规则。
pub fn sync_keymap(windows: &HostWindows, settings: KeymapSettings) {
    if let Ok(guard) = windows.keymap_service.lock() {
        if let Some(service) = guard.as_ref() {
            service.update(settings);
        }
    }
}

// ───────────────────────────── 剪贴板 ─────────────────────────────

/// 挂载剪贴板服务：监听剪贴板并创建自实现面板窗口。
pub fn mount_clipboard(windows: &HostWindows, settings: ClipboardSettings) {
    let Ok(mut guard) = windows.clipboard_service.lock() else {
        return;
    };
    if guard.is_some() {
        return;
    }
    match ClipboardService::start(settings) {
        Ok(service) => *guard = Some(service),
        Err(e) => eprintln!("[WanxTools] 剪贴板工具启动失败：{e}"),
    }
}

/// 卸载剪贴板服务：关闭面板与监听线程。
pub fn unmount_clipboard(windows: &HostWindows) {
    if let Ok(mut guard) = windows.clipboard_service.lock() {
        let service = guard.take();
        drop(guard);
        drop(service);
    }
}

/// 剪贴板配置变化：应用新设置并刷新面板。
pub fn sync_clipboard(windows: &HostWindows, settings: ClipboardSettings) {
    if let Ok(guard) = windows.clipboard_service.lock() {
        if let Some(service) = guard.as_ref() {
            service.update(settings);
        }
    }
}

/// 全局快捷键触发剪贴板面板显示 / 隐藏。
pub fn toggle_clipboard(windows: &HostWindows) {
    if let Ok(guard) = windows.clipboard_service.lock() {
        if let Some(service) = guard.as_ref() {
            service.toggle();
        }
    }
}
