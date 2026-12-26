//! WanxTools 设置界面：左侧菜单（系统设置 / 主题设置 / 工具箱 / 工具设置），右侧具体配置。
//! 全局界面与元素统一使用 8px 圆角；内容超出高度时支持上下滚动。

use crate::host::{
    HostEvent, HostWindows, hide_settings, mount_launcher, mount_mouse, mount_shot, mount_stats,
    unmount_launcher, unmount_mouse, unmount_shot, unmount_stats,
};
use gpui::{
    Animation, AnimationExt, AppContext, Bounds, ClickEvent, Context, Corners, DispatchPhase, Div,
    DragMoveEvent, ElementId, Entity, FocusHandle, FontWeight, InteractiveElement, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point,
    ScrollHandle, SharedString, Stateful, StatefulInteractiveElement, Subscription, Window,
    WindowControlArea, actions, canvas, div, fill, img, point, prelude::*, px, relative, rgb, rgba,
    size,
};
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, OnceLock, mpsc};
use std::time::{Duration, Instant};
use wanx_core::{
    Config, ConfigSaver, Hotkey, MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_WIN, TOOL_REGISTRY, ThemeMode,
    normalize_hotkey, parse_hotkey,
};
use wanx_hotkey::RouteTable;
use wanx_launcher::index::refresh_start_menu_cache;
use wanx_launcher::{
    CustomCommand, LaunchHistoryEntry, LauncherCommand, LauncherSettings, QuickLaunchItem,
    StartMenuApp,
};
use wanx_shot::ShotSettings;
use wanx_stats::{
    ChartRange, MouseDayPoint, StatsSettings, axis_scale, format_axis_value, mouse_series,
    x_label_indices,
};
use wanx_ui::{Palette, RADIUS, TextInput, win32};

actions!(wanx_settings, [OpenLauncherAction]);

/// 窗口透明度取值范围（轨道宽度随卡片铺满，运行时记录）。
const OPACITY_MIN: f32 = 0.35;
const OPACITY_MAX: f32 = 1.0;

/// 设置页快速启动宫格：单格宽 88（图标 50 + 名称两行 + 内边距与边框）、间距 10。
const QUICK_TILE_W: f32 = 88.0;
/// 单格高度：内边距 8*2 + 边框 1*2 + 图标 50 + 间距 6 + 名称 30。
const QUICK_TILE_H: f32 = 104.0;
const QUICK_GAP: f32 = 10.0;
/// 补位动画时长（毫秒）。
const QUICK_SLIDE_MS: u64 = 170;

/// 右面板滚动条几何参数。
const SCROLLBAR_PAD: f32 = 6.0;
const SCROLLBAR_MIN_THUMB: f32 = 36.0;
const SCROLLBAR_THUMB_W: f32 = 6.0;
const SCROLLBAR_THUMB_W_ACTIVE: f32 = 8.0;
/// 右侧面板外层留白宽度（`render_right` 的 16px 内边距），滚动条在其间居中摆放。
const SCROLLBAR_GUTTER_OFFSET: f32 = 14.0;

/// 依据 `ScrollHandle` 的当前视口高度、内容高度与偏移量计算滚动条几何；
/// 内容未超出视口时返回 None（不绘制滚动条）。
fn scrollbar_geometry(scroll: &ScrollHandle) -> Option<ScrollbarGeometry> {
    let viewport_h = f32::from(scroll.bounds().size.height);
    let max_scroll = f32::from(scroll.max_offset().y);
    if viewport_h <= 1.0 || max_scroll <= 0.5 {
        return None;
    }
    let scrolled = (-f32::from(scroll.offset().y)).clamp(0.0, max_scroll);
    let track_h = (viewport_h - SCROLLBAR_PAD * 2.0).max(1.0);
    let content_h = viewport_h + max_scroll;
    let thumb_h =
        (track_h * viewport_h / content_h).clamp(SCROLLBAR_MIN_THUMB.min(track_h), track_h);
    let travel = (track_h - thumb_h).max(0.0);
    let ratio = (scrolled / max_scroll).clamp(0.0, 1.0);
    Some(ScrollbarGeometry {
        pad: SCROLLBAR_PAD,
        track_h,
        thumb_top: SCROLLBAR_PAD + travel * ratio,
        thumb_h,
        travel,
        max_scroll,
    })
}

/// 直接写入纵向滚动偏移（传入负值表示向下滚动）。
fn set_scroll_offset_y(scroll: &ScrollHandle, y: f32) {
    let offset = scroll.offset();
    scroll.set_offset(point(offset.x, px(y)));
}

/// 在独立线程运行系统模态对话框（颜色选择 / 文件选择 / 文件夹选择），并在结果返回后
/// 切回 GPUI 主线程应用。
///
/// GPUI 0.3 的 `on_input` 会在持有 `App` 可变借用的状态下分派鼠标事件；若在 `on_click`
/// 中直接调用 `ChooseColorW` 等模态 API，其嵌套消息循环会重入 GPUI 的前台任务队列或
/// 窗口过程，触发 `RefCell already borrowed` panic 导致闪退。独立线程运行可彻底避免重入，
/// 因此 `owner` 固定为空（跨线程不能把 GPUI 窗口句柄作为所有者）。
fn run_system_dialog<R>(
    cx: &mut Context<SettingsView>,
    dialog: impl FnOnce() -> Option<R> + Send + 'static,
    apply: impl FnOnce(&mut SettingsView, R, &mut Window, &mut Context<SettingsView>) + 'static,
) where
    R: Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(dialog());
    });
    cx.spawn(async move |this, cx| {
        let result = cx
            .background_executor()
            .spawn(async move { rx.recv().ok().flatten() })
            .await;
        if let Some(value) = result {
            let _ = this.update_in(cx, |view, window, cx| apply(view, value, window, cx));
        }
    })
    .detach();
}

/// 系统颜色对话框锚点：显示在点击的按钮（点击位置）下方，单位为屏幕物理像素。
fn dialog_anchor_below_click(window: &Window, event: &ClickEvent) -> Option<(i32, i32)> {
    let pos = event.position();
    let bounds = window.bounds();
    let scale = window.scale_factor();
    let x = ((bounds.origin.x.as_f32() + pos.x.as_f32()) * scale).round() as i32;
    let y = ((bounds.origin.y.as_f32() + pos.y.as_f32()) * scale).round() as i32;
    // 按钮高度约 26 逻辑像素：对话框顶部落在按钮下沿下方约 4px，左侧相对点击位置略微左移。
    Some((
        x - (16.0 * scale).round() as i32,
        y + (17.0 * scale).round() as i32,
    ))
}

/// 两个 0xRRGGBB 颜色按 `t`（`b` 的权重）混合。
fn mix_color(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |shift: u32| -> u32 {
        let x = ((a >> shift) & 0xff) as f32;
        let y = ((b >> shift) & 0xff) as f32;
        ((x + (y - x) * t).round() as i32).clamp(0, 255) as u32
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// 滚动条几何（逻辑像素）。
#[derive(Clone, Copy)]
struct ScrollbarGeometry {
    pad: f32,
    track_h: f32,
    thumb_top: f32,
    thumb_h: f32,
    travel: f32,
    max_scroll: f32,
}

/// 滚动条拖拽状态。
#[derive(Clone, Copy)]
struct ScrollbarDrag {
    start_y: f32,
    start_scroll: f32,
    travel: f32,
    max_scroll: f32,
}

/// 快速启动项拖拽排序载荷。
#[derive(Clone)]
struct QuickDrag {
    from: usize,
}

/// 鼠标工具设置页的颜色项标识。
#[derive(Clone, Copy)]
enum MouseColorField {
    ClickLeft,
    ClickMiddle,
    ClickRight,
    Trail(usize),
    Highlighter,
    FindRing,
}

/// 单格补位动画：从 (dx, dy) 的偏移量回到 0（ease-out quint）。
#[derive(Clone, Copy)]
struct QuickSlide {
    ticket: u64,
    dx: f32,
    dy: f32,
    started: Instant,
}

impl QuickSlide {
    fn remaining(&self, now: Instant) -> (f32, f32) {
        let t = (now.saturating_duration_since(self.started).as_secs_f32()
            / (QUICK_SLIDE_MS as f32 / 1000.0))
            .clamp(0.0, 1.0);
        if t >= 1.0 {
            return (0.0, 0.0);
        }
        let remain = (1.0 - t).powi(5);
        (self.dx * remain, self.dy * remain)
    }
}

/// 设置页快速启动宫格拖动中的排序预览状态。
struct QuickDragState {
    source_target: String,
    /// 拖动开始前的顺序，取消拖动时恢复。
    origin: Vec<QuickLaunchItem>,
    grid_bounds: Bounds<Pixels>,
    last_pos: Point<Pixels>,
}

/// 宫格槽位坐标（相对宫格内容区左上角）。
fn quick_slot_xy(slot: usize, cols: usize) -> (f32, f32) {
    let cols = cols.max(1);
    let col = slot % cols;
    let row = slot / cols;
    (
        col as f32 * (QUICK_TILE_W + QUICK_GAP),
        row as f32 * (QUICK_TILE_H + QUICK_GAP),
    )
}

/// 根据宫格可用宽度计算每行列数。
fn quick_columns(grid_width: f32) -> usize {
    let pitch = QUICK_TILE_W + QUICK_GAP;
    (((grid_width + QUICK_GAP) / pitch).floor() as usize).max(1)
}

/// 把窗口坐标换算为最近槽位下标。
fn quick_slot_at(pos: Point<Pixels>, bounds: Bounds<Pixels>, cols: usize, len: usize) -> usize {
    if len <= 1 {
        return 0;
    }
    let rel_x: f32 = (pos.x - bounds.origin.x).into();
    let rel_y: f32 = (pos.y - bounds.origin.y).into();
    let pitch_x = QUICK_TILE_W + QUICK_GAP;
    let pitch_y = QUICK_TILE_H + QUICK_GAP;
    let col = ((rel_x - QUICK_TILE_W * 0.5) / pitch_x)
        .round()
        .clamp(0.0, (cols.max(1) - 1) as f32) as usize;
    let row = ((rel_y - QUICK_TILE_H * 0.5) / pitch_y).round().max(0.0) as usize;
    (row * cols.max(1) + col).min(len - 1)
}

/// 拖拽时跟随指针的浮动标签。
struct DragGhost {
    label: String,
    palette: Palette,
}

impl Render for DragGhost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(10.))
            .py(px(5.))
            .rounded(px(RADIUS))
            .bg(rgb(self.palette.panel_3))
            .border_1()
            .border_color(rgb(self.palette.accent))
            .text_size(px(11.))
            .text_color(rgb(self.palette.text))
            .child(self.label.clone())
    }
}

pub struct SettingsView {
    config: Config,
    saver: ConfigSaver,
    ls: LauncherSettings,
    palette: Palette,
    menu: String,
    host: HostWindows,
    tx: mpsc::Sender<HostEvent>,
    launcher_tx: mpsc::Sender<LauncherCommand>,
    routes: RouteTable,
    capture_focus: FocusHandle,
    capture_open: bool,
    capture_error: Option<String>,
    /// 快捷键录制弹窗当前正在绑定快捷键的工具 ID。
    capture_tool_id: String,
    max_results_input: Entity<TextInput>,
    placeholder_input: Entity<TextInput>,
    cache_dir_input: Entity<TextInput>,
    cache_migrating: bool,
    cache_notice: Option<String>,
    cmd_name: Entity<TextInput>,
    cmd_keyword: Entity<TextInput>,
    cmd_target: Entity<TextInput>,
    search_dir_input: Entity<TextInput>,
    quick_target_input: Entity<TextInput>,
    start_menu_filter: Entity<TextInput>,
    /// 鼠标工具：排除应用进程名输入框。
    mouse_exclude_input: Entity<TextInput>,
    /// 统计工具：鼠标历史折线图的显示范围与键盘按键排序方向。
    stats_range: ChartRange,
    stats_sort_asc: bool,
    start_menu_apps: Vec<StartMenuApp>,
    start_menu_open: bool,
    opacity_drag: Option<f32>,
    /// 透明度轨道绘制时记录的原点 x 与宽度，用于鼠标位置换算。
    opacity_geom: Rc<Cell<(f32, f32)>>,
    /// 截图遮罩透明度滑块拖动状态与轨道几何。
    shot_mask_drag: bool,
    shot_mask_geom: Rc<Cell<(f32, f32)>>,
    /// 设置页快速启动宫格拖动中的实时排序预览。
    quick_drag_state: Option<QuickDragState>,
    /// 每个快速启动项（按 target）的补位动画。
    quick_slide_anims: HashMap<String, QuickSlide>,
    quick_anim_seq: u64,
    /// 右面板滚动视图句柄与自绘滚动条状态。
    scroll: ScrollHandle,
    scrollbar_bounds: Rc<Cell<Bounds<Pixels>>>,
    scrollbar_hover: bool,
    scrollbar_drag: Option<ScrollbarDrag>,
    error: Option<String>,
    _subs: Vec<Subscription>,
}

impl SettingsView {
    pub fn new(
        config: Config,
        host: HostWindows,
        tx: mpsc::Sender<HostEvent>,
        routes: RouteTable,
        launcher_tx: mpsc::Sender<LauncherCommand>,
        saver: ConfigSaver,
    ) -> impl FnOnce(&mut Context<Self>) -> Self {
        move |cx: &mut Context<Self>| {
            let palette = Palette::from_theme(config.theme.mode, &config.theme.accent);
            let ls = launcher_settings(&config);
            let capture_focus = cx.focus_handle();
            let max_results_input = cx.new(|cx| TextInput::new(cx, &ls.max_results.to_string()));
            let placeholder_input = cx.new(|cx| TextInput::new(cx, &ls.placeholder));
            let cache_dir_input =
                cx.new(|cx| TextInput::new(cx, "自定义缓存根目录路径（留空使用默认位置）"));
            let cmd_name = cx.new(|cx| TextInput::new(cx, "命令名称"));
            let cmd_keyword = cx.new(|cx| TextInput::new(cx, "搜索关键词（空格分隔）"));
            let cmd_target = cx.new(|cx| TextInput::new(cx, "目标路径 / URL / shell:Downloads"));
            let search_dir_input = cx.new(|cx| TextInput::new(cx, "输入搜索目录路径"));
            let quick_target_input = cx.new(|cx| TextInput::new(cx, "应用程序路径 / .lnk / .exe"));
            let start_menu_filter = cx.new(|cx| TextInput::new(cx, "筛选开始菜单应用…"));
            let mouse_exclude_input = cx.new(|cx| TextInput::new(cx, "进程名，如 game.exe"));

            let mut subs = Vec::new();
            subs.push(cx.observe(&max_results_input, |this, input, cx| {
                this.on_number_input(&input, cx);
            }));
            subs.push(cx.observe(&placeholder_input, |this, input, cx| {
                let v = input.read(cx).text();
                // 留空时回退到默认提示文案；输入框保持为空，方便用户继续重新输入。
                let effective = if v.trim().is_empty() {
                    wanx_launcher::default_placeholder()
                } else {
                    v
                };
                if this.ls.placeholder != effective {
                    let mut ls = this.ls.clone();
                    ls.placeholder = effective;
                    this.commit_launcher_settings(ls, cx);
                }
            }));
            subs.push(cx.observe(&start_menu_filter, |this, _input, cx| {
                if this.start_menu_open {
                    cx.notify();
                }
            }));

            let menu = if config.ui.settings_menu.is_empty() {
                "general".into()
            } else {
                config.ui.settings_menu.clone()
            };
            let this = Self {
                config,
                saver,
                ls,
                palette,
                menu,
                host,
                tx,
                launcher_tx,
                routes,
                capture_focus,
                capture_open: false,
                capture_error: None,
                capture_tool_id: wanx_launcher::TOOL_ID.to_string(),
                max_results_input,
                placeholder_input,
                cache_dir_input,
                cache_migrating: false,
                cache_notice: None,
                cmd_name,
                cmd_keyword,
                cmd_target,
                search_dir_input,
                quick_target_input,
                start_menu_filter,
                mouse_exclude_input,
                stats_range: ChartRange::Last7Days,
                stats_sort_asc: false,
                start_menu_apps: Vec::new(),
                start_menu_open: false,
                opacity_drag: None,
                opacity_geom: Rc::new(Cell::new((0.0, 0.0))),
                shot_mask_drag: false,
                shot_mask_geom: Rc::new(Cell::new((0.0, 0.0))),
                quick_drag_state: None,
                quick_slide_anims: HashMap::new(),
                quick_anim_seq: 0,
                scroll: ScrollHandle::new(),
                scrollbar_bounds: Rc::new(Cell::new(Bounds::default())),
                scrollbar_hover: false,
                scrollbar_drag: None,
                error: None,
                _subs: subs,
            };
            this.sync_routes();
            this
        }
    }

    // ───────────────────────────── 配置持久化与同步 ─────────────────────────────

    fn repaint(&self) {
        if let Some(hwnd) = self.host.settings_hwnd() {
            win32::request_repaint(hwnd as *mut core::ffi::c_void);
        }
        self.host.mark_repaint();
    }

    /// 合并写盘、同步快捷键路由并刷新设置界面；不触碰任何工具索引。
    fn persist(&mut self, cx: &mut Context<Self>) {
        self.palette = Palette::from_theme(self.config.theme.mode, &self.config.theme.accent);
        self.config.ui.settings_menu = self.menu.clone();
        self.saver.schedule(&self.config);
        self.sync_routes();
        cx.notify();
        self.repaint();
    }

    /// 主题 / 外观变更：仅同步色板与不透明度，不重建启动器索引。
    fn apply_appearance(&mut self, cx: &mut Context<Self>) {
        self.persist(cx);
        let _ = self.tx.send(HostEvent::UpdateAppearance {
            palette: self.palette,
            opacity: self.ls.opacity,
        });
        // HUD 配色跟随主题：同步最新深色/强调色到鼠标叠加层。
        let _ = self.tx.send(HostEvent::SyncMouse {
            settings: mouse_settings(&self.config),
        });
        // 截图覆盖层主题色跟随主题强调色。
        let _ = self.tx.send(HostEvent::SyncShot {
            settings: shot_settings(&self.config),
            accent: Some(self.palette.accent),
        });
    }

    /// 工具配置变更：按变更类型分发最小同步事件，避免无关重建与磁盘扫描。
    fn commit_launcher_settings(&mut self, ls: LauncherSettings, cx: &mut Context<Self>) {
        if self.ls == ls {
            return;
        }
        let mut only_opacity = self.ls.clone();
        only_opacity.opacity = ls.opacity;
        let opacity_only = only_opacity == ls;
        let reindex = self.ls.index_signature() != ls.index_signature();
        self.ls = ls.clone();
        let mut tool = self.config.tool(wanx_launcher::TOOL_ID);
        tool.settings = ls.to_value();
        self.config.set_tool(wanx_launcher::TOOL_ID, tool);
        self.persist(cx);
        if opacity_only {
            let _ = self.tx.send(HostEvent::SetOpacity(ls.opacity));
        } else {
            let _ = self.tx.send(HostEvent::SyncLauncher {
                settings: ls,
                palette: self.palette,
                reindex,
            });
        }
    }

    fn sync_routes(&self) {
        let routes: Vec<(Hotkey, String)> = self
            .config
            .active_shortcuts()
            .into_iter()
            .filter_map(|(s, id)| parse_hotkey(&s).ok().map(|h| (h, id)))
            .collect();
        if let Ok(mut guard) = self.routes.write() {
            *guard = routes;
        }
    }

    /// 检测目标快捷键是否与软件内其他工具冲突，返回冲突工具名称。
    fn shortcut_conflict(&self, canonical: &str, self_id: &str) -> Option<String> {
        for (id, tool) in &self.config.tools {
            if id == self_id {
                continue;
            }
            let same = tool
                .shortcut
                .as_deref()
                .and_then(|s| normalize_hotkey(s).ok())
                .as_deref()
                == Some(canonical);
            if same {
                let name = wanx_core::tool_meta(id)
                    .map(|m| m.name)
                    .unwrap_or(id.as_str());
                return Some(name.to_string());
            }
        }
        None
    }

