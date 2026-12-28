//! 主进程窗口句柄登记、工具挂载/销毁与事件路由。

use crate::settings_view::SettingsView;
use gpui::{
    App, AppContext, Bounds, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind,
    WindowOptions, px,
};
use std::collections::{HashMap, HashSet};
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
use wanx_todo::view::{EDITOR_MIN_H, EDITOR_MIN_W, ITEM_H, MENU_H, MENU_W};
use wanx_todo::{
    PressTarget, TodoCapsuleView, TodoEditorView, TodoItemCapsuleView, TodoPopupView,
    TodoSettings, TodoShared, WindowDragKind, capsule_bounds_logical, clamp_main_y,
    editor_anim_bounds, editor_target_rect_for, item_bounds_logical,
};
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
    pub launcher_transparency: Arc<Mutex<f32>>,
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
    /// 待办记事共享状态；None 表示未启用或已卸载。
    pub todo_shared: Arc<Mutex<Option<Arc<Mutex<TodoShared>>>>>,
    todo_capsule_view: Arc<Mutex<Option<WindowHandle<TodoCapsuleView>>>>,
    todo_popup_view: Arc<Mutex<Option<WindowHandle<TodoPopupView>>>>,
    todo_capsule_hwnd: Arc<Mutex<Option<isize>>>,
    todo_popup_hwnd: Arc<Mutex<Option<isize>>>,
    /// 管理面板当前是否处于显示状态（用于主循环轮询失焦关闭）。
    pub todo_popup_open: Arc<AtomicBool>,
    /// 每个待办 / 记事对象各自的独立编辑窗口（按需创建，关闭后保留句柄以便复用）。
    todo_editor_views: Arc<Mutex<HashMap<u64, WindowHandle<TodoEditorView>>>>,
    todo_editor_hwnds: Arc<Mutex<HashMap<u64, isize>>>,
    /// 正在异步创建中的编辑窗口对象 id（避免重复创建）。
    todo_editor_pending: Arc<Mutex<HashSet<u64>>>,
    /// 每个待办 / 记事对象各自独立的贴边小胶囊窗口。
    todo_item_views: Arc<Mutex<HashMap<u64, WindowHandle<TodoItemCapsuleView>>>>,
    /// 正在异步创建中的小胶囊窗口对象 id（避免重复创建）。
    todo_item_pending: Arc<Mutex<HashSet<u64>>>,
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

    fn todo_shared(&self) -> Option<Arc<Mutex<TodoShared>>> {
        self.todo_shared.lock().ok().and_then(|g| g.clone())
    }

    /// 待办记事当前存活的 GPUI 窗口统计：(主胶囊, 管理菜单, 对象小胶囊数, 编辑窗口数)。
    pub(crate) fn todo_view_counts(&self) -> (bool, bool, usize, usize) {
        let capsule = self
            .todo_capsule_view
            .lock()
            .ok()
            .map(|g| g.is_some())
            .unwrap_or(false);
        let popup = self
            .todo_popup_view
            .lock()
            .ok()
            .map(|g| g.is_some())
            .unwrap_or(false);
        let items = self
            .todo_item_views
            .lock()
            .ok()
            .map(|m| m.len())
            .unwrap_or(0);
        let editors = self
            .todo_editor_views
            .lock()
            .ok()
            .map(|m| m.len())
            .unwrap_or(0);
        (capsule, popup, items, editors)
    }

    fn todo_capsule_hwnd(&self) -> Option<isize> {
        self.todo_capsule_hwnd.lock().ok().and_then(|g| *g)
    }

    fn todo_popup_hwnd(&self) -> Option<isize> {
        self.todo_popup_hwnd.lock().ok().and_then(|g| *g)
    }

    fn todo_editor_hwnd_for(&self, id: u64) -> Option<isize> {
        self.todo_editor_hwnds
            .lock()
            .ok()
            .and_then(|g| g.get(&id).copied())
    }

    fn todo_editor_hwnd_snapshot(&self) -> HashMap<u64, isize> {
        self.todo_editor_hwnds
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// 管理面板当前是否处于显示状态。
    pub fn todo_popup_is_open(&self) -> bool {
        self.todo_popup_open.load(Ordering::Acquire)
    }

    /// 是否有任意对象编辑窗口处于打开状态。
    pub fn todo_editor_is_open(&self) -> bool {
        self.todo_shared()
            .and_then(|s| s.lock().ok().map(|g| g.any_editor_open()))
            .unwrap_or(false)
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
        transparency: f32,
    },
    /// 仅启动器窗口透明度变化：直接修改窗口分层属性。
    SetTransparency(f32),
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
    /// 待办记事配置变化：更新贴边位置与主题配色并刷新胶囊和面板。
    SyncTodo {
        settings: TodoSettings,
        palette: Palette,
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
    if let Ok(mut g) = windows.launcher_transparency.lock() {
        *g = settings.transparency;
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
                // 隐藏期间即写入启动器实际尺寸，释放隐藏窗口默认大尺寸的交换链缓冲。
                if let Some(h) = hwnd {
                    let (lx, ly, lw, lh) =
                        win32::launcher_target_rect(LAUNCHER_WIDTH_RATIO, LAUNCHER_HEIGHT_RATIO);
                    win32::place_hidden(h as *mut core::ffi::c_void, lx, ly, lw, lh);
                }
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
    let transparency = windows
        .launcher_transparency
        .lock()
        .map(|g| *g)
        .unwrap_or(wanx_launcher::LAUNCHER_TRANSPARENCY_DEFAULT);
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
    win32::set_window_opacity(hwnd, launcher_alpha(transparency));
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

/// 窗口透明度（0 = 完全不透明，越大越透明）换算为分层窗口使用的不透明度 alpha。
fn launcher_alpha(transparency: f32) -> f32 {
    (1.0
        - transparency.clamp(
            wanx_launcher::LAUNCHER_TRANSPARENCY_MIN,
            wanx_launcher::LAUNCHER_TRANSPARENCY_MAX,
        ))
    .clamp(0.35, 1.0)
}

pub fn set_transparency(windows: &HostWindows, transparency: f32) {
    let transparency = transparency.clamp(
        wanx_launcher::LAUNCHER_TRANSPARENCY_MIN,
        wanx_launcher::LAUNCHER_TRANSPARENCY_MAX,
    );
    let changed = match windows.launcher_transparency.lock() {
        Ok(mut g) => {
            let old = *g;
            if (old - transparency).abs() < 0.001 {
                false
            } else {
                *g = transparency;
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
                win32::set_window_opacity(hwnd, launcher_alpha(transparency));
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

/// 启动器移除单条启动历史：由设置页写入配置、持久化并同步回启动器。
pub fn remove_launch_history(windows: &HostWindows, cx: &mut App, target: String) {
    if let Ok(guard) = windows.settings_view.lock() {
        if let Some(handle) = guard.as_ref() {
            let _ = handle.update(cx, |view: &mut SettingsView, _window, cx| {
                view.remove_launch_history(target, cx);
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
    set_transparency(windows, settings.transparency);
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

/// 剪贴板面板拖动右下角调整尺寸后：写回设置页配置并落盘，下次显示沿用该尺寸。
pub fn persist_clipboard_panel_size(windows: &HostWindows, cx: &mut App, width: i32, height: i32) {
    if let Ok(guard) = windows.settings_view.lock() {
        if let Some(handle) = guard.as_ref() {
            let _ = handle.update(cx, |view: &mut SettingsView, _window, cx| {
                view.persist_clipboard_panel_size(width, height, cx);
            });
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

// ───────────────────────────── 待办记事 ─────────────────────────────

/// 挂载待办记事：创建贴边胶囊窗口（不抢焦点）、右键管理菜单与对象编辑窗口（初始隐藏）。
pub fn mount_todo(windows: &HostWindows, cx: &mut App, settings: TodoSettings, palette: Palette) {
    if windows.todo_shared().is_some() {
        return;
    }
    let shared = Arc::new(Mutex::new(TodoShared::new(settings, palette)));
    if let Ok(mut g) = windows.todo_shared.lock() {
        *g = Some(shared.clone());
    }

    let (cap_x, cap_y, cap_w, cap_h) = match shared.lock() {
        Ok(guard) => capsule_bounds_logical(&guard),
        Err(_) => (0.0, 0.0, 80.0, 26.0),
    };

    // 1. 贴边半边胶囊：宽高随内容贴合、置顶、不激活、无边框无阴影、不进入任务栏。
    let win_capsule = windows.clone();
    let shared_capsule = shared.clone();
    let capsule_open = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: gpui::point(px(cap_x), px(cap_y)),
                size: gpui::size(px(cap_w), px(cap_h)),
            })),
            kind: WindowKind::PopUp,
            titlebar: None,
            focus: false,
            show: false,
            is_resizable: false,
            is_movable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        move |window, cx| {
            window.set_background_appearance(WindowBackgroundAppearance::Transparent);
            let hwnd = win32::window_hwnd(window).unwrap_or(std::ptr::null_mut());
            if !hwnd.is_null() {
                win32::make_borderless_popup(hwnd);
                win32::apply_flat_overlay(hwnd);
                win32::set_overlay_tool_window(hwnd, true);
                if let Ok(mut g) = win_capsule.todo_capsule_hwnd.lock() {
                    *g = Some(hwnd as isize);
                }
            }
            let hwnd_isize = hwnd as isize;
            cx.new(|cx| TodoCapsuleView::new(shared_capsule.clone(), hwnd_isize, cx))
        },
    );

    // 2. 右键管理菜单：贴在胶囊内侧，打开时抢前台焦点，失焦由主循环关闭。
    let win_popup = windows.clone();
    let shared_popup = shared.clone();
    let popup_bounds = Bounds::centered(None, gpui::size(px(MENU_W), px(MENU_H)), cx);
    let popup_open = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(popup_bounds)),
            kind: WindowKind::PopUp,
            titlebar: None,
            focus: false,
            show: false,
            is_resizable: false,
            is_movable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        move |window, cx| {
            window.set_background_appearance(WindowBackgroundAppearance::Transparent);
            let hwnd = win32::window_hwnd(window).unwrap_or(std::ptr::null_mut());
            if !hwnd.is_null() {
                win32::apply_round_borderless(hwnd);
                win32::set_overlay_tool_window(hwnd, false);
                if let Ok(mut g) = win_popup.todo_popup_hwnd.lock() {
                    *g = Some(hwnd as isize);
                }
            }
            let hwnd_isize = hwnd as isize;
            cx.new(|cx| TodoPopupView::new(shared_popup.clone(), hwnd_isize, window, cx))
        },
    );

    let win_init = windows.clone();
    cx.spawn(async move |cx| {
        let capsule_handle = capsule_open.await.ok();
        let popup_handle = popup_open.await.ok();
        let _ = cx.update(|cx| {
            // 窗口创建期间工具可能已被卸载：直接销毁窗口，不登记句柄。
            if win_init.todo_shared().is_none() {
                if let Some(handle) = capsule_handle {
                    let _ = handle.update(cx, |_, window, _cx| window.remove_window());
                }
                if let Some(handle) = popup_handle {
                    let _ = handle.update(cx, |_, window, _cx| window.remove_window());
                }
                return;
            }
            if let Ok(mut g) = win_init.todo_capsule_view.lock() {
                *g = capsule_handle;
            }
            if let Ok(mut g) = win_init.todo_popup_view.lock() {
                *g = popup_handle;
            }
            if let Ok(guard) = win_init.todo_capsule_view.lock() {
                if let Some(handle) = guard.as_ref() {
                    let _ = handle.update(cx, |view, window, cx| view.on_ready(window, cx));
                }
            }
            // 弹出菜单创建后立即按实际菜单尺寸定位 / 缩放（即便处于隐藏状态）：
            // 否则隐藏窗口会一直保留系统默认大尺寸的交换链与深度缓冲。
            if let Ok(guard) = win_init.todo_popup_view.lock() {
                if let Some(handle) = guard.as_ref() {
                    let _ = handle.update(cx, |view, window, cx| view.refresh(window, cx));
                }
            }
            // 为已有待办 / 记事对象各创建一个独立小胶囊窗口（初始隐藏）。
            sync_todo_item_windows(&win_init, cx);
        });
    })
    .detach();
}

/// 同步待办 / 记事小胶囊的独立窗口：移除已删除对象的窗口、刷新现有窗口、为新增对象创建窗口。
///
/// 每个小胶囊是独立覆盖窗口，宽高只贴合自身；位置与显隐由视图按主胶囊当前状态计算，
/// 因此主胶囊伸缩、移动贴边或标题变化时都会跟随。
fn sync_todo_item_windows(windows: &HostWindows, cx: &mut App) {
    let Some(shared) = windows.todo_shared() else {
        return;
    };
    let ids: Vec<u64> = match shared.lock() {
        Ok(g) => g.data.items.iter().map(|it| it.id).collect(),
        Err(_) => return,
    };

    // 1. 移除已删除对象对应的窗口。
    let stale: Vec<WindowHandle<TodoItemCapsuleView>> = {
        let Ok(mut map) = windows.todo_item_views.lock() else {
            return;
        };
        let stale_ids: Vec<u64> = map
            .keys()
            .copied()
            .filter(|id| !ids.contains(id))
            .collect();
        if !stale_ids.is_empty() {
            if let Ok(mut guard) = shared.lock() {
                for id in &stale_ids {
                    guard.item_hwnd.remove(id);
                    guard.item_anim_y.remove(id);
                }
            }
        }
        stale_ids
            .into_iter()
            .filter_map(|id| map.remove(&id))
            .collect()
    };
    for handle in stale {
        let _ = handle.update(cx, |_, window, _cx| window.remove_window());
    }

    // 2. 刷新现有窗口（重新测量宽度、跟随主胶囊定位、同步显隐）。
    let existing: Vec<WindowHandle<TodoItemCapsuleView>> = match windows.todo_item_views.lock() {
        Ok(map) => map.values().copied().collect(),
        Err(_) => Vec::new(),
    };
    for handle in existing {
        let _ = handle.update(cx, |view, window, cx| view.refresh(window, cx));
    }

    // 3. 为新增对象创建独立小胶囊窗口（初始隐藏）。
    for id in ids {
        let exists = windows
            .todo_item_views
            .lock()
            .map(|m| m.contains_key(&id))
            .unwrap_or(false);
        let pending = windows
            .todo_item_pending
            .lock()
            .map(|s| s.contains(&id))
            .unwrap_or(false);
        if !exists && !pending {
            if let Ok(mut set) = windows.todo_item_pending.lock() {
                set.insert(id);
            }
            spawn_todo_item_window(windows, cx, id);
        }
    }
}

/// 为单个待办 / 记事对象创建独立的贴边小胶囊窗口（置顶、不激活、无边框无阴影、不占任务栏）。
fn spawn_todo_item_window(windows: &HostWindows, cx: &mut App, id: u64) {
    let Some(shared) = windows.todo_shared() else {
        if let Ok(mut set) = windows.todo_item_pending.lock() {
            set.remove(&id);
        }
        return;
    };
    let (x, y, w0, h0) = match shared.lock() {
        Ok(guard) => {
            let w = guard.item_width(id).max(ITEM_H);
            item_bounds_logical(&guard, id, w).unwrap_or((0.0, 0.0, w, ITEM_H))
        }
        Err(_) => (0.0, 0.0, 80.0, ITEM_H),
    };
    let win_ret = windows.clone();
    let shared_item = shared.clone();
    let open = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: gpui::point(px(x), px(y)),
                size: gpui::size(px(w0), px(h0)),
            })),
            kind: WindowKind::PopUp,
            titlebar: None,
            focus: false,
            show: false,
            is_resizable: false,
            is_movable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            // 悬浮胶囊常驻非激活态：取消 GPUI 默认的非激活窗口 ~30fps 帧率限制，
            // 否则悬停滑出 / 折叠动画会被压到 30fps 以下，观感卡顿。
            inactive_frame_interval: None,
            ..Default::default()
        },
        move |window, cx| {
            window.set_background_appearance(WindowBackgroundAppearance::Transparent);
            let hwnd = win32::window_hwnd(window).unwrap_or(std::ptr::null_mut());
            if !hwnd.is_null() {
                win32::make_borderless_popup(hwnd);
                win32::apply_flat_overlay(hwnd);
                win32::set_overlay_tool_window(hwnd, true);
            }
            let hwnd_isize = hwnd as isize;
            cx.new(|cx| TodoItemCapsuleView::new(shared_item.clone(), hwnd_isize, id, cx))
        },
    );
    cx.spawn(async move |cx| {
        let handle = open.await.ok();
        let _ = cx.update(|cx| {
            if let Ok(mut set) = win_ret.todo_item_pending.lock() {
                set.remove(&id);
            }
            let Some(handle) = handle else {
                return;
            };
            // 窗口创建期间工具可能已被卸载或对象已被删除：直接销毁，不登记句柄。
            let still_needed = win_ret
                .todo_shared()
                .and_then(|s| s.lock().ok().map(|g| g.data.item(id).is_some()))
                .unwrap_or(false);
            if !still_needed {
                let _ = handle.update(cx, |_, window, _cx| window.remove_window());
                return;
            }
            if let Ok(mut map) = win_ret.todo_item_views.lock() {
                map.insert(id, handle);
            }
            let _ = handle.update(cx, |view, window, cx| view.on_ready(window, cx));
        });
    })
    .detach();
}

/// 卸载待办记事：关闭菜单与编辑窗口、移除三个覆盖窗口并清空共享状态。
pub fn unmount_todo(windows: &HostWindows, cx: &mut App) {
    close_todo_popup(windows);
    force_close_all_todo_editors(windows);
    if let Some(hwnd) = windows.todo_capsule_hwnd() {
        win32::hide(hwnd as *mut core::ffi::c_void);
    }
    let capsule = windows
        .todo_capsule_view
        .lock()
        .ok()
        .and_then(|mut g| g.take());
    if let Some(handle) = capsule {
        let _ = handle.update(cx, |_, window, _cx| {
            window.remove_window();
        });
    }
    let popup = windows.todo_popup_view.lock().ok().and_then(|mut g| g.take());
    if let Some(handle) = popup {
        let _ = handle.update(cx, |_, window, _cx| {
            window.remove_window();
        });
    }
    // 移除全部对象编辑窗口。
    let editors: Vec<WindowHandle<TodoEditorView>> = windows
        .todo_editor_views
        .lock()
        .ok()
        .map(|mut map| map.drain().map(|(_, handle)| handle).collect())
        .unwrap_or_default();
    for handle in editors {
        let _ = handle.update(cx, |_, window, _cx| {
            window.remove_window();
        });
    }
    if let Ok(mut g) = windows.todo_editor_hwnds.lock() {
        g.clear();
    }
    if let Ok(mut set) = windows.todo_editor_pending.lock() {
        set.clear();
    }
    if let Ok(mut g) = windows.todo_capsule_hwnd.lock() {
        *g = None;
    }
    if let Ok(mut g) = windows.todo_popup_hwnd.lock() {
        *g = None;
    }
    if let Ok(mut g) = windows.todo_shared.lock() {
        *g = None;
    }
    // 移除全部待办 / 记事小胶囊独立窗口并清空创建中标记。
    let items: Vec<WindowHandle<TodoItemCapsuleView>> = windows
        .todo_item_views
        .lock()
        .ok()
        .map(|mut map| map.drain().map(|(_, handle)| handle).collect())
        .unwrap_or_default();
    for handle in items {
        let _ = handle.update(cx, |_, window, _cx| window.remove_window());
    }
    if let Ok(mut set) = windows.todo_item_pending.lock() {
        set.clear();
    }
    wanx_todo::clear_commands();
}

/// 待办记事设置 / 主题变化：更新共享状态并刷新胶囊（重新贴边定位）、菜单与编辑窗口。
pub fn sync_todo(windows: &HostWindows, cx: &mut App, settings: TodoSettings, palette: Palette) {
    if let Some(shared) = windows.todo_shared() {
        if let Ok(mut guard) = shared.lock() {
            guard.settings = settings;
            guard.palette = palette;
        }
    }
    refresh_todo(windows, cx);
}

/// 把共享状态中的主胶囊、全部小胶囊与对象编辑窗口几何位置写入实际窗口
/// （拖动 / 动画逐帧调用）。编辑窗口尺寸变化后同步通知其视图刷新布局并重绘，
/// 避免 `SetWindowPos` 改尺寸后 GPUI 仍按旧尺寸绘制导致内容只占客户区一部分。
fn apply_todo_geometry(windows: &HostWindows, shared: &Arc<Mutex<TodoShared>>, cx: &mut App) {
    let mut editor_dirty: Vec<u64> = Vec::new();
    {
        let Ok(guard) = shared.lock() else {
            return;
        };
        let animating = wanx_todo::anim_active();
        let (x, y, w, h) = capsule_bounds_logical(&guard);
        if let Some(hwnd) = windows.todo_capsule_hwnd() {
            win32::position_overlay_window(hwnd as *mut core::ffi::c_void, x, y, w, h);
        }
        if guard.shows_items() && !guard.hidden_fullscreen {
            for (&id, &hwnd) in &guard.item_hwnd {
                if hwnd == 0 {
                    continue;
                }
                let width = guard.item_width(id);
                let ptr = hwnd as *mut core::ffi::c_void;
                match item_bounds_logical(&guard, id, width) {
                    Some((ix, iy, iw, ih)) => {
                        if win32::position_overlay_window(ptr, ix, iy, iw, ih) || animating {
                            win32::request_repaint_async(ptr);
                        }
                    }
                    // 尚未开始渐显或已完全渐隐的子胶囊：隐藏窗口。
                    None => {
                        if win32::is_visible(ptr) {
                            win32::hide(ptr);
                        }
                    }
                }
            }
        }
        // 全部对象编辑窗口：动画期间按左上角原点缩放，拖动 / 缩放期间按各自最新矩形定位；
        // 几何变化的窗口同步通知其视图按新客户区重新布局重绘。
        let hwnds = windows.todo_editor_hwnd_snapshot();
        for (id, editor) in &guard.editors {
            let Some(&hwnd) = hwnds.get(id) else {
                continue;
            };
            if hwnd == 0 {
                continue;
            }
            let (ex, ey, ew, eh) = editor_anim_bounds(editor.rect, editor.anim);
            let ptr = hwnd as *mut core::ffi::c_void;
            let changed = win32::position_overlay_window(ptr, ex, ey, ew, eh);
            let editor_animating = (editor.anim_target - editor.anim).abs() > 0.001;
            if changed || editor_animating {
                editor_dirty.push(*id);
            }
        }
    }
    // 共享状态锁已释放，再通知编辑窗口视图重排重绘（避免与渲染期取锁互斥）。
    if !editor_dirty.is_empty() {
        notify_todo_editor_views(windows, cx, &editor_dirty);
    }
}

/// 通知指定编辑窗口视图按当前窗口尺寸重新布局并重绘。
fn notify_todo_editor_views(windows: &HostWindows, cx: &mut App, ids: &[u64]) {
    if ids.is_empty() {
        return;
    }
    let handles: Vec<WindowHandle<TodoEditorView>> = windows
        .todo_editor_views
        .lock()
        .map(|map| ids.iter().filter_map(|id| map.get(id).copied()).collect())
        .unwrap_or_default();
    for handle in handles {
        let _ = handle.update(cx, |_view, window, cx| {
            // 显式按平台窗口最新客户区尺寸刷新视口（更新 viewport_size 并触发重排重绘）。
            window.bounds_changed(cx);
            cx.notify();
        });
    }
}

/// 按压后触发拖动所需的最小垂直位移（逻辑像素）。
const TODO_DRAG_THRESHOLD: f32 = 4.0;
/// 弹出窗口拖动 / 缩放越过该位移（逻辑像素）后才真正移动，避免误触。
const WINDOW_DRAG_THRESHOLD: f32 = 3.0;

/// 同步全部子胶囊视图（展开 / 折叠队列动画逐帧调用）：按最新展开进度更新窗口显隐与位置。
fn sync_todo_item_views_now(windows: &HostWindows, cx: &mut App) {
    let handles: Vec<WindowHandle<TodoItemCapsuleView>> = windows
        .todo_item_views
        .lock()
        .map(|map| map.values().copied().collect())
        .unwrap_or_default();
    for handle in handles {
        let _ = handle.update(cx, |view, window, cx| view.refresh(window, cx));
    }
}

/// 通知指定子胶囊视图重新渲染（悬停展开 / 折叠关闭按钮动画逐帧刷新窗口内滑动）。
fn notify_todo_item_views(windows: &HostWindows, cx: &mut App, ids: &[u64]) {
    if ids.is_empty() {
        return;
    }
    for &id in ids {
        let handle = windows
            .todo_item_views
            .lock()
            .ok()
            .and_then(|map| map.get(&id).copied());
        if let Some(handle) = handle {
            let _ = handle.update(cx, |view, window, cx| view.on_anim_frame(window, cx));
        }
    }
}

/// 交互帧：处理胶囊按压 / 拖动（主胶囊上下拖动、子胶囊上下拖动排序）、
/// 弹出窗口拖动 / 缩放（右键菜单、编辑窗口）与全部动画（展开 / 折叠渐显、
/// 占位位移、编辑窗口展开 / 折叠）。手势、拖动或动画进行期间由主循环高帧率调用。
pub fn tick_todo_interaction(windows: &HostWindows, cx: &mut App) {
    if !wanx_todo::tick_fast() {
        return;
    }
    let Some(shared) = windows.todo_shared() else {
        wanx_todo::end_press();
        wanx_todo::end_window_drag();
        wanx_todo::set_anim_active(false);
        return;
    };
    let (cursor_x, cursor_y) = win32::cursor_logical();
    let left_down = win32::left_button_down();
    let mut geometry_dirty = false;

    // ── 1. 右键菜单 / 编辑窗口拖动与缩放 ──
    if let Some(drag) = wanx_todo::window_drag() {
        if !left_down {
            if drag.moved {
                match drag.kind {
                    WindowDragKind::PopupMove => {
                        // 拖动过程中已逐帧把客户区逻辑坐标写入 menu_pos，松手时落盘记住位置。
                        if let Ok(guard) = shared.lock() {
                            guard.data.save();
                        }
                    }
                    WindowDragKind::EditorMove | WindowDragKind::EditorResize => {
                        if let Some(id) = drag.item {
                            if let Ok(mut guard) = shared.lock() {
                                let rect = guard.editors.get(&id).map(|e| e.rect);
                                if let Some(rect) = rect {
                                    let arr = [
                                        rect.0.round() as i32,
                                        rect.1.round() as i32,
                                        rect.2.round() as i32,
                                        rect.3.round() as i32,
                                    ];
                                    if let Some(item) = guard.data.item_mut(id) {
                                        if item.editor_rect != Some(arr) {
                                            item.editor_rect = Some(arr);
                                            guard.data.save();
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            wanx_todo::end_window_drag();
        } else {
            let dx = cursor_x - drag.start_cursor_x;
            let dy = cursor_y - drag.start_cursor_y;
            let mut moved = drag.moved;
            if !moved && (dx.abs() >= WINDOW_DRAG_THRESHOLD || dy.abs() >= WINDOW_DRAG_THRESHOLD) {
                moved = true;
                wanx_todo::set_window_drag_moved();
            }
            if moved {
                let (wx, wy, ww, wh) = win32::primary_work_area_logical();
                const MARGIN: f32 = 8.0;
                match drag.kind {
                    WindowDragKind::PopupMove => {
                        if let Some(hwnd) = windows.todo_popup_hwnd() {
                            let min_x = wx + MARGIN;
                            let min_y = wy + MARGIN;
                            let max_x = (wx + ww - drag.start_w - MARGIN).max(min_x);
                            let max_y = (wy + wh - drag.start_h - MARGIN).max(min_y);
                            let x = (drag.start_x + dx).clamp(min_x, max_x);
                            let y = (drag.start_y + dy).clamp(min_y, max_y);
                            win32::position_overlay_window(
                                hwnd as *mut core::ffi::c_void,
                                x,
                                y,
                                drag.start_w,
                                drag.start_h,
                            );
                            if let Ok(mut guard) = shared.lock() {
                                guard.data.menu_pos = Some([x.round() as i32, y.round() as i32]);
                            }
                        }
                    }
                    WindowDragKind::EditorMove => {
                        if let Some(id) = drag.item {
                            if let Ok(mut guard) = shared.lock() {
                                if let Some(editor) = guard.editors.get_mut(&id) {
                                    let w = editor.rect.2;
                                    let h = editor.rect.3;
                                    let min_x = wx + MARGIN;
                                    let min_y = wy + MARGIN;
                                    let max_x = (wx + ww - w - MARGIN).max(min_x);
                                    let max_y = (wy + wh - h - MARGIN).max(min_y);
                                    let x = (drag.start_x + dx).clamp(min_x, max_x);
                                    let y = (drag.start_y + dy).clamp(min_y, max_y);
                                    editor.rect.0 = x;
                                    editor.rect.1 = y;
                                }
                            }
                        }
                        geometry_dirty = true;
                    }
                    WindowDragKind::EditorResize => {
                        if let Some(id) = drag.item {
                            if let Ok(mut guard) = shared.lock() {
                                if let Some(editor) = guard.editors.get_mut(&id) {
                                    let x = editor.rect.0;
                                    let y = editor.rect.1;
                                    let max_w = (wx + ww - x - MARGIN).max(EDITOR_MIN_W);
                                    let max_h = (wy + wh - y - MARGIN).max(EDITOR_MIN_H);
                                    let w = (drag.start_w + dx).clamp(EDITOR_MIN_W, max_w);
                                    let h = (drag.start_h + dy).clamp(EDITOR_MIN_H, max_h);
                                    editor.rect.2 = w;
                                    editor.rect.3 = h;
                                }
                            }
                        }
                        geometry_dirty = true;
                    }
                }
            }
        }
    }

    // ── 2. 胶囊按压 / 拖动 ──
    if let Some(press) = wanx_todo::press_info() {
        let dy = cursor_y - press.start_cursor_y;
        let mut dragging = press.dragging;
        if left_down && !dragging && dy.abs() >= TODO_DRAG_THRESHOLD {
            dragging = true;
            wanx_todo::set_press_dragging();
            if matches!(press.target, PressTarget::Item(_)) {
                if let Ok(mut guard) = shared.lock() {
                    guard.begin_item_drag();
                }
            }
        }
        if dragging {
            match press.target {
                PressTarget::Main => {
                    if let Ok(mut guard) = shared.lock() {
                        let target = press.start_y + dy;
                        guard.main_y = Some(clamp_main_y(&guard, target));
                        guard.item_anim_y.clear();
                    }
                    geometry_dirty = true;
                }
                PressTarget::Item(id) => {
                    if let Ok(mut guard) = shared.lock() {
                        guard.drag_item_to(id, press.start_y + dy);
                        guard.step_item_animations(Some(id));
                    }
                    geometry_dirty = true;
                }
            }
        }
        if !left_down {
            if dragging {
                match press.target {
                    PressTarget::Main => {
                        if let Ok(mut guard) = shared.lock() {
                            let y = guard.main_y.unwrap_or(0.0).round() as i32;
                            if guard.data.main_y != Some(y) {
                                guard.data.main_y = Some(y);
                                guard.data.save();
                            }
                        }
                    }
                    PressTarget::Item(_) => {
                        // 松手：被拖项从当前 y 缓动吸附到最终槽位。
                        let still = shared
                            .lock()
                            .map(|mut g| g.step_animations())
                            .unwrap_or(false);
                        wanx_todo::set_anim_active(still);
                        geometry_dirty = true;
                    }
                }
            } else {
                match press.target {
                    PressTarget::Main => {
                        close_todo_popup(windows);
                        // 展开 / 折叠均以动画过渡（子胶囊原位渐显 / 渐隐）。
                        if let Ok(mut guard) = shared.lock() {
                            guard.toggle_expanded();
                        }
                        wanx_todo::request_refresh();
                        geometry_dirty = true;
                    }
                    PressTarget::Item(id) => {
                        // 点击小胶囊：未打开则打开其编辑窗口，已打开则关闭（可同时打开多个）。
                        wanx_todo::push_command(wanx_todo::TodoCommand::ToggleEditor(id));
                    }
                }
            }
            wanx_todo::end_press();
        }
    }

    // ── 3. 动画推进（无按压且无窗口拖动时逐帧推进）──
    if wanx_todo::anim_active()
        && wanx_todo::press_info().is_none()
        && !wanx_todo::window_drag_active()
    {
        let (still, expand_ids, finished_editors, reveal_moved) = shared
            .lock()
            .map(|mut g| {
                let ids = g.expand_active_ids();
                let before = g.reveal;
                let still = g.step_animations();
                let finished = g.take_finished_editors();
                (still, ids, finished, g.reveal != before)
            })
            .unwrap_or((false, Vec::new(), Vec::new(), false));
        if !expand_ids.is_empty() {
            // 悬停展开 / 折叠关闭按钮动画：逐帧刷新对应子胶囊窗口内滑动位置。
            notify_todo_item_views(windows, cx, &expand_ids);
        }
        if reveal_moved {
            // 展开 / 折叠渐显动画逐帧同步各子胶囊视图：按最新渐显进度刷新透明度，
            // 尚未开始渐显或已完全渐隐的窗口保持隐藏，各条目纵向位置始终固定。
            sync_todo_item_views_now(windows, cx);
        }
        if !finished_editors.is_empty() {
            // 折叠动画完成的编辑窗口：销毁窗口并释放视图 / 输入控件 / 渲染资源，
            // 避免保留隐藏窗口长期占用内存；再次打开时按需重新创建。
            for id in &finished_editors {
                destroy_todo_editor_window(windows, cx, *id);
            }
            wanx_todo::request_refresh();
            windows.mark_repaint();
        }
        geometry_dirty = true;
        if !still {
            wanx_todo::set_anim_active(false);
            let need_refresh = shared
                .lock()
                .map(|g| !g.shows_items())
                .unwrap_or(false);
            if need_refresh {
                wanx_todo::request_refresh();
            }
        }
    }

    if geometry_dirty {
        apply_todo_geometry(windows, &shared, cx);
    }
}

/// 悬停检测（主循环每轮调用）：按全局光标位置与主胶囊 / 子胶囊实际绘制区域判定悬停，
/// 统一驱动主胶囊样式、子胶囊按钮 hover 高亮与关闭按钮向屏幕内侧滑出 / 滑回。
/// 不依赖 GPUI 窗口内 hover 事件，避免窗口滑动或光标移出后 hover 残留。
/// 返回 true 表示悬停状态或展开目标发生变化，需要刷新视图。
pub fn poll_todo_item_hover(windows: &HostWindows, ids: &mut Vec<u64>) -> bool {
    let Some(shared) = windows.todo_shared() else {
        return false;
    };
    let Ok(mut guard) = shared.lock() else {
        return false;
    };
    let (cursor_x, cursor_y) = win32::cursor_logical();
    let mut changed = false;

    // 主胶囊 hover：始终按主胶囊实际矩形判定（收起状态下子胶囊不显示时同样生效）。
    let main_hover = if guard.hidden_fullscreen {
        false
    } else {
        let (x, y, w, h) = capsule_bounds_logical(&guard);
        cursor_x >= x && cursor_x <= x + w && cursor_y >= y && cursor_y <= y + h
    };
    if guard.main_hovered != main_hover {
        guard.main_hovered = main_hover;
        changed = true;
    }

    if guard.hidden_fullscreen || !guard.shows_items() {
        let mut expand_changed = false;
        for target in guard.item_expand_target.values_mut() {
            if *target != 0.0 {
                *target = 0.0;
                expand_changed = true;
            }
        }
        for v in guard.item_capsule_hover.values_mut() {
            if *v {
                *v = false;
                changed = true;
            }
        }
        for v in guard.item_close_hover.values_mut() {
            if *v {
                *v = false;
                changed = true;
            }
        }
        if expand_changed {
            wanx_todo::kick_anim();
            changed = true;
        }
        return changed;
    }

    let (wx, _wy, ww, _wh) = win32::primary_work_area_logical();
    let work_left = wx;
    let work_right = wx + ww;
    let side_left = guard.settings.dock_side == wanx_todo::DockSide::Left;
    ids.clear();
    ids.extend(guard.data.visible_items().map(|it| it.id));
    for id in ids.iter() {
        let width = guard.item_width(*id).max(ITEM_H);
        let expand_t = guard.item_expand_t(*id);
        let reveal = wanx_todo::view::CLOSE_BTN_W * expand_t;
        let Some((px, py, pw, ph)) = wanx_todo::item_painted_bounds_logical(&guard, *id, width)
        else {
            // 展开 / 折叠中未显示的子胶囊：清除悬停态并取消其关闭按钮展开目标。
            if guard.item_capsule_hover.insert(*id, false) == Some(true) {
                changed = true;
            }
            if guard.item_close_hover.insert(*id, false) == Some(true) {
                changed = true;
            }
            if guard.item_expand_target.get(id).copied().unwrap_or(0.0) != 0.0 {
                guard.set_item_expand_target(*id, false);
                changed = true;
            }
            continue;
        };
        // 胶囊本体与关闭按钮区的实际屏幕范围（贴边侧为屏幕边缘）。
        let (cap_x0, cap_x1, close_x0, close_x1) = if side_left {
            let cap_x0 = work_left + reveal;
            (cap_x0, cap_x0 + width, work_left, work_left + reveal)
        } else {
            let cap_x1 = work_right - reveal;
            (cap_x1 - width, cap_x1, work_right - reveal, work_right)
        };
        let in_y = cursor_y >= py && cursor_y <= py + ph;
        let cap_hover = in_y && cursor_x >= cap_x0 && cursor_x <= cap_x1;
        let close_hover = expand_t > 0.01 && in_y && cursor_x >= close_x0 && cursor_x <= close_x1;
        if guard.item_capsule_hover.get(id).copied().unwrap_or(false) != cap_hover {
            guard.item_capsule_hover.insert(*id, cap_hover);
            changed = true;
        }
        if guard.item_close_hover.get(id).copied().unwrap_or(false) != close_hover {
            guard.item_close_hover.insert(*id, close_hover);
            changed = true;
        }
        // 按实际绘制区域判断是否触发展开：折叠时预留的关闭区透明部分不触发。
        let hovered_painted =
            cursor_x >= px && cursor_x <= px + pw && cursor_y >= py && cursor_y <= py + ph;
        let target = guard.item_expand_target.get(id).copied().unwrap_or(0.0);
        let want = if hovered_painted { 1.0 } else { 0.0 };
        if (target - want).abs() > 0.5 {
            guard.set_item_expand_target(*id, hovered_painted);
            changed = true;
        }
    }
    // 清理已删除 / 隐藏对象的悬停状态。
    guard.item_capsule_hover.retain(|id, _| ids.contains(id));
    guard.item_close_hover.retain(|id, _| ids.contains(id));
    changed
}

/// 悬停状态变化后通知主胶囊与全部子胶囊视图重绘（视图直接读取共享 hover 状态）。
pub fn notify_todo_hover_views(windows: &HostWindows, cx: &mut App) {
    if let Ok(guard) = windows.todo_capsule_view.lock() {
        if let Some(handle) = guard.as_ref() {
            let _ = handle.update(cx, |_view, _window, cx| cx.notify());
        }
    }
    let handles: Vec<WindowHandle<TodoItemCapsuleView>> = windows
        .todo_item_views
        .lock()
        .map(|map| map.values().copied().collect())
        .unwrap_or_default();
    for handle in handles {
        let _ = handle.update(cx, |_view, _window, cx| cx.notify());
    }
}

/// 数据或显示状态变化后刷新胶囊（含重新定位）、全部小胶囊独立窗口、菜单与编辑窗口。
pub fn refresh_todo(windows: &HostWindows, cx: &mut App) {
    // 空闲刷新（无拖动 / 排序动画）时清理可能残留的动画位置，确保数据增删改后按槽位重新定位。
    if !wanx_todo::gesture_active() && !wanx_todo::anim_active() {
        if let Some(shared) = windows.todo_shared() {
            if let Ok(mut guard) = shared.lock() {
                guard.item_anim_y.clear();
            }
        }
    }
    if let Ok(guard) = windows.todo_capsule_view.lock() {
        if let Some(handle) = guard.as_ref() {
            let _ = handle.update(cx, |view, window, cx| view.refresh(window, cx));
        }
    }
    // 小胶囊窗口跟随主胶囊（宽度、贴边侧、展开状态、标题均可能变化）。
    sync_todo_item_windows(windows, cx);
    if let Ok(guard) = windows.todo_popup_view.lock() {
        if let Some(handle) = guard.as_ref() {
            let _ = handle.update(cx, |view, window, cx| view.refresh(window, cx));
        }
    }
    sync_todo_editor_windows(windows, cx);
}

/// 同步对象编辑窗口：移除已删除对象的窗口与状态，并刷新其余编辑窗口视图。
fn sync_todo_editor_windows(windows: &HostWindows, cx: &mut App) {
    let Some(shared) = windows.todo_shared() else {
        return;
    };
    let ids: HashSet<u64> = match shared.lock() {
        Ok(g) => g.data.items.iter().map(|it| it.id).collect(),
        Err(_) => return,
    };
    if let Ok(mut g) = shared.lock() {
        g.editors.retain(|id, _| ids.contains(id));
    }
    // 移除已删除对象的编辑窗口。
    let stale: Vec<(u64, WindowHandle<TodoEditorView>)> = {
        let Ok(mut map) = windows.todo_editor_views.lock() else {
            return;
        };
        let stale_ids: Vec<u64> = map
            .keys()
            .copied()
            .filter(|id| !ids.contains(id))
            .collect();
        stale_ids
            .into_iter()
            .filter_map(|id| map.remove(&id).map(|h| (id, h)))
            .collect()
    };
    if !stale.is_empty() {
        let stale_ids: Vec<u64> = stale.iter().map(|(id, _)| *id).collect();
        if let Ok(mut hwnds) = windows.todo_editor_hwnds.lock() {
            for id in stale_ids {
                hwnds.remove(&id);
            }
        }
        for (_, handle) in stale {
            let _ = handle.update(cx, |_, window, _cx| window.remove_window());
        }
    }
    let handles: Vec<WindowHandle<TodoEditorView>> = windows
        .todo_editor_views
        .lock()
        .map(|map| map.values().copied().collect())
        .unwrap_or_default();
    for handle in handles {
        let _ = handle.update(cx, |view, _window, cx| view.refresh(cx));
    }
}

/// 全屏避让检测：当设置开启且前台存在全屏程序时请求隐藏贴边胶囊，
/// 退出全屏后恢复。返回 true 表示隐藏状态发生变化，需要刷新窗口显隐。
pub fn poll_todo_fullscreen(windows: &HostWindows) -> bool {
    let Some(shared) = windows.todo_shared() else {
        return false;
    };
    let Ok(mut guard) = shared.lock() else {
        return false;
    };
    // 未开启全屏避让且当前未处于隐藏状态：无需查询前台窗口，直接跳过系统调用。
    if !guard.settings.hide_in_fullscreen {
        if guard.hidden_fullscreen {
            guard.hidden_fullscreen = false;
            return true;
        }
        return false;
    }
    let active = win32::fullscreen_foreground_active();
    let want_hide = active;
    if guard.hidden_fullscreen == want_hide {
        return false;
    }
    guard.hidden_fullscreen = want_hide;
    true
}

/// 应用全屏避让状态：隐藏 / 恢复主胶囊与全部小胶囊窗口。
pub fn apply_todo_fullscreen(windows: &HostWindows, _cx: &mut App) {
    let Some(shared) = windows.todo_shared() else {
        return;
    };
    let hidden = shared
        .lock()
        .map(|g| g.hidden_fullscreen)
        .unwrap_or(false);
    if hidden {
        close_todo_popup(windows);
        if let Some(hwnd) = windows.todo_capsule_hwnd() {
            win32::hide(hwnd as *mut core::ffi::c_void);
        }
        let hwnds: Vec<isize> = shared
            .lock()
            .map(|g| g.item_hwnd.values().copied().collect())
            .unwrap_or_default();
        for hwnd in hwnds {
            if hwnd != 0 {
                win32::hide(hwnd as *mut core::ffi::c_void);
            }
        }
    } else if let Some(hwnd) = windows.todo_capsule_hwnd() {
        let ptr = hwnd as *mut core::ffi::c_void;
        win32::show_overlay_no_activate(ptr);
        win32::request_repaint(ptr);
        wanx_todo::request_refresh();
    }
    windows.mark_repaint();
}

/// 打开待办记事管理菜单（右键主胶囊触发）。
pub fn open_todo_popup(windows: &HostWindows, cx: &mut App) {
    let opened = if let Ok(guard) = windows.todo_popup_view.lock() {
        if let Some(handle) = guard.as_ref() {
            handle
                .update(cx, |view, window, cx| view.open(window, cx))
                .is_ok()
        } else {
            false
        }
    } else {
        false
    };
    if opened {
        windows.todo_popup_open.store(true, Ordering::Release);
        windows.mark_repaint();
    }
}

/// 关闭待办记事管理菜单（退出按钮 / 左键胶囊 / 失焦）。
pub fn close_todo_popup(windows: &HostWindows) {
    windows.todo_popup_open.store(false, Ordering::Release);
    if let Some(hwnd) = windows.todo_popup_hwnd() {
        win32::hide(hwnd as *mut core::ffi::c_void);
    }
}

/// 管理菜单当前是否仍为前台窗口（用于失焦自动关闭）。
pub fn todo_popup_focused(windows: &HostWindows) -> bool {
    match windows.todo_popup_hwnd() {
        Some(hwnd) => win32::foreground_is(hwnd as *mut core::ffi::c_void),
        None => false,
    }
}

/// 打开指定待办 / 记事对象的编辑窗口（每个对象独立窗口，关闭后保留窗口句柄以便复用）。
pub fn open_todo_editor(windows: &HostWindows, cx: &mut App, id: u64) {
    let Some(shared) = windows.todo_shared() else {
        return;
    };
    if shared
        .lock()
        .map(|g| g.data.item(id).is_none())
        .unwrap_or(true)
    {
        return;
    }
    // 已有窗口句柄：已打开则仅激活到前台，否则复位状态并重新播放展开动画。
    let handle = windows
        .todo_editor_views
        .lock()
        .ok()
        .and_then(|map| map.get(&id).copied());
    if let Some(handle) = handle {
        let already_open = shared
            .lock()
            .map(|g| g.is_editing(id))
            .unwrap_or(false);
        if already_open {
            if let Some(hwnd) = windows.todo_editor_hwnd_for(id) {
                if hwnd != 0 {
                    win32::show_ready(hwnd as *mut core::ffi::c_void, true);
                }
            }
            return;
        }
        if handle
            .update(cx, |view, window, cx| view.open(window, cx))
            .is_ok()
        {
            windows.mark_repaint();
            wanx_todo::request_refresh();
        }
        return;
    }
    // 首次打开：异步创建独立窗口。
    let pending = windows
        .todo_editor_pending
        .lock()
        .map(|set| set.contains(&id))
        .unwrap_or(false);
    if pending {
        return;
    }
    if let Ok(mut set) = windows.todo_editor_pending.lock() {
        set.insert(id);
    }
    spawn_todo_editor_window(windows, cx, id);
}

/// 为指定对象创建独立的编辑窗口（初始隐藏，创建完成后立即播放展开动画）。
fn spawn_todo_editor_window(windows: &HostWindows, cx: &mut App, id: u64) {
    let Some(shared) = windows.todo_shared() else {
        if let Ok(mut set) = windows.todo_editor_pending.lock() {
            set.remove(&id);
        }
        return;
    };
    let win_ret = windows.clone();
    let win_hwnds = windows.clone();
    let shared_view = shared.clone();
    // 初始创建尺寸取动画起点（目标左上角 1×1）：GPUI 首次激活时即便回放初始 placement，
    // 也与展开动画起点一致，不会在默认居中位置闪现一帧。
    let (sx, sy) = shared
        .lock()
        .ok()
        .and_then(|g| editor_target_rect_for(&g, id))
        .map(|target| {
            let (x, y, _, _) = editor_anim_bounds(target, 0.0);
            (x, y)
        })
        .unwrap_or((0.0, 0.0));
    let bounds = Bounds {
        origin: gpui::point(px(sx), px(sy)),
        size: gpui::size(px(1.0), px(1.0)),
    };
    let open = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            kind: WindowKind::PopUp,
            titlebar: None,
            focus: false,
            show: false,
            is_resizable: false,
            is_movable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            // 折叠 / 失焦动画期间仍需高帧率，避免 ~30fps 限制导致收缩卡顿。
            inactive_frame_interval: None,
            ..Default::default()
        },
        move |window, cx| {
            window.set_background_appearance(WindowBackgroundAppearance::Transparent);
            let hwnd = win32::window_hwnd(window).unwrap_or(std::ptr::null_mut());
            if !hwnd.is_null() {
                win32::apply_round_borderless(hwnd);
                win32::set_overlay_tool_window(hwnd, false);
                if let Ok(mut g) = win_hwnds.todo_editor_hwnds.lock() {
                    g.insert(id, hwnd as isize);
                }
            }
            let hwnd_isize = hwnd as isize;
            cx.new(|cx| TodoEditorView::new(shared_view.clone(), hwnd_isize, id, window, cx))
        },
    );
    cx.spawn(async move |cx| {
        let handle = open.await.ok();
        let _ = cx.update(|cx| {
            if let Ok(mut set) = win_ret.todo_editor_pending.lock() {
                set.remove(&id);
            }
            let Some(handle) = handle else {
                if let Ok(mut g) = win_ret.todo_editor_hwnds.lock() {
                    g.remove(&id);
                }
                return;
            };
            // 窗口创建期间工具可能已被卸载或对象已被删除：直接销毁，不登记句柄。
            let still_needed = win_ret
                .todo_shared()
                .and_then(|s| s.lock().ok().map(|g| g.data.item(id).is_some()))
                .unwrap_or(false);
            if !still_needed {
                let _ = handle.update(cx, |_, window, _cx| window.remove_window());
                if let Ok(mut g) = win_ret.todo_editor_hwnds.lock() {
                    g.remove(&id);
                }
                return;
            }
            if let Ok(mut map) = win_ret.todo_editor_views.lock() {
                map.insert(id, handle);
            }
            let _ = handle.update(cx, |view, window, cx| view.open(window, cx));
            win_ret.mark_repaint();
            wanx_todo::request_refresh();
        });
    })
    .detach();
}

/// 点击小胶囊切换：未打开则打开，已打开则关闭该对象的编辑窗口。
pub fn toggle_todo_editor(windows: &HostWindows, cx: &mut App, id: u64) {
    let is_open = windows
        .todo_shared()
        .and_then(|s| s.lock().ok().map(|g| g.is_editing(id)))
        .unwrap_or(false);
    if is_open {
        close_todo_editor(windows, cx, id);
    } else {
        open_todo_editor(windows, cx, id);
    }
}

/// 关闭指定对象的编辑窗口（收起按钮 / 失焦 / 对象被删除）：播放向左上缩小并渐隐的
/// 消失动画，动画结束后由主循环销毁窗口并移除状态（再次点击可重新展开）。
/// 窗口状态已不存在（或尚未登记）时直接销毁兜底。
pub fn close_todo_editor(windows: &HostWindows, cx: &mut App, id: u64) {
    let Some(shared) = windows.todo_shared() else {
        return;
    };
    let (started, closing) = match shared.lock() {
        Ok(mut guard) => {
            if guard.editors.contains_key(&id) {
                (guard.close_editor(id), true)
            } else {
                (false, false)
            }
        }
        Err(_) => (false, false),
    };
    if started || closing {
        return;
    }
    force_close_todo_editor(windows, cx, id);
}

/// 彻底销毁指定对象的编辑窗口并释放其视图、输入控件与渲染资源（不播放动画）。
fn destroy_todo_editor_window(windows: &HostWindows, cx: &mut App, id: u64) {
    if let Ok(mut g) = windows.todo_editor_hwnds.lock() {
        g.remove(&id);
    }
    let handle = windows
        .todo_editor_views
        .lock()
        .ok()
        .and_then(|mut map| map.remove(&id));
    if let Some(handle) = handle {
        let _ = handle.update(cx, |_, window, _cx| window.remove_window());
    }
}

/// 立即销毁并关闭指定对象的编辑窗口（不播放折叠动画，工具卸载 / 强制清理时使用）。
pub fn force_close_todo_editor(windows: &HostWindows, cx: &mut App, id: u64) {
    destroy_todo_editor_window(windows, cx, id);
    if let Some(shared) = windows.todo_shared() {
        if let Ok(mut guard) = shared.lock() {
            guard.editors.remove(&id);
        }
        wanx_todo::request_refresh();
    }
}

/// 立即隐藏全部对象编辑窗口并清空共享编辑状态（卸载工具时使用）。
pub fn force_close_all_todo_editors(windows: &HostWindows) {
    let hwnds: Vec<isize> = windows
        .todo_editor_hwnds
        .lock()
        .map(|g| g.values().copied().collect())
        .unwrap_or_default();
    for hwnd in hwnds {
        if hwnd != 0 {
            win32::hide(hwnd as *mut core::ffi::c_void);
        }
    }
    if let Some(shared) = windows.todo_shared() {
        if let Ok(mut guard) = shared.lock() {
            guard.editors.clear();
        }
    }
}

/// 编辑窗口失焦关闭轮询（主循环每轮调用）：
/// - 前台为任意本工具编辑窗口 / 管理菜单：视为内部切换，不关闭任何窗口（支持多窗口同时打开）；
/// - 前台为其他程序：关闭全部「未置顶」且已完成展开的编辑窗口，置顶窗口保留。
pub fn poll_todo_editor_blur(windows: &HostWindows, cx: &mut App) {
    let Some(shared) = windows.todo_shared() else {
        return;
    };
    let open_unpinned: Vec<u64> = match shared.lock() {
        Ok(g) => g
            .editors
            .iter()
            .filter(|(_, e)| !e.closing && !e.pinned && e.anim >= 0.999)
            .map(|(id, _)| *id)
            .collect(),
        Err(_) => return,
    };
    if open_unpinned.is_empty() {
        return;
    }
    let fg = win32::foreground_hwnd();
    if fg == 0 {
        return;
    }
    if let Some(popup) = windows.todo_popup_hwnd() {
        if popup as isize == fg {
            return;
        }
    }
    let hwnds = windows.todo_editor_hwnd_snapshot();
    if hwnds.values().any(|&hwnd| hwnd as isize == fg) {
        return;
    }
    // 主胶囊与小胶囊也是本工具窗口：点击它们（如切换 / 收起编辑窗口）时不应按失焦关闭。
    // 小胶囊窗口被点击时会成为前台窗口，若不排除会把「再次点击关闭」误判为失焦后重新打开。
    if windows.todo_capsule_hwnd() == Some(fg) {
        return;
    }
    if shared
        .lock()
        .map(|g| g.item_hwnd.values().any(|&h| h == fg))
        .unwrap_or(false)
    {
        return;
    }
    for id in open_unpinned {
        close_todo_editor(windows, cx, id);
    }
}