    /// 校验并写入工具快捷键；冲突时返回错误说明。
    fn apply_tool_shortcut(
        &mut self,
        tool_id: &str,
        canonical: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if let Some(conflict) = self.shortcut_conflict(canonical, tool_id) {
            return Err(format!("与「{conflict}」冲突，请重新按下"));
        }
        let mut tool = self.config.tool(tool_id);
        if tool.shortcut.as_deref() != Some(canonical) {
            tool.shortcut = Some(canonical.to_string());
            self.config.set_tool(tool_id, tool);
            self.error = None;
            self.persist(cx);
        }
        Ok(())
    }

    /// 把工具快捷键恢复为默认值。
    fn reset_default_shortcut(&mut self, tool_id: &str, cx: &mut Context<Self>) {
        let Some(default) = wanx_core::tool_meta(tool_id).and_then(|m| m.default_shortcut) else {
            return;
        };
        let Ok(hotkey) = parse_hotkey(default) else {
            return;
        };
        let canonical = hotkey.canonical();
        self.capture_open = false;
        self.capture_error = None;
        wanx_hotkey::set_capture_mode(false);
        match self.apply_tool_shortcut(tool_id, &canonical, cx) {
            Ok(()) => {
                self.error = None;
            }
            Err(e) => {
                self.error = Some(e);
            }
        }
        cx.notify();
        self.repaint();
    }

    /// 进入快捷键录制状态：显示小窗、聚焦捕获元素，并暂停全局热键拦截。
    fn begin_shortcut_capture(
        &mut self,
        tool_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.capture_tool_id = tool_id.to_string();
        self.capture_open = true;
        self.capture_error = None;
        self.error = None;
        wanx_hotkey::set_capture_mode(true);
        window.focus(&self.capture_focus, cx);
        cx.notify();
        self.repaint();
    }

    fn cancel_shortcut_capture(&mut self, cx: &mut Context<Self>) {
        if !self.capture_open {
            return;
        }
        self.capture_open = false;
        self.capture_error = None;
        wanx_hotkey::set_capture_mode(false);
        cx.notify();
        self.repaint();
    }

    /// 录制弹窗：收到按键后直接校验绑定；Esc 取消；单独按修饰键时继续等待。
    fn on_capture_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.capture_open {
            return;
        }
        cx.stop_propagation();
        let ks = &event.keystroke;
        let key = ks.key.to_ascii_lowercase();
        if is_modifier_key(&key) {
            return;
        }
        if key == "escape" || key == "esc" {
            self.cancel_shortcut_capture(cx);
            return;
        }
        let mut parts: Vec<String> = Vec::new();
        if ks.modifiers.control {
            parts.push("ctrl".into());
        }
        if ks.modifiers.alt {
            parts.push("alt".into());
        }
        if ks.modifiers.shift {
            parts.push("shift".into());
        }
        if ks.modifiers.platform {
            parts.push("win".into());
        }
        parts.push(key);
        let raw = parts.join("-");
        let Ok(hotkey) = parse_hotkey(&raw) else {
            self.capture_error = Some("不支持的按键，请换一个组合".into());
            cx.notify();
            return;
        };
        let canonical = hotkey.canonical();
        let is_function_key = hotkey
            .key
            .strip_prefix('f')
            .and_then(|n| n.parse::<u8>().ok())
            .is_some_and(|n| (1..=24).contains(&n));
        if hotkey.modifiers == 0 && !is_function_key {
            self.capture_error = Some("请同时按下一个修饰键（Ctrl / Alt / Shift）".into());
            cx.notify();
            return;
        }
        let target_tool = self.capture_tool_id.clone();
        match self.apply_tool_shortcut(&target_tool, &canonical, cx) {
            Ok(()) => {
                self.capture_open = false;
                self.capture_error = None;
                wanx_hotkey::set_capture_mode(false);
                cx.notify();
                self.repaint();
            }
            Err(e) => {
                self.capture_error = Some(e);
                cx.notify();
            }
        }
    }

    fn on_number_input(&mut self, input: &Entity<TextInput>, cx: &mut Context<Self>) {
        if let Ok(v) = input.read(cx).text().trim().parse::<usize>() {
            let v = v.clamp(1, 30);
            if self.ls.max_results != v {
                let mut ls = self.ls.clone();
                ls.max_results = v;
                self.commit_launcher_settings(ls, cx);
            }
        }
    }

    // ───────────────────────────── 交互事件 ─────────────────────────────

    fn select_menu(&mut self, id: String, _window: &mut Window, cx: &mut Context<Self>) {
        if self.capture_open {
            self.capture_open = false;
            self.capture_error = None;
            wanx_hotkey::set_capture_mode(false);
        }
        self.menu = id;
        self.error = None;
        self.scrollbar_drag = None;
        set_scroll_offset_y(&self.scroll, 0.0);
        self.persist(cx);
    }

    fn toggle_general(&mut self, field: &'static str, cx: &mut Context<Self>) {
        match field {
            "start_minimized" => {
                let next = !self.config.general.start_minimized;
                self.config.general.start_minimized = next;
                // 最小化到托盘依赖托盘图标，开启时确保托盘图标可见。
                if next && !self.config.general.show_tray_icon {
                    self.config.general.show_tray_icon = true;
                    let _ = self.tx.send(HostEvent::SetTrayVisible(true));
                }
            }
            "auto_start" => {
                let next = !self.config.general.auto_start;
                // 先写 / 删注册表，成功后再持久化配置，失败时保留原状态并提示。
                match wanx_core::autostart::set_enabled(next) {
                    Ok(()) => {
                        self.config.general.auto_start = next;
                        self.error = None;
                    }
                    Err(e) => {
                        self.error = Some(format!("开机启动设置失败：{e}"));
                        cx.notify();
                        return;
                    }
                }
            }
            "close_to_tray" => {
                self.config.general.close_to_tray = !self.config.general.close_to_tray
            }
            "show_tray_icon" => {
                let next = !self.config.general.show_tray_icon;
                self.config.general.show_tray_icon = next;
                let _ = self.tx.send(HostEvent::SetTrayVisible(next));
            }
            _ => {}
        }
        self.persist(cx);
    }

    fn set_theme_mode(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        self.config.theme.mode = mode;
        self.apply_appearance(cx);
    }

    fn set_accent(&mut self, hex: &str, cx: &mut Context<Self>) {
        let hex = hex.trim().trim_start_matches('#').to_ascii_lowercase();
        if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return;
        }
        if self.config.theme.accent != hex {
            self.config.theme.accent = hex;
            self.error = None;
            self.apply_appearance(cx);
        }
    }

    fn on_pick_custom_color(&mut self, anchor: Option<(i32, i32)>, cx: &mut Context<Self>) {
        let current = parse_hex(&self.config.theme.accent);
        run_system_dialog(
            cx,
            move || win32::pick_color(std::ptr::null_mut(), current, anchor),
            |this, rgb, _window, cx| {
                this.set_accent(&format!("{rgb:06x}"), cx);
            },
        );
    }

    // ── 窗口透明度滑块 ──

    fn opacity_from_x(&self, x: f32) -> Option<f32> {
        let (x0, w) = self.opacity_geom.get();
        if w <= 18.0 {
            return None;
        }
        let ratio = ((x - x0 - 9.0) / (w - 18.0)).clamp(0.0, 1.0);
        Some(OPACITY_MIN + ratio * (OPACITY_MAX - OPACITY_MIN))
    }

    fn apply_opacity_preview(&mut self, value: f32, cx: &mut Context<Self>) {
        let next = (value.clamp(OPACITY_MIN, OPACITY_MAX) * 100.0).round() / 100.0;
        if (self.ls.opacity - next).abs() > 0.001 {
            self.ls.opacity = next;
            let _ = self.tx.send(HostEvent::SetOpacity(next));
            cx.notify();
        }
    }

    fn on_opacity_down(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button == MouseButton::Left {
            self.opacity_drag = Some(self.ls.opacity);
            if let Some(value) = self.opacity_from_x(event.position.x.into()) {
                self.apply_opacity_preview(value, cx);
            }
            cx.notify();
        }
    }

    fn on_opacity_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.opacity_drag.is_some() {
            if let Some(value) = self.opacity_from_x(event.position.x.into()) {
                self.apply_opacity_preview(value, cx);
            }
        }
    }

    fn on_opacity_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(start_opacity) = self.opacity_drag.take() {
            if (self.ls.opacity - start_opacity).abs() > 0.001 {
                // 拖动期间已就地更新 self.ls 作为预览，松手时直接落盘并同步宿主。
                let opacity = self.ls.opacity;
                let mut tool = self.config.tool(wanx_launcher::TOOL_ID);
                tool.settings = self.ls.to_value();
                self.config.set_tool(wanx_launcher::TOOL_ID, tool);
                self.persist(cx);
                let _ = self.tx.send(HostEvent::SetOpacity(opacity));
            } else {
                cx.notify();
            }
        }
    }

    // ── 截图遮罩透明度滑块 ──

    fn shot_mask_from_x(&self, x: f32) -> Option<u32> {
        let (x0, w) = self.shot_mask_geom.get();
        if w <= 18.0 {
            return None;
        }
        let ratio = ((x - x0 - 9.0) / (w - 18.0)).clamp(0.0, 1.0);
        let raw = 20.0 + ratio * 80.0;
        Some(((raw / 5.0).round() * 5.0).clamp(20.0, 100.0) as u32)
    }

    fn set_shot_mask_preview(&mut self, value: u32, cx: &mut Context<Self>) {
        let value = ((value.clamp(20, 100) + 2) / 5 * 5).clamp(20, 100);
        let mut ss = shot_settings(&self.config);
        if ss.mask_transparency != value {
            ss.mask_transparency = value;
            let mut tool = self.config.tool(wanx_shot::TOOL_ID);
            tool.settings = ss.to_value();
            self.config.set_tool(wanx_shot::TOOL_ID, tool);
            cx.notify();
        }
    }

    fn on_shot_mask_down(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button == MouseButton::Left {
            self.shot_mask_drag = true;
            if let Some(v) = self.shot_mask_from_x(event.position.x.into()) {
                self.set_shot_mask_preview(v, cx);
            }
            cx.notify();
        }
    }

    fn on_shot_mask_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shot_mask_drag {
            if let Some(v) = self.shot_mask_from_x(event.position.x.into()) {
                self.set_shot_mask_preview(v, cx);
            }
        }
    }

    fn on_shot_mask_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shot_mask_drag {
            self.shot_mask_drag = false;
            let ss = shot_settings(&self.config);
            self.commit_shot(ss, cx);
        }
    }

    /// 按启用状态在主进程内挂载或销毁工具，不启动独立进程，也不主动打开工具窗口。
    fn toggle_tool_enabled(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut tool = self.config.tool(id);
        let enabled = !tool.enabled;
        tool.enabled = enabled;
        self.config.set_tool(id, tool);
        if !enabled && self.menu == format!("tool:{id}") {
            self.menu = "toolbox".into();
        }
        if id == wanx_launcher::TOOL_ID {
            if enabled {
                if !self.host.launcher_mounted() {
                    mount_launcher(
                        &self.host,
                        cx,
                        self.ls.clone(),
                        self.palette,
                        self.launcher_tx.clone(),
                    );
                }
            } else {
                unmount_launcher(&self.host, cx);
            }
        }
        if id == wanx_mouse::TOOL_ID {
            if enabled {
                mount_mouse(&self.host, mouse_settings(&self.config));
            } else {
                unmount_mouse(&self.host);
            }
        }
        if id == wanx_stats::TOOL_ID {
            if enabled {
                mount_stats(&self.host, stats_settings(&self.config));
            } else {
                unmount_stats(&self.host);
            }
        }
        if id == wanx_shot::TOOL_ID {
            if enabled {
                mount_shot(
                    &self.host,
                    shot_settings(&self.config),
                    self.palette.accent,
                    self.tx.clone(),
                );
            } else {
                unmount_shot(&self.host);
            }
        }
        self.persist(cx);
    }

    /// 工具箱卡片点击：切换启用状态，仅用颜色标记，不弹出提示消息。
    fn on_toolbox_click(&mut self, id: &str, cx: &mut Context<Self>) {
        self.error = None;
        self.toggle_tool_enabled(id, cx);
    }

    /// 工具箱卡片右上角设置按钮：进入对应工具的设置页。
    fn open_tool_settings(&mut self, id: &str, cx: &mut Context<Self>) {
        self.error = None;
        self.menu = format!("tool:{id}");
        self.config.ui.settings_tool = id.to_string();
        self.scrollbar_drag = None;
        set_scroll_offset_y(&self.scroll, 0.0);
        self.persist(cx);
    }

    /// 系统主题变化时，仅在「跟随系统」模式下重算色板并同步宿主。
    pub fn refresh_system_theme(&mut self, cx: &mut Context<Self>) {
        if self.config.theme.mode != ThemeMode::System {
            return;
        }
        let next = Palette::from_theme(ThemeMode::System, &self.config.theme.accent);
        if next == self.palette {
            return;
        }
        self.apply_appearance(cx);
    }

    fn toggle_launcher_bool(&mut self, field: &'static str, cx: &mut Context<Self>) {
        let mut ls = self.ls.clone();
        match field {
            "scan" => ls.scan_start_menu = !ls.scan_start_menu,
            "hint" => ls.show_hint = !ls.show_hint,
            "search_apps" => ls.search_apps = !ls.search_apps,
            "search_filenames" => ls.search_filenames = !ls.search_filenames,
            "search_contents" => ls.search_contents = !ls.search_contents,
            _ => {}
        }
        self.commit_launcher_settings(ls, cx);
    }

    /// 提交鼠标工具配置：规范化、写盘并同步到已挂载的服务（运行时立即生效）。
    fn commit_mouse(&mut self, ms: wanx_mouse::MouseSettings, cx: &mut Context<Self>) {
        let ms = ms.sanitized();
        let mut tool = self.config.tool(wanx_mouse::TOOL_ID);
        tool.settings = ms.to_value();
        self.config.set_tool(wanx_mouse::TOOL_ID, tool);
        self.persist(cx);
        let _ = self.tx.send(HostEvent::SyncMouse { settings: ms });
    }

    /// 提交统计工具配置：写盘并同步到已挂载服务的计数开关（运行时立即生效）。
    fn commit_stats(&mut self, ss: StatsSettings, cx: &mut Context<Self>) {
        let mut tool = self.config.tool(wanx_stats::TOOL_ID);
        tool.settings = ss.to_value();
        self.config.set_tool(wanx_stats::TOOL_ID, tool);
        self.persist(cx);
        let _ = self.tx.send(HostEvent::SyncStats { settings: ss });
    }

    /// 提交截图工具配置：写盘并同步到已挂载的截图服务（运行时立即生效）。
    fn commit_shot(&mut self, ss: ShotSettings, cx: &mut Context<Self>) {
        let mut ss = ss;
        ss.clamp();
        let mut tool = self.config.tool(wanx_shot::TOOL_ID);
        tool.settings = ss.to_value();
        self.config.set_tool(wanx_shot::TOOL_ID, tool);
        self.persist(cx);
        let _ = self.tx.send(HostEvent::SyncShot {
            settings: ss,
            accent: Some(self.palette.accent),
        });
    }

    /// 截图覆盖层内修改配置（Shift 切换颜色模式）后的落盘回调；只更新配置，不重置菜单/滚动。
    pub fn persist_shot_settings(&mut self, ss: ShotSettings, cx: &mut Context<Self>) {
        let mut ss = ss;
        ss.clamp();
        let mut tool = self.config.tool(wanx_shot::TOOL_ID);
        tool.settings = ss.to_value();
        self.config.set_tool(wanx_shot::TOOL_ID, tool);
        self.config.ui.settings_menu = self.menu.clone();
        self.saver.schedule(&self.config);
        cx.notify();
        self.repaint();
    }

    fn toggle_shot_bool(&mut self, field: &'static str, cx: &mut Context<Self>) {
        let mut ss = shot_settings(&self.config);
        match field {
            "capture_enabled" => ss.capture_enabled = !ss.capture_enabled,
            "record_system_audio" => ss.record_system_audio = !ss.record_system_audio,
            "record_mic" => ss.record_mic = !ss.record_mic,
            "show_video_toolbar" => ss.show_video_toolbar = !ss.show_video_toolbar,
            "backup_shot" => ss.backup_shot = !ss.backup_shot,
            "backup_gif" => ss.backup_gif = !ss.backup_gif,
            "backup_video" => ss.backup_video = !ss.backup_video,
            _ => return,
        }
        self.commit_shot(ss, cx);
    }

    fn set_shot_color_mode(&mut self, mode: wanx_shot::ColorMode, cx: &mut Context<Self>) {
        let mut ss = shot_settings(&self.config);
        if ss.color_mode == mode {
            return;
        }
        ss.color_mode = mode;
        self.commit_shot(ss, cx);
    }

    fn set_shot_save_format(&mut self, format: wanx_shot::SaveFormat, cx: &mut Context<Self>) {
        let mut ss = shot_settings(&self.config);
        if ss.save_format == format {
            return;
        }
        ss.save_format = format;
        self.commit_shot(ss, cx);
    }

    fn set_shot_save_quality(&mut self, quality: u32, cx: &mut Context<Self>) {
        let mut ss = shot_settings(&self.config);
        let quality = quality.clamp(10, 100);
        if ss.save_quality == quality {
            return;
        }
        ss.save_quality = quality;
        self.commit_shot(ss, cx);
    }

    fn set_shot_border_width(&mut self, width: u32, cx: &mut Context<Self>) {
        let mut ss = shot_settings(&self.config);
        let width = width.clamp(1, 8);
        if ss.border_width == width {
            return;
        }
        ss.border_width = width;
        self.commit_shot(ss, cx);
    }

    fn set_shot_gif_fps(&mut self, fps: u32, cx: &mut Context<Self>) {
        let mut ss = shot_settings(&self.config);
        if ss.gif_fps == fps {
            return;
        }
        ss.gif_fps = fps;
        self.commit_shot(ss, cx);
    }

    fn set_shot_gif_quality(&mut self, q: wanx_shot::Quality, cx: &mut Context<Self>) {
        let mut ss = shot_settings(&self.config);
        if ss.gif_quality == q {
            return;
        }
        ss.gif_quality = q;
        self.commit_shot(ss, cx);
    }

    fn set_shot_video_fps(&mut self, fps: u32, cx: &mut Context<Self>) {
        let mut ss = shot_settings(&self.config);
        if ss.video_fps == fps {
            return;
        }
        ss.video_fps = fps;
        self.commit_shot(ss, cx);
    }

    fn set_shot_video_quality(&mut self, q: wanx_shot::Quality, cx: &mut Context<Self>) {
        let mut ss = shot_settings(&self.config);
        if ss.video_quality == q {
            return;
        }
        ss.video_quality = q;
        self.commit_shot(ss, cx);
    }

    /// 开始下载截图翻译离线模型；后台轮询进度并刷新设置页面，下载失败可再次点击重试。
    fn start_translate_download(&mut self, cx: &mut Context<Self>) {
        if wanx_shot::translate::model_ready() {
            cx.notify();
            return;
        }
        wanx_shot::translate::start_download();
        cx.notify();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                let st = wanx_shot::translate::model_status();
                let busy = matches!(st, wanx_shot::translate::ModelStatus::Downloading { .. });
                let _ = this.update(cx, |_this, cx| {
                    cx.notify();
                });
                if !busy {
                    break;
                }
            }
        })
        .detach();
    }

    /// 切换鼠标 / 键盘统计开关。
    fn toggle_stats_bool(&mut self, field: &'static str, cx: &mut Context<Self>) {
        let mut ss = stats_settings(&self.config);
        match field {
            "mouse" => ss.mouse_enabled = !ss.mouse_enabled,
            "keyboard" => ss.keyboard_enabled = !ss.keyboard_enabled,
            _ => return,
        }
        self.commit_stats(ss, cx);
    }

    /// 切换鼠标历史折线图的显示范围。
    fn set_stats_range(&mut self, range: ChartRange, cx: &mut Context<Self>) {
        if self.stats_range != range {
            self.stats_range = range;
            cx.notify();
        }
    }

    /// 切换键盘按键排序方向（false 从高到低，true 从低到高）。
    fn set_stats_sort_asc(&mut self, asc: bool, cx: &mut Context<Self>) {
        if self.stats_sort_asc != asc {
            self.stats_sort_asc = asc;
            cx.notify();
        }
    }

    /// 统计快照更新：仅当当前停留在统计页时重绘。
    pub fn on_stats_changed(&mut self, cx: &mut Context<Self>) {
        if self.menu == format!("tool:{}", wanx_stats::TOOL_ID) {
            cx.notify();
            self.repaint();
        }
    }

    /// 切换鼠标工具单项布尔配置并同步到已挂载的钩子 / 叠加层服务。
    fn toggle_mouse_bool(&mut self, field: &'static str, cx: &mut Context<Self>) {
        let mut ms = mouse_settings(&self.config);
        match field {
            "brightness_at_top" => ms.brightness_at_top = !ms.brightness_at_top,
            "volume_at_bottom" => ms.volume_at_bottom = !ms.volume_at_bottom,
            "show_osd" => ms.show_osd = !ms.show_osd,
            "click_effect_enabled" => ms.click_effect_enabled = !ms.click_effect_enabled,
            "trail_enabled" => ms.trail_enabled = !ms.trail_enabled,
            "highlighter_enabled" => ms.highlighter_enabled = !ms.highlighter_enabled,
            "find_cursor_enabled" => ms.find_cursor_enabled = !ms.find_cursor_enabled,
            "pause_on_fullscreen" => ms.pause_on_fullscreen = !ms.pause_on_fullscreen,
            _ => return,
        }
        self.commit_mouse(ms, cx);
    }

    /// 按步长增减鼠标工具数值配置（自动钳制到合法范围）。
    fn bump_mouse_number(&mut self, field: &'static str, delta: i32, cx: &mut Context<Self>) {
        let mut ms = mouse_settings(&self.config);
        match field {
            "fast_step" => {
                ms.fast_step = (ms.fast_step + delta)
                    .clamp(wanx_mouse::FAST_STEP_MIN, wanx_mouse::FAST_STEP_MAX);
            }
            "highlighter_alpha" => {
                ms.highlighter_alpha = (ms.highlighter_alpha + delta).clamp(
                    wanx_mouse::HIGHLIGHTER_ALPHA_MIN,
                    wanx_mouse::HIGHLIGHTER_ALPHA_MAX,
                );
            }
            "highlighter_radius" => {
                ms.highlighter_radius = (ms.highlighter_radius + delta).clamp(
                    wanx_mouse::HIGHLIGHTER_RADIUS_MIN,
                    wanx_mouse::HIGHLIGHTER_RADIUS_MAX,
                );
            }
            "click_radius_px" => {
                ms.click_radius_px = (ms.click_radius_px + delta)
                    .clamp(wanx_mouse::CLICK_RADIUS_MIN, wanx_mouse::CLICK_RADIUS_MAX);
            }
            "click_particles" => {
                ms.click_particles = (ms.click_particles + delta).clamp(
                    wanx_mouse::CLICK_PARTICLES_MIN,
                    wanx_mouse::CLICK_PARTICLES_MAX,
                );
            }
            "trail_lifetime_ms" => {
                ms.trail_lifetime_ms = (ms.trail_lifetime_ms + delta).clamp(
                    wanx_mouse::TRAIL_LIFETIME_MIN_MS,
                    wanx_mouse::TRAIL_LIFETIME_MAX_MS,
                );
            }
            "find_mask_alpha" => ms.find_mask_alpha = (ms.find_mask_alpha + delta).clamp(0, 95),
            "find_ring_alpha" => {
                ms.find_ring_alpha = (ms.find_ring_alpha + delta)
                    .clamp(0, 100)
                    .div_euclid(10)
                    .saturating_mul(10);
            }
            "find_delay_ms" => ms.find_delay_ms = (ms.find_delay_ms + delta).clamp(200, 10_000),
            "find_shake_distance" => {
                ms.find_shake_distance = (ms.find_shake_distance + delta).clamp(
                    wanx_mouse::FIND_SHAKE_DISTANCE_MIN,
                    wanx_mouse::FIND_SHAKE_DISTANCE_MAX,
                );
            }
            "find_focus_radius" => {
                ms.find_focus_radius = (ms.find_focus_radius + delta).clamp(
                    wanx_mouse::FIND_FOCUS_RADIUS_MIN,
                    wanx_mouse::FIND_FOCUS_RADIUS_MAX,
                );
            }
            "find_expand_radius" => {
                ms.find_expand_radius = (ms.find_expand_radius + delta).clamp(
                    wanx_mouse::FIND_EXPAND_RADIUS_MIN,
                    wanx_mouse::FIND_EXPAND_RADIUS_MAX,
                );
            }
            _ => return,
        }
        self.commit_mouse(ms, cx);
    }

    fn set_mouse_click_style(
        &mut self,
        style: wanx_mouse::ClickEffectStyle,
        cx: &mut Context<Self>,
    ) {
        let mut ms = mouse_settings(&self.config);
        ms.click_effect_style = style;
        self.commit_mouse(ms, cx);
    }

    fn set_mouse_trail_style(&mut self, style: wanx_mouse::TrailStyle, cx: &mut Context<Self>) {
        let mut ms = mouse_settings(&self.config);
        ms.trail_style = style;
        self.commit_mouse(ms, cx);
    }

    fn set_mouse_color(&mut self, field: MouseColorField, hex: &str, cx: &mut Context<Self>) {
        let mut ms = mouse_settings(&self.config);
        let fallback = match field {
            MouseColorField::ClickLeft => "34d399",
            MouseColorField::ClickMiddle => "f97316",
            MouseColorField::ClickRight => "3b82f6",
            MouseColorField::Trail(_) => "60a5fa",
            MouseColorField::Highlighter => "fde047",
            MouseColorField::FindRing => "60a5fa",
        };
        let color = wanx_mouse::normalize_hex(hex, fallback);
        match field {
            MouseColorField::ClickLeft => ms.click_left_color = color,
            MouseColorField::ClickMiddle => ms.click_middle_color = color,
            MouseColorField::ClickRight => ms.click_right_color = color,
            MouseColorField::Trail(ix) => {
                if ix < ms.trail_colors.len() {
                    ms.trail_colors[ix] = color;
                } else {
                    return;
                }
            }
            MouseColorField::Highlighter => ms.highlighter_color = color,
            MouseColorField::FindRing => ms.find_ring_color = color,
        }
        self.commit_mouse(ms, cx);
    }

    fn pick_mouse_color(
        &mut self,
        field: MouseColorField,
        anchor: Option<(i32, i32)>,
        cx: &mut Context<Self>,
    ) {
        let ms = mouse_settings(&self.config);
        let current_hex = match field {
            MouseColorField::ClickLeft => ms.click_left_color.clone(),
            MouseColorField::ClickMiddle => ms.click_middle_color.clone(),
            MouseColorField::ClickRight => ms.click_right_color.clone(),
            MouseColorField::Trail(ix) => ms.trail_colors.get(ix).cloned().unwrap_or_default(),
            MouseColorField::Highlighter => ms.highlighter_color.clone(),
            MouseColorField::FindRing => ms.find_ring_color.clone(),
        };
        let current = parse_hex(&current_hex);
        run_system_dialog(
            cx,
            move || win32::pick_color(std::ptr::null_mut(), current, anchor),
            move |this, rgb: u32, _window, cx| {
                this.set_mouse_color(field, &format!("{rgb:06x}"), cx);
            },
        );
    }

    fn add_mouse_trail_color(&mut self, cx: &mut Context<Self>) {
        const PRESETS: [&str; 5] = ["60a5fa", "a78bfa", "34d399", "f472b6", "fbbf24"];
        let mut ms = mouse_settings(&self.config);
        if ms.trail_colors.len() >= 3 {
            return;
        }
        let next = PRESETS
            .iter()
            .find(|c| {
                !ms.trail_colors
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(c))
            })
            .copied()
            .unwrap_or("f472b6");
        ms.trail_colors.push(next.to_string());
        self.commit_mouse(ms, cx);
    }

    fn remove_mouse_trail_color(&mut self, ix: usize, cx: &mut Context<Self>) {
        let mut ms = mouse_settings(&self.config);
        if ms.trail_colors.len() > 1 && ix < ms.trail_colors.len() {
            ms.trail_colors.remove(ix);
            self.commit_mouse(ms, cx);
        }
    }

    fn on_add_mouse_exclude(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.mouse_exclude_input.read(cx).text().trim().to_string();
        if raw.is_empty() {
            return;
        }
        let mut ms = mouse_settings(&self.config);
        let exists = ms.exclude_apps.iter().any(|a| a.eq_ignore_ascii_case(&raw));
        if !exists && ms.exclude_apps.len() < 64 {
            ms.exclude_apps.push(raw);
            self.commit_mouse(ms, cx);
        }
        self.mouse_exclude_input
            .update(cx, |i, cx| i.clear(window, cx));
    }

    fn on_remove_mouse_exclude(&mut self, ix: usize, cx: &mut Context<Self>) {
        let mut ms = mouse_settings(&self.config);
        if ix < ms.exclude_apps.len() {
            ms.exclude_apps.remove(ix);
            self.commit_mouse(ms, cx);
        }
    }

    fn on_open_config(&mut self, is_dir: bool, cx: &mut Context<Self>) {
        let path = if is_dir {
            Config::path()
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default()
        } else {
            Config::path().to_string_lossy().to_string()
        };
        // 后台线程执行 ShellExecute，避免其内部消息泵在 GPUI 借用期间重入主循环。
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { wanx_ui::win32::launch_target(&path) })
                .await;
            if let Err(e) = res {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(e);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// 浏览缓存根目录：仅把所选目录填入输入框，由用户点击「应用并迁移」后生效。
    fn on_browse_cache_dir(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        run_system_dialog(
            cx,
            || win32::pick_folder(std::ptr::null_mut()),
            |this, dir, window, cx| {
                this.cache_dir_input
                    .update(cx, |i, cx| i.set_text(&dir, window, cx));
                this.error = None;
                this.cache_notice = Some("已填入所选目录，点击「应用并迁移」后生效".into());
                cx.notify();
            },
        );
    }

    fn on_apply_cache_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.cache_dir_input.read(cx).text();
        self.apply_cache_root(&raw, window, cx);
    }

    fn on_reset_cache_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cache_dir_input.update(cx, |i, cx| i.clear(window, cx));
        self.apply_cache_root("", window, cx);
    }

    /// 应用新的缓存根目录：校验路径关系与可写性后切换配置，并在后台把旧缓存迁移到新位置。
    fn apply_cache_root(&mut self, raw: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.cache_migrating {
            self.error = Some("缓存正在迁移中，请等待当前迁移完成".into());
            cx.notify();
            return;
        }
        let new_root = wanx_core::resolve_cache_root(raw);
        let old_root = Config::cache_root();
        if let Err(e) = wanx_core::validate_cache_move(&old_root, &new_root) {
            self.error = Some(e);
            self.cache_notice = None;
            cx.notify();
            return;
        }
        if let Err(e) = wanx_core::ensure_cache_root_writable(&new_root) {
            self.error = Some(e);
            self.cache_notice = None;
            cx.notify();
            return;
        }
        // 与默认位置一致时写入空串，保持配置可移植（程序目录变化后仍使用默认位置）。
        let stored = if wanx_core::same_path(&new_root, &Config::default_cache_root()) {
            String::new()
        } else {
            new_root.to_string_lossy().to_string()
        };
        let changed_dir = !wanx_core::same_path(&old_root, &new_root);
        self.config.general.cache_dir = stored.clone();
        self.config.apply_cache_dir();
        self.error = None;
        self.persist(cx);
        self.cache_dir_input.update(cx, |i, cx| {
            if stored.is_empty() {
                i.clear(window, cx);
            } else {
                i.set_text(&stored, window, cx);
            }
        });
        if !changed_dir {
            self.cache_notice = Some("缓存目录未变化".into());
            cx.notify();
            return;
        }
        self.cache_migrating = true;
        self.cache_notice = Some("正在迁移缓存…".into());
        cx.notify();
        self.repaint();

        let from = old_root;
        let to = new_root;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { wanx_core::migrate_cache_root(&from, &to) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.cache_migrating = false;
                // 图标路径记忆保存的是旧根目录的绝对路径，目录切换后需清空并触发重绘，
                // 让界面按新目录重新解析（已迁移的图标可直接复用）。
                wanx_ui::win32::clear_app_icon_memo();
                wanx_launcher::mark_icons_dirty();
                match result {
                    Ok(stats) if stats.failures.is_empty() => {
                        this.cache_notice = Some(format!(
                            "缓存已迁移到新位置：{} 个文件，{:.1} MB",
                            stats.moved_files,
                            stats.moved_bytes as f64 / (1024.0 * 1024.0)
                        ));
                    }
                    Ok(stats) => {
                        this.error = Some(format!(
                            "部分缓存未迁移（{} 项），旧文件保留在原目录：{}",
                            stats.failures.len(),
                            stats.failures.first().cloned().unwrap_or_default()
                        ));
                        this.cache_notice = Some(format!(
                            "已迁移 {} 个文件，{} 项失败",
                            stats.moved_files,
                            stats.failures.len()
                        ));
                    }
                    Err(e) => {
                        this.error = Some(format!("缓存迁移失败：{e}"));
                        this.cache_notice = None;
                    }
                }
                cx.notify();
                this.repaint();
            });
        })
        .detach();
    }

    fn on_add_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.cmd_name.read(cx).text().trim().to_string();
        let keyword = self.cmd_keyword.read(cx).text().trim().to_string();
        let target = self.cmd_target.read(cx).text().trim().to_string();
        if name.is_empty() || target.is_empty() {
            self.error = Some("请填写命令名称与目标".into());
            cx.notify();
            return;
        }
        let mut ls = self.ls.clone();
        ls.custom_commands.push(CustomCommand {
            name,
            keyword,
            target,
            tab: "commands".into(),
        });
        for input in [&self.cmd_name, &self.cmd_keyword, &self.cmd_target] {
            input.update(cx, |i, cx| i.clear(window, cx));
        }
        self.error = None;
        self.commit_launcher_settings(ls, cx);
    }

    fn on_remove_command(&mut self, ix: usize, cx: &mut Context<Self>) {
        let mut ls = self.ls.clone();
        if ix < ls.custom_commands.len() {
            ls.custom_commands.remove(ix);
            self.commit_launcher_settings(ls, cx);
        }
    }

    fn on_add_search_dir(
        &mut self,
        dir: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw = dir.unwrap_or_else(|| self.search_dir_input.read(cx).text().trim().to_string());
        let raw = raw.trim().trim_matches('"').to_string();
        if raw.is_empty() || !std::path::Path::new(&raw).is_dir() {
            self.error = Some("搜索目录不存在，请填写有效文件夹路径".into());
            cx.notify();
            return;
        }
        let mut ls = self.ls.clone();
        if ls.search_dirs.iter().any(|d| d.eq_ignore_ascii_case(&raw)) {
            self.error = None;
            cx.notify();
            return;
        }
        ls.search_dirs.push(raw);
        self.search_dir_input
            .update(cx, |i, cx| i.clear(window, cx));
        self.error = None;
        self.commit_launcher_settings(ls, cx);
    }

    fn on_browse_search_dir(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        run_system_dialog(
            cx,
            || win32::pick_folder(std::ptr::null_mut()),
            |this, dir, window, cx| this.on_add_search_dir(Some(dir), window, cx),
        );
    }

    fn on_remove_search_dir(&mut self, ix: usize, cx: &mut Context<Self>) {
        let mut ls = self.ls.clone();
        if ix < ls.search_dirs.len() {
            ls.search_dirs.remove(ix);
            self.commit_launcher_settings(ls, cx);
        }
    }

    fn on_toggle_start_menu_picker(&mut self, cx: &mut Context<Self>) {
        self.start_menu_open = !self.start_menu_open;
        if self.start_menu_open && self.start_menu_apps.is_empty() {
            self.start_menu_apps = wanx_launcher::start_menu_apps();
        }
        cx.notify();
    }

    fn on_add_quick_item(
        &mut self,
        name: String,
        target: String,
        source: &str,
        cx: &mut Context<Self>,
    ) {
        let name = name.trim().to_string();
        let target = target.trim().trim_matches('"').to_string();
        if name.is_empty() || target.is_empty() {
            self.error = Some("快速启动项的名称与目标不能为空".into());
            cx.notify();
            return;
        }
        let mut ls = self.ls.clone();
        if ls
            .quick_items
            .iter()
            .any(|q| wanx_launcher::quick_matches_target(&q.name, &q.target, &name, &target))
        {
            self.error = None;
            cx.notify();
            return;
        }
        ls.quick_items.push(QuickLaunchItem {
            name,
            target,
            source: source.into(),
        });
        self.error = None;
        self.commit_launcher_settings(ls, cx);
    }

    fn on_browse_quick_app(&mut self, cx: &mut Context<Self>) {
        run_system_dialog(
            cx,
            || win32::pick_file(std::ptr::null_mut()),
            |this, path, _window, cx| {
                let name = std::path::Path::new(&path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&path)
                    .to_string();
                this.on_add_quick_item(name, path, "custom", cx);
            },
        );
    }

    fn on_add_quick_from_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.quick_target_input.read(cx).text().trim().to_string();
        if raw.is_empty() {
            self.error = Some("请填写应用程序路径或使用「浏览…」选择".into());
            cx.notify();
            return;
        }
        let name = std::path::Path::new(&raw)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&raw)
            .to_string();
        self.on_add_quick_item(name, raw, "custom", cx);
        self.quick_target_input
            .update(cx, |i, cx| i.clear(window, cx));
    }

    fn on_remove_quick_item(&mut self, ix: usize, cx: &mut Context<Self>) {
        let mut ls = self.ls.clone();
        if ix < ls.quick_items.len() {
            ls.quick_items.remove(ix);
            self.commit_launcher_settings(ls, cx);
        }
    }

    /// 接收启动器宫格拖动排序结果，同步设置界面与配置并持久化。
    pub fn apply_quick_items_order(&mut self, order: Vec<String>, cx: &mut Context<Self>) {
        let mut ls = self.ls.clone();
        let mut reordered = Vec::with_capacity(ls.quick_items.len());
        for target in order {
            if let Some(pos) = ls
                .quick_items
                .iter()
                .position(|q| q.target.eq_ignore_ascii_case(&target))
            {
                reordered.push(ls.quick_items.remove(pos));
            }
        }
        reordered.extend(ls.quick_items);
        ls.quick_items = reordered;
        self.quick_drag_state = None;
        self.quick_slide_anims.clear();
        self.error = None;
        self.commit_launcher_settings(ls, cx);
    }

    /// 设置页快速启动宫格拖动过程中的指针移动：实时预览目标槽位并触发补位动画。
    fn on_quick_drag_move(&mut self, event: &DragMoveEvent<QuickDrag>, cx: &mut Context<Self>) {
        let pos = event.event.position;
        if self.quick_drag_state.is_none() {
            let from = event.drag(cx).from;
            let Some(src) = self.ls.quick_items.get(from) else {
                return;
            };
            let source_target = src.target.clone();
            self.quick_slide_anims.clear();
            self.quick_drag_state = Some(QuickDragState {
                source_target,
                origin: self.ls.quick_items.clone(),
                grid_bounds: event.bounds,
                last_pos: pos,
            });
        }
        let Some(state) = self.quick_drag_state.as_mut() else {
            return;
        };
        state.grid_bounds = event.bounds;
        state.last_pos = pos;
        let width: f32 = event.bounds.size.width.into();
        let cols = quick_columns(width);
        let len = self.ls.quick_items.len();
        let target = quick_slot_at(pos, event.bounds, cols, len);
        let source_target = state.source_target.clone();
        let Some(cur) = self
            .ls
            .quick_items
            .iter()
            .position(|q| q.target.eq_ignore_ascii_case(&source_target))
        else {
            return;
        };
        if cur == target {
            return;
        }
        let mut new_items = self.ls.quick_items.clone();
        let item = new_items.remove(cur);
        new_items.insert(target, item);
        self.animate_quick_reorder_to(new_items, cols, Some(&source_target));
        cx.notify();
    }

    /// 结束拖动：落在宫格内则提交预览顺序并持久化，落在宫格外则动画还原。
    fn finish_quick_drag(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(state) = self.quick_drag_state.take() else {
            return;
        };
        if state.grid_bounds.contains(&pos) {
            let changed = self.ls.quick_items.len() == state.origin.len()
                && self
                    .ls
                    .quick_items
                    .iter()
                    .zip(state.origin.iter())
                    .any(|(q, o)| !q.target.eq_ignore_ascii_case(&o.target));
            if changed {
                let preview = self.ls.clone();
                self.ls.quick_items = state.origin;
                self.error = None;
                self.commit_launcher_settings(preview, cx);
            }
        } else {
            let width: f32 = state.grid_bounds.size.width.into();
            let cols = quick_columns(width);
            self.animate_quick_reorder_to(state.origin, cols, None);
        }
        cx.notify();
    }

    /// 把快速启动项切换到 `new_items` 顺序，并为发生位移的项登记补位动画。
    fn animate_quick_reorder_to(
        &mut self,
        new_items: Vec<QuickLaunchItem>,
        cols: usize,
        skip_target: Option<&str>,
    ) {
        let old_order = std::mem::replace(&mut self.ls.quick_items, new_items);
        let now = Instant::now();
        let old_slots: HashMap<&str, usize> = old_order
            .iter()
            .enumerate()
            .map(|(i, q)| (q.target.as_str(), i))
            .collect();
        let mut updates: Vec<(String, QuickSlide)> = Vec::new();
        for (new_ix, item) in self.ls.quick_items.iter().enumerate() {
            if skip_target.is_some_and(|s| s.eq_ignore_ascii_case(&item.target)) {
                continue;
            }
            let Some(&old_ix) = old_slots.get(item.target.as_str()) else {
                continue;
            };
            if old_ix == new_ix {
                continue;
            }
            let (ox, oy) = quick_slot_xy(old_ix, cols);
            let (nx, ny) = quick_slot_xy(new_ix, cols);
            let (rx, ry) = self
                .quick_slide_anims
                .get(&item.target)
                .map(|a| a.remaining(now))
                .unwrap_or((0.0, 0.0));
            self.quick_anim_seq = self.quick_anim_seq.wrapping_add(1);
            updates.push((
                item.target.clone(),
                QuickSlide {
                    ticket: self.quick_anim_seq,
                    dx: ox - nx + rx,
                    dy: oy - ny + ry,
                    started: now,
                },
            ));
        }
        for (target, slide) in updates {
            self.quick_slide_anims.insert(target, slide);
        }
    }

    /// 从启动器搜索结果收藏到快速启动：由设置页统一持久化并同步回启动器。
    pub fn add_quick_from_launcher(&mut self, item: QuickLaunchItem, cx: &mut Context<Self>) {
        let mut ls = self.ls.clone();
        if ls.quick_items.iter().any(|q| {
            wanx_launcher::quick_matches_target(&q.name, &q.target, &item.name, &item.target)
        }) {
            return;
        }
        ls.quick_items.push(item);
        self.error = None;
        self.commit_launcher_settings(ls, cx);
    }

    /// 启动器记录一次启动历史：更新配置、持久化并同步回启动器。
    pub fn record_launch_history(&mut self, entry: LaunchHistoryEntry, cx: &mut Context<Self>) {
        let mut ls = self.ls.clone();
        ls.record_launch(entry);
        self.commit_launcher_settings(ls, cx);
    }

    /// 清空启动历史：更新配置、持久化并同步回启动器。
    pub fn clear_launch_history(&mut self, cx: &mut Context<Self>) {
        if self.ls.history.is_empty() {
            return;
        }
        let mut ls = self.ls.clone();
        ls.clear_history();
        self.commit_launcher_settings(ls, cx);
    }

    fn on_refresh_launcher(&mut self, cx: &mut Context<Self>) {
        refresh_start_menu_cache();
        let _ = self.tx.send(HostEvent::SyncLauncher {
            settings: self.ls.clone(),
            palette: self.palette,
            reindex: true,
        });
        cx.notify();
        self.repaint();
    }

    fn on_close_click(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.capture_open {
            self.capture_open = false;
            self.capture_error = None;
            wanx_hotkey::set_capture_mode(false);
        }
        if self.config.general.close_to_tray {
            hide_settings(&self.host);
        } else {
            let _ = self
                .tx
                .send(HostEvent::Launcher(wanx_launcher::LauncherCommand::QuitApp));
        }
        cx.notify();
    }

    fn on_open_launcher_action(
        &mut self,
        _: &OpenLauncherAction,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.tx.send(HostEvent::UpdateAppearance {
            palette: self.palette,
            opacity: self.ls.opacity,
        });
        cx.notify();
    }

    // ───────────────────────────── 渲染 ─────────────────────────────

    fn render_titlebar(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        let drag = div()
            .window_control_area(WindowControlArea::Drag)
            .h_full()
            .flex_1()
            .min_w(px(0.))
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(14.))
            .child(
                img(logo_image())
                    .w(px(18.))
                    .h(px(18.))
                    .rounded(px(4.))
                    .flex_none(),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("WanxTools"),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(p.faint))
                    .child("配置中心"),
            );

        let btn = |id: &'static str,
                   area: Option<WindowControlArea>,
                   label: &'static str,
                   danger: bool,
                   cx: &mut Context<Self>|
         -> Stateful<Div> {
            let mut el = div()
                .id(id)
                .w(px(42.))
                .h_full()
                .rounded(px(RADIUS))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .text_color(rgb(if danger { p.text_dim } else { p.muted }))
                .cursor_pointer()
                .hover(move |s| {
                    if danger {
                        s.bg(rgb(p.close_hover)).text_color(rgb(0xffffff))
                    } else {
                        s.bg(rgb(p.panel_3)).text_color(rgb(p.text))
                    }
                });
            if let Some(area) = area {
                el = el.window_control_area(area);
            } else {
                el = el.on_click(cx.listener(Self::on_close_click));
            }
            el.child(label)
        };

        div()
            .h(px(42.))
            .w_full()
            .flex()
            .items_center()
            .bg(rgb(p.titlebar))
            .border_b_1()
            .border_color(rgb(p.border))
            .child(drag)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .pr(px(8.))
                    .h_full()
                    .child(btn("win-min", Some(WindowControlArea::Min), "─", false, cx))
                    .child(btn("win-max", Some(WindowControlArea::Max), "□", false, cx))
                    .child(btn("win-close", None, "✕", true, cx)),
            )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        let mut sidebar = div()
            .w(px(210.))
            .h_full()
            .flex()
            .flex_col()
            .gap(px(16.))
            .p(px(12.))
            .bg(rgb(p.panel));

        let menu_item =
            |id: String, label: &str, selected: bool, cx: &mut Context<Self>| -> Stateful<Div> {
                let bg = if selected { p.accent_dim } else { p.panel_2 };
                let fg = if selected { p.accent } else { p.text_dim };
                let bd = if selected { p.accent_border } else { p.border };
                let target = id.clone();
                div()
                    .id(SharedString::from(format!("menu-{id}")))
                    .rounded(px(RADIUS))
                    .px(px(12.))
                    .py(px(8.))
                    .bg(rgb(bg))
                    .border_1()
                    .border_color(rgb(bd))
                    .text_size(px(13.))
                    .text_color(rgb(fg))
                    .cursor_pointer()
                    .hover(move |s| s.border_color(rgb(p.accent)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.select_menu(target.clone(), window, cx);
                    }))
                    .child(label.to_string())
            };

        sidebar = sidebar.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(section_label("基础"))
                .child(menu_item(
                    "general".into(),
                    "系统设置",
                    self.menu == "general",
                    cx,
                ))
                .child(menu_item(
                    "theme".into(),
                    "主题设置",
                    self.menu == "theme",
                    cx,
                ))
                .child(menu_item(
                    "toolbox".into(),
                    "工具箱",
                    self.menu == "toolbox",
                    cx,
                )),
        );

        let enabled_tools = self.config.enabled_tools();
        let mut tool_block = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(section_label("工具设置"));
        if enabled_tools.is_empty() {
            tool_block = tool_block.child(
                div()
                    .px(px(8.))
                    .text_size(px(11.))
                    .text_color(rgb(p.faint))
                    .child("暂无启用工具"),
            );
        } else {
            for meta in enabled_tools {
                let id = format!("tool:{}", meta.id);
                tool_block =
                    tool_block.child(menu_item(id.clone(), meta.name, self.menu == id, cx));
            }
        }
        sidebar.child(tool_block)
    }

    fn render_right(&self, cx: &mut Context<Self>) -> Div {
        let mut body = div()
            .flex_1()
            .w_full()
            .min_w(px(0.))
            .h_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.))
            .bg(rgb(self.palette.bg));

        if let Some(err) = &self.error {
            body = body.child(
                div()
                    .rounded(px(RADIUS))
                    .bg(rgb(self.palette.panel))
                    .border_1()
                    .border_color(rgb(self.palette.red))
                    .px(px(12.))
                    .py(px(8.))
                    .text_size(px(12.))
                    .text_color(rgb(self.palette.red))
                    .child(err.clone()),
            );
        }

        let content = if self.menu == "general" {
            self.render_general(cx)
        } else if self.menu == "theme" {
            self.render_theme(cx)
        } else if self.menu == "toolbox" {
            self.render_toolbox(cx)
        } else if let Some(tool_id) = self.menu.strip_prefix("tool:") {
            if tool_id == wanx_launcher::TOOL_ID {
                self.render_launcher(cx)
            } else if tool_id == wanx_mouse::TOOL_ID {
                self.render_mouse(cx)
            } else if tool_id == wanx_stats::TOOL_ID {
                self.render_stats(cx)
            } else if tool_id == wanx_shot::TOOL_ID {
                self.render_shot(cx)
            } else {
                div().child("未知工具")
            }
        } else {
            self.render_general(cx)
        };
        // 设置项较多时允许上下滚动，标题与提示条保持固定；右侧叠加自绘滚动条（仅内容超出时显示）。
        body.child(
            div()
                .relative()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .flex()
                .child(
                    div()
                        .id("settings-scroll")
                        .flex_1()
                        .min_w(px(0.))
                        .h_full()
                        .min_h(px(0.))
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .pb(px(8.))
                        .child(content),
                )
                .child(self.render_scrollbar(cx)),
        )
    }

    /// 右面板右侧滚动条：仅当内容高度超出视口时绘制，支持悬停高亮、拖拽与点击轨道跳转。
    fn render_scrollbar(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = self.palette;
        let handle = self.scroll.clone();
        let bounds_cell = self.scrollbar_bounds.clone();
        let app = cx.entity();
        let hovered = self.scrollbar_hover;
        let dragging = self.scrollbar_drag.is_some();
        let track_color = mix_color(p.bg, p.border_hi, 0.36);
        let thumb_color = if dragging {
            p.accent
        } else if hovered {
            mix_color(p.bg, p.muted, 0.72)
        } else {
            mix_color(p.bg, p.muted, 0.46)
        };
        let thumb_w = if hovered || dragging {
            SCROLLBAR_THUMB_W_ACTIVE
        } else {
            SCROLLBAR_THUMB_W
        };
        let show_track = hovered || dragging;

        div()
            .id("settings-scrollbar")
            .absolute()
            .top(px(0.))
            .bottom(px(0.))
            // 放在设置卡片与面板边框之间的 16px 留白空隙内居中，不再压住卡片内容。
            // 容器右缘即内容区右缘，向右偏移 14px 后滚动条位于 [右缘+2, 右缘+14]，与两侧各留 2px。
            .right(px(-(SCROLLBAR_GUTTER_OFFSET)))
            .w(px(SCROLLBAR_THUMB_W_ACTIVE + 4.0))
            .cursor_pointer()
            .on_hover(cx.listener(|this: &mut Self, hovered: &bool, _w, cx| {
                if this.scrollbar_hover != *hovered {
                    this.scrollbar_hover = *hovered;
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_scrollbar_down))
            .child(
                canvas(
                    move |b, _w, _cx| {
                        bounds_cell.set(b);
                    },
                    move |b, _state: (), window, _cx| {
                        // 拖拽期间在窗口级监听移动与抬起：指针离开滚动条区域仍持续拖动。
                        window.on_mouse_event({
                            let app = app.clone();
                            move |ev: &MouseMoveEvent, phase, _w, cx| {
                                if phase != DispatchPhase::Bubble
                                    || app.read(cx).scrollbar_drag.is_none()
                                {
                                    return;
                                }
                                let _ = app.update(cx, |this, cx| {
                                    this.on_scrollbar_move(ev, cx);
                                });
                            }
                        });
                        window.on_mouse_event({
                            let app = app.clone();
                            move |_ev: &MouseUpEvent, phase, _w, cx| {
                                if phase != DispatchPhase::Bubble
                                    || app.read(cx).scrollbar_drag.is_none()
                                {
                                    return;
                                }
                                let _ = app.update(cx, |this, cx| this.on_scrollbar_up(cx));
                            }
                        });
                        let Some(geo) = scrollbar_geometry(&handle) else {
                            return;
                        };
                        let center_x = b.origin.x + b.size.width * 0.5;
                        if show_track {
                            let track_w = px(SCROLLBAR_THUMB_W);
                            let track = Bounds::new(
                                point(center_x - track_w * 0.5, b.origin.y + px(geo.pad)),
                                size(track_w, px(geo.track_h)),
                            );
                            window.paint_quad(
                                fill(track, rgb(track_color))
                                    .corner_radii(Corners::all(px(SCROLLBAR_THUMB_W * 0.5))),
                            );
                        }
                        let thumb = Bounds::new(
                            point(center_x - px(thumb_w) * 0.5, b.origin.y + px(geo.thumb_top)),
                            size(px(thumb_w), px(geo.thumb_h)),
                        );
                        window.paint_quad(
                            fill(thumb, rgb(thumb_color))
                                .corner_radii(Corners::all(px(thumb_w * 0.5))),
                        );
                    },
                )
                .w_full()
                .h_full(),
            )
    }

    fn on_scrollbar_down(&mut self, ev: &MouseDownEvent, _w: &mut Window, cx: &mut Context<Self>) {
        let Some(geo) = scrollbar_geometry(&self.scroll) else {
            return;
        };
        let bar_top = f32::from(self.scrollbar_bounds.get().origin.y);
        let local_y = f32::from(ev.position.y) - bar_top;
        // 点击滑块以外的轨道：先将滑块中心移至点击处，再进入拖拽。
        if local_y < geo.thumb_top || local_y > geo.thumb_top + geo.thumb_h {
            let target_top = (local_y - geo.thumb_h * 0.5 - geo.pad).clamp(0.0, geo.travel);
            let ratio = if geo.travel > 0.0 {
                target_top / geo.travel
            } else {
                0.0
            };
            set_scroll_offset_y(&self.scroll, -(ratio * geo.max_scroll));
        }
        let start_scroll = (-f32::from(self.scroll.offset().y)).clamp(0.0, geo.max_scroll);
        self.scrollbar_drag = Some(ScrollbarDrag {
            start_y: f32::from(ev.position.y),
            start_scroll,
            travel: geo.travel,
            max_scroll: geo.max_scroll,
        });
        cx.notify();
    }

    fn on_scrollbar_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.scrollbar_drag else {
            return;
        };
        if ev.pressed_button != Some(MouseButton::Left) {
            self.scrollbar_drag = None;
            cx.notify();
            return;
        }
        let dy = f32::from(ev.position.y) - drag.start_y;
        let scrolled = if drag.travel > 0.0 {
            (drag.start_scroll + dy / drag.travel * drag.max_scroll).clamp(0.0, drag.max_scroll)
        } else {
            drag.start_scroll
        };
        set_scroll_offset_y(&self.scroll, -scrolled);
        cx.notify();
    }

    fn on_scrollbar_up(&mut self, cx: &mut Context<Self>) {
        if self.scrollbar_drag.take().is_some() {
            cx.notify();
        }
    }

    fn render_general(&self, cx: &mut Context<Self>) -> Div {
        let g = &self.config.general;
        let cfg_path = Config::path().to_string_lossy().to_string();
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("系统设置"),
            )
            .child(card(
                &self.palette,
                "运行行为",
                "主进程常驻，工具按启用状态挂载",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(toggle_row(
                        "start_minimized",
                        "启动时最小化到系统托盘",
                        "启动后不显示主窗口，仅保留任务栏托盘图标，可双击托盘图标或使用快捷键唤出",
                        g.start_minimized,
                        &self.palette,
                        cx,
                        |this, _w, cx| this.toggle_general("start_minimized", cx),
                    ))
                    .child(toggle_row(
                        "auto_start",
                        "开机自动启动",
                        "登录 Windows 后自动启动 WanxTools（写入当前用户注册表启动项，关闭后清除记录）",
                        g.auto_start,
                        &self.palette,
                        cx,
                        |this, _w, cx| this.toggle_general("auto_start", cx),
                    ))
                    .child(toggle_row(
                        "close_to_tray",
                        "关闭窗口时隐藏到后台",
                        "关闭主窗口不退出主进程",
                        g.close_to_tray,
                        &self.palette,
                        cx,
                        |this, _w, cx| this.toggle_general("close_to_tray", cx),
                    ))
                    .child(toggle_row(
                        "show_tray_icon",
                        "显示托盘图标",
                        "在任务栏通知区域显示 WanxTools 图标，左键双击打开主窗口，右键可退出",
                        g.show_tray_icon,
                        &self.palette,
                        cx,
                        |this, _w, cx| this.toggle_general("show_tray_icon", cx),
                    )),
            ))
            .child(card(
                &self.palette,
                "单文件配置",
                "全局配置与所有工具配置均保存在同一 JSON 文件",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .rounded(px(RADIUS))
                            .bg(rgb(self.palette.panel_2))
                            .border_1()
                            .border_color(rgb(self.palette.border))
                            .px(px(10.))
                            .py(px(8.))
                            .text_size(px(11.))
                            .text_color(rgb(self.palette.muted))
                            .child(cfg_path),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(small_button(
                                "open-cfg",
                                "打开配置文件",
                                &self.palette,
                                cx,
                                |this, _w, cx| this.on_open_config(false, cx),
                            ))
                            .child(small_button(
                                "open-cfg-dir",
                                "打开配置目录",
                                &self.palette,
                                cx,
                                |this, _w, cx| this.on_open_config(true, cx),
                            )),
                    ),
            ))
            .child(self.render_cache_card(cx))
    }

    /// 缓存位置设置卡片：展示当前缓存根目录与各工具缓存子目录，支持修改并迁移现有缓存。
    fn render_cache_card(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        let root = Config::cache_root();
        let default_root = Config::default_cache_root();
        let is_default = wanx_core::same_path(&root, &default_root);
        let root_text = root.to_string_lossy().to_string();
        let default_text = default_root.to_string_lossy().to_string();

        let tag_bg = if is_default { p.panel_3 } else { p.accent_dim };
        let tag_fg = if is_default { p.muted } else { p.accent };
        let mut tool_lines = div().flex().flex_col().gap(px(4.));
        for meta in TOOL_REGISTRY.iter().filter(|m| !m.hidden) {
            let dir = root.join(meta.cache_dir).to_string_lossy().to_string();
            tool_lines = tool_lines.child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(p.muted))
                    .child(format!("{}（{}）：{}", meta.cache_dir, meta.name, dir)),
            );
        }

        let mut content = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(section_label_small("当前缓存根目录", &p))
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(2.))
                                    .rounded(px(RADIUS))
                                    .bg(rgb(tag_bg))
                                    .text_size(px(10.))
                                    .text_color(rgb(tag_fg))
                                    .child(if is_default {
                                        "默认位置"
                                    } else {
                                        "自定义"
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .rounded(px(RADIUS))
                            .bg(rgb(p.panel_2))
                            .border_1()
                            .border_color(rgb(p.border))
                            .px(px(10.))
                            .py(px(8.))
                            .text_size(px(11.))
                            .text_color(rgb(p.text_dim))
                            .child(root_text),
                    )
                    .child(section_label_small("工具缓存子目录", &p))
                    .child(tool_lines),
            )
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(8.))
                    .child(div().flex_1().min_w(px(0.)).child(field(
                        "自定义缓存根目录（留空使用默认位置）",
                        self.cache_dir_input.clone(),
                        &p,
                    )))
                    .child(small_button(
                        "browse-cache-dir",
                        "浏览…",
                        &p,
                        cx,
                        |this, window, cx| this.on_browse_cache_dir(window, cx),
                    ))
                    .child(small_button(
                        "apply-cache-dir",
                        if self.cache_migrating {
                            "正在迁移…"
                        } else {
                            "应用并迁移"
                        },
                        &p,
                        cx,
                        |this, window, cx| this.on_apply_cache_dir(window, cx),
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(small_button(
                        "reset-cache-dir",
                        "恢复默认位置",
                        &p,
                        cx,
                        |this, window, cx| this.on_reset_cache_dir(window, cx),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(px(11.))
                            .text_color(rgb(p.faint))
                            .child(format!("默认位置：{default_text}")),
                    ),
            );

        if let Some(notice) = &self.cache_notice {
            content = content.child(
                div()
                    .rounded(px(RADIUS))
                    .bg(rgb(p.accent_dim))
                    .border_1()
                    .border_color(rgb(p.accent_border))
                    .px(px(10.))
                    .py(px(6.))
                    .text_size(px(11.))
                    .text_color(rgb(p.accent))
                    .child(notice.clone()),
            );
        }

        card(
            &p,
            "缓存位置",
            "缓存按工具组件的英文名分目录存放；默认位于程序运行目录的 cache 文件夹，修改后会把现有缓存迁移到新位置",
            content,
        )
    }

    fn render_theme(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        // 10 个常用色彩；页面仅显示名称与色块，不显示色值。
        let presets: [(&str, &str); 10] = [
            ("60a5fa", "天蓝"),
            ("3b82f6", "蓝"),
            ("818cf8", "靛蓝"),
            ("a78bfa", "紫"),
            ("ec4899", "粉"),
            ("f43f5e", "玫瑰"),
            ("f97316", "橙"),
            ("f59e0b", "琥珀"),
            ("34d399", "绿"),
            ("14b8a6", "青"),
        ];
        let mut swatches = div().flex().flex_wrap().items_center().gap(px(8.));
        for (hex, name) in presets {
            let active = self.config.theme.accent.eq_ignore_ascii_case(hex);
            let h = hex.to_string();
            swatches = swatches.child(
                div()
                    .id(SharedString::from(format!("accent-{hex}")))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(RADIUS))
                    .border_1()
                    .border_color(rgb(if active { p.accent } else { p.border }))
                    .bg(rgb(if active { p.accent_dim } else { p.panel_2 }))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                        this.set_accent(&h, cx);
                    }))
                    .child(
                        div()
                            .w(px(14.))
                            .h(px(14.))
                            .rounded(px(RADIUS))
                            .bg(rgb(parse_hex(hex))),
                    )
                    .child(name.to_string()),
            );
        }
        let custom_active = !presets
            .iter()
            .any(|(hex, _)| self.config.theme.accent.eq_ignore_ascii_case(hex));
        swatches = swatches.child(
            div()
                .id("accent-custom-picker")
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .py(px(5.))
                .rounded(px(RADIUS))
                .border_1()
                .border_color(rgb(if custom_active { p.accent } else { p.border }))
                .bg(rgb(if custom_active {
                    p.accent_dim
                } else {
                    p.panel_2
                }))
                .cursor_pointer()
                .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                    let anchor = dialog_anchor_below_click(window, event);
                    this.on_pick_custom_color(anchor, cx)
                }))
                .child(
                    div()
                        .w(px(14.))
                        .h(px(14.))
                        .rounded(px(RADIUS))
                        .bg(rgb(parse_hex(&self.config.theme.accent))),
                )
                .child("自定义颜色…"),
        );

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("主题设置"),
            )
            .child(card(
                &p,
                "外观模式",
                "即时生效并写入 config.json",
                div()
                    .flex()
                    .gap(px(8.))
                    .child(pill(
                        "mode-dark",
                        "深色",
                        self.config.theme.mode == ThemeMode::Dark,
                        &p,
                        cx,
                        |this, _w, cx| this.set_theme_mode(ThemeMode::Dark, cx),
                    ))
                    .child(pill(
                        "mode-light",
                        "浅色",
                        self.config.theme.mode == ThemeMode::Light,
                        &p,
                        cx,
                        |this, _w, cx| this.set_theme_mode(ThemeMode::Light, cx),
                    ))
                    .child(pill(
                        "mode-system",
                        "跟随系统",
                        self.config.theme.mode == ThemeMode::System,
                        &p,
                        cx,
                        |this, _w, cx| this.set_theme_mode(ThemeMode::System, cx),
                    )),
            ))
            .child(card(
                &p,
                "强调色",
                "选择常用色彩，或使用系统颜色选择器自定义",
                swatches,
            ))
    }

    fn render_toolbox(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        // 每行 4 个工具，宽度不足时自动换行。
        let mut grid = div().flex().flex_wrap().gap(px(10.));

        for meta in TOOL_REGISTRY.iter().filter(|m| !m.hidden) {
            let tool = self.config.tool(meta.id);
            let enabled = tool.enabled;
            let id = meta.id;
            let tile_bg = if enabled { p.accent_dim } else { p.panel_2 };
            let tile_border = if enabled { p.accent } else { p.border };
            let title_color = if enabled { p.accent } else { p.text };
            let shortcut_parts = tool
                .shortcut
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| render_keycaps(&p, Some(s)))
                .unwrap_or_else(|| {
                    div().text_size(px(10.)).text_color(rgb(p.faint)).child(
                        if meta.id == wanx_mouse::TOOL_ID {
                            "滚轮手势触发"
                        } else if meta.id == wanx_stats::TOOL_ID {
                            "后台自动统计"
                        } else if meta.id == wanx_shot::TOOL_ID {
                            "按快捷键开始截图"
                        } else if meta.default_shortcut.is_none() {
                            "未设置快捷键"
                        } else {
                            "未设置快捷键"
                        },
                    )
                });

            // 第一行：名称，右侧设置图标按钮仅在启用时显示。
            let mut header = div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(title_color))
                        .child(meta.name.to_string()),
                );
            if enabled {
                header = header.child(
                    div()
                        .id(SharedString::from(format!("toolbox-settings-{id}")))
                        .w(px(22.))
                        .h(px(22.))
                        .rounded(px(RADIUS))
                        .bg(rgb(p.panel_3))
                        .border_1()
                        .border_color(rgb(p.border_hi))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.))
                        .text_color(rgb(p.accent))
                        .cursor_pointer()
                        .occlude()
                        .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                            cx.stop_propagation();
                            this.open_tool_settings(id, cx);
                        }))
                        .child("⚙"),
                );
            }

            grid = grid.child(
                div()
                    .id(SharedString::from(format!("toolbox-tile-{id}")))
                    .w(relative(0.24))
                    .min_w(px(160.))
                    .rounded(px(RADIUS))
                    .border_1()
                    .border_color(rgb(tile_border))
                    .bg(rgb(tile_bg))
                    .px(px(14.))
                    .py(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                        this.on_toolbox_click(id, cx);
                    }))
                    .child(header)
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(if enabled { p.text_dim } else { p.muted }))
                            .child(meta.description.to_string()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .min_h(px(22.))
                            .child(shortcut_parts),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("工具箱"),
            )
            .child(grid)
    }

    fn render_shortcut_capture(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        if !self.capture_open {
            return div().id("shortcut-capture-empty");
        }
        let p = self.palette;
        let mut dialog = div()
            .rounded(px(RADIUS))
            .bg(rgb(p.panel))
            .border_1()
            .border_color(rgb(p.border_hi))
            .p(px(22.))
            .w(px(320.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(10.))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                |_: &MouseDownEvent, _: &mut Window, cx: &mut gpui::App| cx.stop_propagation(),
            )
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.text))
                    .child("等待按下快捷键"),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(p.muted))
                    .child("按 Esc 取消"),
            );
        if let Some(err) = &self.capture_error {
            dialog = dialog.child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(p.red))
                    .child(err.clone()),
            );
        }
        dialog = dialog.child(small_button(
            "capture-cancel",
            "取消",
            &p,
            cx,
            |this, _w, cx| this.cancel_shortcut_capture(cx),
        ));

        div()
            .id("shortcut-capture-overlay")
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .w_full()
            .h_full()
            .occlude()
            .track_focus(&self.capture_focus)
            .on_key_down(cx.listener(Self::on_capture_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _w, cx| {
                    this.cancel_shortcut_capture(cx);
                }),
            )
            .bg(rgba(0x00000088))
            .flex()
            .items_center()
            .justify_center()
            .child(dialog)
    }

    fn render_opacity_slider(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        let opacity = self.ls.opacity.clamp(OPACITY_MIN, OPACITY_MAX);
        let ratio = (opacity - OPACITY_MIN) / (OPACITY_MAX - OPACITY_MIN);
        let geom = self.opacity_geom.clone();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(p.text_dim))
                            .child("窗口透明度"),
                    )
                    .child(
                        div()
                            .rounded(px(RADIUS))
                            .bg(rgb(p.panel_2))
                            .border_1()
                            .border_color(rgb(p.border))
                            .px(px(8.))
                            .py(px(2.))
                            .text_size(px(11.))
                            .text_color(rgb(p.accent))
                            .child(format!("{}%", (opacity * 100.0).round() as i32)),
                    ),
            )
            .child(
                div()
                    .id("opacity-track")
                    .relative()
                    .w_full()
                    .h(px(20.))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_opacity_down))
                    .on_mouse_move(cx.listener(Self::on_opacity_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::on_opacity_up))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_opacity_up))
                    .child(
                        canvas(
                            move |b, _w, _cx| {
                                let x: f32 = b.origin.x.into();
                                let w: f32 = b.size.width.into();
                                geom.set((x, w));
                            },
                            move |b, _state: (), window, _cx| {
                                let x: f32 = b.origin.x.into();
                                let w: f32 = b.size.width.into();
                                let h: f32 = b.size.height.into();
                                if w <= 1.0 {
                                    return;
                                }
                                let y: f32 = b.origin.y.into();
                                let cy = y + h * 0.5;
                                let bar = 6.0_f32;
                                let track = Bounds::new(
                                    gpui::point(b.origin.x, px(cy - bar * 0.5)),
                                    gpui::size(px(w), px(bar)),
                                );
                                window.paint_quad(
                                    fill(track, rgb(p.panel_3))
                                        .corner_radii(Corners::all(px(RADIUS))),
                                );
                                let fill_w = 9.0 + ratio * (w - 18.0);
                                let filled = Bounds::new(
                                    gpui::point(b.origin.x, px(cy - bar * 0.5)),
                                    gpui::size(px(fill_w), px(bar)),
                                );
                                window.paint_quad(
                                    fill(filled, rgb(p.accent))
                                        .corner_radii(Corners::all(px(RADIUS))),
                                );
                                let hx = x + ratio * (w - 18.0);
                                let hy = cy - 9.0;
                                let outer = Bounds::new(
                                    gpui::point(px(hx), px(hy)),
                                    gpui::size(px(18.), px(18.)),
                                );
                                window.paint_quad(
                                    fill(outer, rgb(p.bg)).corner_radii(Corners::all(px(RADIUS))),
                                );
                                let inner = Bounds::new(
                                    gpui::point(px(hx + 2.0), px(hy + 2.0)),
                                    gpui::size(px(14.), px(14.)),
                                );
                                window.paint_quad(
                                    fill(inner, rgb(p.accent))
                                        .corner_radii(Corners::all(px((RADIUS - 2.0).max(2.0)))),
                                );
                            },
                        )
                        .w_full()
                        .h_full(),
                    ),
            )
    }

    fn render_shot_mask_slider(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        let val = shot_settings(&self.config).mask_transparency.clamp(20, 100);
        let ratio = (val - 20) as f32 / 80.0;
        let geom = self.shot_mask_geom.clone();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(p.text_dim))
                            .child("截图遮罩透明度（左右拖动调节）"),
                    )
                    .child(
                        div()
                            .rounded(px(RADIUS))
                            .bg(rgb(p.panel_2))
                            .border_1()
                            .border_color(rgb(p.border))
                            .px(px(8.))
                            .py(px(2.))
                            .text_size(px(11.))
                            .text_color(rgb(p.accent))
                            .child(format!("{val}%")),
                    ),
            )
            .child(
                div()
                    .id("shot-mask-track")
                    .relative()
                    .w_full()
                    .h(px(20.))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_shot_mask_down))
                    .on_mouse_move(cx.listener(Self::on_shot_mask_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::on_shot_mask_up))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_shot_mask_up))
                    .child(
                        canvas(
                            move |b, _w, _cx| {
                                let x: f32 = b.origin.x.into();
                                let w: f32 = b.size.width.into();
                                geom.set((x, w));
                            },
                            move |b, _state: (), window, _cx| {
                                let x: f32 = b.origin.x.into();
                                let w: f32 = b.size.width.into();
                                let h: f32 = b.size.height.into();
                                if w <= 1.0 {
                                    return;
                                }
                                let y: f32 = b.origin.y.into();
                                let cy = y + h * 0.5;
                                let bar = 6.0_f32;
                                let track = Bounds::new(
                                    gpui::point(b.origin.x, px(cy - bar * 0.5)),
                                    gpui::size(px(w), px(bar)),
                                );
                                window.paint_quad(
                                    fill(track, rgb(p.panel_3))
                                        .corner_radii(Corners::all(px(RADIUS))),
                                );
                                let fill_w = 9.0 + ratio * (w - 18.0);
                                let filled = Bounds::new(
                                    gpui::point(b.origin.x, px(cy - bar * 0.5)),
                                    gpui::size(px(fill_w), px(bar)),
                                );
                                window.paint_quad(
                                    fill(filled, rgb(p.accent))
                                        .corner_radii(Corners::all(px(RADIUS))),
                                );
                                let hx = x + ratio * (w - 18.0);
                                let hy = cy - 9.0;
                                let outer = Bounds::new(
                                    gpui::point(px(hx), px(hy)),
                                    gpui::size(px(18.), px(18.)),
                                );
                                window.paint_quad(
                                    fill(outer, rgb(p.bg)).corner_radii(Corners::all(px(RADIUS))),
                                );
                                let inner = Bounds::new(
                                    gpui::point(px(hx + 2.0), px(hy + 2.0)),
                                    gpui::size(px(14.), px(14.)),
                                );
                                window.paint_quad(
                                    fill(inner, rgb(p.accent))
                                        .corner_radii(Corners::all(px((RADIUS - 2.0).max(2.0)))),
                                );
                            },
                        )
                        .w_full()
                        .h_full(),
                    ),
            )
    }

    fn render_mouse(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        let ms = mouse_settings(&self.config);

        let note = |text: &str| {
            div()
                .text_size(px(11.))
                .text_color(rgb(p.muted))
                .child(text.to_string())
        };

        // ── 滚轮手势 ──
        let gestures = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(toggle_row(
                "mouse-top-brightness",
                "顶部滚轮调节亮度",
                "鼠标移至屏幕顶部后滚动滚轮调节屏幕亮度；默认每格 1% 微调，按住 Ctrl 使用下方快速档",
                ms.brightness_at_top,
                &p,
                cx,
                |this, _w, cx| this.toggle_mouse_bool("brightness_at_top", cx),
            ))
            .child(toggle_row(
                "mouse-bottom-volume",
                "底部滚轮调节音量",
                "鼠标移至屏幕底部后滚动滚轮调节系统音量；音量为 0 时继续减小进入静音，静音时向上滚动从 0 开始",
                ms.volume_at_bottom,
                &p,
                cx,
                |this, _w, cx| this.toggle_mouse_bool("volume_at_bottom", cx),
            ))
            .child(stepper_row(
                "mouse-fast-step",
                "Ctrl 快速档步进",
                &format!("{}% / 格", ms.fast_step),
                &p,
                cx,
                |this, _w, cx| this.bump_mouse_number("fast_step", -1, cx),
                |this, _w, cx| this.bump_mouse_number("fast_step", 1, cx),
            ))
            .child(toggle_row(
                "mouse-show-osd",
                "调节时显示 HUD 提示",
                "亮度 HUD 显示在屏幕顶部下方中央；音量 HUD 显示在任务栏上方中央（跟随鼠标所在显示器）",
                ms.show_osd,
                &p,
                cx,
                |this, _w, cx| this.toggle_mouse_bool("show_osd", cx),
            ));

        // ── 点击特效 ──
        let mut click_styles = div().flex().flex_wrap().gap(px(8.));
        for (ix, style) in wanx_mouse::ClickEffectStyle::ALL
            .iter()
            .copied()
            .enumerate()
        {
            click_styles = click_styles.child(pill(
                &format!("mouse-click-style-{ix}"),
                style.label(),
                ms.click_effect_style == style,
                &p,
                cx,
                move |this, _w, cx| this.set_mouse_click_style(style, cx),
            ));
        }
        let clicks = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(toggle_row(
                "mouse-click-effect",
                "启用点击特效",
                "左键 / 中键 / 右键使用同一特效样式，颜色分别设置",
                ms.click_effect_enabled,
                &p,
                cx,
                |this, _w, cx| this.toggle_mouse_bool("click_effect_enabled", cx),
            ))
            .child(section_label_small("特效样式", &p))
            .child(click_styles)
            .child(stepper_row(
                "mouse-click-radius",
                "扩散半径",
                &format!("{} px", ms.click_radius_px),
                &p,
                cx,
                |this, _w, cx| this.bump_mouse_number("click_radius_px", -10, cx),
                |this, _w, cx| this.bump_mouse_number("click_radius_px", 10, cx),
            ))
            .child(stepper_row(
                "mouse-click-particles",
                "粒子数量",
                &format!("{} 个", ms.click_particles),
                &p,
                cx,
                |this, _w, cx| this.bump_mouse_number("click_particles", -5, cx),
                |this, _w, cx| this.bump_mouse_number("click_particles", 5, cx),
            ))
            .child(color_control(
                "mouse-click-left-color",
                "左键颜色",
                &ms.click_left_color,
                &p,
                cx,
                |this, anchor, _w, cx| {
                    this.pick_mouse_color(MouseColorField::ClickLeft, anchor, cx)
                },
            ))
            .child(color_control(
                "mouse-click-middle-color",
                "中键颜色",
                &ms.click_middle_color,
                &p,
                cx,
                |this, anchor, _w, cx| {
                    this.pick_mouse_color(MouseColorField::ClickMiddle, anchor, cx)
                },
            ))
            .child(color_control(
                "mouse-click-right-color",
                "右键颜色",
                &ms.click_right_color,
                &p,
                cx,
                |this, anchor, _w, cx| {
                    this.pick_mouse_color(MouseColorField::ClickRight, anchor, cx)
                },
            ));

        // ── 鼠标轨迹 ──
        let mut trail_styles = div().flex().flex_wrap().gap(px(8.));
        for (ix, style) in wanx_mouse::TrailStyle::ALL.iter().copied().enumerate() {
            trail_styles = trail_styles.child(pill(
                &format!("mouse-trail-style-{ix}"),
                style.label(),
                ms.trail_style == style,
                &p,
                cx,
                move |this, _w, cx| this.set_mouse_trail_style(style, cx),
            ));
        }
        let mut trail_color_rows = div().flex().flex_col().gap(px(8.));
        for (ix, color) in ms.trail_colors.iter().enumerate() {
            let row = color_control(
                &format!("mouse-trail-color-{ix}"),
                &format!("轨迹颜色 {}", ix + 1),
                color,
                &p,
                cx,
                move |this, anchor, _w, cx| {
                    this.pick_mouse_color(MouseColorField::Trail(ix), anchor, cx)
                },
            );
            let row = if ms.trail_colors.len() > 1 {
                row.child(small_button(
                    &format!("mouse-trail-remove-{ix}"),
                    "移除",
                    &p,
                    cx,
                    move |this, _w, cx| this.remove_mouse_trail_color(ix, cx),
                ))
            } else {
                row
            };
            trail_color_rows = trail_color_rows.child(row);
        }
        if ms.trail_colors.len() < 3 {
            trail_color_rows = trail_color_rows.child(div().flex().child(small_button(
                "mouse-trail-add",
                "+ 添加颜色",
                &p,
                cx,
                |this, _w, cx| this.add_mouse_trail_color(cx),
            )));
        }
        let trails = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(toggle_row(
                "mouse-trail-enabled",
                "启用鼠标轨迹",
                "鼠标移动时生成跟随并逐渐淡出的轨迹特效",
                ms.trail_enabled,
                &p,
                cx,
                |this, _w, cx| this.toggle_mouse_bool("trail_enabled", cx),
            ))
            .child(section_label_small("特效样式", &p))
            .child(trail_styles)
            .child(section_label_small(
                "配色（1–3 个颜色，特效按颜色数量混合取色）",
                &p,
            ))
            .child(trail_color_rows)
            .child(stepper_row(
                "mouse-trail-lifetime",
                "消失延迟",
                &format!("{} ms", ms.trail_lifetime_ms),
                &p,
                cx,
                |this, _w, cx| this.bump_mouse_number("trail_lifetime_ms", -50, cx),
                |this, _w, cx| this.bump_mouse_number("trail_lifetime_ms", 50, cx),
            ));

        // ── 荧光笔 ──
        let highlighter = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(toggle_row(
                "mouse-highlighter-enabled",
                "启用荧光笔",
                "在鼠标光标位置显示固定跟随的圆形高亮区域",
                ms.highlighter_enabled,
                &p,
                cx,
                |this, _w, cx| this.toggle_mouse_bool("highlighter_enabled", cx),
            ))
            .child(color_control(
                "mouse-highlighter-color",
                "颜色",
                &ms.highlighter_color,
                &p,
                cx,
                |this, anchor, _w, cx| {
                    this.pick_mouse_color(MouseColorField::Highlighter, anchor, cx)
                },
            ))
            .child(stepper_row(
                "mouse-highlighter-alpha",
                "透明度（20–90%，步进 5%）",
                &format!("{}%", ms.highlighter_alpha),
                &p,
                cx,
                |this, _w, cx| this.bump_mouse_number("highlighter_alpha", -5, cx),
                |this, _w, cx| this.bump_mouse_number("highlighter_alpha", 5, cx),
            ))
            .child(stepper_row(
                "mouse-highlighter-radius",
                "半径（10–100px，步进 1px）",
                &format!("{} px", ms.highlighter_radius),
                &p,
                cx,
                |this, _w, cx| this.bump_mouse_number("highlighter_radius", -1, cx),
                |this, _w, cx| this.bump_mouse_number("highlighter_radius", 1, cx),
            ));

        // ── 寻找鼠标 ──
        let find = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(toggle_row(
                "mouse-find-cursor-enabled",
                "启用寻找鼠标",
                "快速左右摇动鼠标触发（每段连续反向行程需大于左右检测距离）：高亮圈从扩散半径聚焦收敛到聚焦半径并停留，停留设定时长后从聚焦半径扩散到扩散半径消失；显示期间点击任意鼠标按键立即扩散消失",
                ms.find_cursor_enabled,
                &p,
                cx,
                |this, _w, cx| this.toggle_mouse_bool("find_cursor_enabled", cx),
            ))
            .child(stepper_row(
                "mouse-find-mask-alpha",
                "遮罩圈透明度",
                &format!("{}%", ms.find_mask_alpha),
                &p,
                cx,
                |this, _w, cx| this.bump_mouse_number("find_mask_alpha", -5, cx),
                |this, _w, cx| this.bump_mouse_number("find_mask_alpha", 5, cx),
            ))
            .child(color_control(
                "mouse-find-ring-color",
                "高亮圈颜色",
                &ms.find_ring_color,
                &p,
                cx,
                |this, anchor, _w, cx| this.pick_mouse_color(MouseColorField::FindRing, anchor, cx),
            ))
            .child(stepper_row(
                "mouse-find-ring-alpha",
                "高亮圈透明度",
                &format!("{}%", ms.find_ring_alpha),
                &p,
                cx,
                |this, _w, cx| this.bump_mouse_number("find_ring_alpha", -10, cx),
                |this, _w, cx| this.bump_mouse_number("find_ring_alpha", 10, cx),
            ))
            .child(stepper_row(
                "mouse-find-delay",
                "延迟消失时长",
                &format!("{} ms", ms.find_delay_ms),
                &p,
                cx,
                |this, _w, cx| this.bump_mouse_number("find_delay_ms", -100, cx),
                |this, _w, cx| this.bump_mouse_number("find_delay_ms", 100, cx),
            ))
            .child(stepper_row(
                "mouse-find-shake-distance",
                "左右检测距离",
                &format!("{} px", ms.find_shake_distance),
                &p,
                cx,
                |this, _w, cx| this.bump_mouse_number("find_shake_distance", -20, cx),
                |this, _w, cx| this.bump_mouse_number("find_shake_distance", 20, cx),
            ))
            .child(stepper_row(
                "mouse-find-focus-radius",
                "聚焦半径（60–180px，步进 20px）",
                &format!("{} px", ms.find_focus_radius),
                &p,
                cx,
                |this, _w, cx| this.bump_mouse_number("find_focus_radius", -20, cx),
                |this, _w, cx| this.bump_mouse_number("find_focus_radius", 20, cx),
            ))
            .child(stepper_row(
                "mouse-find-expand-radius",
                "扩散半径（200–400px，步进 20px）",
                &format!("{} px", ms.find_expand_radius),
                &p,
                cx,
                |this, _w, cx| this.bump_mouse_number("find_expand_radius", -20, cx),
                |this, _w, cx| this.bump_mouse_number("find_expand_radius", 20, cx),
            ));

        // ── 暂停与排除 ──
        let mut exclude_chips = div().flex().flex_wrap().gap(px(8.));
        for (ix, app) in ms.exclude_apps.iter().enumerate() {
            exclude_chips = exclude_chips.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(RADIUS))
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.panel_2))
                    .text_size(px(11.))
                    .child(app.clone())
                    .child(
                        div()
                            .id(SharedString::from(format!("mouse-exclude-remove-{ix}")))
                            .cursor_pointer()
                            .text_color(rgb(p.muted))
                            .hover(move |s| s.text_color(rgb(p.accent)))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                this.on_remove_mouse_exclude(ix, cx)
                            }))
                            .child("×"),
                    ),
            );
        }
        if ms.exclude_apps.is_empty() {
            exclude_chips = exclude_chips.child(empty_hint("暂未排除任何应用", &p));
        }
        let pause = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(toggle_row(
                "mouse-pause-fullscreen",
                "全屏应用时暂停",
                "前台窗口覆盖整个显示器（全屏应用 / 游戏）时暂停滚轮手势与全部特效；桌面与任务栏不计入",
                ms.pause_on_fullscreen,
                &p,
                cx,
                |this, _w, cx| this.toggle_mouse_bool("pause_on_fullscreen", cx),
            ))
            .child(section_label_small("排除的应用进程（前台为该进程时暂停）", &p))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(input_shell(self.mouse_exclude_input.clone(), &p)),
                    )
                    .child(small_button(
                        "mouse-exclude-add",
                        "添加",
                        &p,
                        cx,
                        |this, window, cx| this.on_add_mouse_exclude(window, cx),
                    )),
            )
            .child(exclude_chips)
            .child(note("· 填写进程名（如 game.exe，可省略 .exe，不区分大小写），最多 64 项。"));

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("鼠标工具"),
            )
            .child(card(
                &p,
                "滚轮手势",
                "边缘滚轮调节：默认微调档，按住 Ctrl 为快速档；HUD 提示可在下方开关",
                gestures,
            ))
            .child(card(
                &p,
                "点击特效",
                "左 / 中 / 右键点击时触发的扩散特效",
                clicks,
            ))
            .child(card(
                &p,
                "鼠标轨迹",
                "鼠标移动时的跟随渐隐轨迹，支持 1–3 色混合",
                trails,
            ))
            .child(card(
                &p,
                "荧光笔",
                "固定跟随鼠标光标的圆形高亮区域",
                highlighter,
            ))
            .child(card(
                &p,
                "寻找鼠标",
                "摇动鼠标定位光标，可配置遮罩与高亮圈",
                find,
            ))
            .child(card(
                &p,
                "暂停与排除",
                "全屏应用或指定进程在前台时暂停手势与特效",
                pause,
            ))
    }

    fn render_stats(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        let ss = stats_settings(&self.config);
        let snapshot = crate::host::stats_snapshot(&self.host)
            .unwrap_or_else(|| wanx_stats::load_snapshot(&wanx_stats::data_root()));
        let note = |text: &str| {
            div()
                .text_size(px(11.))
                .text_color(rgb(p.muted))
                .child(text.to_string())
        };

        // ── 鼠标统计 ──
        let total = snapshot.mouse.total;
        let tile = |label: &str, value: u64, color: u32| -> Div {
            div()
                .flex_1()
                .min_w(px(120.))
                .rounded(px(RADIUS))
                .bg(rgb(p.panel_2))
                .border_1()
                .border_color(rgb(p.border))
                .px(px(12.))
                .py(px(10.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(div().w(px(8.)).h(px(8.)).rounded(px(4.)).bg(rgb(color)))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(p.muted))
                                .child(label.to_string()),
                        ),
                )
                .child(
                    div()
                        .text_size(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text))
                        .child(group_digits(value)),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(rgb(p.faint))
                        .child("累计次数"),
                )
        };
        let totals = div()
            .flex()
            .gap(px(8.))
            .child(tile("左键", total.left, STATS_SERIES_COLORS[0]))
            .child(tile("中键", total.middle, STATS_SERIES_COLORS[1]))
            .child(tile("右键", total.right, STATS_SERIES_COLORS[2]))
            .child(tile("滚轮", total.wheel, STATS_WHEEL_COLOR));

        let mut range_row = div().flex().items_center().flex_wrap().gap(px(8.));
        for range in ChartRange::ALL {
            range_row = range_row.child(pill(
                &format!("stats-range-{}", range.index()),
                range.label(),
                self.stats_range == range,
                &p,
                cx,
                move |this, _w, cx| this.set_stats_range(range, cx),
            ));
        }
        let mut legend = div().flex().items_center().flex_wrap().gap(px(14.));
        for (ix, label) in STATS_SERIES_LABELS.iter().enumerate() {
            legend = legend.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .w(px(14.))
                            .h(px(3.))
                            .rounded(px(1.5))
                            .bg(rgb(STATS_SERIES_COLORS[ix])),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(p.text_dim))
                            .child(label.to_string()),
                    ),
            );
        }
        let points = mouse_series(
            &snapshot.mouse,
            self.stats_range,
            wanx_stats::chart::today_epoch_day(),
        );
        let max_value = points
            .iter()
            .flat_map(|pt| {
                let c = pt.counts;
                [c.left, c.middle, c.right]
            })
            .max()
            .unwrap_or(0);
        let (axis_max, tick_step) = axis_scale(max_value);
        let chart = stats_line_chart(&points, axis_max, tick_step, &p);

        let mouse_card = card(
            &p,
            "鼠标统计",
            "分别记录左键、中键、右键点击次数与滚轮滚动次数；历史按本地日期保存在 data/statistics/mouse",
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(toggle_row(
                    "stats-mouse-enabled",
                    "统计鼠标",
                    "记录左键 / 中键 / 右键按下与滚轮滚动次数（不记录鼠标移动轨迹）",
                    ss.mouse_enabled,
                    &p,
                    cx,
                    |this, _w, cx| this.toggle_stats_bool("mouse", cx),
                ))
                .child(totals)
                .child(section_label_small("历史趋势", &p))
                .child(range_row)
                .child(legend)
                .child(chart)
                .child(note(
                    "· 折线图仅展示左键 / 中键 / 右键点击趋势，滚轮不计入折线；鼠标开关关闭后不再累计新事件，已有历史保持不变。",
                )),
        );

        // ── 键盘统计 ──
        let kb = &snapshot.keyboard;
        let keys = kb.sorted_keys(self.stats_sort_asc);
        let sort_row = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(pill(
                "stats-sort-desc",
                "从高到低",
                !self.stats_sort_asc,
                &p,
                cx,
                |this, _w, cx| this.set_stats_sort_asc(false, cx),
            ))
            .child(pill(
                "stats-sort-asc",
                "从低到高",
                self.stats_sort_asc,
                &p,
                cx,
                |this, _w, cx| this.set_stats_sort_asc(true, cx),
            ));
        let keys_body = if keys.is_empty() {
            empty_hint("暂无按键记录，开启统计键盘后按下任意键即可记录。", &p)
        } else {
            // 以最高次数归一化，在每张按键卡片下方绘制相对使用频率条。
            let max_count = keys.iter().map(|(_, c)| *c).max().unwrap_or(1).max(1);
            let mut grid = div().flex().flex_wrap().gap(px(8.));
            for (name, count) in keys {
                let ratio = (count as f32 / max_count as f32).clamp(0.0, 1.0);
                grid = grid.child(stats_key_tile(&name, count, ratio, &p));
            }
            grid
        };
        let keyboard_card = card(
            &p,
            "键盘统计",
            "分别记录每个按键的使用次数（长按自动重复只计一次）；数据保存在 data/statistics/keyboard",
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(toggle_row(
                    "stats-keyboard-enabled",
                    "统计键盘",
                    "记录每个物理按键按下的次数，按键以键帽样式展示",
                    ss.keyboard_enabled,
                    &p,
                    cx,
                    |this, _w, cx| this.toggle_stats_bool("keyboard", cx),
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(section_label_small(
                            &format!(
                                "按键使用次数（共 {} 次 · {} 个按键）",
                                group_digits(kb.total),
                                kb.keys.len()
                            ),
                            &p,
                        ))
                        .child(sort_row),
                )
                .child(keys_body),
        );

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("统计工具"),
            )
            .child(mouse_card)
            .child(keyboard_card)
    }

    fn render_shot(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        let ss = shot_settings(&self.config);
        let note = |text: &str| {
            div()
                .text_size(px(11.))
                .text_color(rgb(p.muted))
                .child(text.to_string())
        };

        // ── 屏幕截图 ──
        let shortcut = self.config.tool(wanx_shot::TOOL_ID).shortcut.clone();
        let shortcut_bar = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(render_keycaps(&p, shortcut.as_deref()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(small_button(
                        "shot-shortcut-default",
                        "默认快捷键",
                        &p,
                        cx,
                        |this, _w, cx| this.reset_default_shortcut(wanx_shot::TOOL_ID, cx),
                    ))
                    .child(small_button(
                        "shot-shortcut-set",
                        "设置快捷键",
                        &p,
                        cx,
                        |this, window, cx| {
                            this.begin_shortcut_capture(wanx_shot::TOOL_ID, window, cx)
                        },
                    )),
            );

        let mut color_row = div().flex().items_center().flex_wrap().gap(px(8.));
        for mode in [wanx_shot::ColorMode::Hex, wanx_shot::ColorMode::Rgb] {
            color_row = color_row.child(pill(
                &format!("shot-color-{}", mode.label()),
                mode.label(),
                ss.color_mode == mode,
                &p,
                cx,
                move |this, _w, cx| this.set_shot_color_mode(mode, cx),
            ));
        }

        let mut format_row = div().flex().items_center().flex_wrap().gap(px(8.));
        for f in wanx_shot::SaveFormat::ALL {
            format_row = format_row.child(pill(
                &format!("shot-format-{}", f.ext()),
                f.label(),
                ss.save_format == f,
                &p,
                cx,
                move |this, _w, cx| this.set_shot_save_format(f, cx),
            ));
        }

        let mut quality_row = div().flex().items_center().flex_wrap().gap(px(6.));
        for q in (10u32..=100).step_by(10) {
            quality_row = quality_row.child(pill(
                &format!("shot-quality-{q}"),
                &format!("{q}"),
                ss.save_quality == q,
                &p,
                cx,
                move |this, _w, cx| this.set_shot_save_quality(q, cx),
            ));
        }

        let mut border_row = div().flex().items_center().flex_wrap().gap(px(6.));
        for w in 1u32..=8 {
            border_row = border_row.child(pill(
                &format!("shot-border-{w}"),
                &format!("{w}px"),
                ss.border_width == w,
                &p,
                cx,
                move |this, _w, cx| this.set_shot_border_width(w, cx),
            ));
        }

        let capture_card = card(
            &p,
            "屏幕截图",
            "按快捷键进入截图模式：自动高亮光标下的窗口，显示放大镜与像素颜色；单击左键直接截取高亮窗口，拖动框选矩形区域，右键退出",
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(toggle_row(
                    "shot-capture-enabled",
                    "屏幕截图",
                    "关闭后按快捷键不会进入截图模式",
                    ss.capture_enabled,
                    &p,
                    cx,
                    |this, _w, cx| this.toggle_shot_bool("capture_enabled", cx),
                ))
                .child(shortcut_bar)
                .child(toggle_row(
                    "shot-backup-shot",
                    "备份截图",
                    "每次截图、贴图图片额外保存一份到运行目录 data/screenshot 下（截图 → capture，贴图 → pin，按所选格式与质量）；截图翻译贴图会成对保存原贴图（后缀 -s）与译文贴图（后缀 -t）",
                    ss.backup_shot,
                    &p,
                    cx,
                    |this, _w, cx| this.toggle_shot_bool("backup_shot", cx),
                ))
                .child(section_label_small("保存格式", &p))
                .child(format_row)
                .child(section_label_small("保存质量（10–100，步进 10，默认 80）", &p))
                .child(quality_row)
                .child(section_label_small("标记边框粗细（选区 / 录制区域 / 贴图，1–8）", &p))
                .child(border_row)
                .child(section_label_small("遮罩透明度（20–100%，步进 5%，默认 60%）", &p))
                .child(self.render_shot_mask_slider(cx))
                .child(section_label_small("放大镜颜色模式", &p))
                .child(color_row)
                .child(note(
                    "· 默认保存为 JPG（格式顺序：JPG、PNG、WebP）；JPG 固定 4:2:0 色度采样并启用优化哈夫曼表，WebP 低于 100 按所选质量有损压缩（100 为无损），PNG 低于 100 按所选质量量化调色板（100 为无损 RGB）；截图遮罩透明度可拖动滑块左右调节（值越大遮罩越淡、保留的画面亮度越高，最小 20%，默认 60%）。",
                ))
                .child(note(
                    "· HEX 显示为 #RRGGBB，RGB 显示为 rgb(r, g, b)；框选阶段按 Shift 切换并自动保存为默认模式，按 C 复制当前像素色值后自动退出截图。",
                ))
                .child(note(
                    "· 框选后可绘制矩形 / 圆形 / 直线 / 荧光笔 / 马赛克 / 箭头 / 文字 / 序号并使用橡皮擦；选中绘制工具时工具栏旁显示绘制设置栏（粗细、线条样式、透明度、颜色；文字 / 序号 / 荧光笔不显示线条样式，文字与序号由粗细控制字号/圆圈大小）；文字输入中按 Enter 换行，点击其他位置或切换工具完成输入；绘制过程中不显示对象包围框，再次点击当前工具或按 Esc 切回选择模式后点选对象才显示包围框，可拖动移动、拖动手柄缩放，Delete 删除，方向键微调（Shift+方向键加速）。",
                ))
                .child(note(
                    "· 工具栏还提供长截图（滚轮向下滚动拼接）、贴图、录制 GIF、录制视频、识别二维码、保存（选择目录按所选格式保存，文件名为时间戳）、关闭与确定（复制到剪贴板）。",
                )),
        );

        // ── GIF 录制 ──
        let mut gif_fps_row = div().flex().items_center().flex_wrap().gap(px(8.));
        for v in [5u32, 10, 15, 20, 30] {
            gif_fps_row = gif_fps_row.child(pill(
                &format!("shot-gif-fps-{v}"),
                &format!("{v} FPS"),
                ss.gif_fps == v,
                &p,
                cx,
                move |this, _w, cx| this.set_shot_gif_fps(v, cx),
            ));
        }
        let mut gif_q_row = div().flex().items_center().flex_wrap().gap(px(8.));
        for q in wanx_shot::Quality::ALL {
            gif_q_row = gif_q_row.child(pill(
                &format!("shot-gif-q-{}", q.label()),
                q.label(),
                ss.gif_quality == q,
                &p,
                cx,
                move |this, _w, cx| this.set_shot_gif_quality(q, cx),
            ));
        }
        let gif_card = card(
            &p,
            "GIF 录制",
            "默认帧率与图像质量；开始录制前可在弹窗中临时调整",
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(section_label_small("帧率", &p))
                .child(gif_fps_row)
                .child(section_label_small("图像质量", &p))
                .child(gif_q_row)
                .child(toggle_row(
                    "shot-backup-gif",
                    "备份GIF录制",
                    "每次录制完成后额外保存一份到运行目录 data/screenshot/gif 下",
                    ss.backup_gif,
                    &p,
                    cx,
                    |this, _w, cx| this.toggle_shot_bool("backup_gif", cx),
                )),
        );

        // ── 视频录制 ──
        let mut vid_fps_row = div().flex().items_center().flex_wrap().gap(px(8.));
        for v in [15u32, 24, 30, 60] {
            vid_fps_row = vid_fps_row.child(pill(
                &format!("shot-video-fps-{v}"),
                &format!("{v} FPS"),
                ss.video_fps == v,
                &p,
                cx,
                move |this, _w, cx| this.set_shot_video_fps(v, cx),
            ));
        }
        let mut vid_q_row = div().flex().items_center().flex_wrap().gap(px(8.));
        for q in wanx_shot::Quality::ALL {
            vid_q_row = vid_q_row.child(pill(
                &format!("shot-video-q-{}", q.label()),
                q.label(),
                ss.video_quality == q,
                &p,
                cx,
                move |this, _w, cx| this.set_shot_video_quality(q, cx),
            ));
        }
        let video_card = card(
            &p,
            "视频录制",
            "默认帧率、画质与声音选项；通过 ffmpeg 编码为 H.264 MP4，开始录制前可在弹窗中临时调整",
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(section_label_small("帧率", &p))
                .child(vid_fps_row)
                .child(section_label_small("视频质量", &p))
                .child(vid_q_row)
                .child(toggle_row(
                    "shot-record-system-audio",
                    "录制电脑音频",
                    "录制系统播放的声音（WASAPI 回放采集）",
                    ss.record_system_audio,
                    &p,
                    cx,
                    |this, _w, cx| this.toggle_shot_bool("record_system_audio", cx),
                ))
                .child(toggle_row(
                    "shot-record-mic",
                    "录制麦克风",
                    "录制麦克风输入并混合到视频",
                    ss.record_mic,
                    &p,
                    cx,
                    |this, _w, cx| this.toggle_shot_bool("record_mic", cx),
                ))
                .child(toggle_row(
                    "shot-show-video-toolbar",
                    "录制时显示工具栏",
                    "悬浮工具栏含「停止」「取消」；关闭后可按 F9 或单击托盘图标停止录制",
                    ss.show_video_toolbar,
                    &p,
                    cx,
                    |this, _w, cx| this.toggle_shot_bool("show_video_toolbar", cx),
                ))
                .child(toggle_row(
                    "shot-backup-video",
                    "备份视频录制",
                    "每次录制完成后额外保存一份到运行目录 data/screenshot/video 下",
                    ss.backup_video,
                    &p,
                    cx,
                    |this, _w, cx| this.toggle_shot_bool("backup_video", cx),
                ))
                .child(note(
                    "· 视频录制需要系统 PATH 中存在可用的 ffmpeg；若未安装，录制将提示失败。",
                )),
        );

        // ── 截图翻译 ──
        let translate_shortcut = self
            .config
            .tool(wanx_shot::TRANSLATE_TOOL_ID)
            .shortcut
            .clone();
        let translate_shortcut_bar = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(render_keycaps(&p, translate_shortcut.as_deref()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(small_button(
                        "shot-translate-shortcut-default",
                        "默认快捷键",
                        &p,
                        cx,
                        |this, _w, cx| {
                            this.reset_default_shortcut(wanx_shot::TRANSLATE_TOOL_ID, cx)
                        },
                    ))
                    .child(small_button(
                        "shot-translate-shortcut-set",
                        "设置快捷键",
                        &p,
                        cx,
                        |this, window, cx| {
                            this.begin_shortcut_capture(wanx_shot::TRANSLATE_TOOL_ID, window, cx)
                        },
                    )),
            );

        let model_status = wanx_shot::translate::model_status();
        let (status_text, status_color, can_download, download_label) = match &model_status {
            wanx_shot::translate::ModelStatus::Ready => (
                format!("已下载：{}", wanx_shot::translate::MODEL_NAME),
                p.text,
                false,
                "下载模型",
            ),
            wanx_shot::translate::ModelStatus::Missing => (
                format!("未下载（约 {} MB）", wanx_shot::translate::MODEL_SIZE_MB),
                p.text_dim,
                true,
                "下载模型",
            ),
            wanx_shot::translate::ModelStatus::Downloading { done, total } => {
                let pct = model_status.percent();
                (
                    format!(
                        "下载中 {}%（{:.1} / {:.1} MB）",
                        pct,
                        *done as f64 / 1_048_576.0,
                        *total as f64 / 1_048_576.0
                    ),
                    p.accent,
                    false,
                    "下载模型",
                )
            }
            wanx_shot::translate::ModelStatus::Failed(e) => (
                format!("下载失败：{e}"),
                0xF87171,
                true,
                "重试下载",
            ),
        };
        let mut status_col = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(status_color))
                    .child(status_text),
            );
        if matches!(model_status, wanx_shot::translate::ModelStatus::Downloading { .. }) {
            status_col = status_col.child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(p.muted))
                    .child("模型在后台下载，完成后即可使用截图翻译快捷键。"),
            );
        }
        let mut model_row = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(div().flex_1().min_w(px(0.)).child(status_col));
        if can_download {
            model_row = model_row.child(div().flex_none().child(small_button(
                "shot-translate-download",
                download_label,
                &p,
                cx,
                |this, _w, cx| this.start_translate_download(cx),
            )));
        }
        let translate_card = card(
            &p,
            "截图翻译",
            "按下截图翻译快捷键框选区域，松开鼠标（或单击高亮窗口）后立即转为贴图并原位显示英译中译文，无需确认",
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(section_label_small("截图翻译快捷键", &p))
                .child(translate_shortcut_bar)
                .child(section_label_small("离线翻译模型（本机推理，不上传截图）", &p))
                .child(model_row)
                .child(note(
                    "· 框选完成即自动贴图并原位翻译显示，无需点击确定或其他确认；OCR 识别后会按原文文字位置把相邻行归并成段落，再按原段落区域重新断行、左对齐并统一字号/标点，优化中文排版后显示译文。若尚未下载离线翻译模型（约 56 MB），贴图中央仅显示「未下载翻译模型，请到设置中下载」，请在上方下载模型后再使用。模型由应用程序按需下载到缓存目录，exe 不打包模型文件。",
                ))
                .child(note(
                    "· 推理复用 Windows 11 自带的 onnxruntime.dll 与系统 OCR，无需额外安装运行库；翻译完成后可在贴图右键菜单切换「显示译文」查看原文。贴图上的 OCR 文字选择跟随当前画面：显示译文时识别译文，切回原文时识别原图文字。",
                )),
        );

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("截图工具"),
            )
            .child(capture_card)
            .child(translate_card)
            .child(gif_card)
            .child(video_card)
    }

    fn render_launcher(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        let ls = &self.ls;

        // ── 快捷键 ──
        let shortcut = self.config.tool(wanx_launcher::TOOL_ID).shortcut.clone();
        let shortcut_bar = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(render_keycaps(&p, shortcut.as_deref()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(small_button(
                        "shortcut-default",
                        "默认快捷键",
                        &p,
                        cx,
                        |this, _w, cx| this.reset_default_shortcut(wanx_launcher::TOOL_ID, cx),
                    ))
                    .child(small_button(
                        "shortcut-set",
                        "设置快捷键",
                        &p,
                        cx,
                        |this, window, cx| {
                            this.begin_shortcut_capture(wanx_launcher::TOOL_ID, window, cx)
                        },
                    )),
            );

        // ── 搜索目录列表 ──
        let mut dir_rows = div().flex().flex_col().gap(px(4.));
        for (ix, dir) in ls.search_dirs.iter().enumerate() {
            let ix_copy = ix;
            dir_rows = dir_rows.child(
                div()
                    .id(SharedString::from(format!("search-dir-{ix}")))
                    .w_full()
                    .rounded(px(RADIUS))
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.panel_2))
                    .px(px(10.))
                    .py(px(5.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(px(11.))
                            .text_color(rgb(p.text_dim))
                            .child(dir.clone()),
                    )
                    .child(small_button(
                        &format!("search-dir-del-{ix}"),
                        "移除",
                        &p,
                        cx,
                        move |this, _w, cx| this.on_remove_search_dir(ix_copy, cx),
                    )),
            );
        }
        if ls.search_dirs.is_empty() {
            dir_rows = dir_rows.child(empty_hint("暂无搜索目录", &p));
        }

        // ── 快速启动项：宫格图标（图标 / 名称两行 / 移除按钮），支持拖动排序与补位动画 ──
        let mut quick_rows = div()
            .id("settings-quick-rows")
            .flex()
            .flex_wrap()
            .gap(px(QUICK_GAP))
            .on_drag_move::<QuickDrag>(cx.listener(
                |this, event: &DragMoveEvent<QuickDrag>, _window, cx| {
                    this.on_quick_drag_move(event, cx);
                },
            ));
        let dragging_target = self
            .quick_drag_state
            .as_ref()
            .map(|s| s.source_target.as_str());
        for (ix, q) in ls.quick_items.iter().enumerate() {
            let ix_copy = ix;
            let icon = wanx_launcher::icon_for_render(&q.target);
            let drag_name = q.name.clone();
            let is_dragged = dragging_target.is_some_and(|t| t.eq_ignore_ascii_case(&q.target));
            let mut tile = grid_tile(
                format!("quick-item-{ix}"),
                &q.name,
                icon,
                &p,
                "-",
                cx,
                move |this, _w, cx| this.on_remove_quick_item(ix_copy, cx),
            )
            .on_drag(
                QuickDrag { from: ix },
                move |_drag, _offset, _window, cx| {
                    let label = drag_name.clone();
                    cx.new(move |_| DragGhost { label, palette: p })
                },
            );
            if is_dragged {
                tile = tile.opacity(0.25);
            }
            let wrapper = if !is_dragged && let Some(&slide) = self.quick_slide_anims.get(&q.target)
            {
                let k = slide;
                div()
                    .relative()
                    .child(tile)
                    .with_animation(
                        ElementId::from(("settings-quick-slide", k.ticket)),
                        Animation::new(Duration::from_millis(QUICK_SLIDE_MS))
                            .with_easing(|t| 1.0 - (1.0 - t).powi(5)),
                        move |el, delta| {
                            let remain = 1.0 - delta;
                            el.left(px(k.dx * remain)).top(px(k.dy * remain))
                        },
                    )
                    .into_any_element()
            } else {
                div().relative().child(tile).into_any_element()
            };
            quick_rows = quick_rows.child(wrapper);
        }
        if ls.quick_items.is_empty() {
            quick_rows = quick_rows.child(empty_hint("暂无快速启动项", &p));
        }

        // ── 开始菜单项目列表：宫格图标（图标 / 名称两行 / 添加或移除按钮） ──
        let start_menu_list = if self.start_menu_open {
            let filter = self.start_menu_filter.read(cx).text().to_ascii_lowercase();
            let mut app_rows = div().flex().flex_wrap().gap(px(10.));
            let mut shown = 0usize;
            for app in &self.start_menu_apps {
                if !filter.is_empty()
                    && !wanx_launcher::contains_ignore_ascii_case(&app.name, &filter)
                    && !wanx_launcher::contains_ignore_ascii_case(&app.path, &filter)
                    && !wanx_launcher::pinyin_matches(&app.name, &filter)
                {
                    continue;
                }
                // 已添加的程序不再出现在可选列表中。
                let pinned = ls.quick_items.iter().any(|q| {
                    wanx_launcher::quick_matches_target(&q.name, &q.target, &app.name, &app.path)
                });
                if pinned {
                    continue;
                }
                shown += 1;
                let name = app.name.clone();
                let path = app.path.clone();
                let icon = wanx_launcher::icon_for_render(&path);
                let add_name = name.clone();
                let add_path = path.clone();
                app_rows = app_rows.child(grid_tile(
                    format!("sm-row-{shown}"),
                    &app.name,
                    icon,
                    &p,
                    "+",
                    cx,
                    move |this, _w, cx| {
                        this.on_add_quick_item(
                            add_name.clone(),
                            add_path.clone(),
                            "start_menu",
                            cx,
                        );
                    },
                ));
            }
            if shown == 0 {
                app_rows = app_rows.child(empty_hint("没有可添加的开始菜单项目", &p));
            }
            div()
                .rounded(px(RADIUS))
                .border_1()
                .border_color(rgb(p.border_hi))
                .bg(rgb(p.bg))
                .p(px(10.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(input_shell(self.start_menu_filter.clone(), &p))
                .child(app_rows)
        } else {
            div()
        };

        // ── 自定义命令 ──
        let mut cmd_rows = div().flex().flex_col().gap(px(6.));
        for (ix, cmd) in ls.custom_commands.iter().enumerate() {
            let ix_copy = ix;
            cmd_rows = cmd_rows.child(
                div()
                    .id(SharedString::from(format!("cmd-row-{ix}")))
                    .w_full()
                    .rounded(px(RADIUS))
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.panel_2))
                    .px(px(10.))
                    .py(px(6.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(p.text))
                                    .child(cmd.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(p.muted))
                                    .child(cmd.target.clone()),
                            ),
                    )
                    .child(small_button(
                        &format!("cmd-del-{ix}"),
                        "删除",
                        &p,
                        cx,
                        move |this, _w, cx| this.on_remove_command(ix_copy, cx),
                    )),
            );
        }
        if ls.custom_commands.is_empty() {
            cmd_rows = cmd_rows.child(empty_hint("暂无自定义命令", &p));
        }

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("快速启动器"),
            )
            .child(card(&p, "快捷键", "", shortcut_bar))
            .child(card(
                &p,
                "常规",
                "",
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(12.))
                    .child(setting_cell(toggle_row(
                        "launcher-scan",
                        "扫描开始菜单应用",
                        "",
                        ls.scan_start_menu,
                        &p,
                        cx,
                        |this, _w, cx| this.toggle_launcher_bool("scan", cx),
                    )))
                    .child(setting_cell(toggle_row(
                        "launcher-hint",
                        "显示底部操作提示",
                        "",
                        ls.show_hint,
                        &p,
                        cx,
                        |this, _w, cx| this.toggle_launcher_bool("hint", cx),
                    )))
                    .child(setting_cell(field(
                        "最多显示结果数",
                        self.max_results_input.clone(),
                        &p,
                    )))
                    .child(setting_cell(field(
                        "输入框提示文案",
                        self.placeholder_input.clone(),
                        &p,
                    ))),
            ))
            .child(card(
                &p,
                "搜索范围",
                "",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(12.))
                            .child(setting_cell(toggle_row(
                                "scope-apps",
                                "应用程序",
                                "",
                                ls.search_apps,
                                &p,
                                cx,
                                |this, _w, cx| this.toggle_launcher_bool("search_apps", cx),
                            )))
                            .child(setting_cell(toggle_row(
                                "scope-filenames",
                                "文件名",
                                "",
                                ls.search_filenames,
                                &p,
                                cx,
                                |this, _w, cx| this.toggle_launcher_bool("search_filenames", cx),
                            )))
                            .child(setting_cell(toggle_row(
                                "scope-contents",
                                "文件内容",
                                "",
                                ls.search_contents,
                                &p,
                                cx,
                                |this, _w, cx| this.toggle_launcher_bool("search_contents", cx),
                            ))),
                    )
                    .child(section_label_small("搜索目录", &p))
                    .child(dir_rows)
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap(px(8.))
                            .child(div().flex_1().min_w(px(0.)).child(field(
                                "目录路径",
                                self.search_dir_input.clone(),
                                &p,
                            )))
                            .child(small_button(
                                "add-search-dir",
                                "添加",
                                &p,
                                cx,
                                |this, window, cx| this.on_add_search_dir(None, window, cx),
                            ))
                            .child(small_button(
                                "browse-search-dir",
                                "浏览…",
                                &p,
                                cx,
                                |this, window, cx| this.on_browse_search_dir(window, cx),
                            )),
                    )
                    .child(small_button(
                        "refresh-index",
                        "重建应用索引",
                        &p,
                        cx,
                        |this, _w, cx| this.on_refresh_launcher(cx),
                    )),
            ))
            .child(card(&p, "窗口外观", "", self.render_opacity_slider(cx)))
            .child(card(
                &p,
                "快速启动项",
                "",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(quick_rows)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(small_button(
                                "toggle-start-menu",
                                if self.start_menu_open {
                                    "收起开始菜单"
                                } else {
                                    "从开始菜单添加"
                                },
                                &p,
                                cx,
                                |this, _w, cx| this.on_toggle_start_menu_picker(cx),
                            ))
                            .child(small_button(
                                "browse-quick-app",
                                "浏览自选应用程序…",
                                &p,
                                cx,
                                |this, _w, cx| this.on_browse_quick_app(cx),
                            )),
                    )
                    .child(start_menu_list)
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap(px(8.))
                            .child(div().flex_1().min_w(px(0.)).child(field(
                                "应用程序路径",
                                self.quick_target_input.clone(),
                                &p,
                            )))
                            .child(small_button(
                                "add-quick-path",
                                "添加",
                                &p,
                                cx,
                                |this, window, cx| this.on_add_quick_from_input(window, cx),
                            )),
                    ),
            ))
            .child(card(
                &p,
                "自定义命令",
                "",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(cmd_rows)
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(12.))
                            .child(setting_cell(field("名称", self.cmd_name.clone(), &p)))
                            .child(setting_cell(field("关键词", self.cmd_keyword.clone(), &p))),
                    )
                    .child(field("目标", self.cmd_target.clone(), &p))
                    .child(small_button(
                        "add-cmd",
                        "添加命令",
                        &p,
                        cx,
                        |this, window, cx| this.on_add_command(window, cx),
                    )),
            ))
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("wanx-settings-root")
            .key_context("WanxSettings")
            .on_action(cx.listener(Self::on_open_launcher_action))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _window, cx| {
                    this.finish_quick_drag(event.position, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _window, cx| {
                    this.finish_quick_drag(event.position, cx);
                }),
            )
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(self.palette.bg))
            .text_color(rgb(self.palette.text))
            .text_size(px(13.))
            .child(self.render_titlebar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .p(px(8.))
                    .child(
                        div()
                            .rounded(px(RADIUS))
                            .overflow_hidden()
                            .border_1()
                            .border_color(rgb(self.palette.border))
                            .child(self.render_sidebar(cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .rounded(px(RADIUS))
                            .overflow_hidden()
                            .border_1()
                            .border_color(rgb(self.palette.border))
                            .child(self.render_right(cx)),
                    ),
            )
            .child(self.render_shortcut_capture(cx))
    }
}

/// 鼠标折线图三个系列（左键 / 中键 / 右键）的固定配色；滚轮仅作累计与按天存储，不进入折线图。
const STATS_SERIES_COLORS: [u32; 3] = [0x34d399, 0xf97316, 0x3b82f6];
const STATS_SERIES_LABELS: [&str; 3] = ["左键", "中键", "右键"];
/// 滚轮在累计卡片中使用的标识色。
const STATS_WHEEL_COLOR: u32 = 0xa78bfa;

/// 千分位数字格式（如 1,234）。
fn group_digits(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// 自实现鼠标历史折线图：Y 轴刻度标签 + 纯矢量折线 / 数据点 + X 轴日期标签。
fn stats_line_chart(points: &[MouseDayPoint], axis_max: u64, tick_step: u64, p: &Palette) -> Div {
    let n = points.len();
    let series: Vec<[f32; 3]> = points
        .iter()
        .map(|pt| {
            let c = pt.counts;
            [c.left as f32, c.middle as f32, c.right as f32]
        })
        .collect();
    let axis_f = axis_max.max(1) as f32;
    let grid_color = mix_color(p.panel_2, p.border_hi, 0.55);
    let colors = STATS_SERIES_COLORS;

    let canvas_el = canvas(
        |_b, _w, _cx| {},
        move |b, _state: (), window, _cx| {
            let w = f32::from(b.size.width);
            let h = f32::from(b.size.height);
            let ox = f32::from(b.origin.x);
            let oy = f32::from(b.origin.y);
            let pad_x = 12.0_f32;
            let pad_y = 8.0_f32;
            let plot_w = (w - pad_x * 2.0).max(1.0);
            let plot_h = (h - pad_y * 2.0).max(1.0);
            // 横向网格线（与左侧 5 个 Y 轴刻度一一对应）。
            for k in 0..=4 {
                let frac = k as f32 / 4.0;
                let y = oy + pad_y + plot_h * frac;
                let mut line = PathBuilder::stroke(px(1.));
                line.move_to(point(px(ox + pad_x), px(y)));
                line.line_to(point(px(ox + w - pad_x), px(y)));
                if let Ok(path) = line.build() {
                    window.paint_path(path, rgb(grid_color));
                }
            }
            if n == 0 {
                return;
            }
            let x_at = |i: usize| -> f32 {
                let tx = if n <= 1 {
                    0.5
                } else {
                    i as f32 / (n - 1) as f32
                };
                ox + pad_x + plot_w * tx
            };
            for (si, color) in colors.iter().enumerate() {
                let mut line = PathBuilder::stroke(px(2.));
                let mut dots: Vec<(f32, f32)> = Vec::with_capacity(n);
                for (i, values) in series.iter().enumerate() {
                    let x = x_at(i);
                    let val = (values[si] / axis_f).clamp(0.0, 1.0);
                    let y = oy + pad_y + plot_h * (1.0 - val);
                    if i == 0 {
                        line.move_to(point(px(x), px(y)));
                    } else {
                        line.line_to(point(px(x), px(y)));
                    }
                    dots.push((x, y));
                }
                if n >= 2 {
                    if let Ok(path) = line.build() {
                        window.paint_path(path, rgb(*color));
                    }
                }
                // 数据点：短范围显示较大圆点，30 天范围缩小避免拥挤。
                let radius = if n <= 7 { 3.0 } else { 2.0 };
                for (cx0, cy0) in dots {
                    let mut circle = PathBuilder::fill();
                    let mut pts: Vec<Point<Pixels>> = Vec::with_capacity(12);
                    for j in 0..12 {
                        let ang = j as f32 * std::f32::consts::TAU / 12.0;
                        pts.push(point(
                            px(cx0 + ang.cos() * radius),
                            px(cy0 + ang.sin() * radius),
                        ));
                    }
                    circle.add_polygon(&pts, true);
                    if let Ok(path) = circle.build() {
                        window.paint_path(path, rgb(*color));
                    }
                }
            }
        },
    )
    .w_full()
    .h(px(176.));

    let mut y_labels = div()
        .w(px(42.))
        .h(px(176.))
        .flex()
        .flex_col()
        .justify_between()
        .items_end()
        .py(px(1.))
        .pr(px(6.))
        .text_size(px(10.))
        .text_color(rgb(p.muted));
    for k in 0..=4 {
        y_labels = y_labels.child(format_axis_value(tick_step * (4 - k) as u64));
    }

    let label_indices = x_label_indices(n);
    let x_el = if label_indices.len() <= 1 {
        let text = label_indices
            .first()
            .map(|&i| points[i].short.clone())
            .unwrap_or_default();
        div()
            .w_full()
            .flex()
            .justify_center()
            .text_size(px(10.))
            .text_color(rgb(p.muted))
            .child(text)
    } else {
        let mut row = div()
            .w_full()
            .flex()
            .justify_between()
            .text_size(px(10.))
            .text_color(rgb(p.muted));
        for &i in &label_indices {
            row = row.child(points[i].short.clone());
        }
        row
    };

    div()
        .w_full()
        .rounded(px(RADIUS))
        .bg(rgb(p.panel_2))
        .border_1()
        .border_color(rgb(p.border))
        .px(px(10.))
        .pt(px(8.))
        .pb(px(6.))
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .w_full()
                .flex()
                .items_start()
                .child(y_labels)
                .child(div().flex_1().min_w(px(0.)).child(canvas_el)),
        )
        .child(div().w_full().pl(px(42.)).pr(px(12.)).child(x_el))
}

// ───────────────────────────── 通用组件 ─────────────────────────────

fn launcher_settings(config: &Config) -> LauncherSettings {
    LauncherSettings::from_value(&config.tool("quick_launcher").settings)
}

fn stats_settings(config: &Config) -> wanx_stats::StatsSettings {
    wanx_stats::StatsSettings::from_value(&config.tool(wanx_stats::TOOL_ID).settings)
}

fn shot_settings(config: &Config) -> ShotSettings {
    let mut ss = ShotSettings::from_value(&config.tool(wanx_shot::TOOL_ID).settings);
    ss.clamp();
    ss
}

fn mouse_settings(config: &Config) -> wanx_mouse::MouseSettings {
    let mut ms = wanx_mouse::MouseSettings::from_value(&config.tool(wanx_mouse::TOOL_ID).settings);
    // 运行时主题信息（不写入配置）：HUD 文字黑白与进度条主题色。
    let palette = Palette::from_theme(config.theme.mode, &config.theme.accent);
    ms.theme_dark = palette.bg < 0x800000;
    ms.theme_accent = format!("{:06x}", palette.accent);
    ms
}

fn section_label(text: &str) -> Div {
    div()
        .px(px(8.))
        .pt(px(4.))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .child(text.to_string())
}

fn card(p: &Palette, title: &str, desc: &str, content: Div) -> Div {
    let mut head = div().flex().flex_col().gap(px(2.)).child(
        div()
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(p.text))
            .child(title.to_string()),
    );
    if !desc.is_empty() {
        head = head.child(
            div()
                .text_size(px(11.))
                .text_color(rgb(p.muted))
                .child(desc.to_string()),
        );
    }
    div()
        .w_full()
        .min_w(px(0.))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.panel))
        .p(px(14.))
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(head)
        .child(content)
}

fn toggle_row(
    field: &'static str,
    label: &str,
    desc: &str,
    on: bool,
    p: &Palette,
    cx: &mut Context<SettingsView>,
    handler: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
) -> Div {
    let mut text = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.))
        .gap(px(2.))
        .child(div().text_size(px(12.)).child(label.to_string()));
    if !desc.is_empty() {
        text = text.child(
            div()
                .text_size(px(11.))
                .text_color(rgb(p.muted))
                .child(desc.to_string()),
        );
    }
    div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.))
        .child(text)
        .child(
            div()
                .id(SharedString::from(format!("toggle-{field}")))
                .flex_none()
                .w(px(40.))
                .h(px(22.))
                .rounded(px(RADIUS))
                .bg(rgb(if on { p.accent } else { p.panel_3 }))
                .flex()
                .items_center()
                .px(px(3.))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    handler(this, window, cx);
                }))
                .child(
                    div()
                        .w(px(16.))
                        .h(px(16.))
                        .rounded(px(RADIUS))
                        .bg(rgb(if on { p.bg } else { p.muted }))
                        .ml(if on { px(18.) } else { px(0.) }),
                ),
        )
}

fn input_shell(input: Entity<TextInput>, p: &Palette) -> Div {
    div()
        .w_full()
        .rounded(px(RADIUS))
        .bg(rgb(p.panel_2))
        .border_1()
        .border_color(rgb(p.border_hi))
        .px(px(8.))
        .py(px(4.))
        .text_size(px(12.))
        .child(input)
}

fn field(label_text: &str, input: Entity<TextInput>, p: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .w_full()
        .child(
            div()
                .text_size(px(11.))
                .text_color(rgb(p.muted))
                .child(label_text.to_string()),
        )
        .child(input_shell(input, p))
}

/// 两列网格中的单个配置项。
fn setting_cell(content: Div) -> Div {
    div().w(relative(0.48)).min_w(px(220.)).child(content)
}

fn empty_hint(text: &str, p: &Palette) -> Div {
    div()
        .text_size(px(11.))
        .text_color(rgb(p.faint))
        .child(text.to_string())
}

fn section_label_small(text: &str, p: &Palette) -> Div {
    div()
        .text_size(px(11.))
        .text_color(rgb(p.muted))
        .child(text.to_string())
}

fn is_modifier_key(key: &str) -> bool {
    matches!(
        key,
        "alt"
            | "control"
            | "ctrl"
            | "shift"
            | "meta"
            | "win"
            | "super"
            | "command"
            | "cmd"
            | "option"
            | "function"
            | "fn"
    )
}

fn keycap_label(key: &str) -> String {
    match key {
        "space" => "Space".into(),
        "enter" | "return" => "Enter".into(),
        "tab" => "Tab".into(),
        "escape" | "esc" => "Esc".into(),
        "backspace" => "Backspace".into(),
        "delete" | "del" => "Delete".into(),
        "insert" => "Insert".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "pageup" | "pgup" => "PageUp".into(),
        "pagedown" | "pgdn" => "PageDown".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        _ => key.to_uppercase(),
    }
}

/// 把配置中的快捷键拆成按键名称列表（如 `["Alt", "Space"]`）。
fn keycap_parts(shortcut: Option<&str>) -> Vec<String> {
    let Some(raw) = shortcut.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let Ok(h) = parse_hotkey(raw) else {
        return vec![raw.to_uppercase()];
    };
    let mut parts = Vec::new();
    if h.modifiers & MOD_CTRL != 0 {
        parts.push("Ctrl".to_string());
    }
    if h.modifiers & MOD_ALT != 0 {
        parts.push("Alt".to_string());
    }
    if h.modifiers & MOD_SHIFT != 0 {
        parts.push("Shift".to_string());
    }
    if h.modifiers & MOD_WIN != 0 {
        parts.push("Win".to_string());
    }
    parts.push(keycap_label(&h.key));
    parts
}

/// 快捷键以按键键帽样式显示，而非输入框。
/// 项目根目录 Logo.png 解码一次后复用的内嵌图片，用于主窗口左上角标题栏。
fn logo_image() -> Arc<gpui::Image> {
    static LOGO: OnceLock<Arc<gpui::Image>> = OnceLock::new();
    LOGO.get_or_init(|| {
        Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            include_bytes!("../../../Logo.png").to_vec(),
        ))
    })
    .clone()
}

/// 键帽样式的单个按键按钮（快捷键展示与键盘统计共用同一视觉规范）。
/// 键盘统计的单个按键卡片：固定宽度（换行后自动列对齐），第一行是键帽与次数，下方是相对频率条。
fn stats_key_tile(name: &str, count: u64, ratio: f32, p: &Palette) -> Div {
    let bar_frac = ratio.clamp(0.03, 1.0);
    div()
        .w(px(172.))
        .rounded(px(RADIUS))
        .bg(rgb(p.panel_2))
        .border_1()
        .border_color(rgb(p.border))
        .px(px(10.))
        .py(px(8.))
        .flex()
        .flex_col()
        .gap(px(7.))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(keycap_chip(name, p))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text))
                        .child(group_digits(count)),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(4.))
                .rounded(px(2.))
                .bg(rgb(p.panel_3))
                .child(
                    div()
                        .h_full()
                        .w(relative(bar_frac))
                        .rounded(px(2.))
                        .bg(rgb(p.accent)),
                ),
        )
}

fn keycap_chip(label: &str, p: &Palette) -> Div {
    div()
        .px(px(8.))
        .py(px(4.))
        .min_w(px(28.))
        .rounded(px(RADIUS))
        .bg(rgb(p.panel_2))
        .border_1()
        .border_color(rgb(p.border_hi))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(p.text))
        .child(label.to_string())
}

fn render_keycaps(p: &Palette, shortcut: Option<&str>) -> Div {
    let parts = keycap_parts(shortcut);
    if parts.is_empty() {
        return div()
            .text_size(px(11.))
            .text_color(rgb(p.faint))
            .child("未设置");
    }
    let mut row = div().flex().items_center().gap(px(6.));
    for (ix, part) in parts.iter().enumerate() {
        if ix > 0 {
            row = row.child(div().text_size(px(10.)).text_color(rgb(p.faint)).child("+"));
        }
        row = row.child(keycap_chip(part, p));
    }
    row
}

/// 宫格图标：50×50 软件图标；无法提取时回退为首字母徽标。
fn grid_icon(icon: Option<String>, name: &str, p: &Palette) -> Div {
    if let Some(path) = icon {
        return div()
            .w(px(50.))
            .h(px(50.))
            .flex()
            .items_center()
            .justify_center()
            .child(img(std::path::PathBuf::from(path)).w(px(50.)).h(px(50.)));
    }
    let initial = name
        .chars()
        .find(|c| !c.is_whitespace())
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    div()
        .w(px(50.))
        .h(px(50.))
        .rounded(px(RADIUS))
        .bg(rgb(p.panel_3))
        .border_1()
        .border_color(rgb(p.border))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(18.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(p.muted))
        .child(initial)
}

/// 宫格项：垂直布局为「图标 / 软件名称（最多两行，超出省略）」，右上角为 + / - 图标按钮。
fn grid_tile<F>(
    id: String,
    name: &str,
    icon: Option<String>,
    p: &Palette,
    button_symbol: &str,
    cx: &mut Context<SettingsView>,
    handler: F,
) -> Stateful<Div>
where
    F: Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
{
    let label: SharedString = name.to_string().into();
    let icon_el = grid_icon(icon, name, p);
    let btn_id = format!("{id}-btn");
    div()
        .id(SharedString::from(id))
        .relative()
        .w(px(88.))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(6.))
        .p(px(8.))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.panel_2))
        .child(icon_el)
        .child(
            div().w_full().h(px(30.)).flex().justify_center().child(
                div()
                    .w_full()
                    .line_clamp(2)
                    .text_ellipsis()
                    .text_size(px(11.))
                    .line_height(px(14.))
                    .text_center()
                    .text_color(rgb(p.text_dim))
                    .child(label),
            ),
        )
        .child({
            // 用等长细条绘制 + / -，避免字体基线导致水平垂直偏移。
            let plus = button_symbol == "+";
            let bar = |w: f32, h: f32| {
                div()
                    .absolute()
                    .left(px((10. - w) * 0.5))
                    .top(px((10. - h) * 0.5))
                    .w(px(w))
                    .h(px(h))
                    .rounded(px(1.))
                    .bg(rgb(p.text_dim))
            };
            let mut glyph = div().relative().w(px(10.)).h(px(10.)).child(bar(10., 1.6));
            if plus {
                glyph = glyph.child(bar(1.6, 10.));
            }
            div()
                .id(SharedString::from(btn_id))
                .absolute()
                .top(px(4.))
                .right(px(4.))
                .w(px(18.))
                .h(px(18.))
                .rounded(px(RADIUS))
                .bg(rgb(p.panel_3))
                .border_1()
                .border_color(rgb(p.border_hi))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.border_color(rgb(p.accent)))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    handler(this, window, cx);
                }))
                .child(glyph)
        })
}

fn pill(
    id: &str,
    text: &str,
    active: bool,
    p: &Palette,
    cx: &mut Context<SettingsView>,
    handler: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
) -> Stateful<Div> {
    div()
        .id(SharedString::from(id))
        .px(px(12.))
        .py(px(5.))
        .rounded(px(RADIUS))
        .bg(rgb(if active { p.accent_dim } else { p.panel_2 }))
        .border_1()
        .border_color(rgb(if active { p.accent } else { p.border }))
        .text_size(px(12.))
        .text_color(rgb(if active { p.accent } else { p.text_dim }))
        .cursor_pointer()
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            handler(this, window, cx);
        }))
        .child(text.to_string())
}

fn small_button(
    id: &str,
    text: &str,
    p: &Palette,
    cx: &mut Context<SettingsView>,
    handler: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
) -> Stateful<Div> {
    div()
        .id(SharedString::from(id))
        .px(px(10.))
        .py(px(5.))
        .rounded(px(RADIUS))
        .bg(rgb(p.panel_2))
        .border_1()
        .border_color(rgb(p.border_hi))
        .text_size(px(11.))
        .text_color(rgb(p.text_dim))
        .cursor_pointer()
        .hover(move |s| s.border_color(rgb(p.accent)))
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            handler(this, window, cx);
        }))
        .child(text.to_string())
}

/// 鼠标工具设置页：带 − / + 按钮的数值调节行。
fn stepper_row(
    id: &str,
    label: &str,
    value: &str,
    p: &Palette,
    cx: &mut Context<SettingsView>,
    on_dec: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
    on_inc: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
) -> Div {
    div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.))
        .child(div().text_size(px(12.)).child(label.to_string()))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(small_button(&format!("{id}-dec"), "−", p, cx, on_dec))
                .child(
                    div()
                        .w(px(78.))
                        .flex()
                        .justify_center()
                        .text_size(px(12.))
                        .text_color(rgb(p.text))
                        .child(value.to_string()),
                )
                .child(small_button(&format!("{id}-inc"), "+", p, cx, on_inc)),
        )
}

/// 鼠标工具设置页：色块 + 颜色值 + 「选择颜色…」按钮的颜色行。
fn color_control(
    id: &str,
    label: &str,
    hex: &str,
    p: &Palette,
    cx: &mut Context<SettingsView>,
    handler: impl Fn(&mut SettingsView, Option<(i32, i32)>, &mut Window, &mut Context<SettingsView>)
    + 'static,
) -> Div {
    div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.))
        .child(div().text_size(px(12.)).child(label.to_string()))
        .child(
            div()
                .id(SharedString::from(id.to_string()))
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(10.))
                .py(px(5.))
                .rounded(px(RADIUS))
                .border_1()
                .border_color(rgb(p.border_hi))
                .bg(rgb(p.panel_2))
                .text_size(px(11.))
                .text_color(rgb(p.text_dim))
                .cursor_pointer()
                .hover(move |s| s.border_color(rgb(p.accent)))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    let anchor = dialog_anchor_below_click(window, event);
                    handler(this, anchor, window, cx);
                }))
                .child(
                    div()
                        .w(px(14.))
                        .h(px(14.))
                        .rounded(px(RADIUS))
                        .bg(rgb(parse_hex(hex))),
                )
                .child(
                    div()
                        .text_color(rgb(p.muted))
                        .child(format!("#{}", hex.to_ascii_uppercase())),
                )
                .child("选择颜色…"),
        )
}

fn parse_hex(hex: &str) -> u32 {
    u32::from_str_radix(hex, 16).unwrap_or(0x60a5fa)
}
