//! WanxTools 设置界面：左侧菜单（系统设置 / 主题设置 / 工具箱 / 工具设置），右侧具体配置。
//! 全局界面与元素统一使用 8px 圆角；内容超出高度时支持上下滚动。

use crate::host::{
    HostEvent, HostWindows, hide_settings, mount_clipboard, mount_health, mount_keymap,
    mount_launcher, mount_mouse, mount_shot, mount_stats, mount_todo, mount_window,
    unmount_clipboard, unmount_health, unmount_keymap, unmount_launcher, unmount_mouse,
    unmount_shot, unmount_stats, unmount_todo, unmount_window,
};
use crate::hotkey_def_editor::{EDITOR_HEIGHT, EDITOR_WIDTH, HotkeyDefEditorView};
use crate::hotkey_defs_popup::{
    DEFS_POPUP_FADE_MS, DEFS_POPUP_FADE_TICK_MS, HotkeyDefsPopupView, defs_popup_fade_curve,
};
use gpui::{
    Animation, AnimationExt, AnyElement, AppContext, Bounds, ClickEvent, Context, Corners,
    DispatchPhase, Div, DragMoveEvent, ElementId, Entity, FocusHandle, FontWeight,
    InteractiveElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PathBuilder, Pixels, Point, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement,
    Subscription, TitlebarOptions, Window, WindowBounds, WindowControlArea, WindowHandle,
    WindowOptions, actions, canvas, div, fill, img, point, prelude::*, px, relative, rgb, rgba,
    size,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};
use wanx_core::{
    Config, ConfigSaver, Hotkey, MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_WIN, TOOL_REGISTRY, ThemeMode,
    normalize_hotkey, parse_hotkey,
};
use wanx_hotkey::RouteTable;
use wanx_launcher::index::refresh_start_menu_cache;
use wanx_launcher::{
    CustomCommand, LaunchHistoryEntry, LauncherCommand, LauncherSettings, QuickDirItem,
    QuickLaunchItem, StartMenuApp,
};
use wanx_shot::ShotSettings;
use wanx_stats::{
    AppReportKind, ChartRange, MouseDayPoint, StatsSettings, axis_scale, format_axis_value,
    mouse_series, x_label_indices,
};
use wanx_ui::{Palette, RADIUS, TextInput, win32};

actions!(wanx_settings, [OpenLauncherAction]);

/// 「显示快捷键」浮窗是否已认领钩子的「点击外部」监控（防止重复备份恢复）。
static POPUP_WATCHING: AtomicBool = AtomicBool::new(false);
/// 认领监控前钩子监控的原窗口句柄（通常为快速启动器），浮窗关闭时恢复。
static POPUP_PREV_WATCHED: AtomicIsize = AtomicIsize::new(0);
/// 浮窗打开流程进行中（open_window 未来尚未完成登记），期间忽略再次触发。
static POPUP_OPENING: AtomicBool = AtomicBool::new(false);

/// 浮窗显示后认领钩子「点击外部」监控：备份原监控目标并切换到浮窗。
fn claim_popup_click_outside_watch(hwnd: isize) {
    if !POPUP_WATCHING.swap(true, Ordering::SeqCst) {
        POPUP_PREV_WATCHED.store(wanx_hotkey::watched_hwnd(), Ordering::SeqCst);
    }
    wanx_hotkey::set_watched_hwnd(hwnd);
}

/// 浮窗关闭后恢复钩子「点击外部」监控到原目标（通常为快速启动器）。
fn release_popup_click_outside_watch() {
    if POPUP_WATCHING.swap(false, Ordering::SeqCst) {
        wanx_hotkey::set_watched_hwnd(POPUP_PREV_WATCHED.load(Ordering::SeqCst));
    }
}

/// 启动器窗口透明度取值范围（0 为完全不透明，越大越透明）。
const TRANSPARENCY_MIN: f32 = wanx_launcher::LAUNCHER_TRANSPARENCY_MIN;
const TRANSPARENCY_MAX: f32 = wanx_launcher::LAUNCHER_TRANSPARENCY_MAX;

/// 设置页快速启动宫格：单格宽 88（图标 50 + 名称两行 + 内边距与边框）、间距 10。
const QUICK_TILE_W: f32 = 88.0;
/// 单格高度：内边距 8*2 + 边框 1*2 + 图标 50 + 间距 6 + 名称 30。
const QUICK_TILE_H: f32 = 104.0;
const QUICK_GAP: f32 = 10.0;
/// 补位动画时长（毫秒）。
const QUICK_SLIDE_MS: u64 = 170;
/// 工具箱卡片补位动画时长（毫秒）。
const TOOL_SLIDE_MS: u64 = 170;
/// 工具箱瀑布流参数：固定 4 列、卡片间距、分组标题行与分组间距。
const TOOL_CARD_GAP: f32 = 10.0;
const TOOL_COLS: usize = 4;
const TOOL_GROUP_HEADER_H: f32 = 18.0;
const TOOL_GROUP_HEADER_GAP: f32 = 8.0;
const TOOL_GROUP_GAP: f32 = 12.0;
/// 空分组占位高度。
const TOOL_EMPTY_H: f32 = 64.0;
/// 卡片基础高度（边框 + 内边距 + 标题 + 说明 + 快捷键 + 快捷开关标题，不含开关列表）。
const TOOL_CARD_BASE_H: f32 = 123.0;
/// 快捷开关单行高度与行间距。
const TOOL_QUICK_ROW_H: f32 = 19.0;
const TOOL_QUICK_ROW_GAP: f32 = 3.0;
/// 键盘工具卡片上的「按键回显」快捷开关字段名。
const KEYMAP_ECHO_FIELD: &str = "key_echo_enabled";
/// 快捷键定义文件对话框过滤器。
const HOTKEY_DEF_FILE_FILTER: &str = "快捷键定义文件\0*.json\0所有文件\0*.*\0\0";
/// 按键回显模拟屏幕尺寸（16:9），与配置归一化及实际回显计算共用同一基准。
const ECHO_SCREEN_W: f32 = wanx_keymap::settings::KEY_ECHO_SCREEN_W;
const ECHO_SCREEN_H: f32 = wanx_keymap::settings::KEY_ECHO_SCREEN_H;

/// 工具卡片上的快捷内部功能开关（字段名 + 与设置内页一致的显示标签）。
struct QuickToggle {
    field: &'static str,
    label: &'static str,
}

/// 返回某工具在卡片上展示的快捷内部功能开关；未开启的工具不展示。
fn tool_quick_toggles(id: &str) -> &'static [QuickToggle] {
    match id {
        wanx_launcher::TOOL_ID => &[
            QuickToggle {
                field: "scan",
                label: "扫描开始菜单应用",
            },
            QuickToggle {
                field: "hint",
                label: "显示底部操作提示",
            },
            QuickToggle {
                field: "search_apps",
                label: "应用程序",
            },
            QuickToggle {
                field: "search_filenames",
                label: "文件名",
            },
            QuickToggle {
                field: "search_contents",
                label: "文件内容",
            },
            QuickToggle {
                field: "search_mft",
                label: "NTFS MFT 加速",
            },
            QuickToggle {
                field: "exclude_dev_libs",
                label: "排除开发库",
            },
        ],
        wanx_mouse::TOOL_ID => &[
            QuickToggle {
                field: "brightness_at_top",
                label: "顶部滚轮调节亮度",
            },
            QuickToggle {
                field: "volume_at_bottom",
                label: "底部滚轮调节音量",
            },
            QuickToggle {
                field: "volume_memory_enabled",
                label: "音量记忆",
            },
            QuickToggle {
                field: "show_osd",
                label: "调节时显示 HUD 提示",
            },
            QuickToggle {
                field: "click_effect_enabled",
                label: "启用点击特效",
            },
            QuickToggle {
                field: "trail_enabled",
                label: "启用鼠标轨迹",
            },
            QuickToggle {
                field: "highlighter_enabled",
                label: "启用荧光笔",
            },
            QuickToggle {
                field: "find_cursor_enabled",
                label: "启用寻找鼠标",
            },
            QuickToggle {
                field: "find_hotkey_enabled",
                label: "热键连按触发寻找鼠标",
            },
            QuickToggle {
                field: "pause_on_fullscreen",
                label: "全屏应用时暂停",
            },
        ],
        wanx_stats::TOOL_ID => &[
            QuickToggle {
                field: "mouse",
                label: "统计鼠标",
            },
            QuickToggle {
                field: "keyboard",
                label: "统计键盘",
            },
            QuickToggle {
                field: "app_stats",
                label: "统计前台应用",
            },
        ],
        wanx_health::TOOL_ID => &[
            QuickToggle {
                field: "sedentary",
                label: "启用久坐提醒",
            },
            QuickToggle {
                field: "continuous",
                label: "启用连续使用提醒",
            },
            QuickToggle {
                field: "eye",
                label: "启用护眼提醒",
            },
            QuickToggle {
                field: "suppress_fullscreen",
                label: "全屏程序运行时暂停提醒",
            },
        ],
        wanx_keymap::TOOL_ID => &[QuickToggle {
            field: KEYMAP_ECHO_FIELD,
            label: "按键回显",
        }],
        wanx_window::TOOL_ID => &[
            QuickToggle {
                field: "arrange",
                label: "窗口排布",
            },
            QuickToggle {
                field: "assist",
                label: "窗口辅助",
            },
        ],
        wanx_clipboard::TOOL_ID => &[QuickToggle {
            field: "replace_win_v",
            label: "替换 Win+V 热键",
        }],
        wanx_shot::TOOL_ID => &[
            QuickToggle {
                field: "capture_enabled",
                label: "屏幕截图",
            },
            QuickToggle {
                field: "backup_shot",
                label: "备份截图",
            },
            QuickToggle {
                field: "backup_annot",
                label: "备份屏幕标注",
            },
            QuickToggle {
                field: "backup_gif",
                label: "备份GIF录制",
            },
            QuickToggle {
                field: "backup_video",
                label: "备份视频录制",
            },
            QuickToggle {
                field: "record_system_audio",
                label: "录制电脑音频",
            },
            QuickToggle {
                field: "record_mic",
                label: "录制麦克风",
            },
            QuickToggle {
                field: "show_video_toolbar",
                label: "录制时显示工具栏",
            },
        ],
        wanx_todo::TOOL_ID => &[QuickToggle {
            field: "hide_fullscreen",
            label: "全屏程序运行时隐藏胶囊",
        }],
        _ => &[],
    }
}

/// 计算工具卡片高度：卡片随快捷开关数量自适应（无固定空白区域）。
fn tool_card_height(id: &str, enabled: bool) -> f32 {
    let list_h = if enabled {
        let n = tool_quick_toggles(id).len() as f32;
        if n > 0.0 {
            n * TOOL_QUICK_ROW_H + (n - 1.0) * TOOL_QUICK_ROW_GAP
        } else {
            0.0
        }
    } else {
        // 未启用卡片用一个单行提示占位
        TOOL_QUICK_ROW_H
    };
    TOOL_CARD_BASE_H + list_h
}

/// 将工具按顺序放入当前最矮的列（瀑布流），返回每列中的工具下标。
fn tool_masonry_columns(
    tools: &[&'static wanx_core::ToolMeta],
    enabled: bool,
) -> [Vec<usize>; TOOL_COLS] {
    let mut cols: [Vec<usize>; TOOL_COLS] = std::array::from_fn(|_| Vec::new());
    let mut heights = [0.0f32; TOOL_COLS];
    for (ix, meta) in tools.iter().enumerate() {
        let h = tool_card_height(meta.id, enabled);
        let mut best = 0;
        for c in 1..TOOL_COLS {
            if heights[c] < heights[best] {
                best = c;
            }
        }
        cols[best].push(ix);
        heights[best] += h + TOOL_CARD_GAP;
    }
    cols
}

/// 瀑布流网格总高度：各列高度（卡片高度 + 间距）的最大值；空分组取占位高度。
fn tool_masonry_height(tools: &[&'static wanx_core::ToolMeta], enabled: bool) -> f32 {
    if tools.is_empty() {
        return TOOL_EMPTY_H;
    }
    let cols = tool_masonry_columns(tools, enabled);
    let mut max_h = 0.0f32;
    for col in cols.iter() {
        if col.is_empty() {
            continue;
        }
        let mut h = 0.0f32;
        for (i, &ix) in col.iter().enumerate() {
            if i > 0 {
                h += TOOL_CARD_GAP;
            }
            h += tool_card_height(tools[ix].id, enabled);
        }
        if h > max_h {
            max_h = h;
        }
    }
    max_h
}

/// 右面板滚动条几何参数。
const SCROLLBAR_PAD: f32 = 6.0;
const SCROLLBAR_MIN_THUMB: f32 = 36.0;
const SCROLLBAR_THUMB_W: f32 = 6.0;
const SCROLLBAR_THUMB_W_ACTIVE: f32 = 8.0;
/// 右侧面板外层留白宽度（`render_right` 的 16px 内边距），滚动条在其间居中摆放。
const SCROLLBAR_GUTTER_OFFSET: f32 = 14.0;

/// 依据 `ScrollHandle` 的当前视口高度、内容高度与偏移量计算滚动条几何；
/// 内容未超出视口时返回 None（不绘制滚动条）。
/// 按键映射页面当前正在自动检测的按键目标。
#[derive(Clone, Copy, PartialEq, Eq)]
enum KeymapCaptureField {
    SingleFrom,
    SingleTo,
    ComboFrom,
    ComboTo,
}

/// 窗口工具正在录制的触发快捷键字段。
#[derive(Clone, Copy, PartialEq, Eq)]
enum WindowCaptureField {
    ArrangeHotkey,
    AssistHotkey,
}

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

/// 工具箱卡片分组迁移/补位动画：从 (dx, dy) 的偏移量回到 0（ease-out quint）。
#[derive(Clone, Copy)]
struct ToolSlide {
    ticket: u64,
    dx: f32,
    dy: f32,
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

/// 工具箱卡片说明浮窗：鼠标悬停 500ms 后显示被截断的完整功能说明。
struct DescTooltip {
    text: String,
    palette: Palette,
}

impl Render for DescTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        div()
            .w(px(260.))
            .rounded(px(RADIUS))
            .bg(rgb(p.panel_3))
            .border_1()
            .border_color(rgb(p.border_hi))
            .px(px(10.))
            .py(px(8.))
            .text_size(px(11.))
            .text_color(rgb(p.text))
            .child(self.text.clone())
    }
}

/// 剪贴板设置弹窗中正在编辑的快捷短语：`item_id` 为 None 表示新增。
#[derive(Clone)]
struct ClipboardPhraseEdit {
    group_id: String,
    item_id: Option<String>,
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
    /// 健康工作：三类提醒的自定义提示内容输入框与文案防抖版本号。
    health_sedentary_msg: Entity<TextInput>,
    health_continuous_msg: Entity<TextInput>,
    health_eye_msg: Entity<TextInput>,
    health_msg_gen: Arc<AtomicU64>,
    cache_dir_input: Entity<TextInput>,
    cache_migrating: bool,
    cache_notice: Option<String>,
    cmd_name: Entity<TextInput>,
    cmd_keyword: Entity<TextInput>,
    cmd_target: Entity<TextInput>,
    search_dir_input: Entity<TextInput>,
    quick_target_input: Entity<TextInput>,
    quick_dir_input: Entity<TextInput>,
    start_menu_filter: Entity<TextInput>,
    /// 统计工具：鼠标历史折线图的显示范围、键盘按键排序方向与应用统计报告周期。
    stats_range: ChartRange,
    stats_sort_asc: bool,
    stats_app_report: AppReportKind,
    /// 按键映射工具：自动检测的源 / 目标按键草稿与当前检测中的字段。
    keymap_capture: Option<KeymapCaptureField>,
    keymap_single_from: Option<String>,
    keymap_single_to: Option<String>,
    keymap_combo_from: Vec<String>,
    keymap_combo_to: Vec<String>,
    /// 本次按键检测中最近一次按键所属的键盘（本机 / 外部）。
    keymap_device: Option<String>,
    /// 窗口工具正在录制的触发快捷键字段（None 表示未录制窗口工具快捷键）。
    window_capture: Option<WindowCaptureField>,
    /// 窗口工具纯修饰键录制的防抖版本号（修饰键变化时递增，用于取消过期确认）。
    capture_mod_gen: u64,
    /// 进入检测时记录的 CapsLock 状态，用于识别 CapsLock 按键切换。
    capture_last_capslock: bool,
    /// 检测期间已按下、尚未与主键组合的修饰键（松开后作为独立修饰键被检测）。
    capture_mod_held: Vec<String>,
    /// 剪贴板工具：新增自定义短语 / 新增分组输入框、当前在设置页查看的分组、清除确认状态。
    clipboard_phrase_input: Entity<TextInput>,
    clipboard_group_input: Entity<TextInput>,
    clipboard_group: String,
    clipboard_clear_confirm: bool,
    clipboard_notice: Option<String>,
    /// 剪贴板设置弹窗（从面板设置按钮打开）：分组 / 快捷短语管理状态。
    clipboard_settings_open: bool,
    clipboard_settings_group: String,
    clipboard_rename_group: Option<String>,
    clipboard_confirm_delete_group: Option<String>,
    clipboard_confirm_delete_item: Option<(String, String)>,
    clipboard_phrase_edit: Option<ClipboardPhraseEdit>,
    clipboard_settings_notice: Option<String>,
    clipboard_settings_error: Option<String>,
    clipboard_rename_input: Entity<TextInput>,
    clipboard_phrase_name_input: Entity<TextInput>,
    clipboard_phrase_content_input: Entity<TextInput>,
    start_menu_apps: Vec<StartMenuApp>,
    start_menu_open: bool,
    opacity_drag: Option<f32>,
    /// 透明度轨道绘制时记录的原点 x 与宽度，用于鼠标位置换算。
    opacity_geom: Rc<Cell<(f32, f32)>>,
    /// 截图遮罩透明度滑块拖动状态与轨道几何。
    shot_mask_drag: bool,
    shot_mask_geom: Rc<Cell<(f32, f32)>>,
    /// 按键回显透明度滑块拖动状态与轨道几何。
    key_echo_trans_drag: bool,
    key_echo_trans_geom: Rc<Cell<(f32, f32)>>,
    /// 「显示快捷键」浮窗透明度滑块拖动状态与轨道几何。
    defs_popup_trans_drag: bool,
    defs_popup_trans_geom: Rc<Cell<(f32, f32)>>,
    /// 按键回显「位置」元素拖动时的抓取偏移（相对元素中心，模拟屏幕坐标）。
    key_echo_pos_drag: Option<(f32, f32)>,
    /// 按键回显模拟屏幕在窗口中的原点（用于把鼠标窗口坐标换算成屏幕内坐标）。
    key_echo_screen_origin: Rc<Cell<(f32, f32)>>,
    /// 设置页快速启动宫格拖动中的实时排序预览。
    quick_drag_state: Option<QuickDragState>,
    /// 每个快速启动项（按 target）的补位动画。
    quick_slide_anims: HashMap<String, QuickSlide>,
    quick_anim_seq: u64,
    /// 工具箱卡片分组切换动画、卡片边界（按工具 id）与两个分组网格边界（已开启 / 未开启）。
    tool_slide_anims: HashMap<String, ToolSlide>,
    tool_anim_seq: u64,
    tool_bounds: Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
    tool_grid_bounds: Rc<RefCell<[Bounds<Pixels>; 2]>>,
    /// 工具箱各工具即时内存占用估算（字节，按工具 ID）；未启用工具不在表中。
    tool_mem: HashMap<String, u64>,
    /// 右面板滚动视图句柄与自绘滚动条状态。
    scroll: ScrollHandle,
    scrollbar_bounds: Rc<Cell<Bounds<Pixels>>>,
    scrollbar_hover: bool,
    scrollbar_drag: Option<ScrollbarDrag>,
    /// 左侧菜单区域纵向滚动句柄（工具设置项较多时可上下滚动）。
    sidebar_scroll: ScrollHandle,
    /// 剪贴板设置弹窗右侧列表的滚动句柄与自绘滚动条状态。
    clip_settings_scroll: ScrollHandle,
    clip_scrollbar_bounds: Rc<Cell<Bounds<Pixels>>>,
    clip_scrollbar_hover: bool,
    clip_scrollbar_drag: Option<ScrollbarDrag>,
    /// 快捷键定义编辑二级窗体：已打开的窗口句柄与窗口 HWND（用于切换目标 / 聚焦）。
    hotkey_editor_window: Arc<Mutex<Option<WindowHandle<HotkeyDefEditorView>>>>,
    hotkey_editor_hwnd: Arc<Mutex<Option<isize>>>,
    /// 「显示快捷键」居中弹窗：已打开的窗口句柄与窗口 HWND。
    defs_popup_window: Arc<Mutex<Option<WindowHandle<HotkeyDefsPopupView>>>>,
    defs_popup_hwnd: Arc<Mutex<Option<isize>>>,
    /// 弹窗当前目标不透明度（0..1，已按透明度设置换算）。
    defs_popup_alpha: f32,
    /// 弹窗淡出动画进行中（窗口已解除登记，动画结束后移除）。
    defs_popup_closing: bool,
    /// 弹窗会话代号：每次打开 / 关闭递增，使过期的淡入淡出任务自行中止。
    defs_popup_gen: u64,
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
            let hs_init = health_settings(&config);
            let health_msg_gen = Arc::new(AtomicU64::new(0));
            let health_sedentary_msg = cx.new(|cx| {
                TextInput::new_with_text(
                    cx,
                    &hs_init.sedentary_message,
                    wanx_health::DEFAULT_SEDENTARY_MESSAGE,
                )
            });
            let health_continuous_msg = cx.new(|cx| {
                TextInput::new_with_text(
                    cx,
                    &hs_init.continuous_message,
                    wanx_health::DEFAULT_CONTINUOUS_MESSAGE,
                )
            });
            let health_eye_msg = cx.new(|cx| {
                TextInput::new_with_text(cx, &hs_init.eye_message, wanx_health::DEFAULT_EYE_MESSAGE)
            });
            let cache_dir_input =
                cx.new(|cx| TextInput::new(cx, "自定义缓存根目录路径（留空使用默认位置）"));
            let cmd_name = cx.new(|cx| TextInput::new(cx, "命令名称"));
            let cmd_keyword = cx.new(|cx| TextInput::new(cx, "搜索关键词（空格分隔）"));
            let cmd_target = cx.new(|cx| TextInput::new(cx, "目标路径 / URL / shell:Downloads"));
            let search_dir_input = cx.new(|cx| TextInput::new(cx, "输入搜索目录路径"));
            let quick_target_input = cx.new(|cx| TextInput::new(cx, "应用程序路径 / .lnk / .exe"));
            let quick_dir_input = cx.new(|cx| TextInput::new(cx, "文件夹路径"));
            let start_menu_filter = cx.new(|cx| TextInput::new(cx, "筛选开始菜单应用…"));
            let keymap_capture = None;
            let clipboard_phrase_input = cx.new(|cx| TextInput::new(cx, "输入要添加的自定义短语"));
            let clipboard_group_input =
                cx.new(|cx| TextInput::new(cx, "新分组名称（留空自动命名）"));
            let clipboard_rename_input = cx.new(|cx| TextInput::new(cx, "分组名称"));
            let clipboard_phrase_name_input =
                cx.new(|cx| TextInput::new(cx, "快捷短语名称（可选）"));
            let clipboard_phrase_content_input =
                cx.new(|cx| TextInput::new_multiline(cx, "快捷短语内容", 5));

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
            Self::observe_health_message(&mut subs, cx, &health_sedentary_msg, &health_msg_gen);
            Self::observe_health_message(&mut subs, cx, &health_continuous_msg, &health_msg_gen);
            Self::observe_health_message(&mut subs, cx, &health_eye_msg, &health_msg_gen);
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
            let mut this = Self {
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
                health_sedentary_msg,
                health_continuous_msg,
                health_eye_msg,
                health_msg_gen,
                cache_dir_input,
                cache_migrating: false,
                cache_notice: None,
                cmd_name,
                cmd_keyword,
                cmd_target,
                search_dir_input,
                quick_target_input,
                quick_dir_input,
                start_menu_filter,
                stats_range: ChartRange::Last7Days,
                stats_sort_asc: false,
                stats_app_report: AppReportKind::Daily,
                keymap_capture,
                keymap_single_from: None,
                keymap_single_to: None,
                keymap_combo_from: Vec::new(),
                keymap_combo_to: Vec::new(),
                keymap_device: None,
                window_capture: None,
                capture_mod_gen: 0,
                capture_last_capslock: false,
                capture_mod_held: Vec::new(),
                clipboard_phrase_input,
                clipboard_group_input,
                clipboard_group: wanx_clipboard::DEFAULT_GROUP_ID.to_string(),
                clipboard_clear_confirm: false,
                clipboard_notice: None,
                clipboard_settings_open: false,
                clipboard_settings_group: wanx_clipboard::DEFAULT_GROUP_ID.to_string(),
                clipboard_rename_group: None,
                clipboard_confirm_delete_group: None,
                clipboard_confirm_delete_item: None,
                clipboard_phrase_edit: None,
                clipboard_settings_notice: None,
                clipboard_settings_error: None,
                clipboard_rename_input,
                clipboard_phrase_name_input,
                clipboard_phrase_content_input,
                start_menu_apps: Vec::new(),
                start_menu_open: false,
                opacity_drag: None,
                opacity_geom: Rc::new(Cell::new((0.0, 0.0))),
                shot_mask_drag: false,
                shot_mask_geom: Rc::new(Cell::new((0.0, 0.0))),
                key_echo_trans_drag: false,
                key_echo_trans_geom: Rc::new(Cell::new((0.0, 0.0))),
                defs_popup_trans_drag: false,
                defs_popup_trans_geom: Rc::new(Cell::new((0.0, 0.0))),
                key_echo_pos_drag: None,
                key_echo_screen_origin: Rc::new(Cell::new((-1.0, -1.0))),
                quick_drag_state: None,
                quick_slide_anims: HashMap::new(),
                quick_anim_seq: 0,
                tool_slide_anims: HashMap::new(),
                tool_anim_seq: 0,
                tool_bounds: Rc::new(RefCell::new(HashMap::new())),
                tool_grid_bounds: Rc::new(RefCell::new([Bounds::default(), Bounds::default()])),
                tool_mem: HashMap::new(),
                scroll: ScrollHandle::new(),
                scrollbar_bounds: Rc::new(Cell::new(Bounds::default())),
                scrollbar_hover: false,
                scrollbar_drag: None,
                sidebar_scroll: ScrollHandle::new(),
                clip_settings_scroll: ScrollHandle::new(),
                clip_scrollbar_bounds: Rc::new(Cell::new(Bounds::default())),
                clip_scrollbar_hover: false,
                clip_scrollbar_drag: None,
                hotkey_editor_window: Arc::new(Mutex::new(None)),
                hotkey_editor_hwnd: Arc::new(Mutex::new(None)),
                defs_popup_window: Arc::new(Mutex::new(None)),
                defs_popup_hwnd: Arc::new(Mutex::new(None)),
                defs_popup_alpha: 1.0,
                defs_popup_closing: false,
                defs_popup_gen: 0,
                error: None,
                _subs: subs,
            };
            this.sync_routes();
            this.tool_mem = crate::tool_memory::compute_tool_memory(&this.host, &this.config, cx);
            // 工具箱即时内存占用：启动后稍作延迟先算一次（等待工具窗口异步挂载完成），
            // 此后每 10 秒自动重算一次；实体销毁后任务自动退出。
            cx.spawn(async move |this, cx| {
                let mut delay = Duration::from_millis(1200);
                loop {
                    cx.background_executor().timer(delay).await;
                    if this
                        .update(cx, |this, cx| this.refresh_tool_memory(cx))
                        .is_err()
                    {
                        break;
                    }
                    delay = Duration::from_secs(10);
                }
            })
            .detach();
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

    /// 主题 / 外观变更：仅同步色板与窗口透明度，不重建启动器索引。
    fn apply_appearance(&mut self, cx: &mut Context<Self>) {
        self.persist(cx);
        let _ = self.tx.send(HostEvent::UpdateAppearance {
            palette: self.palette,
            transparency: self.ls.transparency,
        });
        // HUD 配色跟随主题：同步最新深色/强调色到鼠标叠加层。
        let _ = self.tx.send(HostEvent::SyncMouse {
            settings: mouse_settings(&self.config),
        });
        // 健康提醒弹窗配色跟随主题。
        let _ = self.tx.send(HostEvent::SyncStats {
            settings: stats_settings(&self.config),
        });
        // 按键回显（键盘工具）键帽配色跟随主题。
        let _ = self.tx.send(HostEvent::SyncKeymap {
            settings: keymap_settings(&self.config),
        });
        let _ = self.tx.send(HostEvent::SyncHealth {
            settings: health_settings(&self.config),
        });
        // 截图覆盖层主题色与深浅主题跟随主题配置。
        let _ = self.tx.send(HostEvent::SyncShot {
            settings: shot_settings(&self.config),
            accent: Some(self.palette.accent),
            dark: Some(self.palette.bg < 0x800000),
        });
        // 待办记事胶囊与面板配色跟随主题。
        let _ = self.tx.send(HostEvent::SyncTodo {
            settings: todo_settings(&self.config),
            palette: self.palette,
        });
        // 窗口工具自绘覆盖层（顶部感应条 / 布局选择 / 扩展菜单）配色跟随主题。
        let _ = self.tx.send(HostEvent::SyncWindow {
            settings: window_settings(&self.config),
        });
    }

    /// 工具配置变更：按变更类型分发最小同步事件，避免无关重建与磁盘扫描。
    fn commit_launcher_settings(&mut self, ls: LauncherSettings, cx: &mut Context<Self>) {
        if self.ls == ls {
            return;
        }
        let mut only_transparency = self.ls.clone();
        only_transparency.transparency = ls.transparency;
        let transparency_only = only_transparency == ls;
        let reindex = self.ls.index_signature() != ls.index_signature();
        self.ls = ls.clone();
        let mut tool = self.config.tool(wanx_launcher::TOOL_ID);
        tool.settings = ls.to_value();
        self.config.set_tool(wanx_launcher::TOOL_ID, tool);
        self.persist(cx);
        if transparency_only {
            let _ = self.tx.send(HostEvent::SetTransparency(ls.transparency));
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
        wanx_hotkey::replace_routes(&self.routes, routes);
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
        self.stop_capture();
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

    /// 退出快捷键 / 按键检测状态并恢复热键与按键映射钩子。
    fn stop_capture(&mut self) {
        self.capture_open = false;
        self.capture_error = None;
        self.keymap_capture = None;
        self.window_capture = None;
        self.capture_mod_held.clear();
        wanx_hotkey::set_capture_mode(false);
        wanx_keymap::set_capture_mode(false);
        wanx_keymap::set_printscreen_intercept(false);
    }

    /// 进入快捷键录制状态：显示小窗、聚焦捕获元素，并暂停全局热键拦截。
    fn begin_shortcut_capture(
        &mut self,
        tool_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.capture_tool_id = tool_id.to_string();
        self.keymap_capture = None;
        self.capture_open = true;
        self.capture_error = None;
        self.error = None;
        self.keymap_device = None;
        wanx_hotkey::set_capture_mode(true);
        wanx_keymap::set_capture_mode(true);
        wanx_keymap::set_printscreen_intercept(false);
        window.focus(&self.capture_focus, cx);
        cx.notify();
        self.repaint();
    }

    /// 进入按键映射自动检测状态：复用快捷键录制弹窗，直接按物理按键自动识别。
    fn begin_keymap_capture(
        &mut self,
        field: KeymapCaptureField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.keymap_capture = Some(field);
        self.capture_open = true;
        self.capture_error = None;
        self.error = None;
        self.keymap_device = None;
        self.capture_last_capslock = window.capslock().on;
        self.capture_mod_held.clear();
        wanx_hotkey::set_capture_mode(true);
        wanx_keymap::set_capture_mode(true);
        // 检测期间拦截 PrintScreen，避免直接触发 Windows 截图。
        wanx_keymap::set_printscreen_intercept(true);
        window.focus(&self.capture_focus, cx);
        self.poll_captured_keys(cx);
        cx.notify();
        self.repaint();
    }

    /// 轮询底层钩子捕获的系统级按键（如 PrintScreen），交给按键检测流程。
    fn poll_captured_keys(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(30))
                    .await;
                let Some(key) = wanx_keymap::take_captured_key() else {
                    let active = this
                        .update(cx, |this, _| {
                            this.capture_open && this.keymap_capture.is_some()
                        })
                        .unwrap_or(false);
                    if active {
                        continue;
                    }
                    break;
                };
                let _ = this.update(cx, |this, cx| {
                    if this.capture_open && this.keymap_capture.is_some() {
                        this.handle_keymap_capture_keys(vec![key], cx);
                    }
                });
                break;
            }
        })
        .detach();
    }

    /// 按键松开后延迟读取 Raw Input 记录的最新键盘归属（本机 / 外部）。
    fn poll_keymap_device(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(80))
                .await;
            let _ = this.update(cx, |this, cx| {
                let dev = wanx_keymap::last_keyboard_device().to_string();
                if this.keymap_device.as_deref() != Some(dev.as_str()) {
                    this.keymap_device = Some(dev);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn cancel_shortcut_capture(&mut self, cx: &mut Context<Self>) {
        if !self.capture_open {
            return;
        }
        self.stop_capture();
        cx.notify();
        self.repaint();
    }

    /// 录制弹窗：收到按键后直接校验绑定；Esc 取消；单独按修饰键时继续等待。
    /// 按键映射检测时则把按键组合交给映射草稿，Esc 可作为普通按键被检测。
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
        if let Some(field) = self.window_capture {
            if key == "escape" || key == "esc" {
                self.cancel_shortcut_capture(cx);
                return;
            }
            if is_modifier_key(&key) {
                // 纯修饰键由 modifiers_changed 延时确认。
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
            match wanx_window::trigger_from_keys(&parts) {
                Ok(canonical) => self.apply_window_hotkey(field, canonical, cx),
                Err(e) => {
                    self.capture_error = Some(e);
                    cx.notify();
                }
            }
            return;
        }
        if self.keymap_capture.is_some() {
            if is_modifier_key(&key) {
                return;
            }
            self.capture_mod_held.clear();
            let raw_key = key.as_str();
            let is_shifted_symbol = matches!(
                raw_key,
                "!" | "@"
                    | "#"
                    | "$"
                    | "%"
                    | "^"
                    | "&"
                    | "*"
                    | "("
                    | ")"
                    | "_"
                    | "+"
                    | "{"
                    | "}"
                    | "|"
                    | ":"
                    | "\""
                    | "<"
                    | ">"
                    | "?"
                    | "~"
            );
            let mut raw: Vec<String> = Vec::new();
            if ks.modifiers.control {
                raw.push("ctrl".into());
            }
            if ks.modifiers.alt {
                raw.push("alt".into());
            }
            if ks.modifiers.shift || is_shifted_symbol {
                raw.push("shift".into());
            }
            if ks.modifiers.platform {
                raw.push("win".into());
            }
            raw.push(gpui_key_to_wanx_key(raw_key));
            self.handle_keymap_capture_keys(raw, cx);
            return;
        }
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
                self.stop_capture();
                cx.notify();
                self.repaint();
            }
            Err(e) => {
                self.capture_error = Some(e);
                cx.notify();
            }
        }
    }

    /// 检测弹窗中 CapsLock 状态变化：转为 CapsLock 按键参与映射检测。
    fn on_capture_modifiers_changed(
        &mut self,
        event: &gpui::ModifiersChangedEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.capture_open {
            return;
        }
        if let Some(field) = self.window_capture {
            // 纯修饰键录制：记录当前按下的修饰键组合，稳定按下约 650ms 后确认为触发快捷键；
            // 期间按下普通键会直接进入组合键录制，收起修饰键会取消本次确认。
            let mut parts: Vec<String> = Vec::new();
            if event.modifiers.control {
                parts.push("ctrl".into());
            }
            if event.modifiers.alt {
                parts.push("alt".into());
            }
            if event.modifiers.shift {
                parts.push("shift".into());
            }
            if event.modifiers.platform {
                parts.push("win".into());
            }
            let seq = self.capture_mod_gen.wrapping_add(1);
            self.capture_mod_gen = seq;
            if parts.is_empty() {
                return;
            }
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(650))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.capture_open
                        && this.window_capture == Some(field)
                        && this.capture_mod_gen == seq
                        && let Ok(canonical) = wanx_window::trigger_from_keys(&parts)
                    {
                        this.apply_window_hotkey(field, canonical, cx);
                    }
                });
            })
            .detach();
            return;
        }
        if self.keymap_capture.is_none() {
            return;
        }
        let on = event.capslock.on;
        if on != self.capture_last_capslock {
            self.capture_last_capslock = on;
            self.capture_mod_held.clear();
            self.handle_keymap_capture_keys(vec!["capslock".into()], cx);
            return;
        }
        let mut current: Vec<String> = Vec::new();
        if event.modifiers.control {
            current.push("ctrl".into());
        }
        if event.modifiers.alt {
            current.push("alt".into());
        }
        if event.modifiers.shift {
            current.push("shift".into());
        }
        if event.modifiers.platform {
            current.push("win".into());
        }
        if current.is_empty() {
            if !self.capture_mod_held.is_empty() {
                let keys = std::mem::take(&mut self.capture_mod_held);
                self.handle_keymap_capture_keys(keys, cx);
            }
        } else {
            for k in current {
                if !self.capture_mod_held.contains(&k) {
                    self.capture_mod_held.push(k);
                }
            }
        }
    }

    /// 将检测到的按键组合写入对应映射草稿，两侧都检测完成后自动添加映射。
    fn handle_keymap_capture_keys(&mut self, raw_keys: Vec<String>, cx: &mut Context<Self>) {
        let Some(field) = self.keymap_capture else {
            return;
        };
        let mut keys: Vec<String> = Vec::new();
        for k in raw_keys {
            let Some(normalized) = wanx_keymap::normalize_key(&k) else {
                self.capture_error = Some(format!("不支持的按键：{k}，请换一个按键"));
                cx.notify();
                return;
            };
            if !keys.contains(&normalized) {
                keys.push(normalized);
            }
        }
        match field {
            KeymapCaptureField::SingleFrom | KeymapCaptureField::SingleTo => {
                if keys.len() != 1 {
                    self.capture_error = Some(
                        "单键映射只能检测单个按键，请直接按下按键（不要同时按修饰键）；组合键请使用多键映射"
                            .into(),
                    );
                    cx.notify();
                    return;
                }
                let key = keys.remove(0);
                if field == KeymapCaptureField::SingleFrom {
                    self.keymap_single_from = Some(key);
                    self.poll_keymap_device(cx);
                } else {
                    self.keymap_single_to = Some(key);
                }
            }
            KeymapCaptureField::ComboFrom => {
                if keys.len() < 2 {
                    self.capture_error = Some(
                        "源组合键至少需要两个按键（如 Ctrl+Shift+K）；若只有一个按键请使用「单键映射」"
                            .into(),
                    );
                    cx.notify();
                    return;
                }
                self.keymap_combo_from = keys;
                self.poll_keymap_device(cx);
            }
            KeymapCaptureField::ComboTo => {
                if keys.is_empty() {
                    return;
                }
                self.keymap_combo_to = keys;
            }
        }
        self.stop_capture();
        self.error = None;
        self.try_add_keymap_drafts(cx);
        cx.notify();
        self.repaint();
    }

    /// 单键 / 多键映射的源与目标都检测完成后自动写入配置。
    fn try_add_keymap_drafts(&mut self, cx: &mut Context<Self>) {
        // 单键映射
        if let (Some(from), Some(to)) = (
            self.keymap_single_from.clone(),
            self.keymap_single_to.clone(),
        ) {
            if from == to {
                self.error = Some("源按键与目标按键不能相同，请重新检测其中一个按键".into());
                cx.notify();
                return;
            }
            let device = self
                .keymap_device
                .clone()
                .unwrap_or_else(|| wanx_keymap::last_keyboard_device().to_string());
            match wanx_keymap::build_single(&from, &to) {
                Ok(mut mapping) => {
                    mapping.device = device;
                    let mut ks = keymap_settings(&self.config);
                    if let Some(existing) = ks
                        .singles
                        .iter_mut()
                        .find(|m| m.from == mapping.from && m.device == mapping.device)
                    {
                        existing.to = mapping.to;
                        existing.enabled = true;
                    } else {
                        ks.singles.push(mapping);
                    }
                    self.keymap_single_from = None;
                    self.keymap_single_to = None;
                    self.keymap_device = None;
                    self.error = None;
                    self.commit_keymap(ks, cx);
                }
                Err(err) => {
                    self.error = Some(err);
                }
            }
        }
        // 多键映射
        if !self.keymap_combo_from.is_empty() && !self.keymap_combo_to.is_empty() {
            let from = self.keymap_combo_from.join("+");
            let to = self.keymap_combo_to.join("+");
            let device = self
                .keymap_device
                .clone()
                .unwrap_or_else(|| wanx_keymap::last_keyboard_device().to_string());
            match wanx_keymap::build_combo(&from, &to) {
                Ok(mut mapping) => {
                    mapping.device = device;
                    let mut ks = keymap_settings(&self.config);
                    let same_set = |a: &[String], b: &[String]| {
                        a.len() == b.len() && a.iter().all(|k| b.contains(k))
                    };
                    if let Some(existing) = ks
                        .combos
                        .iter_mut()
                        .find(|m| same_set(&m.from, &mapping.from) && m.device == mapping.device)
                    {
                        existing.to = mapping.to;
                        existing.enabled = true;
                    } else {
                        ks.combos.push(mapping);
                    }
                    self.keymap_combo_from.clear();
                    self.keymap_combo_to.clear();
                    self.keymap_device = None;
                    self.error = None;
                    self.commit_keymap(ks, cx);
                }
                Err(err) => {
                    self.error = Some(err);
                }
            }
        }
    }

    /// 清空当前页面尚未成对的按键检测草稿。
    fn reset_keymap_drafts(&mut self, single: bool, cx: &mut Context<Self>) {
        if single {
            self.keymap_single_from = None;
            self.keymap_single_to = None;
        } else {
            self.keymap_combo_from.clear();
            self.keymap_combo_to.clear();
        }
        self.error = None;
        cx.notify();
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
            self.stop_capture();
        }
        self.clipboard_settings_open = false;
        self.clipboard_rename_group = None;
        self.clipboard_confirm_delete_group = None;
        self.clipboard_confirm_delete_item = None;
        self.clipboard_phrase_edit = None;
        self.clipboard_settings_error = None;
        self.clipboard_settings_notice = None;
        self.menu = id;
        self.error = None;
        self.scrollbar_drag = None;
        set_scroll_offset_y(&self.scroll, 0.0);
        self.persist(cx);
    }

    fn toggle_general(&mut self, field: &'static str, cx: &mut Context<Self>) {
        match field {
            "run_as_admin" => {
                self.toggle_run_as_admin(cx);
                return;
            }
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
                // 先写 / 删自启项，成功后再持久化配置，失败时保留原状态并提示。
                // 已开启「以管理员身份启动」时使用最高权限计划任务，否则使用普通 Run 项。
                match wanx_core::autostart::set_enabled(next, self.config.general.run_as_admin) {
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

    /// 切换「以管理员身份启动」：
    /// - 开启：同时启用开机自启（保证后续均以管理员身份自启动）。当前进程非管理员时先落盘配置，
    ///   再以管理员身份重启自身，由新实例启动流程写入最高权限计划任务；已是管理员则立即写入。
    /// - 关闭：移除管理员自启计划任务，若仍开启开机自启则回退为普通 Run 项；当前会话权限保持到重启。
    fn toggle_run_as_admin(&mut self, cx: &mut Context<Self>) {
        let next = !self.config.general.run_as_admin;
        let elevated = wanx_core::autostart::is_elevated();
        if next {
            let prev_auto = self.config.general.auto_start;
            self.config.general.run_as_admin = true;
            // 开启即同时启用开机自启，保证以后均以管理员身份自启动。
            self.config.general.auto_start = true;
            if !elevated {
                // 非管理员进程无法创建最高权限计划任务：落盘后提权重启，
                // 新实例启动流程会按新配置写入计划任务并清理普通 Run 项。
                self.error = None;
                self.persist(cx);
                self.saver.flush();
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    // 先释放单实例锁，新管理员实例才能通过单例检查接管。
                    wanx_ui::win32::release_single_instance_lock();
                    let exe = std::env::current_exe()
                        .map(|p| p.to_string_lossy().to_string())
                        .unwrap_or_default();
                    match wanx_ui::win32::launch_elevated(&exe) {
                        Ok(()) => {
                            // 交由主循环统一清理托盘 / 钩子后退出当前实例。
                            let _ = tx.send(HostEvent::TrayQuit);
                        }
                        Err(e) => {
                            // 提权被取消或失败：重新持有单例锁，保留当前进程。
                            wanx_ui::win32::acquire_single_instance_lock();
                            eprintln!("[WanxTools] 以管理员身份启动失败：{e}");
                        }
                    }
                });
                return;
            }
            // 已是管理员：立即切换为最高权限计划任务自启；失败则恢复两项开关。
            if let Err(e) = wanx_core::autostart::set_enabled(true, true) {
                self.config.general.run_as_admin = false;
                self.config.general.auto_start = prev_auto;
                self.error = Some(format!("以管理员身份自启设置失败：{e}"));
                cx.notify();
                return;
            }
            self.error = None;
            self.persist(cx);
            return;
        }
        // 关闭：取消管理员自启；若开机自启仍开启，回退为普通 Run 项。
        // 当前会话权限保持到重启后恢复普通权限。
        match wanx_core::autostart::set_enabled(self.config.general.auto_start, false) {
            Ok(()) => {
                self.config.general.run_as_admin = false;
                self.error = None;
                self.persist(cx);
            }
            Err(e) => {
                self.error = Some(format!("以管理员身份自启设置失败：{e}"));
                cx.notify();
            }
        }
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
        Some(TRANSPARENCY_MIN + ratio * (TRANSPARENCY_MAX - TRANSPARENCY_MIN))
    }

    fn apply_opacity_preview(&mut self, value: f32, cx: &mut Context<Self>) {
        let next = (value.clamp(TRANSPARENCY_MIN, TRANSPARENCY_MAX) * 100.0).round() / 100.0;
        if (self.ls.transparency - next).abs() > 0.001 {
            self.ls.transparency = next;
            let _ = self.tx.send(HostEvent::SetTransparency(next));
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
            self.opacity_drag = Some(self.ls.transparency);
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
        if let Some(start_transparency) = self.opacity_drag.take() {
            if (self.ls.transparency - start_transparency).abs() > 0.001 {
                // 拖动期间已就地更新 self.ls 作为预览，松手时直接落盘并同步宿主。
                let transparency = self.ls.transparency;
                let mut tool = self.config.tool(wanx_launcher::TOOL_ID);
                tool.settings = self.ls.to_value();
                self.config.set_tool(wanx_launcher::TOOL_ID, tool);
                self.persist(cx);
                let _ = self.tx.send(HostEvent::SetTransparency(transparency));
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

    // ── 按键回显透明度滑块 ──

    fn echo_trans_from_x(&self, x: f32) -> Option<u32> {
        let (x0, w) = self.key_echo_trans_geom.get();
        if w <= 18.0 {
            return None;
        }
        let ratio = ((x - x0 - 9.0) / (w - 18.0)).clamp(0.0, 1.0);
        let step = wanx_keymap::KEY_ECHO_TRANSPARENCY_STEP as f32;
        let raw = ratio * wanx_keymap::KEY_ECHO_TRANSPARENCY_MAX as f32;
        Some(((raw / step).round() * step).clamp(
            wanx_keymap::KEY_ECHO_TRANSPARENCY_MIN as f32,
            wanx_keymap::KEY_ECHO_TRANSPARENCY_MAX as f32,
        ) as u32)
    }

    fn set_echo_trans_preview(&mut self, value: u32, cx: &mut Context<Self>) {
        let mut ks = keymap_settings(&self.config);
        if ks.key_echo_transparency != value {
            ks.key_echo_transparency = value;
            let mut tool = self.config.tool(wanx_keymap::TOOL_ID);
            tool.settings = ks.to_value();
            self.config.set_tool(wanx_keymap::TOOL_ID, tool);
            cx.notify();
        }
    }

    fn on_echo_trans_down(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button == MouseButton::Left {
            self.key_echo_trans_drag = true;
            if let Some(v) = self.echo_trans_from_x(event.position.x.into()) {
                self.set_echo_trans_preview(v, cx);
            }
            cx.notify();
        }
    }

    fn on_echo_trans_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.key_echo_trans_drag {
            if let Some(v) = self.echo_trans_from_x(event.position.x.into()) {
                self.set_echo_trans_preview(v, cx);
            }
        }
    }

    fn on_echo_trans_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.key_echo_trans_drag {
            self.key_echo_trans_drag = false;
            let ks = keymap_settings(&self.config);
            self.commit_keymap(ks, cx);
        }
    }

    // ── 「显示快捷键」浮窗透明度滑块 ──

    fn defs_popup_trans_from_x(&self, x: f32) -> Option<u32> {
        let (x0, w) = self.defs_popup_trans_geom.get();
        if w <= 18.0 {
            return None;
        }
        let ratio = ((x - x0 - 9.0) / (w - 18.0)).clamp(0.0, 1.0);
        let step = wanx_keymap::DEFS_POPUP_TRANSPARENCY_STEP as f32;
        let raw = ratio * wanx_keymap::DEFS_POPUP_TRANSPARENCY_MAX as f32;
        Some(((raw / step).round() * step).clamp(
            wanx_keymap::DEFS_POPUP_TRANSPARENCY_MIN as f32,
            wanx_keymap::DEFS_POPUP_TRANSPARENCY_MAX as f32,
        ) as u32)
    }

    fn set_defs_popup_trans_preview(&mut self, value: u32, cx: &mut Context<Self>) {
        let mut ks = keymap_settings(&self.config);
        if ks.defs_popup_transparency != value {
            ks.defs_popup_transparency = value;
            let mut tool = self.config.tool(wanx_keymap::TOOL_ID);
            tool.settings = ks.to_value();
            self.config.set_tool(wanx_keymap::TOOL_ID, tool);
            cx.notify();
        }
    }

    fn on_defs_popup_trans_down(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button == MouseButton::Left {
            self.defs_popup_trans_drag = true;
            if let Some(v) = self.defs_popup_trans_from_x(event.position.x.into()) {
                self.set_defs_popup_trans_preview(v, cx);
            }
            cx.notify();
        }
    }

    fn on_defs_popup_trans_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.defs_popup_trans_drag {
            if let Some(v) = self.defs_popup_trans_from_x(event.position.x.into()) {
                self.set_defs_popup_trans_preview(v, cx);
            }
        }
    }

    fn on_defs_popup_trans_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.defs_popup_trans_drag {
            self.defs_popup_trans_drag = false;
            let ks = keymap_settings(&self.config);
            self.commit_keymap(ks, cx);
        }
    }

    // ── 按键回显模拟屏幕内的「位置」元素拖动 ──

    /// 模拟屏幕中「位置」元素的尺寸（随回显键帽大小缩放，保证足够的可拖动面积）。
    fn echo_marker_size(ks: &wanx_keymap::KeymapSettings) -> (f32, f32) {
        wanx_keymap::settings::key_echo_marker_size(ks.key_echo_size_px)
    }

    /// 将窗口坐标换算为模拟屏幕内坐标。
    fn echo_screen_local(&self, pos: Point<Pixels>) -> Option<(f32, f32)> {
        let (ox, oy) = self.key_echo_screen_origin.get();
        if ox < 0.0 || oy < 0.0 {
            return None;
        }
        Some((f32::from(pos.x) - ox, f32::from(pos.y) - oy))
    }

    /// 模拟屏幕中「位置」元素的位置与尺寸：按归一化坐标自由定位，允许贴齐屏幕任意边缘，
    /// 不做对齐分区吸附。实际回显在对齐分区规则下按「位置」所在分区决定左 / 中 / 右对齐。
    fn echo_marker_bounds(ks: &wanx_keymap::KeymapSettings) -> (f32, f32, f32, f32) {
        let (mw, mh) = Self::echo_marker_size(ks);
        let mx = (ks.key_echo_pos_x * ECHO_SCREEN_W - mw * 0.5).clamp(0.0, ECHO_SCREEN_W - mw);
        let my = (ks.key_echo_pos_y * ECHO_SCREEN_H - mh * 0.5).clamp(0.0, ECHO_SCREEN_H - mh);
        (mx, my, mw, mh)
    }

    /// 拖动过程中的实时预览：只更新内存配置，松手时统一写盘与同步服务。
    /// 「位置」元素按光标自由移动，不吸附到三分区或其他固定点。
    fn set_echo_pos_preview(&mut self, center_x: f32, center_y: f32, cx: &mut Context<Self>) {
        let mut ks = keymap_settings(&self.config);
        let (mw, mh) = Self::echo_marker_size(&ks);
        let nx =
            (center_x.clamp(mw * 0.5, ECHO_SCREEN_W - mw * 0.5) / ECHO_SCREEN_W).clamp(0.0, 1.0);
        let ny =
            (center_y.clamp(mh * 0.5, ECHO_SCREEN_H - mh * 0.5) / ECHO_SCREEN_H).clamp(0.0, 1.0);
        if (ks.key_echo_pos_x - nx).abs() < 0.0005 && (ks.key_echo_pos_y - ny).abs() < 0.0005 {
            return;
        }
        ks.key_echo_pos_x = nx;
        ks.key_echo_pos_y = ny;
        let mut tool = self.config.tool(wanx_keymap::TOOL_ID);
        tool.settings = ks.to_value();
        self.config.set_tool(wanx_keymap::TOOL_ID, tool);
        cx.notify();
    }

    fn on_echo_pos_down(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left {
            return;
        }
        let Some((lx, ly)) = self.echo_screen_local(event.position) else {
            return;
        };
        let ks = keymap_settings(&self.config);
        let (mx, my, mw, mh) = Self::echo_marker_bounds(&ks);
        // 按在「位置」元素内保留抓取偏移，按在屏幕空白处则直接把元素中心移至该处。
        let offset = if (lx - mx).abs() <= mw * 0.5 && (ly - my).abs() <= mh * 0.5 {
            (lx - (mx + mw * 0.5), ly - (my + mh * 0.5))
        } else {
            (0.0, 0.0)
        };
        self.key_echo_pos_drag = Some(offset);
        self.set_echo_pos_preview(lx - offset.0, ly - offset.1, cx);
    }

    fn on_echo_pos_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((ox, oy)) = self.key_echo_pos_drag else {
            return;
        };
        let Some((lx, ly)) = self.echo_screen_local(event.position) else {
            return;
        };
        self.set_echo_pos_preview(lx - ox, ly - oy, cx);
    }

    fn on_echo_pos_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.key_echo_pos_drag.take().is_some() {
            let ks = keymap_settings(&self.config);
            self.commit_keymap(ks, cx);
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
                mount_mouse(&self.host, mouse_settings(&self.config), self.tx.clone());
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
                    self.palette.bg < 0x800000,
                    self.tx.clone(),
                );
            } else {
                unmount_shot(&self.host);
            }
        }
        if id == wanx_health::TOOL_ID {
            if enabled {
                mount_health(&self.host, health_settings(&self.config));
            } else {
                unmount_health(&self.host);
            }
        }
        if id == wanx_keymap::TOOL_ID {
            if enabled {
                mount_keymap(&self.host, keymap_settings(&self.config));
            } else {
                unmount_keymap(&self.host);
            }
        }
        if id == wanx_clipboard::TOOL_ID {
            if enabled {
                mount_clipboard(&self.host, clipboard_settings(&self.config));
            } else {
                unmount_clipboard(&self.host);
            }
        }
        if id == wanx_todo::TOOL_ID {
            if enabled {
                mount_todo(&self.host, cx, todo_settings(&self.config), self.palette);
            } else {
                unmount_todo(&self.host, cx);
            }
        }
        if id == wanx_window::TOOL_ID {
            if enabled {
                mount_window(&self.host, window_settings(&self.config));
            } else {
                unmount_window(&self.host);
            }
        }
        self.persist(cx);
        // 卡片在「已开启 / 未开启」分组间迁移，登记位移补位动画。
        self.schedule_tool_group_move(cx);
        // 立即重算一次内存占用；部分工具窗口 / 服务为异步挂载，稍后再补充刷新一次。
        self.refresh_tool_memory(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(900))
                .await;
            let _ = this.update(cx, |this, cx| this.refresh_tool_memory(cx));
        })
        .detach();
    }

    /// 工具箱卡片点击：切换启用状态，卡片将在「已开启 / 未开启」分组间动画迁移。
    fn on_toolbox_click(&mut self, id: &str, cx: &mut Context<Self>) {
        self.error = None;
        self.toggle_tool_enabled(id, cx);
    }

    /// 根据启用状态变化，为所有工具箱卡片登记从旧位置到新分组的位移补位动画。
    /// 布局规则与 `render_toolbox` 保持一致：卡片固定高度、每行 4 个、换行后继续排布。
    fn schedule_tool_group_move(&mut self, cx: &mut Context<Self>) {
        let grids = *self.tool_grid_bounds.borrow();
        if grids[0].size.width <= px(0.) {
            return;
        }
        let old_bounds: Vec<(String, Bounds<Pixels>)> = self
            .tool_bounds
            .borrow()
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        if old_bounds.is_empty() {
            return;
        }
        // 按与 render_toolbox 相同的瀑布流算法预测每张卡片在新布局中的落点。
        let all = self.config.ordered_tools();
        let mut enabled_tools: Vec<&'static wanx_core::ToolMeta> = Vec::new();
        let mut disabled_tools: Vec<&'static wanx_core::ToolMeta> = Vec::new();
        for meta in all {
            if self.config.tool(meta.id).enabled {
                enabled_tools.push(meta);
            } else {
                disabled_tools.push(meta);
            }
        }
        let gap = TOOL_CARD_GAP;
        let grid_w = f32::from(grids[0].size.width);
        let col_w = ((grid_w - gap * (TOOL_COLS as f32 - 1.0)) / TOOL_COLS as f32).max(0.0);
        let base_x = f32::from(grids[0].origin.x);
        let base_y = f32::from(grids[0].origin.y);
        let enabled_h = tool_masonry_height(&enabled_tools, true);
        // 未开启分组的网格起点 = 已开启网格起点 + 已开启网格高度 + 分组标题与分组间距。
        let group_origin = [
            (base_x, base_y),
            (
                base_x,
                base_y + enabled_h + TOOL_GROUP_HEADER_H + TOOL_GROUP_HEADER_GAP + TOOL_GROUP_GAP,
            ),
        ];
        let groups = [(&enabled_tools, true), (&disabled_tools, false)];
        let mut updates: Vec<(String, Option<ToolSlide>)> = Vec::new();
        for (g, (tools, enabled)) in groups.iter().enumerate() {
            let cols = tool_masonry_columns(tools, *enabled);
            for (col_ix, col) in cols.iter().enumerate() {
                let mut y = group_origin[g].1;
                for &ix in col {
                    let meta = tools[ix];
                    let h = tool_card_height(meta.id, *enabled);
                    let new_x = group_origin[g].0 + col_ix as f32 * (col_w + gap);
                    let new_y = y;
                    y += h + gap;
                    let Some((_, old)) = old_bounds.iter().find(|(id, _)| id == meta.id) else {
                        updates.push((meta.id.to_string(), None));
                        continue;
                    };
                    let dx = f32::from(old.origin.x) - new_x;
                    let dy = f32::from(old.origin.y) - new_y;
                    if dx.abs() < 0.5 && dy.abs() < 0.5 {
                        updates.push((meta.id.to_string(), None));
                        continue;
                    }
                    self.tool_anim_seq = self.tool_anim_seq.wrapping_add(1);
                    updates.push((
                        meta.id.to_string(),
                        Some(ToolSlide {
                            ticket: self.tool_anim_seq,
                            dx,
                            dy,
                        }),
                    ));
                }
            }
        }
        for (id, slide) in updates {
            match slide {
                Some(s) => {
                    self.tool_slide_anims.insert(id, s);
                }
                None => {
                    self.tool_slide_anims.remove(&id);
                }
            }
        }
        cx.notify();
    }

    /// 工具卡片上的快捷内部功能开关：按工具分发到对应的布尔配置切换。
    fn toggle_tool_quick(&mut self, id: &str, field: &'static str, cx: &mut Context<Self>) {
        // MFT 加速依赖管理员权限：未提权时快捷开关同样不可用。
        if id == wanx_launcher::TOOL_ID
            && field == "search_mft"
            && !wanx_core::autostart::is_elevated()
        {
            self.error = Some(
                "NTFS MFT 加速需以管理员身份启动后可用（系统设置 → 运行行为 → 以管理员身份启动）"
                    .into(),
            );
            cx.notify();
            return;
        }
        match id {
            wanx_launcher::TOOL_ID => self.toggle_launcher_bool(field, cx),
            wanx_mouse::TOOL_ID => self.toggle_mouse_bool(field, cx),
            wanx_stats::TOOL_ID => self.toggle_stats_bool(field, cx),
            wanx_health::TOOL_ID => self.toggle_health_bool(field, cx),
            wanx_keymap::TOOL_ID => {
                if field == KEYMAP_ECHO_FIELD {
                    self.toggle_keymap_echo(cx);
                }
            }
            wanx_window::TOOL_ID => self.toggle_window_bool(field, cx),
            wanx_clipboard::TOOL_ID => self.toggle_clipboard_bool(field, cx),
            wanx_shot::TOOL_ID => self.toggle_shot_bool(field, cx),
            wanx_todo::TOOL_ID => self.toggle_todo_bool(field, cx),
            _ => {}
        }
    }

    /// 读取工具快捷内部开关的当前值，供卡片上的药丸开关显示状态。
    fn tool_quick_value(&self, id: &str, field: &str) -> bool {
        match id {
            wanx_launcher::TOOL_ID => {
                let ls = &self.ls;
                match field {
                    "scan" => ls.scan_start_menu,
                    "hint" => ls.show_hint,
                    "search_apps" => ls.search_apps,
                    "search_filenames" => ls.search_filenames,
                    "search_contents" => ls.search_contents,
                    "search_mft" => ls.search_mft,
                    "exclude_dev_libs" => ls.exclude_dev_libs,
                    _ => false,
                }
            }
            wanx_mouse::TOOL_ID => {
                let ms = mouse_settings(&self.config);
                match field {
                    "brightness_at_top" => ms.brightness_at_top,
                    "volume_at_bottom" => ms.volume_at_bottom,
                    "volume_memory_enabled" => ms.volume_memory_enabled,
                    "show_osd" => ms.show_osd,
                    "click_effect_enabled" => ms.click_effect_enabled,
                    "trail_enabled" => ms.trail_enabled,
                    "highlighter_enabled" => ms.highlighter_enabled,
                    "find_cursor_enabled" => ms.find_cursor_enabled,
                    "find_hotkey_enabled" => ms.find_hotkey_enabled,
                    "pause_on_fullscreen" => ms.pause_on_fullscreen,
                    _ => false,
                }
            }
            wanx_stats::TOOL_ID => {
                let ss = stats_settings(&self.config);
                match field {
                    "mouse" => ss.mouse_enabled,
                    "keyboard" => ss.keyboard_enabled,
                    "app_stats" => ss.app_stats_enabled,
                    _ => false,
                }
            }
            wanx_health::TOOL_ID => {
                let hs = health_settings(&self.config);
                match field {
                    "sedentary" => hs.sedentary_enabled,
                    "continuous" => hs.continuous_enabled,
                    "eye" => hs.eye_enabled,
                    "suppress_fullscreen" => hs.suppress_in_fullscreen,
                    _ => false,
                }
            }
            wanx_keymap::TOOL_ID => keymap_settings(&self.config).key_echo_enabled,
            wanx_window::TOOL_ID => {
                let ws = window_settings(&self.config);
                match field {
                    "arrange" => ws.arrange_enabled,
                    "assist" => ws.assist_enabled,
                    _ => false,
                }
            }
            wanx_clipboard::TOOL_ID => clipboard_settings(&self.config).replace_win_v,
            wanx_shot::TOOL_ID => {
                let ss = shot_settings(&self.config);
                match field {
                    "capture_enabled" => ss.capture_enabled,
                    "record_system_audio" => ss.record_system_audio,
                    "record_mic" => ss.record_mic,
                    "show_video_toolbar" => ss.show_video_toolbar,
                    "backup_shot" => ss.backup_shot,
                    "backup_annot" => ss.backup_annot,
                    "backup_gif" => ss.backup_gif,
                    "backup_video" => ss.backup_video,
                    _ => false,
                }
            }
            wanx_todo::TOOL_ID => {
                let ts = todo_settings(&self.config);
                match field {
                    "hide_fullscreen" => ts.hide_in_fullscreen,
                    _ => false,
                }
            }
            _ => false,
        }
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
        // MFT 加速需管理员权限：非管理员启动时开关不可用，直接拦截避免状态与能力不一致。
        if field == "search_mft" && !wanx_core::autostart::is_elevated() {
            self.error = Some(
                "NTFS MFT 加速需以管理员身份启动后可用（系统设置 → 运行行为 → 以管理员身份启动）"
                    .into(),
            );
            cx.notify();
            return;
        }
        let mut ls = self.ls.clone();
        match field {
            "scan" => ls.scan_start_menu = !ls.scan_start_menu,
            "hint" => ls.show_hint = !ls.show_hint,
            "search_apps" => ls.search_apps = !ls.search_apps,
            "search_filenames" => ls.search_filenames = !ls.search_filenames,
            "search_contents" => ls.search_contents = !ls.search_contents,
            "search_mft" => ls.search_mft = !ls.search_mft,
            "exclude_dev_libs" => ls.exclude_dev_libs = !ls.exclude_dev_libs,
            _ => {}
        }
        self.commit_launcher_settings(ls, cx);
    }

    /// 鼠标工具后台线程记录的新音量记忆值：只写回该字段并落盘，不反向同步服务。
    pub fn persist_mouse_volume(&mut self, pct: i32, cx: &mut Context<Self>) {
        let mut ms = mouse_settings(&self.config);
        let pct = pct.clamp(0, 100);
        if ms.volume_memory_pct == pct {
            return;
        }
        ms.volume_memory_pct = pct;
        let mut tool = self.config.tool(wanx_mouse::TOOL_ID);
        tool.settings = ms.to_value();
        self.config.set_tool(wanx_mouse::TOOL_ID, tool);
        self.config.ui.settings_menu = self.menu.clone();
        self.saver.schedule(&self.config);
        cx.notify();
        self.repaint();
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
            dark: Some(self.palette.bg < 0x800000),
        });
    }

    /// 健康工作：切换单项开关并提交。
    fn toggle_health_bool(&mut self, field: &'static str, cx: &mut Context<Self>) {
        let mut hs = health_settings(&self.config);
        match field {
            "sedentary" => hs.sedentary_enabled = !hs.sedentary_enabled,
            "continuous" => hs.continuous_enabled = !hs.continuous_enabled,
            "eye" => hs.eye_enabled = !hs.eye_enabled,
            "suppress_fullscreen" => hs.suppress_in_fullscreen = !hs.suppress_in_fullscreen,
            _ => return,
        }
        self.commit_health(hs, cx);
    }

    /// 健康工作：调整提醒间隔分钟数（钳制到合法范围）。
    fn bump_health_number(&mut self, field: &'static str, delta: i32, cx: &mut Context<Self>) {
        let mut hs = health_settings(&self.config);
        match field {
            "sedentary" => {
                hs.sedentary_minutes = (hs.sedentary_minutes as i32 + delta).clamp(
                    wanx_health::SEDENTARY_MIN_MINUTES as i32,
                    wanx_health::SEDENTARY_MAX_MINUTES as i32,
                ) as u32;
            }
            "continuous" => {
                hs.continuous_minutes = (hs.continuous_minutes as i32 + delta).clamp(
                    wanx_health::CONTINUOUS_MIN_MINUTES as i32,
                    wanx_health::CONTINUOUS_MAX_MINUTES as i32,
                ) as u32;
            }
            "eye" => {
                hs.eye_minutes = (hs.eye_minutes as i32 + delta).clamp(
                    wanx_health::EYE_MIN_MINUTES as i32,
                    wanx_health::EYE_MAX_MINUTES as i32,
                ) as u32;
            }
            _ => return,
        }
        self.commit_health(hs, cx);
    }

    /// 健康文案输入防抖：连续输入 300 ms 后才写盘与同步，避免逐字 IO。
    fn observe_health_message(
        subs: &mut Vec<Subscription>,
        cx: &mut Context<Self>,
        input: &Entity<TextInput>,
        generation: &Arc<AtomicU64>,
    ) {
        let input = input.clone();
        let generation = generation.clone();
        subs.push(cx.observe(&input, move |_this, _input, cx| {
            let version = generation.fetch_add(1, Ordering::SeqCst) + 1;
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.health_msg_gen.load(Ordering::SeqCst) != version {
                        return;
                    }
                    let hs = health_settings(&this.config);
                    this.commit_health(hs, cx);
                });
            })
            .detach();
        }));
    }

    /// 提交健康工作配置：写盘并同步到已挂载的服务（运行时立即生效）。
    fn commit_health(&mut self, hs: wanx_health::HealthSettings, cx: &mut Context<Self>) {
        let mut hs = hs;
        hs.clamp();
        // 以三个输入框当前内容为准，避免防抖窗口内其他设置提交覆盖未落盘的文案。
        hs.sedentary_message = self.health_sedentary_msg.read(cx).text();
        hs.continuous_message = self.health_continuous_msg.read(cx).text();
        hs.eye_message = self.health_eye_msg.read(cx).text();
        let mut tool = self.config.tool(wanx_health::TOOL_ID);
        tool.settings = hs.to_value();
        self.config.set_tool(wanx_health::TOOL_ID, tool);
        self.persist(cx);
        let _ = self.tx.send(HostEvent::SyncHealth { settings: hs });
    }

    /// 提交按键映射配置：清理无效项、写盘并同步到已挂载的钩子服务。
    fn commit_keymap(&mut self, ks: wanx_keymap::KeymapSettings, cx: &mut Context<Self>) {
        let mut ks = ks;
        ks.sanitize();
        let mut tool = self.config.tool(wanx_keymap::TOOL_ID);
        tool.settings = ks.to_value();
        self.config.set_tool(wanx_keymap::TOOL_ID, tool);
        self.persist(cx);
        let _ = self.tx.send(HostEvent::SyncKeymap { settings: ks });
    }

    fn on_remove_single_mapping(&mut self, ix: usize, cx: &mut Context<Self>) {
        let mut ks = keymap_settings(&self.config);
        if ix < ks.singles.len() {
            ks.singles.remove(ix);
            self.commit_keymap(ks, cx);
        }
    }

    fn toggle_single_mapping(&mut self, ix: usize, cx: &mut Context<Self>) {
        let mut ks = keymap_settings(&self.config);
        if let Some(item) = ks.singles.get_mut(ix) {
            item.enabled = !item.enabled;
            self.commit_keymap(ks, cx);
        }
    }

    fn on_remove_combo_mapping(&mut self, ix: usize, cx: &mut Context<Self>) {
        let mut ks = keymap_settings(&self.config);
        if ix < ks.combos.len() {
            ks.combos.remove(ix);
            self.commit_keymap(ks, cx);
        }
    }

    fn toggle_combo_mapping(&mut self, ix: usize, cx: &mut Context<Self>) {
        let mut ks = keymap_settings(&self.config);
        if let Some(item) = ks.combos.get_mut(ix) {
            item.enabled = !item.enabled;
            self.commit_keymap(ks, cx);
        }
    }

    /// 提交窗口工具配置：规范化后写盘并同步到已挂载的钩子与覆盖层服务。
    fn commit_window(&mut self, ws: wanx_window::WindowSettings, cx: &mut Context<Self>) {
        let mut ws = ws;
        ws.sanitize();
        let mut tool = self.config.tool(wanx_window::TOOL_ID);
        tool.settings = ws.to_value();
        self.config.set_tool(wanx_window::TOOL_ID, tool);
        self.persist(cx);
        let _ = self.tx.send(HostEvent::SyncWindow { settings: ws });
    }

    /// 切换窗口工具的布尔设置（窗口排布 / 窗口辅助）。
    fn toggle_window_bool(&mut self, field: &'static str, cx: &mut Context<Self>) {
        let mut ws = window_settings(&self.config);
        match field {
            "arrange" => ws.arrange_enabled = !ws.arrange_enabled,
            "assist" => ws.assist_enabled = !ws.assist_enabled,
            _ => return,
        }
        self.commit_window(ws, cx);
    }

    /// 切换某套窗口布局是否在顶部排布条中展示（至少保留一套）。
    fn toggle_window_layout(&mut self, kind: wanx_window::LayoutKind, cx: &mut Context<Self>) {
        let mut ws = window_settings(&self.config);
        let id = kind.id();
        if ws.layouts.iter().any(|x| x == id) {
            if ws.layouts.len() <= 1 {
                return;
            }
            ws.layouts.retain(|x| x != id);
        } else {
            ws.layouts.push(id.to_string());
        }
        self.commit_window(ws, cx);
    }

    /// 恢复展示全部窗口布局。
    fn reset_window_layouts(&mut self, cx: &mut Context<Self>) {
        let mut ws = window_settings(&self.config);
        ws.layouts = wanx_window::LayoutKind::ALL
            .iter()
            .map(|k| k.id().to_string())
            .collect();
        self.commit_window(ws, cx);
    }

    /// 提交窗口工具触发快捷键（校验与另一项不冲突）。
    fn apply_window_hotkey(
        &mut self,
        field: WindowCaptureField,
        canonical: String,
        cx: &mut Context<Self>,
    ) {
        let mut ws = window_settings(&self.config);
        let conflict = match field {
            WindowCaptureField::ArrangeHotkey => ws.assist_hotkey == canonical,
            WindowCaptureField::AssistHotkey => ws.arrange_hotkey == canonical,
        };
        if conflict {
            self.capture_error = Some("与另一项快捷键冲突，请重新按下".into());
            cx.notify();
            return;
        }
        match field {
            WindowCaptureField::ArrangeHotkey => ws.arrange_hotkey = canonical,
            WindowCaptureField::AssistHotkey => ws.assist_hotkey = canonical,
        }
        self.capture_open = false;
        self.window_capture = None;
        self.capture_error = None;
        wanx_hotkey::set_capture_mode(false);
        wanx_keymap::set_capture_mode(false);
        self.commit_window(ws, cx);
        cx.notify();
        self.repaint();
    }

    /// 将窗口工具的触发快捷键恢复默认值。
    fn reset_window_hotkey(&mut self, field: WindowCaptureField, cx: &mut Context<Self>) {
        let mut ws = window_settings(&self.config);
        match field {
            WindowCaptureField::ArrangeHotkey => {
                ws.arrange_hotkey = wanx_window::ARRANGE_HOTKEY_DEFAULT.to_string();
            }
            WindowCaptureField::AssistHotkey => {
                ws.assist_hotkey = wanx_window::ASSIST_HOTKEY_DEFAULT.to_string();
            }
        }
        self.commit_window(ws, cx);
    }

    /// 进入窗口工具触发快捷键录制状态。
    fn begin_window_hotkey_capture(
        &mut self,
        field: WindowCaptureField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.window_capture = Some(field);
        self.keymap_capture = None;
        self.capture_open = true;
        self.capture_error = None;
        self.error = None;
        wanx_hotkey::set_capture_mode(true);
        wanx_keymap::set_capture_mode(true);
        wanx_keymap::set_printscreen_intercept(false);
        window.focus(&self.capture_focus, cx);
        cx.notify();
        self.repaint();
    }

    /// 渲染窗口工具设置页：窗口排布（含布局示意图）与窗口辅助两张卡片。
    fn render_window_tool(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        let ws = window_settings(&self.config);
        let hotkey_chip = |id: &'static str,
                           capturing: bool,
                           label: String,
                           cx: &mut Context<SettingsView>,
                           field: WindowCaptureField|
         -> Stateful<Div> {
            div()
                .id(id)
                .px(px(12.))
                .py(px(5.))
                .rounded(px(RADIUS))
                .bg(rgb(if capturing { p.accent } else { p.panel_2 }))
                .border_1()
                .border_color(rgb(p.border_hi))
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(rgb(if capturing { p.bg } else { p.text }))
                .child(if capturing {
                    "请按下快捷键…".to_string()
                } else {
                    label
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.begin_window_hotkey_capture(field, window, cx);
                }))
        };
        let hotkey_field_row = |title: &'static str,
                                desc: &'static str,
                                chip_id: &'static str,
                                reset_id: &'static str,
                                label: String,
                                capturing: bool,
                                field: WindowCaptureField,
                                cx: &mut Context<SettingsView>|
         -> Div {
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .flex_1()
                        .min_w(px(0.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(p.text))
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(p.muted))
                                .child(desc),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(hotkey_chip(chip_id, capturing, label, cx, field))
                        .child(small_button(
                            reset_id,
                            "重置",
                            &p,
                            cx,
                            move |this, _w, cx| this.reset_window_hotkey(field, cx),
                        )),
                )
        };

        // ── 窗口排布卡片 ──
        let arrange_capturing = self.window_capture == Some(WindowCaptureField::ArrangeHotkey);
        let arrange_hotkey = wanx_window::trigger_label(&ws.arrange_hotkey);
        let mut layout_grid = div().w_full().flex().flex_wrap().gap(px(10.));
        for kind in wanx_window::LayoutKind::ALL {
            let enabled = ws.layout_enabled(kind);
            // 示意图：按布局比例在 96×60 缩略图中摆放各小区域，启用时以强调色展示。
            let mut mini = div()
                .relative()
                .w(px(96.))
                .h(px(60.))
                .rounded(px(RADIUS))
                .bg(rgb(p.bg))
                .border_1()
                .border_color(rgb(p.border));
            for z in kind.zones() {
                let x = (z.x * 96.0).round() as f32 + 2.0;
                let y = (z.y * 60.0).round() as f32 + 2.0;
                let w = ((z.w * 96.0).round() as f32 - 4.0).max(2.0);
                let h = ((z.h * 60.0).round() as f32 - 4.0).max(2.0);
                mini = mini.child(
                    div()
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(w))
                        .h(px(h))
                        .rounded(px(RADIUS))
                        .bg(rgb(if enabled { p.accent } else { p.panel_3 })),
                );
            }
            let layout_card = div()
                .id(SharedString::from(format!("window-layout-{}", kind.id())))
                .w(px(108.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.))
                .rounded(px(RADIUS))
                .border_1()
                .border_color(rgb(if enabled { p.accent } else { p.border }))
                .bg(rgb(if enabled { p.panel_2 } else { p.panel }))
                .px(px(4.))
                .py(px(6.))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                    this.toggle_window_layout(kind, cx);
                }))
                .child(mini);
            layout_grid = layout_grid.child(layout_card);
        }
        let enabled_count = ws.enabled_layouts().len();
        let arrange_card = card(
            &p,
            "窗口排布",
            "按住触发快捷键拖动窗口时才显示布局区域；拖到顶部感应条后横向展开全部已启用布局示意（不显示布局名称），拖到某套布局的小区域后松开鼠标，窗口即按该区域排布。",
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(toggle_row(
                    "window-arrange-enabled",
                    "窗口排布",
                    "默认关闭；开启后按住触发快捷键并拖动窗口才会显示布局区域",
                    ws.arrange_enabled,
                    &p,
                    cx,
                    |this, _w, cx| this.toggle_window_bool("arrange", cx),
                ))
                .child(hotkey_field_row(
                    "触发快捷键",
                    "默认 Shift（允许自定义，可为纯修饰键）；按住后拖动窗口才显示布局区域",
                    "window-arrange-hotkey",
                    "window-arrange-hotkey-reset",
                    arrange_hotkey,
                    arrange_capturing,
                    WindowCaptureField::ArrangeHotkey,
                    cx,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(p.muted))
                                .child(format!(
                                    "布局选择（点击开关；已启用 {enabled_count}/{} 套）",
                                    wanx_window::LayoutKind::ALL.len()
                                )),
                        )
                        .child(small_button(
                            "window-layouts-all",
                            "全部启用",
                            &p,
                            cx,
                            |this, _w, cx| this.reset_window_layouts(cx),
                        )),
                )
                .child(layout_grid),
        );

        // ── 窗口辅助卡片 ──
        let assist_capturing = self.window_capture == Some(WindowCaptureField::AssistHotkey);
        let assist_hotkey = wanx_window::trigger_label(&ws.assist_hotkey);
        let feature = |title: &str, desc: &str| -> Div {
            div()
                .w_full()
                .rounded(px(RADIUS))
                .bg(rgb(p.panel_2))
                .px(px(10.))
                .py(px(8.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(p.text))
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(p.muted))
                        .child(desc.to_string()),
                )
        };
        let assist_card = card(
            &p,
            "窗口辅助",
            "任意拖动、任意缩放与窗口扩展菜单共用同一个开关与统一快捷键；必须按住快捷键才会触发。",
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(toggle_row(
                    "window-assist-enabled",
                    "窗口辅助",
                    "默认开启；统一控制任意拖动、任意缩放与窗口扩展菜单",
                    ws.assist_enabled,
                    &p,
                    cx,
                    |this, _w, cx| this.toggle_window_bool("assist", cx),
                ))
                .child(hotkey_field_row(
                    "统一快捷键",
                    "默认 Alt + Win（允许自定义）；按住后左键拖动 / 右键缩放 / 中键菜单",
                    "window-assist-hotkey",
                    "window-assist-hotkey-reset",
                    assist_hotkey,
                    assist_capturing,
                    WindowCaptureField::AssistHotkey,
                    cx,
                ))
                .child(feature(
                    "任意拖动",
                    "按住快捷键后在窗口中按鼠标左键拖动，可将窗口移动到任意位置",
                ))
                .child(feature(
                    "任意缩放",
                    "按住快捷键后按鼠标右键拖动，按窗口九宫格区域缩放：左上固定右下、左中固定右边，其余方向同理",
                ))
                .child(feature(
                    "窗口扩展菜单",
                    "按住快捷键后按鼠标中键弹出菜单：窗口置顶、窗口透明度（不透明、10%–90%）、聚焦窗口、桌面居中、|、安装位置、最大化、最小化、结束进程（需二次确认）、|、无操作；二级菜单失去焦点时即时销毁",
                )),
        );

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(arrange_card)
            .child(assist_card)
    }

    /// 提交待办记事配置：写盘并同步到已挂载的胶囊与面板。
    fn commit_todo(&mut self, ts: wanx_todo::TodoSettings, cx: &mut Context<Self>) {
        let mut tool = self.config.tool(wanx_todo::TOOL_ID);
        tool.settings = ts.to_value();
        self.config.set_tool(wanx_todo::TOOL_ID, tool);
        self.persist(cx);
        let _ = self.tx.send(HostEvent::SyncTodo {
            settings: ts,
            palette: self.palette,
        });
    }

    /// 切换待办记事贴边位置（屏幕左侧 / 右侧）。
    fn set_todo_dock_side(&mut self, side: wanx_todo::DockSide, cx: &mut Context<Self>) {
        let mut ts = todo_settings(&self.config);
        if ts.dock_side == side {
            return;
        }
        ts.dock_side = side;
        self.commit_todo(ts, cx);
    }

    /// 切换待办记事布尔开关（全屏避让）。
    fn toggle_todo_bool(&mut self, field: &'static str, cx: &mut Context<Self>) {
        let mut ts = todo_settings(&self.config);
        match field {
            "hide_fullscreen" => ts.hide_in_fullscreen = !ts.hide_in_fullscreen,
            _ => return,
        }
        self.commit_todo(ts, cx);
    }

    /// 提交剪贴板配置：写盘并同步到已挂载的服务（运行时立即生效）。
    fn commit_clipboard(&mut self, cs: wanx_clipboard::ClipboardSettings, cx: &mut Context<Self>) {
        let mut cs = cs;
        cs.clamp();
        let mut tool = self.config.tool(wanx_clipboard::TOOL_ID);
        tool.settings = cs.to_value();
        self.config.set_tool(wanx_clipboard::TOOL_ID, tool);
        self.persist(cx);
        let _ = self.tx.send(HostEvent::SyncClipboard { settings: cs });
    }

    /// 剪贴板面板拖动缩放后记录窗口尺寸：写入配置、持久化并同步回剪贴板服务。
    pub fn persist_clipboard_panel_size(
        &mut self,
        width: i32,
        height: i32,
        cx: &mut Context<Self>,
    ) {
        let mut cs = clipboard_settings(&self.config);
        let width = width.clamp(wanx_clipboard::PANEL_W_MIN, wanx_clipboard::PANEL_W_MAX);
        let height = height.clamp(wanx_clipboard::PANEL_H_MIN, wanx_clipboard::PANEL_H_MAX);
        if cs.panel_width == width && cs.panel_height == height {
            return;
        }
        cs.panel_width = width;
        cs.panel_height = height;
        self.commit_clipboard(cs, cx);
    }

    fn toggle_clipboard_bool(&mut self, field: &'static str, cx: &mut Context<Self>) {
        let mut cs = clipboard_settings(&self.config);
        match field {
            "replace_win_v" => cs.replace_win_v = !cs.replace_win_v,
            _ => return,
        }
        self.commit_clipboard(cs, cx);
    }

    fn bump_clipboard_max_items(&mut self, delta: i32, cx: &mut Context<Self>) {
        let mut cs = clipboard_settings(&self.config);
        let next = (cs.max_items as i32 + delta).clamp(
            wanx_clipboard::MAX_ITEMS_MIN as i32,
            wanx_clipboard::MAX_ITEMS_MAX as i32,
        ) as usize;
        if next == cs.max_items {
            return;
        }
        cs.max_items = next;
        self.commit_clipboard(cs, cx);
    }

    fn on_clear_clipboard_request(&mut self, cx: &mut Context<Self>) {
        self.clipboard_clear_confirm = true;
        self.clipboard_notice = None;
        cx.notify();
    }

    fn on_clear_clipboard_cancel(&mut self, cx: &mut Context<Self>) {
        self.clipboard_clear_confirm = false;
        cx.notify();
    }

    fn on_clear_clipboard_confirm(&mut self, cx: &mut Context<Self>) {
        let root = wanx_clipboard::data_root();
        match wanx_clipboard::clear_history(&root) {
            Ok(n) => {
                self.clipboard_notice = Some(format!(
                    "已清除 {n} 条剪贴板记录（保留自定义短语与分组内容）"
                ));
                self.error = None;
            }
            Err(err) => {
                self.error = Some(err);
            }
        }
        self.clipboard_clear_confirm = false;
        cx.notify();
    }

    fn on_add_clipboard_phrase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self
            .clipboard_phrase_input
            .read(cx)
            .text()
            .trim()
            .to_string();
        let group = self.clipboard_group.clone();
        match wanx_clipboard::add_phrase(&wanx_clipboard::data_root(), &group, &text) {
            Ok(_) => {
                self.clipboard_phrase_input
                    .update(cx, |i, cx| i.clear(window, cx));
                self.error = None;
                self.clipboard_notice = Some("已将自定义短语添加到当前分组".into());
            }
            Err(err) => {
                self.error = Some(err);
            }
        }
        cx.notify();
    }

    fn on_add_clipboard_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .clipboard_group_input
            .read(cx)
            .text()
            .trim()
            .to_string();
        match wanx_clipboard::add_group(&wanx_clipboard::data_root(), &name) {
            Ok(group) => {
                self.clipboard_group_input
                    .update(cx, |i, cx| i.clear(window, cx));
                self.clipboard_group = group.id;
                self.error = None;
                self.clipboard_notice = Some(format!("已新建分组「{}」", group.name));
            }
            Err(err) => {
                self.error = Some(err);
            }
        }
        cx.notify();
    }

    fn on_delete_clipboard_group(&mut self, group_id: String, cx: &mut Context<Self>) {
        if self.clipboard_group == group_id {
            self.clipboard_group = wanx_clipboard::DEFAULT_GROUP_ID.to_string();
        }
        match wanx_clipboard::delete_group(&wanx_clipboard::data_root(), &group_id) {
            Ok(()) => {
                self.error = None;
            }
            Err(err) => {
                self.error = Some(err);
            }
        }
        cx.notify();
    }

    fn on_remove_clipboard_item(
        &mut self,
        group_id: String,
        item_id: String,
        cx: &mut Context<Self>,
    ) {
        match wanx_clipboard::remove_item(&wanx_clipboard::data_root(), &group_id, &item_id) {
            Ok(()) => {
                self.error = None;
            }
            Err(err) => {
                self.error = Some(err);
            }
        }
        cx.notify();
    }

    fn on_copy_clipboard_item(
        &mut self,
        from_group: String,
        item_id: String,
        to_group: String,
        cx: &mut Context<Self>,
    ) {
        match wanx_clipboard::add_item_copy(
            &wanx_clipboard::data_root(),
            &from_group,
            &item_id,
            &to_group,
        ) {
            Ok(_) => {
                self.error = None;
                self.clipboard_notice = Some("已复制到目标分组（独立副本）".into());
            }
            Err(err) => {
                self.error = Some(err);
            }
        }
        cx.notify();
    }

    // ── 剪贴板设置弹窗：分组与快捷短语管理 ──

    /// 从面板设置按钮进入：切到剪贴板工具页并打开分组 / 短语管理弹窗。
    pub fn open_clipboard_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.capture_open {
            self.stop_capture();
        }
        self.menu = format!("tool:{}", wanx_clipboard::TOOL_ID);
        self.error = None;
        self.clipboard_settings_open = true;
        self.clipboard_settings_group = wanx_clipboard::DEFAULT_GROUP_ID.to_string();
        self.clipboard_settings_notice = None;
        self.clipboard_settings_error = None;
        self.clipboard_rename_group = None;
        self.clipboard_confirm_delete_group = None;
        self.clipboard_confirm_delete_item = None;
        self.clipboard_phrase_edit = None;
        self.scrollbar_drag = None;
        set_scroll_offset_y(&self.scroll, 0.0);
        self.clip_scrollbar_drag = None;
        self.clip_scrollbar_hover = false;
        set_scroll_offset_y(&self.clip_settings_scroll, 0.0);
        let _ = window;
        self.persist(cx);
    }

    fn close_clipboard_settings(&mut self, cx: &mut Context<Self>) {
        self.clipboard_settings_open = false;
        self.clipboard_rename_group = None;
        self.clipboard_confirm_delete_group = None;
        self.clipboard_confirm_delete_item = None;
        self.clipboard_phrase_edit = None;
        self.clipboard_settings_error = None;
        self.clipboard_settings_notice = None;
        self.clip_scrollbar_drag = None;
        self.clip_scrollbar_hover = false;
        cx.notify();
    }

    fn select_clipboard_settings_group(&mut self, group_id: String, cx: &mut Context<Self>) {
        self.clipboard_settings_group = group_id;
        self.clipboard_rename_group = None;
        self.clipboard_confirm_delete_group = None;
        self.clipboard_confirm_delete_item = None;
        self.clipboard_phrase_edit = None;
        self.clipboard_settings_notice = None;
        self.clipboard_settings_error = None;
        self.clip_scrollbar_drag = None;
        set_scroll_offset_y(&self.clip_settings_scroll, 0.0);
        cx.notify();
    }

    fn begin_clipboard_group_rename(
        &mut self,
        group_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = wanx_clipboard::data_root();
        let Some(group) = wanx_clipboard::load_groups(&root)
            .into_iter()
            .find(|g| g.id == group_id)
        else {
            return;
        };
        self.clipboard_settings_error = None;
        self.clipboard_settings_notice = None;
        self.clipboard_confirm_delete_group = None;
        self.clipboard_confirm_delete_item = None;
        self.clipboard_rename_group = Some(group_id);
        self.clipboard_rename_input
            .update(cx, |i, cx| i.set_text(&group.name, window, cx));
        cx.notify();
    }

    fn cancel_clipboard_group_rename(&mut self, cx: &mut Context<Self>) {
        self.clipboard_rename_group = None;
        self.clipboard_settings_error = None;
        cx.notify();
    }

    fn commit_clipboard_group_rename(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(group_id) = self.clipboard_rename_group.clone() else {
            return;
        };
        let name = self
            .clipboard_rename_input
            .read(cx)
            .text()
            .trim()
            .to_string();
        match wanx_clipboard::rename_group(&wanx_clipboard::data_root(), &group_id, &name) {
            Ok(g) => {
                self.clipboard_rename_group = None;
                self.clipboard_settings_error = None;
                self.clipboard_settings_notice = Some(format!("已将分组重命名为「{}」", g.name));
            }
            Err(e) => {
                self.clipboard_settings_error = Some(e);
            }
        }
        cx.notify();
    }

    fn begin_clipboard_group_delete(&mut self, group_id: String, cx: &mut Context<Self>) {
        if group_id == wanx_clipboard::DEFAULT_GROUP_ID {
            return;
        }
        self.clipboard_settings_notice = None;
        self.clipboard_settings_error = None;
        self.clipboard_rename_group = None;
        self.clipboard_confirm_delete_group = Some(group_id);
        self.clipboard_confirm_delete_item = None;
        cx.notify();
    }

    fn cancel_clipboard_group_delete(&mut self, cx: &mut Context<Self>) {
        self.clipboard_confirm_delete_group = None;
        cx.notify();
    }

    fn confirm_clipboard_group_delete(&mut self, cx: &mut Context<Self>) {
        let Some(group_id) = self.clipboard_confirm_delete_group.take() else {
            return;
        };
        match wanx_clipboard::delete_group(&wanx_clipboard::data_root(), &group_id) {
            Ok(()) => {
                if self.clipboard_settings_group == group_id {
                    self.clipboard_settings_group = wanx_clipboard::DEFAULT_GROUP_ID.to_string();
                }
                if self.clipboard_group == group_id {
                    self.clipboard_group = wanx_clipboard::DEFAULT_GROUP_ID.to_string();
                }
                self.clipboard_settings_error = None;
                self.clipboard_settings_notice = Some("已删除分组及其全部快捷短语".into());
            }
            Err(e) => {
                self.clipboard_settings_error = Some(e);
            }
        }
        cx.notify();
    }

    fn export_clipboard_group(&mut self, group_id: String, cx: &mut Context<Self>) {
        run_system_dialog(
            cx,
            || win32::pick_folder(std::ptr::null_mut()),
            move |this, dir, _window, cx| {
                let root = wanx_clipboard::data_root();
                match wanx_clipboard::export_group_txt(&root, &group_id, std::path::Path::new(&dir))
                {
                    Ok(path) => {
                        this.clipboard_settings_error = None;
                        this.clipboard_settings_notice =
                            Some(format!("已导出：{}", path.display()));
                    }
                    Err(e) => {
                        this.clipboard_settings_error = Some(e);
                    }
                }
                cx.notify();
            },
        );
    }

    fn add_clipboard_settings_group(&mut self, cx: &mut Context<Self>) {
        match wanx_clipboard::add_group(&wanx_clipboard::data_root(), "") {
            Ok(g) => {
                self.clipboard_settings_group = g.id.clone();
                self.clipboard_group = g.id;
                self.clipboard_rename_group = None;
                self.clipboard_confirm_delete_group = None;
                self.clipboard_confirm_delete_item = None;
                self.clipboard_phrase_edit = None;
                self.clipboard_settings_error = None;
                self.clipboard_settings_notice =
                    Some(format!("已新建分组「{}」，可点击重命名修改名称", g.name));
            }
            Err(e) => {
                self.clipboard_settings_error = Some(e);
            }
        }
        cx.notify();
    }

    fn on_new_clipboard_phrase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let group = self.clipboard_settings_group.clone();
        let group = if group.is_empty() {
            wanx_clipboard::DEFAULT_GROUP_ID.to_string()
        } else {
            group
        };
        if group == wanx_clipboard::DEFAULT_GROUP_ID {
            self.clipboard_settings_error = Some("剪切板分组内不支持新增快捷短语".into());
            self.clipboard_settings_notice = None;
            cx.notify();
            return;
        }
        self.clipboard_phrase_edit = Some(ClipboardPhraseEdit {
            group_id: group,
            item_id: None,
        });
        self.clipboard_phrase_name_input
            .update(cx, |i, cx| i.clear(window, cx));
        self.clipboard_phrase_content_input
            .update(cx, |i, cx| i.clear(window, cx));
        self.clipboard_settings_error = None;
        self.clipboard_settings_notice = None;
        cx.notify();
    }

    fn on_edit_clipboard_phrase(
        &mut self,
        group_id: String,
        item_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if group_id == wanx_clipboard::DEFAULT_GROUP_ID {
            self.clipboard_settings_error = Some("剪切板分组内不支持编辑内容".into());
            self.clipboard_settings_notice = None;
            cx.notify();
            return;
        }
        let root = wanx_clipboard::data_root();
        let Some(item) = wanx_clipboard::load_items(&root, &group_id)
            .into_iter()
            .find(|i| i.id == item_id)
        else {
            self.clipboard_settings_error = Some("条目不存在".into());
            cx.notify();
            return;
        };
        self.clipboard_phrase_edit = Some(ClipboardPhraseEdit {
            group_id,
            item_id: Some(item_id),
        });
        self.clipboard_phrase_name_input
            .update(cx, |i, cx| i.set_text(item.name.trim(), window, cx));
        self.clipboard_phrase_content_input
            .update(cx, |i, cx| i.set_text(&item.text, window, cx));
        self.clipboard_settings_error = None;
        self.clipboard_settings_notice = None;
        cx.notify();
    }

    fn cancel_clipboard_phrase_edit(&mut self, cx: &mut Context<Self>) {
        self.clipboard_phrase_edit = None;
        self.clipboard_settings_error = None;
        cx.notify();
    }

    fn save_clipboard_phrase(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.clipboard_phrase_edit.clone() else {
            return;
        };
        if edit.group_id == wanx_clipboard::DEFAULT_GROUP_ID {
            self.clipboard_phrase_edit = None;
            self.clipboard_settings_error = Some("剪切板分组内不支持编辑或新增内容".into());
            cx.notify();
            return;
        }
        let name = self
            .clipboard_phrase_name_input
            .read(cx)
            .text()
            .trim()
            .to_string();
        let content = self
            .clipboard_phrase_content_input
            .read(cx)
            .text()
            .trim()
            .to_string();
        let root = wanx_clipboard::data_root();
        let result = match &edit.item_id {
            Some(item_id) => {
                wanx_clipboard::update_phrase(&root, &edit.group_id, item_id, &name, &content)
                    .map(|_| "已保存快捷短语修改")
            }
            None => wanx_clipboard::add_named_phrase(&root, &edit.group_id, &name, &content)
                .map(|_| "已添加快捷短语"),
        };
        match result {
            Ok(msg) => {
                self.clipboard_phrase_edit = None;
                self.clipboard_settings_error = None;
                self.clipboard_settings_notice = Some(msg.into());
            }
            Err(e) => {
                self.clipboard_settings_error = Some(e);
            }
        }
        cx.notify();
    }

    fn begin_clipboard_item_delete(
        &mut self,
        group_id: String,
        item_id: String,
        cx: &mut Context<Self>,
    ) {
        if group_id == wanx_clipboard::DEFAULT_GROUP_ID {
            self.clipboard_settings_error = Some("剪切板分组内不支持删除内容".into());
            self.clipboard_settings_notice = None;
            cx.notify();
            return;
        }
        self.clipboard_settings_notice = None;
        self.clipboard_settings_error = None;
        self.clipboard_confirm_delete_item = Some((group_id, item_id));
        self.clipboard_confirm_delete_group = None;
        cx.notify();
    }

    fn cancel_clipboard_item_delete(&mut self, cx: &mut Context<Self>) {
        self.clipboard_confirm_delete_item = None;
        cx.notify();
    }

    fn confirm_clipboard_item_delete(&mut self, cx: &mut Context<Self>) {
        let Some((group_id, item_id)) = self.clipboard_confirm_delete_item.take() else {
            return;
        };
        match wanx_clipboard::remove_item(&wanx_clipboard::data_root(), &group_id, &item_id) {
            Ok(()) => {
                self.clipboard_settings_error = None;
                self.clipboard_settings_notice = Some("已删除快捷短语".into());
            }
            Err(e) => {
                self.clipboard_settings_error = Some(e);
            }
        }
        cx.notify();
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
            "backup_annot" => ss.backup_annot = !ss.backup_annot,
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

    /// 开始下载指定方向的离线翻译模型；后台轮询并刷新设置页面，下载失败可再次点击重试。
    fn start_translate_download_for(
        &mut self,
        lang: wanx_shot::translate::Lang,
        cx: &mut Context<Self>,
    ) {
        if wanx_shot::translate::installed_for(lang) {
            cx.notify();
            return;
        }
        wanx_shot::translate::start_download_for(lang);
        cx.notify();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                let st = wanx_shot::translate::model_status_for(lang);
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

    /// 切换鼠标 / 键盘 / 应用统计开关。
    fn toggle_stats_bool(&mut self, field: &'static str, cx: &mut Context<Self>) {
        let mut ss = stats_settings(&self.config);
        match field {
            "mouse" => ss.mouse_enabled = !ss.mouse_enabled,
            "keyboard" => ss.keyboard_enabled = !ss.keyboard_enabled,
            "app_stats" => ss.app_stats_enabled = !ss.app_stats_enabled,
            _ => return,
        }
        self.commit_stats(ss, cx);
    }

    /// 切换键盘工具按键回显开关。
    fn toggle_keymap_echo(&mut self, cx: &mut Context<Self>) {
        let mut ks = keymap_settings(&self.config);
        ks.key_echo_enabled = !ks.key_echo_enabled;
        self.commit_keymap(ks, cx);
    }

    /// 切换按键回显全屏避让开关。
    fn toggle_keymap_echo_avoid_fullscreen(&mut self, cx: &mut Context<Self>) {
        let mut ks = keymap_settings(&self.config);
        ks.key_echo_avoid_fullscreen = !ks.key_echo_avoid_fullscreen;
        self.commit_keymap(ks, cx);
    }

    /// 切换按键回显快捷键定义显示开关。
    fn toggle_keymap_show_defs(&mut self, cx: &mut Context<Self>) {
        let mut ks = keymap_settings(&self.config);
        ks.key_echo_show_defs = !ks.key_echo_show_defs;
        self.commit_keymap(ks, cx);
    }

    /// 导入快捷键定义文件：解析 JSON 并与现有定义合并（同软件覆盖，新软件追加）。
    fn on_import_hotkey_defs(&mut self, cx: &mut Context<Self>) {
        run_system_dialog(
            cx,
            || {
                win32::pick_file_with_filter(
                    std::ptr::null_mut(),
                    "导入快捷键定义",
                    HOTKEY_DEF_FILE_FILTER,
                )
            },
            |this, path, _window, cx| match std::fs::read_to_string(&path) {
                Ok(text) => match wanx_keymap::hotkey::parse_defs_json(&text) {
                    Ok(incoming) => {
                        let mut ks = keymap_settings(&this.config);
                        wanx_keymap::hotkey::merge_defs(&mut ks.hotkey_defs, incoming);
                        this.error = None;
                        this.commit_keymap(ks, cx);
                    }
                    Err(e) => {
                        this.error = Some(e);
                        cx.notify();
                    }
                },
                Err(e) => {
                    this.error = Some(format!("无法读取文件：{e}"));
                    cx.notify();
                }
            },
        );
    }

    /// 导出当前快捷键定义为 JSON 文件。
    fn on_export_hotkey_defs(&mut self, cx: &mut Context<Self>) {
        run_system_dialog(
            cx,
            || {
                win32::save_file(
                    std::ptr::null_mut(),
                    "导出快捷键定义",
                    "hotkey",
                    "json",
                    HOTKEY_DEF_FILE_FILTER,
                )
            },
            |this, path, _window, cx| {
                let ks = keymap_settings(&this.config);
                let text = wanx_keymap::hotkey::defs_to_json(&ks.hotkey_defs);
                match std::fs::write(&path, text) {
                    Ok(_) => {
                        this.error = None;
                        cx.notify();
                    }
                    Err(e) => {
                        this.error = Some(format!("无法写入文件：{e}"));
                        cx.notify();
                    }
                }
            },
        );
    }

    /// 在所选位置保存软件快捷键定义文件模板（默认文件名 hotkey）。
    fn on_save_hotkey_template(&mut self, cx: &mut Context<Self>) {
        run_system_dialog(
            cx,
            || {
                win32::save_file(
                    std::ptr::null_mut(),
                    "保存快捷键定义模板",
                    "hotkey",
                    "json",
                    HOTKEY_DEF_FILE_FILTER,
                )
            },
            |this, path, _window, cx| match std::fs::write(
                &path,
                wanx_keymap::hotkey::template_json(),
            ) {
                Ok(_) => {
                    this.error = None;
                    cx.notify();
                }
                Err(e) => {
                    this.error = Some(format!("无法写入文件：{e}"));
                    cx.notify();
                }
            },
        );
    }

    /// 读取某软件的快捷键定义（供编辑窗体读取当前内容）。
    pub(crate) fn hotkey_def_for(&self, app: &str) -> Option<wanx_keymap::hotkey::AppHotkeyDef> {
        let ks = keymap_settings(&self.config);
        ks.hotkey_defs.iter().find(|d| d.app == app).cloned()
    }

    /// 编辑窗体写回：按原始软件标识替换（不存在则追加），统一持久化并同步。
    pub(crate) fn apply_hotkey_def(
        &mut self,
        orig_app: &str,
        def: wanx_keymap::hotkey::AppHotkeyDef,
        cx: &mut Context<Self>,
    ) {
        let mut ks = keymap_settings(&self.config);
        if let Some(slot) = ks.hotkey_defs.iter_mut().find(|d| d.app == orig_app) {
            *slot = def;
        } else {
            ks.hotkey_defs.push(def);
        }
        self.commit_keymap(ks, cx);
    }

    /// 打开（或切换）快捷键定义编辑二级窗体并聚焦。
    fn open_hotkey_editor(&mut self, app: String, cx: &mut Context<Self>) {
        // 已打开：切换编辑目标并抢前台。
        if let Some(handle) = self
            .hotkey_editor_window
            .lock()
            .ok()
            .and_then(|g| g.clone())
        {
            let updated = handle.update(cx, |v, window, cx| v.load_app(app.clone(), window, cx));
            if updated.is_ok() {
                if let Some(hwnd) = self.hotkey_editor_hwnd.lock().ok().and_then(|g| *g) {
                    win32::show_ready(hwnd as *mut core::ffi::c_void, false);
                }
                return;
            }
        }
        // 未打开或旧句柄已失效：新开二级窗体。
        let p = self.palette;
        let settings = cx.entity();
        let bounds = Bounds::centered(None, size(px(EDITOR_WIDTH), px(EDITOR_HEIGHT)), cx);
        let hwnd_slot = self.hotkey_editor_hwnd.clone();
        let open = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                kind: gpui::WindowKind::PopUp,
                titlebar: Some(TitlebarOptions {
                    title: Some("快捷键定义".into()),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                focus: true,
                show: true,
                is_resizable: false,
                window_background: gpui::WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            move |window, cx| {
                window.set_background_appearance(gpui::WindowBackgroundAppearance::Transparent);
                if let Some(hwnd) = win32::window_hwnd(window) {
                    win32::apply_round_borderless(hwnd);
                    win32::set_overlay_tool_window(hwnd, false);
                    if let Ok(mut g) = hwnd_slot.lock() {
                        *g = Some(hwnd as isize);
                    }
                }
                cx.new(|cx| HotkeyDefEditorView::new(settings, app, p, window, cx))
            },
        );
        let win_slot = self.hotkey_editor_window.clone();
        cx.spawn(async move |_this, _cx| {
            let Some(handle) = open.await.ok() else {
                return;
            };
            // 窗口创建完成后登记句柄，供后续切换编辑目标与聚焦使用（HWND 已在创建闭包中记录）。
            if let Ok(mut g) = win_slot.lock() {
                *g = Some(handle);
            }
        })
        .detach();
    }

    /// 编辑窗体关闭后清理句柄（由编辑窗体在移除窗口前调用）。
    pub(crate) fn close_hotkey_editor(&mut self) {
        if let Ok(mut g) = self.hotkey_editor_window.lock() {
            *g = None;
        }
        if let Ok(mut g) = self.hotkey_editor_hwnd.lock() {
            *g = None;
        }
    }

    /// 切换「显示快捷键」居中弹窗：显示前台软件的快捷键列表，再次触发时关闭。
    pub(crate) fn toggle_defs_popup(&mut self, cx: &mut Context<Self>) {
        // 已打开：淡出关闭。淡出动画进行中（窗口已解除登记）再次触发则视为重新打开。
        if self
            .defs_popup_window
            .lock()
            .ok()
            .map_or(false, |g| g.is_some())
        {
            self.dismiss_defs_popup(cx);
            return;
        }
        // 打开流程进行中（open_window 未来尚未完成登记）：忽略本次触发，
        // 避免快捷键连击 / 自动重复造成双重打开。
        if POPUP_OPENING.swap(true, Ordering::SeqCst) {
            return;
        }
        // 新会话：代号递增使旧的淡出收尾失效，并清除淡出标记。
        self.defs_popup_gen = self.defs_popup_gen.wrapping_add(1);
        let popup_session = self.defs_popup_gen;
        self.defs_popup_closing = false;
        let ks = keymap_settings(&self.config);
        let app = wanx_keymap::foreground_app().unwrap_or_default();
        let entries = wanx_keymap::hotkey::display_entries(&ks.hotkey_defs, &app);
        if entries.is_empty() {
            POPUP_OPENING.store(false, Ordering::SeqCst);
            return;
        }
        // 标题与来源提示：软件定义优先，回退内置表时注明。
        let (title, source) = match ks
            .hotkey_defs
            .iter()
            .find(|d| d.app == app && !d.entries.is_empty())
        {
            Some(def) if def.app != "windows" => {
                let title = if def.name.is_empty() {
                    def.app.clone()
                } else {
                    def.name.clone()
                };
                (title, def.app.clone())
            }
            _ => (
                if app.is_empty() || app == "windows" {
                    "Windows 系统快捷键".to_string()
                } else {
                    app.clone()
                },
                "Windows 系统快捷键".to_string(),
            ),
        };
        // 居中到「当前操作的屏幕」（前台窗口所在显示器），并按工作区尺寸计算铺满布局。
        let (ax, ay, aw, ah) = win32::active_work_area_logical();
        let layout = wanx_keymap::hotkey::defs_popup_layout(entries.len(), aw, ah);
        // 全部条目均分到各列（列内自上而下，列间从左到右）。条目超出容量时
        // 不再截断：内容区改为纵向滚动展示，窗口内边距始终保持完整。
        let rows_eff = entries.len().div_ceil(layout.cols).max(1);
        let mut columns: Vec<Vec<(String, String)>> = vec![Vec::new(); layout.cols];
        for (i, e) in entries.iter().enumerate() {
            columns[(i / rows_eff).min(layout.cols - 1)].push(e.clone());
        }
        columns.retain(|c| !c.is_empty());

        // 浮窗透明度：配置值为透明度百分比（越大越透明，0% 完全不透明）。
        let popup_alpha =
            1.0 - ks.defs_popup_transparency.clamp(0, 90) as f32 / 100.0;
        self.defs_popup_alpha = popup_alpha;
        // 窗口宽高已按工作区 70% / 80% 上限由布局函数封顶，单元格尺寸亦由布局
        // 统一推导（含边框 / 标题间距 / 滚动条槽预算），直接采用即可保证内容
        // 与窗口严格吻合；条目超出容量时由布局标记可滚动，视图才启用滚动条。
        let pw = layout.width.min((aw - 40.0).max(320.0));
        let ph = layout.height.min((ah - 40.0).max(240.0));
        let cell_w = layout.cell_w;
        let cell_h = layout.cell_h;
        let origin_x = ax + (aw - pw) / 2.0;
        let origin_y = ay + (ah - ph) / 2.0;
        let p = self.palette;
        let settings = cx.entity();
        let hwnd_slot = self.defs_popup_hwnd.clone();
        // 锁定到「当前操作的屏幕」（前台窗口所在显示器），避免 GPUI 回退主屏。
        let display_id = win32::active_monitor_display_id().map(gpui::DisplayId::new);
        // show: false 隐藏创建：位置与尺寸不依赖 GPUI 的逻辑坐标换算
        // （混合 DPI 多显示器下换算有偏差），由 place_hidden_active 按目标
        // 显示器 DPI 直接写物理矩形（双写抗 WM_DPICHANGED），再不激活显示。
        let open = cx.open_window(
            WindowOptions {
                kind: gpui::WindowKind::PopUp,
                titlebar: None,
                focus: false,
                show: false,
                is_resizable: false,
                is_movable: false,
                window_background: gpui::WindowBackgroundAppearance::Transparent,
                display_id,
                ..Default::default()
            },
            move |window, cx| {
                window.set_background_appearance(gpui::WindowBackgroundAppearance::Transparent);
                let hwnd = win32::window_hwnd(window).unwrap_or(std::ptr::null_mut());
                if !hwnd.is_null() {
                    // PopUp 类型本身已是无边框窗口（GPUI 已隐藏 DWM 边框），
                    // 不再做样式改写以免偏移客户区；仅补充不激活与置顶。
                    win32::set_overlay_tool_window(hwnd, true);
                    win32::set_topmost(hwnd, true);
                    // 初始全透明：显示后播放 250ms 淡入，避免首帧不透明闪现。
                    win32::set_window_alpha(hwnd, 0.0);
                    if let Ok(mut g) = hwnd_slot.lock() {
                        *g = Some(hwnd as isize);
                    }
                }
                cx.new(|_cx| {
                    HotkeyDefsPopupView::new(
                        settings,
                        title,
                        source,
                        columns,
                        cell_w,
                        cell_h,
                        layout.scrollable,
                        p,
                    )
                })
            },
        );
        let win_slot = self.defs_popup_window.clone();
        let hwnd_slot2 = self.defs_popup_hwnd.clone();
        let spawn_x = origin_x;
        let spawn_y = origin_y;
        let spawn_w = pw;
        let spawn_h = ph;
        cx.spawn(async move |this, cx| {
            let Some(handle) = open.await.ok() else {
                POPUP_OPENING.store(false, Ordering::SeqCst);
                return;
            };
            // 登记窗口句柄并显示（置顶、不激活）；供下次快捷键触发时关闭。
            let _ = cx.update(|_cx| {
                if let Ok(mut g) = win_slot.lock() {
                    *g = Some(handle);
                }
            });
            let Some(hwnd) = hwnd_slot2.lock().ok().and_then(|g| *g) else {
                POPUP_OPENING.store(false, Ordering::SeqCst);
                return;
            };
            let hwnd_ptr = hwnd as *mut core::ffi::c_void;
            // 隐藏状态下按「当前操作屏幕」DPI 写入精确物理矩形（双写抗
            // WM_DPICHANGED），再不激活显示——与启动器同一套成熟定位模式。
            win32::place_hidden_active(hwnd_ptr, spawn_x, spawn_y, spawn_w, spawn_h);
            win32::show_overlay_no_activate(hwnd_ptr);
            // 「点击外部销毁」：把钩子层的点击外部监控切换到浮窗（备份原目标，
            // 关闭时在 close_defs_popup 中恢复）。点击浮窗外由钩子投递
            // ClickOutside 事件，主循环经 close_defs_popup_from_hook 关闭——
            // 该关闭路径与「再次按快捷键关闭」完全一致，均在主循环线程执行。
            claim_popup_click_outside_watch(hwnd);
            POPUP_OPENING.store(false, Ordering::SeqCst);
            // 淡入：从全透明渐变到配置透明度（250ms）；若期间被关闭 / 重新打开，
            // 会话代号变化使任务自动中止。
            let _ = this.update(cx, |sv, cx| {
                sv.start_defs_popup_fade_in(hwnd, popup_alpha, popup_session, cx);
            });
        })
        .detach();
    }

    /// 弹窗淡入：窗口整体透明度从 0 渐变到目标值（250ms，缓出三次）。
    /// 期间会话代号变化（关闭 / 重开）则任务自动中止，不再写入透明度。
    fn start_defs_popup_fade_in(
        &mut self,
        hwnd: isize,
        target: f32,
        session: u64,
        cx: &mut Context<Self>,
    ) {
        let hwnd_ptr = hwnd as *mut core::ffi::c_void;
        let duration = Duration::from_millis(DEFS_POPUP_FADE_MS);
        let tick = Duration::from_millis(DEFS_POPUP_FADE_TICK_MS);
        cx.spawn(async move |this, cx| {
            let start = Instant::now();
            loop {
                let t = (start.elapsed().as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0);
                let alpha = target * defs_popup_fade_curve(t);
                let alive = this
                    .update(cx, |sv, _cx| {
                        if sv.defs_popup_gen != session || sv.defs_popup_closing {
                            false
                        } else {
                            win32::set_window_alpha(hwnd_ptr, alpha);
                            true
                        }
                    })
                    .unwrap_or(false);
                if !alive || t >= 1.0 {
                    break;
                }
                cx.background_executor().timer(tick).await;
            }
        })
        .detach();
    }

    /// 关闭「显示快捷键」弹窗：立即解除登记与「点击外部」监控，播放 250ms
    /// 淡出动画后移除窗口。淡出期间再次打开会开启新会话，旧窗口由其任务收尾。
    pub(crate) fn dismiss_defs_popup(&mut self, cx: &mut Context<Self>) {
        // 淡出进行中：不重复启动（窗口由进行中的任务负责移除）。
        if self.defs_popup_closing {
            return;
        }
        let handle = self.defs_popup_window.lock().ok().and_then(|g| g.clone());
        let hwnd = self.defs_popup_hwnd.lock().ok().and_then(|g| *g);
        // 会话代号递增：使进行中的淡入任务立即失效，不再回写透明度。
        self.defs_popup_gen = self.defs_popup_gen.wrapping_add(1);
        let session = self.defs_popup_gen;
        self.close_defs_popup();
        let Some(handle) = handle else {
            return;
        };
        let Some(hwnd) = hwnd else {
            // 未取到窗口句柄：无法播放淡出，直接移除窗口。
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            return;
        };
        self.defs_popup_closing = true;
        let from = self.defs_popup_alpha;
        let hwnd_ptr = hwnd as *mut core::ffi::c_void;
        let duration = Duration::from_millis(DEFS_POPUP_FADE_MS);
        let tick = Duration::from_millis(DEFS_POPUP_FADE_TICK_MS);
        cx.spawn(async move |this, cx| {
            let start = Instant::now();
            loop {
                let t = (start.elapsed().as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0);
                win32::set_window_alpha(hwnd_ptr, from * (1.0 - defs_popup_fade_curve(t)));
                if t >= 1.0 {
                    break;
                }
                cx.background_executor().timer(tick).await;
            }
            // 淡出完成：移除窗口；仅当未被更新会话覆盖时清除淡出标记。
            cx.update(|cx| {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
                let _ = this.update(cx, |sv, _| {
                    if sv.defs_popup_gen == session {
                        sv.defs_popup_closing = false;
                    }
                });
            });
        })
        .detach();
    }

    /// 钩子「点击外部」事件触发浮窗淡出关闭（主循环线程调用）。
    pub(crate) fn close_defs_popup_from_hook(&mut self, cx: &mut Context<Self>) {
        self.dismiss_defs_popup(cx);
    }

    /// 弹窗是否处于打开状态（含淡出动画期间，供主循环区分「点击外部」的目标）。
    pub(crate) fn defs_popup_open(&self) -> bool {
        self.defs_popup_closing
            || self
                .defs_popup_window
                .lock()
                .ok()
                .map_or(false, |g| g.is_some())
    }

    /// 弹窗关闭后清理句柄（由弹窗在移除窗口前调用）。
    pub(crate) fn close_defs_popup(&mut self) {
        release_popup_click_outside_watch();
        if let Ok(mut g) = self.defs_popup_window.lock() {
            *g = None;
        }
        if let Ok(mut g) = self.defs_popup_hwnd.lock() {
            *g = None;
        }
    }

    /// 调整按键回显的数值项（显示大小 / 回显时长）。
    fn bump_keymap_echo_number(&mut self, field: &'static str, delta: i32, cx: &mut Context<Self>) {
        let mut ks = keymap_settings(&self.config);
        match field {
            "echo_size" => {
                let next = (ks.key_echo_size_px as i32 + delta).clamp(
                    wanx_keymap::KEY_ECHO_SIZE_MIN as i32,
                    wanx_keymap::KEY_ECHO_SIZE_MAX as i32,
                ) as u32;
                if next == ks.key_echo_size_px {
                    return;
                }
                ks.key_echo_size_px = next;
            }
            "echo_duration" => {
                let next = (ks.key_echo_duration_ms as i32 + delta).clamp(
                    wanx_keymap::KEY_ECHO_DURATION_MIN_MS as i32,
                    wanx_keymap::KEY_ECHO_DURATION_MAX_MS as i32,
                ) as u32;
                if next == ks.key_echo_duration_ms {
                    return;
                }
                ks.key_echo_duration_ms = next;
            }
            _ => return,
        }
        self.commit_keymap(ks, cx);
    }

    /// 切换应用统计报告的周期（日报 / 三天日报 / 周报 / 月报）。
    fn set_stats_app_report(&mut self, kind: AppReportKind, cx: &mut Context<Self>) {
        if self.stats_app_report != kind {
            self.stats_app_report = kind;
            cx.notify();
        }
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

    /// 设置寻找鼠标热键按键（ctrl / alt / shift / win）。
    fn set_mouse_find_hotkey_key(&mut self, key: &str, cx: &mut Context<Self>) {
        let mut ms = mouse_settings(&self.config);
        if ms.find_hotkey_key == key {
            return;
        }
        ms.find_hotkey_key = key.to_string();
        self.commit_mouse(ms, cx);
    }

    /// 设置寻找鼠标热键连按次数（2 双击 / 3 三击）。
    fn set_mouse_find_hotkey_clicks(&mut self, clicks: u8, cx: &mut Context<Self>) {
        let mut ms = mouse_settings(&self.config);
        let clicks = if clicks >= 3 { 3 } else { 2 };
        if ms.find_hotkey_clicks == clicks {
            return;
        }
        ms.find_hotkey_clicks = clicks;
        self.commit_mouse(ms, cx);
    }

    /// 切换鼠标工具单项布尔配置并同步到已挂载的钩子 / 叠加层服务。
    fn toggle_mouse_bool(&mut self, field: &'static str, cx: &mut Context<Self>) {
        let mut ms = mouse_settings(&self.config);
        match field {
            "brightness_at_top" => ms.brightness_at_top = !ms.brightness_at_top,
            "volume_at_bottom" => ms.volume_at_bottom = !ms.volume_at_bottom,
            "volume_memory_enabled" => ms.volume_memory_enabled = !ms.volume_memory_enabled,
            "show_osd" => ms.show_osd = !ms.show_osd,
            "click_effect_enabled" => ms.click_effect_enabled = !ms.click_effect_enabled,
            "trail_enabled" => ms.trail_enabled = !ms.trail_enabled,
            "highlighter_enabled" => ms.highlighter_enabled = !ms.highlighter_enabled,
            "find_cursor_enabled" => ms.find_cursor_enabled = !ms.find_cursor_enabled,
            "find_hotkey_enabled" => ms.find_hotkey_enabled = !ms.find_hotkey_enabled,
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
            "find_hotkey_window_ms" => {
                ms.find_hotkey_window_ms = (ms.find_hotkey_window_ms + delta).clamp(
                    wanx_mouse::FIND_HOTKEY_WINDOW_MIN_MS,
                    wanx_mouse::FIND_HOTKEY_WINDOW_MAX_MS,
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

    /// 在后台线程打开指定目录（自动创建不存在的目录），避免 ShellExecute 阻塞 GPUI。
    fn open_folder(&mut self, path: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    if path.is_empty() {
                        return Ok(());
                    }
                    let _ = std::fs::create_dir_all(&path);
                    wanx_ui::win32::launch_target(&path)
                })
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

    /// 添加快捷目录：`dir` 为系统文件夹选择结果，为 None 时读取输入框内容。
    fn on_add_quick_dir(
        &mut self,
        dir: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw = dir.unwrap_or_else(|| self.quick_dir_input.read(cx).text().trim().to_string());
        let raw = raw.trim().trim_matches('"').to_string();
        if raw.is_empty() || !std::path::Path::new(&raw).is_dir() {
            self.error = Some("目录不存在，请选择或填写有效文件夹路径".into());
            cx.notify();
            return;
        }
        let mut ls = self.ls.clone();
        if ls
            .quick_dirs
            .iter()
            .any(|d| d.path.eq_ignore_ascii_case(&raw))
        {
            self.error = None;
            cx.notify();
            return;
        }
        let name = std::path::Path::new(&raw)
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| raw.clone());
        ls.quick_dirs.push(QuickDirItem { name, path: raw });
        self.quick_dir_input.update(cx, |i, cx| i.clear(window, cx));
        self.error = None;
        self.commit_launcher_settings(ls, cx);
    }

    fn on_browse_quick_dir(&mut self, cx: &mut Context<Self>) {
        run_system_dialog(
            cx,
            || win32::pick_folder_with_title(std::ptr::null_mut(), "选择要添加到快捷目录的文件夹"),
            |this, dir, window, cx| this.on_add_quick_dir(Some(dir), window, cx),
        );
    }

    fn on_remove_quick_dir(&mut self, ix: usize, cx: &mut Context<Self>) {
        let mut ls = self.ls.clone();
        if ix < ls.quick_dirs.len() {
            ls.quick_dirs.remove(ix);
            self.commit_launcher_settings(ls, cx);
        }
    }

    /// 启动器「+」按钮选择目录后：由设置页统一持久化并同步回启动器。
    pub fn add_quick_dir_from_launcher(&mut self, item: QuickDirItem, cx: &mut Context<Self>) {
        let path = item.path.trim().trim_matches('"').to_string();
        if path.is_empty()
            || self
                .ls
                .quick_dirs
                .iter()
                .any(|d| d.path.eq_ignore_ascii_case(&path))
        {
            return;
        }
        let name = item.name.trim().to_string();
        let name = if name.is_empty() {
            std::path::Path::new(&path)
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| path.clone())
        } else {
            name
        };
        let mut ls = self.ls.clone();
        ls.quick_dirs.push(QuickDirItem { name, path });
        self.error = None;
        self.commit_launcher_settings(ls, cx);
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

    /// 接收启动器快捷目录宫格拖动排序结果，同步设置界面与配置并持久化。
    pub fn apply_quick_dirs_order(&mut self, order: Vec<String>, cx: &mut Context<Self>) {
        let mut ls = self.ls.clone();
        let mut reordered = Vec::with_capacity(ls.quick_dirs.len());
        for path in order {
            if let Some(pos) = ls
                .quick_dirs
                .iter()
                .position(|d| d.path.eq_ignore_ascii_case(&path))
            {
                reordered.push(ls.quick_dirs.remove(pos));
            }
        }
        reordered.extend(ls.quick_dirs);
        ls.quick_dirs = reordered;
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

    /// 移除单条启动历史：更新配置、持久化并同步回启动器。
    pub fn remove_launch_history(&mut self, target: String, cx: &mut Context<Self>) {
        let mut ls = self.ls.clone();
        let before = ls.history.len();
        ls.remove_history(&target);
        if ls.history.len() == before {
            return;
        }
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
            self.stop_capture();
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
            transparency: self.ls.transparency,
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
        // 菜单内容放入独立纵向滚动区，工具设置项较多时可上下滚动查看底部条目。
        let mut sidebar = div().flex().flex_col().gap(px(16.)).p(px(12.));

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
        sidebar = sidebar.child(tool_block);
        div()
            .w(px(210.))
            .h_full()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .bg(rgb(p.panel))
            .child(
                div()
                    .id("settings-sidebar-scroll")
                    .w_full()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .track_scroll(&self.sidebar_scroll)
                    .pb(px(8.))
                    .child(sidebar),
            )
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
            } else if tool_id == wanx_shot::TRANSLATE_PANEL_TOOL_ID {
                self.render_translate_tool(cx)
            } else if tool_id == wanx_health::TOOL_ID {
                self.render_health(cx)
            } else if tool_id == wanx_keymap::TOOL_ID {
                self.render_keymap(cx)
            } else if tool_id == wanx_window::TOOL_ID {
                self.render_window_tool(cx)
            } else if tool_id == wanx_clipboard::TOOL_ID {
                self.render_clipboard(cx)
            } else if tool_id == wanx_todo::TOOL_ID {
                self.render_todo(cx)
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

    /// 剪贴板设置弹窗右侧列表的纵向滚动条：位于内容框与卡片边框之间的空白区，
    /// 仅内容高度超出视口时绘制，支持悬停高亮、拖动与点击轨道跳转。
    fn render_clip_settings_scrollbar(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = self.palette;
        let handle = self.clip_settings_scroll.clone();
        let bounds_cell = self.clip_scrollbar_bounds.clone();
        let app = cx.entity();
        let hovered = self.clip_scrollbar_hover;
        let dragging = self.clip_scrollbar_drag.is_some();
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
            .id("clip-settings-scrollbar")
            .absolute()
            .top(px(4.))
            .bottom(px(4.))
            // 右侧卡片 padding 为 8px：滚动条正好放在边框内、内容框外的 8px 空白带中。
            .right(px(0.))
            .w(px(8.))
            .cursor_pointer()
            .on_hover(cx.listener(|this: &mut Self, hovered: &bool, _w, cx| {
                if this.clip_scrollbar_hover != *hovered {
                    this.clip_scrollbar_hover = *hovered;
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_clip_scrollbar_down))
            .child(
                canvas(
                    move |b, _w, _cx| {
                        bounds_cell.set(b);
                    },
                    move |b, _state: (), window, _cx| {
                        window.on_mouse_event({
                            let app = app.clone();
                            move |ev: &MouseMoveEvent, phase, _w, cx| {
                                if phase != DispatchPhase::Bubble
                                    || app.read(cx).clip_scrollbar_drag.is_none()
                                {
                                    return;
                                }
                                let _ = app.update(cx, |this, cx| {
                                    this.on_clip_scrollbar_move(ev, cx);
                                });
                            }
                        });
                        window.on_mouse_event({
                            let app = app.clone();
                            move |_ev: &MouseUpEvent, phase, _w, cx| {
                                if phase != DispatchPhase::Bubble
                                    || app.read(cx).clip_scrollbar_drag.is_none()
                                {
                                    return;
                                }
                                let _ = app.update(cx, |this, cx| this.on_clip_scrollbar_up(cx));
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

    fn on_clip_scrollbar_down(
        &mut self,
        ev: &MouseDownEvent,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(geo) = scrollbar_geometry(&self.clip_settings_scroll) else {
            return;
        };
        let bar_top = f32::from(self.clip_scrollbar_bounds.get().origin.y);
        let local_y = f32::from(ev.position.y) - bar_top;
        // 点击滑块以外的轨道：先将滑块中心移至点击处，再进入拖拽。
        if local_y < geo.thumb_top || local_y > geo.thumb_top + geo.thumb_h {
            let target_top = (local_y - geo.thumb_h * 0.5 - geo.pad).clamp(0.0, geo.travel);
            let ratio = if geo.travel > 0.0 {
                target_top / geo.travel
            } else {
                0.0
            };
            set_scroll_offset_y(&self.clip_settings_scroll, -(ratio * geo.max_scroll));
        }
        let start_scroll =
            (-f32::from(self.clip_settings_scroll.offset().y)).clamp(0.0, geo.max_scroll);
        self.clip_scrollbar_drag = Some(ScrollbarDrag {
            start_y: f32::from(ev.position.y),
            start_scroll,
            travel: geo.travel,
            max_scroll: geo.max_scroll,
        });
        cx.notify();
    }

    fn on_clip_scrollbar_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.clip_scrollbar_drag else {
            return;
        };
        if ev.pressed_button != Some(MouseButton::Left) {
            self.clip_scrollbar_drag = None;
            cx.notify();
            return;
        }
        let dy = f32::from(ev.position.y) - drag.start_y;
        let scrolled = if drag.travel > 0.0 {
            (drag.start_scroll + dy / drag.travel * drag.max_scroll).clamp(0.0, drag.max_scroll)
        } else {
            drag.start_scroll
        };
        set_scroll_offset_y(&self.clip_settings_scroll, -scrolled);
        cx.notify();
    }

    fn on_clip_scrollbar_up(&mut self, cx: &mut Context<Self>) {
        if self.clip_scrollbar_drag.take().is_some() {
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
                        "run_as_admin",
                        "以管理员身份启动",
                        "开启后立即以管理员身份重启（或请求提权），并始终以管理员权限开机自启动（最高权限计划任务，静默提权不弹 UAC）；关闭后下次启动恢复普通权限",
                        g.run_as_admin,
                        &self.palette,
                        cx,
                        |this, _w, cx| this.toggle_general("run_as_admin", cx),
                    ))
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
                            .child(root_text.clone()),
                    )
                    .child(div().flex().items_center().child(small_button(
                        "open-cache-dir",
                        "打开缓存目录",
                        &p,
                        cx,
                        move |this, _w, cx| this.open_folder(root_text.clone(), cx),
                    )))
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

    /// 立即重新估算各工具即时内存占用并刷新工具箱卡片显示。
    fn refresh_tool_memory(&mut self, cx: &mut Context<Self>) {
        self.tool_mem = crate::tool_memory::compute_tool_memory(&self.host, &self.config, cx);
        cx.notify();
    }

    fn render_toolbox(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        let mut enabled_tools: Vec<&'static wanx_core::ToolMeta> = Vec::new();
        let mut disabled_tools: Vec<&'static wanx_core::ToolMeta> = Vec::new();
        for meta in self.config.ordered_tools() {
            if self.config.tool(meta.id).enabled {
                enabled_tools.push(meta);
            } else {
                disabled_tools.push(meta);
            }
        }
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .w_full()
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("工具箱"),
                    )
                    .child(
                        div()
                            .id("toolbox-refresh-memory")
                            .flex_none()
                            .h(px(24.))
                            .px(px(10.))
                            .rounded(px(RADIUS))
                            .bg(rgb(p.panel_2))
                            .border_1()
                            .border_color(rgb(p.border))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.))
                            .text_color(rgb(p.text_dim))
                            .cursor_pointer()
                            .hover(move |s| s.border_color(rgb(p.accent)).text_color(rgb(p.accent)))
                            .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                                cx.stop_propagation();
                                this.refresh_tool_memory(cx);
                            }))
                            .child("刷新"),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(p.muted))
                    .child("点击卡片启用或停用工具；已开启的工具可在卡片上直接切换常用内部开关。"),
            )
            .child(self.render_tool_group(0, "已开启", enabled_tools, cx))
            .child(self.render_tool_group(1, "未开启", disabled_tools, cx))
    }

    /// 工具箱单个分组（已开启 / 未开启）：分组标题 + 自动换行的卡片网格。
    fn render_tool_group(
        &self,
        group_ix: usize,
        title: &'static str,
        tools: Vec<&'static wanx_core::ToolMeta>,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette;
        let count = tools.len();
        let grid_bounds = self.tool_grid_bounds.clone();
        let mut grid = div().relative().w_full();
        if tools.is_empty() {
            let hint = if group_ix == 0 {
                "暂无已开启的工具，点击下方卡片开启"
            } else {
                "全部工具均已开启"
            };
            grid = grid.child(
                div()
                    .w_full()
                    .h(px(TOOL_EMPTY_H))
                    .rounded(px(RADIUS))
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.panel))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.))
                    .text_color(rgb(p.faint))
                    .child(hint),
            );
        } else {
            // 瀑布流：4 列等高宽，各列内卡片按自然高度纵向堆叠，换行不产生统一行高空白。
            let cols = tool_masonry_columns(&tools, group_ix == 0);
            let mut row = div().flex().items_start().gap(px(TOOL_CARD_GAP)).w_full();
            for col in cols {
                let mut column = div()
                    .flex()
                    .flex_col()
                    .gap(px(TOOL_CARD_GAP))
                    .flex_1()
                    .min_w(px(0.));
                for ix in col {
                    column = column.child(self.render_tool_card(tools[ix], cx));
                }
                row = row.child(column);
            }
            grid = grid.child(row);
        }
        // 记录分组网格在窗口中的边界，供切换分组时的位移动画预测目标落点。
        let grid = grid.child(
            canvas(
                move |b, _w, _cx| {
                    grid_bounds.borrow_mut()[group_ix] = b;
                },
                |_b, _state: (), _w, _cx| {},
            )
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .size_full(),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(TOOL_GROUP_HEADER_GAP))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(TOOL_GROUP_HEADER_H))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(if group_ix == 0 { p.accent } else { p.text }))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(p.faint))
                            .child(count.to_string()),
                    ),
            )
            .child(grid)
    }

    /// 单个工具卡片：名称、设置入口、说明、快捷键，以及启用时的快捷内部功能开关。
    fn render_tool_card(
        &self,
        meta: &'static wanx_core::ToolMeta,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette;
        let tool = self.config.tool(meta.id);
        let enabled = tool.enabled;
        let id = meta.id;

        // 卡片底色保持中性，仅用描边、状态圆点与文字明度表达启用状态，避免多种强调色混在一起。
        let tile_border = if enabled { p.accent_border } else { p.border };
        let hover_border = if enabled { p.accent } else { p.border_hi };
        let status_dot = if enabled { p.accent } else { p.faint };
        let title_color = if enabled { p.text } else { p.muted };
        let desc_color = if enabled { p.muted } else { p.faint };

        let shortcut_parts = match tool
            .shortcut
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(s) => render_keycaps_compact(&p, Some(s)),
            None => div()
                .text_size(px(10.))
                .text_color(rgb(p.faint))
                .child("此工具无快捷键"),
        };

        // 标题行：状态圆点 + 名称，右侧齿轮按钮仅启用时显示。
        let mut header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .h(px(22.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w(px(0.))
                    .child(
                        div()
                            .w(px(6.))
                            .h(px(6.))
                            .rounded(px(3.))
                            .bg(rgb(status_dot)),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(title_color))
                            .text_ellipsis()
                            .child(meta.name.to_string()),
                    ),
            );
        if enabled {
            header = header.child(
                div()
                    .id(SharedString::from(format!("toolbox-settings-{id}")))
                    .flex_none()
                    .w(px(22.))
                    .h(px(22.))
                    .rounded(px(RADIUS))
                    .bg(rgb(p.panel_2))
                    .border_1()
                    .border_color(rgb(p.border))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.))
                    .text_color(rgb(p.text_dim))
                    .cursor_pointer()
                    .hover(move |s| s.border_color(rgb(p.accent)).text_color(rgb(p.accent)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                        cx.stop_propagation();
                        this.open_tool_settings(id, cx);
                    }))
                    .child("⚙"),
            );
        }

        // 说明文字：单行省略，悬停 500ms 显示完整功能说明浮窗。
        let tip_text = meta.description.to_string();
        let desc = div()
            .id(SharedString::from(format!("toolbox-desc-{id}")))
            .mt(px(4.))
            .h(px(15.))
            .w_full()
            .text_size(px(11.))
            .text_color(rgb(desc_color))
            .text_ellipsis()
            .tooltip(move |_window, cx| {
                cx.new(|_| DescTooltip {
                    text: tip_text.clone(),
                    palette: p,
                })
                .into()
            })
            .tooltip_show_delay(Duration::from_millis(500))
            .child(meta.description.to_string());

        // 快捷键行：左侧键帽，右侧显示该工具即时内存占用；未启用时整体降低对比度。
        let mem_label = if enabled {
            match self.tool_mem.get(id) {
                Some(bytes) => format_tool_memory(*bytes),
                None => "…".to_string(),
            }
        } else {
            "—".to_string()
        };
        let mut shortcut_row = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.))
            .mt(px(8.))
            .h(px(22.))
            .w_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .child(shortcut_parts),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(10.))
                    .text_color(rgb(if enabled { p.muted } else { p.faint }))
                    .whitespace_nowrap()
                    .child(mem_label),
            );
        if !enabled {
            shortcut_row = shortcut_row.opacity(0.55);
        }

        // 分隔线 + 区域标题：把「基本信息」与「快捷开关」两块内容分开。
        let section_title = |label: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(12.))
                .w_full()
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(rgb(p.faint))
                        .child(label),
                )
                .child(div().flex_1().h(px(1.)).bg(rgb(p.border)))
        };

        // 快捷内部功能开关：单列「名称 + 小开关」行，仅按开关数量占用高度。
        let list = if enabled {
            let mut list = div()
                .mt(px(5.))
                .flex()
                .flex_col()
                .gap(px(TOOL_QUICK_ROW_GAP))
                .w_full();
            let admin = wanx_core::autostart::is_elevated();
            for qt in tool_quick_toggles(id) {
                let field = qt.field;
                let on = self.tool_quick_value(id, field);
                // MFT 加速依赖管理员权限：未提权时该快捷开关置灰且不可点击。
                let locked = id == wanx_launcher::TOOL_ID && field == "search_mft" && !admin;
                let label_color = if locked {
                    p.faint
                } else if on {
                    p.text
                } else {
                    p.muted
                };
                let track_bg = if locked {
                    p.panel_3
                } else if on {
                    p.accent
                } else {
                    p.border_hi
                };
                let knob_bg = if locked {
                    p.border_hi
                } else if on {
                    p.panel
                } else {
                    p.muted
                };
                let knob_ml = if on { px(12.) } else { px(0.) };
                let row = div()
                    .id(SharedString::from(format!("tool-quick-{id}-{field}")))
                    .w_full()
                    .h(px(TOOL_QUICK_ROW_H))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(px(10.))
                            .text_color(rgb(label_color))
                            .text_ellipsis()
                            .child(qt.label),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(26.))
                            .h(px(14.))
                            .rounded(px(7.))
                            .bg(rgb(track_bg))
                            .flex()
                            .items_center()
                            .px(px(2.))
                            .child(
                                div()
                                    .w(px(10.))
                                    .h(px(10.))
                                    .rounded(px(5.))
                                    .bg(rgb(knob_bg))
                                    .ml(knob_ml),
                            ),
                    );
                let row = if locked {
                    row
                } else {
                    row.cursor_pointer().on_click(cx.listener(
                        move |this, _: &ClickEvent, _w, cx| {
                            cx.stop_propagation();
                            this.toggle_tool_quick(id, field, cx);
                        },
                    ))
                };
                list = list.child(row);
            }
            list
        } else {
            div()
                .mt(px(5.))
                .flex()
                .items_center()
                .h(px(TOOL_QUICK_ROW_H))
                .w_full()
                .text_size(px(10.))
                .text_color(rgb(p.faint))
                .child("启用后可在此快捷开关")
        };
        let quick_area = div()
            .flex()
            .flex_col()
            .mt(px(9.))
            .w_full()
            .child(section_title("快捷开关"))
            .child(list);

        let bounds_map = self.tool_bounds.clone();
        let bounds_id = id.to_string();
        let card_h = tool_card_height(id, enabled);
        let tile = div()
            .id(SharedString::from(format!("toolbox-tile-{id}")))
            .relative()
            .w_full()
            .h(px(card_h))
            .overflow_hidden()
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(tile_border))
            .bg(rgb(p.panel))
            .px(px(12.))
            .py(px(12.))
            .flex()
            .flex_col()
            .cursor_pointer()
            .hover(move |s| s.border_color(rgb(hover_border)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                this.on_toolbox_click(id, cx);
            }))
            .child(
                // 记录卡片在窗口中的边界，供分组切换时计算位移动画。
                canvas(
                    move |b, _w, _cx| {
                        bounds_map.borrow_mut().insert(bounds_id.clone(), b);
                    },
                    |_b, _state: (), _w, _cx| {},
                )
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .size_full(),
            )
            .child(header)
            .child(desc)
            .child(shortcut_row)
            .child(quick_area);

        let wrapper = div().relative().w_full().child(tile);
        if let Some(&slide) = self.tool_slide_anims.get(id) {
            let k = slide;
            wrapper
                .with_animation(
                    ElementId::from(("tool-slide", k.ticket)),
                    Animation::new(Duration::from_millis(TOOL_SLIDE_MS))
                        .with_easing(|t| 1.0 - (1.0 - t).powi(5)),
                    move |el, delta| {
                        let remain = 1.0 - delta;
                        el.left(px(k.dx * remain)).top(px(k.dy * remain))
                    },
                )
                .into_any_element()
        } else {
            wrapper.into_any_element()
        }
    }

    /// 剪贴板设置弹窗：左侧分组（重命名 / 删除二次确认 / 导出 txt），右侧分组下快捷短语
    /// （修改弹框：名称、内容；删除二次确认；新增短语）。
    fn render_clipboard_settings_overlay(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        if !self.clipboard_settings_open {
            return div().id("clipboard-settings-empty");
        }
        let p = self.palette;
        let root = wanx_clipboard::data_root();
        let groups = wanx_clipboard::load_groups(&root);
        let active_group = if groups.iter().any(|g| g.id == self.clipboard_settings_group) {
            self.clipboard_settings_group.clone()
        } else {
            wanx_clipboard::DEFAULT_GROUP_ID.to_string()
        };
        let active_name = groups
            .iter()
            .find(|g| g.id == active_group)
            .map(|g| g.name.clone())
            .unwrap_or_else(|| wanx_clipboard::DEFAULT_GROUP_NAME.to_string());
        let is_default_group = active_group == wanx_clipboard::DEFAULT_GROUP_ID;
        let items = wanx_clipboard::load_items(&root, &active_group);

        let mut left = div()
            .id("clip-settings-groups-scroll")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(4.));
        for (gi, g) in groups.iter().enumerate() {
            let gid = g.id.clone();
            let is_active = gid == active_group;
            let renaming = self.clipboard_rename_group.as_deref() == Some(gid.as_str());
            let deleting = self.clipboard_confirm_delete_group.as_deref() == Some(gid.as_str());
            let mut row = div()
                .id(SharedString::from(format!("clip-group-row-{gi}")))
                .w_full()
                .rounded(px(RADIUS))
                .bg(rgb(if is_active { p.accent_dim } else { p.panel }))
                .border_1()
                .border_color(rgb(if is_active { p.accent } else { p.border }))
                .px(px(8.))
                .py(px(6.))
                .flex()
                .flex_col()
                .gap(px(6.));
            if renaming {
                row = row
                    .child(input_shell(self.clipboard_rename_input.clone(), &p))
                    .child(
                        div()
                            .flex()
                            .gap(px(4.))
                            .child(small_button(
                                &format!("clip-rename-save-{gi}"),
                                "保存",
                                &p,
                                cx,
                                |this, window, cx| this.commit_clipboard_group_rename(window, cx),
                            ))
                            .child(small_button(
                                &format!("clip-rename-cancel-{gi}"),
                                "取消",
                                &p,
                                cx,
                                |this, _w, cx| this.cancel_clipboard_group_rename(cx),
                            )),
                    );
            } else {
                // 整张分组卡片均可点击切换，而不限于名称文字。
                let gid_click = gid.clone();
                row = row.cursor_pointer().on_click(cx.listener(
                    move |this, _: &ClickEvent, _w, cx| {
                        this.select_clipboard_settings_group(gid_click.clone(), cx);
                    },
                ));
                // 卡片内操作按钮独立处理点击，不触发父级分组切换。
                let stop_bubble =
                    |_: &MouseDownEvent, _: &mut Window, cx: &mut gpui::App| cx.stop_propagation();
                let mut buttons = div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .on_mouse_down(MouseButton::Left, stop_bubble)
                    .child(small_button(
                        &format!("clip-rename-{gi}"),
                        "重命名",
                        &p,
                        cx,
                        {
                            let gid = gid.clone();
                            move |this, window, cx| {
                                this.begin_clipboard_group_rename(gid.clone(), window, cx)
                            }
                        },
                    ))
                    .child(small_button(
                        &format!("clip-export-{gi}"),
                        "导出",
                        &p,
                        cx,
                        {
                            let gid = gid.clone();
                            move |this, _w, cx| this.export_clipboard_group(gid.clone(), cx)
                        },
                    ));
                if gid != wanx_clipboard::DEFAULT_GROUP_ID {
                    buttons = buttons.child(small_button(
                        &format!("clip-delete-{gi}"),
                        "删除",
                        &p,
                        cx,
                        {
                            let gid = gid.clone();
                            move |this, _w, cx| this.begin_clipboard_group_delete(gid.clone(), cx)
                        },
                    ));
                }
                row = row.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .child(
                            div()
                                .id(SharedString::from(format!("clip-group-name-{gi}")))
                                .flex_1()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(12.))
                                .text_color(rgb(if is_active { p.accent } else { p.text }))
                                .child(g.name.clone()),
                        )
                        .child(buttons),
                );
                if deleting {
                    row = row.child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap(px(6.))
                            .on_mouse_down(
                                MouseButton::Left,
                                |_: &MouseDownEvent, _: &mut Window, cx: &mut gpui::App| {
                                    cx.stop_propagation()
                                },
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(p.red))
                                    .child("确认删除该分组及其全部快捷短语？"),
                            )
                            .child(small_button(
                                &format!("clip-del-group-ok-{gi}"),
                                "确认删除",
                                &p,
                                cx,
                                |this, _w, cx| this.confirm_clipboard_group_delete(cx),
                            ))
                            .child(small_button(
                                &format!("clip-del-group-no-{gi}"),
                                "取消",
                                &p,
                                cx,
                                |this, _w, cx| this.cancel_clipboard_group_delete(cx),
                            )),
                    );
                }
            }
            left = left.child(row);
        }

        let mut right_list = div()
            .id("clip-settings-items-scroll")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .track_scroll(&self.clip_settings_scroll)
            .flex()
            .flex_col()
            .gap(px(4.));
        if items.is_empty() {
            right_list = right_list.child(div().p(px(8.)).child(empty_hint(
                if is_default_group {
                    "剪切板分组内暂无记录，复制内容后会自动出现在这里。"
                } else {
                    "当前分组暂无快捷短语，点击右上角「新增短语」添加。"
                },
                &p,
            )));
        }
        for (ii, item) in items.iter().enumerate() {
            let item_id = item.id.clone();
            let group_id = active_group.clone();
            let deleting = self
                .clipboard_confirm_delete_item
                .as_ref()
                .map(|(g, i)| g == &group_id && i == &item_id)
                .unwrap_or(false);
            let mut row = div()
                .w_full()
                .rounded(px(RADIUS))
                .bg(rgb(p.panel))
                .border_1()
                .border_color(rgb(p.border))
                .px(px(10.))
                .py(px(7.))
                .flex()
                .flex_col()
                .gap(px(4.));
            row = row.child(
                div()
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
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(p.text))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(item.phrase_title()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(p.muted))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(item.display_text()),
                            ),
                    )
                    .when(!is_default_group, |row| {
                        row.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .child(small_button(&format!("clip-edit-{ii}"), "修改", &p, cx, {
                                    let group_id = group_id.clone();
                                    let item_id = item_id.clone();
                                    move |this, window, cx| {
                                        this.on_edit_clipboard_phrase(
                                            group_id.clone(),
                                            item_id.clone(),
                                            window,
                                            cx,
                                        )
                                    }
                                }))
                                .child(small_button(
                                    &format!("clip-del-item-{ii}"),
                                    "删除",
                                    &p,
                                    cx,
                                    {
                                        let group_id = group_id.clone();
                                        let item_id = item_id.clone();
                                        move |this, _w, cx| {
                                            this.begin_clipboard_item_delete(
                                                group_id.clone(),
                                                item_id.clone(),
                                                cx,
                                            )
                                        }
                                    },
                                )),
                        )
                    }),
            );
            if deleting {
                row = row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(p.red))
                                .child("确认删除该快捷短语？"),
                        )
                        .child(small_button(
                            &format!("clip-del-item-ok-{ii}"),
                            "确认删除",
                            &p,
                            cx,
                            |this, _w, cx| this.confirm_clipboard_item_delete(cx),
                        ))
                        .child(small_button(
                            &format!("clip-del-item-no-{ii}"),
                            "取消",
                            &p,
                            cx,
                            |this, _w, cx| this.cancel_clipboard_item_delete(cx),
                        )),
                );
            }
            right_list = right_list.child(row);
        }

        let footer_text = match (
            &self.clipboard_settings_error,
            &self.clipboard_settings_notice,
        ) {
            (Some(e), _) => e.clone(),
            (None, Some(n)) => n.clone(),
            (None, None) => format!("数据目录：{}", root.display()),
        };
        let footer_color = if self.clipboard_settings_error.is_some() {
            p.red
        } else {
            p.muted
        };

        let card = div()
            .w(px(880.))
            .h(px(520.))
            .rounded(px(RADIUS))
            .bg(rgb(p.bg))
            .border_1()
            .border_color(rgb(p.border_hi))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                |_: &MouseDownEvent, _: &mut Window, cx: &mut gpui::App| cx.stop_propagation(),
            )
            .p(px(14.))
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
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("剪切板设置"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(p.muted))
                                    .child("管理分组与快捷短语（名称、内容）"),
                            ),
                    )
                    .child(small_button(
                        "clip-settings-close",
                        "关闭",
                        &p,
                        cx,
                        |this, _w, cx| this.close_clipboard_settings(cx),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .gap(px(10.))
                    .child(
                        div()
                            .w(px(300.))
                            .min_h(px(0.))
                            .rounded(px(RADIUS))
                            .bg(rgb(p.panel_2))
                            .border_1()
                            .border_color(rgb(p.border))
                            .p(px(8.))
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(section_label_small("分组", &p))
                                    .child(small_button(
                                        "clip-settings-add-group",
                                        "新增分组",
                                        &p,
                                        cx,
                                        |this, _w, cx| this.add_clipboard_settings_group(cx),
                                    )),
                            )
                            .child(left),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w(px(0.))
                            .min_h(px(0.))
                            .rounded(px(RADIUS))
                            .bg(rgb(p.panel_2))
                            .border_1()
                            .border_color(rgb(p.border))
                            .p(px(8.))
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(section_label_small(
                                        &format!(
                                            "「{active_name}」{}",
                                            if is_default_group {
                                                "内的剪贴板记录（只读）"
                                            } else {
                                                "下的快捷短语"
                                            }
                                        ),
                                        &p,
                                    ))
                                    .when(!is_default_group, |row| {
                                        row.child(small_button(
                                            "clip-settings-add-phrase",
                                            "新增短语",
                                            &p,
                                            cx,
                                            |this, window, cx| {
                                                this.on_new_clipboard_phrase(window, cx)
                                            },
                                        ))
                                    }),
                            )
                            .child(right_list)
                            .child(self.render_clip_settings_scrollbar(cx)),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(footer_color))
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(footer_text),
            );

        let mut overlay = div()
            .id("clipboard-settings-overlay")
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .w_full()
            .h_full()
            .occlude()
            .bg(rgba(0x00000088))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _w, cx| {
                    this.close_clipboard_settings(cx);
                }),
            )
            .child(card);

        if let Some(edit) = &self.clipboard_phrase_edit {
            let is_new = edit.item_id.is_none();
            let title = if is_new {
                "新增快捷短语"
            } else {
                "修改快捷短语"
            };
            let modal = div()
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .w_full()
                .h_full()
                .occlude()
                .bg(rgba(0x00000066))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, _w, cx| {
                        this.cancel_clipboard_phrase_edit(cx);
                    }),
                )
                .child(
                    div()
                        .w(px(640.))
                        .max_w(relative(0.94))
                        .rounded(px(RADIUS))
                        .bg(rgb(p.panel))
                        .border_1()
                        .border_color(rgb(p.border_hi))
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            |_: &MouseDownEvent, _: &mut Window, cx: &mut gpui::App| {
                                cx.stop_propagation()
                            },
                        )
                        .p(px(18.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(title),
                        )
                        .child(field(
                            "名称（可选，留空时显示内容）",
                            self.clipboard_phrase_name_input.clone(),
                            &p,
                        ))
                        .child(field(
                            "内容",
                            self.clipboard_phrase_content_input.clone(),
                            &p,
                        ))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(6.))
                                .child(small_button(
                                    "clip-phrase-cancel",
                                    "取消",
                                    &p,
                                    cx,
                                    |this, _w, cx| this.cancel_clipboard_phrase_edit(cx),
                                ))
                                .child(small_button(
                                    "clip-phrase-save",
                                    "保存",
                                    &p,
                                    cx,
                                    |this, window, cx| this.save_clipboard_phrase(window, cx),
                                )),
                        ),
                );
            overlay = overlay.child(modal);
        }
        overlay
    }

    fn render_shortcut_capture(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        if !self.capture_open {
            return div().id("shortcut-capture-empty");
        }
        let p = self.palette;
        let (title, desc) = match self.window_capture {
            Some(WindowCaptureField::ArrangeHotkey) => (
                "录制窗口排布快捷键",
                "按下快捷键组合；可只按修饰键（如 Shift），停留片刻自动确认；Esc 取消",
            ),
            Some(WindowCaptureField::AssistHotkey) => (
                "录制窗口辅助快捷键",
                "按下快捷键组合；可只按修饰键（如 Win+Alt），停留片刻自动确认；Esc 取消",
            ),
            None => match self.keymap_capture {
                Some(KeymapCaptureField::SingleFrom) => (
                    "检测单键映射的源按键",
                    "请直接按下要映射的按键；点击空白处或「取消」退出",
                ),
                Some(KeymapCaptureField::SingleTo) => (
                    "检测单键映射的目标按键",
                    "请直接按下目标按键；点击空白处或「取消」退出",
                ),
                Some(KeymapCaptureField::ComboFrom) => (
                    "检测多键映射的源组合键",
                    "请按下至少两个按键的组合（如 Ctrl+Shift+K）；点击空白处或「取消」退出",
                ),
                Some(KeymapCaptureField::ComboTo) => (
                    "检测多键映射的目标按键",
                    "请按下目标按键或组合键（如 Ctrl+C）；点击空白处或「取消」退出",
                ),
                None => ("等待按下快捷键", "按 Esc 取消"),
            },
        };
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
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(p.muted))
                    .child(desc),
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
            .on_modifiers_changed(cx.listener(Self::on_capture_modifiers_changed))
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
        let transparency = self
            .ls
            .transparency
            .clamp(TRANSPARENCY_MIN, TRANSPARENCY_MAX);
        let ratio = (transparency - TRANSPARENCY_MIN) / (TRANSPARENCY_MAX - TRANSPARENCY_MIN);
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
                            .child("窗口透明度（0% 完全不透明，越大越透明）"),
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
                            .child(format!("{}%", (transparency * 100.0).round() as i32)),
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

    fn render_key_echo_transparency_slider(&self, val: u32, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        let val = val.clamp(
            wanx_keymap::KEY_ECHO_TRANSPARENCY_MIN,
            wanx_keymap::KEY_ECHO_TRANSPARENCY_MAX,
        );
        let ratio = val as f32 / wanx_keymap::KEY_ECHO_TRANSPARENCY_MAX as f32;
        let geom = self.key_echo_trans_geom.clone();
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
                            .child("按键透明度（左右拖动调节，0% 完全不透明）"),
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
                    .id("key-echo-trans-track")
                    .relative()
                    .w_full()
                    .h(px(20.))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_echo_trans_down))
                    .on_mouse_move(cx.listener(Self::on_echo_trans_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::on_echo_trans_up))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_echo_trans_up))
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

    /// 「显示快捷键」浮窗透明度滑块：与按键回显透明度滑块同款样式（左右手柄拖动）。
    fn render_defs_popup_transparency_slider(&self, val: u32, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        let val = val.clamp(
            wanx_keymap::DEFS_POPUP_TRANSPARENCY_MIN,
            wanx_keymap::DEFS_POPUP_TRANSPARENCY_MAX,
        );
        let ratio = val as f32 / wanx_keymap::DEFS_POPUP_TRANSPARENCY_MAX as f32;
        let geom = self.defs_popup_trans_geom.clone();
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
                            .child("浮窗透明度（左右拖动调节，0% 完全不透明）"),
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
                    .id("defs-popup-trans-track")
                    .relative()
                    .w_full()
                    .h(px(20.))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_defs_popup_trans_down))
                    .on_mouse_move(cx.listener(Self::on_defs_popup_trans_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::on_defs_popup_trans_up))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_defs_popup_trans_up))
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
            .child(toggle_row(
                "mouse-volume-memory",
                "音量记忆",
                &format!(
                    "记住当前音量并写入配置（当前 {}%）：接入新设备（如耳机）或外部修改音量时自动恢复为记忆值；使用底部滚轮调节音量时同步更新记忆值，全屏暂停时同样暂停",
                    ms.volume_memory_pct
                ),
                ms.volume_memory_enabled,
                &p,
                cx,
                |this, _w, cx| this.toggle_mouse_bool("volume_memory_enabled", cx),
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
            .child(toggle_row(
                "mouse-find-hotkey-enabled",
                "热键连按触发寻找鼠标",
                "在设定的时间窗口内快速连按指定次数热键触发寻找鼠标（默认 Ctrl 双击、窗口 1000ms）",
                ms.find_hotkey_enabled,
                &p,
                cx,
                |this, _w, cx| this.toggle_mouse_bool("find_hotkey_enabled", cx),
            ))
            .child(section_label_small("热键按键", &p))
            .child({
                let mut row = div().flex().items_center().flex_wrap().gap(px(8.));
                for (key, label) in [
                    ("ctrl", "Ctrl"),
                    ("alt", "Alt"),
                    ("shift", "Shift"),
                    ("win", "Win"),
                ] {
                    row = row.child(pill(
                        &format!("mouse-find-hotkey-{key}"),
                        label,
                        ms.find_hotkey_key == key,
                        &p,
                        cx,
                        move |this, _w, cx| this.set_mouse_find_hotkey_key(key, cx),
                    ));
                }
                row
            })
            .child(section_label_small("连按次数", &p))
            .child({
                let mut row = div().flex().items_center().flex_wrap().gap(px(8.));
                for (clicks, label) in [(2u8, "双击"), (3u8, "三击")] {
                    row = row.child(pill(
                        &format!("mouse-find-hotkey-clicks-{clicks}"),
                        label,
                        ms.find_hotkey_clicks == clicks,
                        &p,
                        cx,
                        move |this, _w, cx| this.set_mouse_find_hotkey_clicks(clicks, cx),
                    ));
                }
                row
            })
            .child(stepper_row(
                "mouse-find-hotkey-window",
                "连按时间窗口（300–3000 ms，步进 100 ms）",
                &format!("{} ms", ms.find_hotkey_window_ms),
                &p,
                cx,
                |this, _w, cx| this.bump_mouse_number("find_hotkey_window_ms", -100, cx),
                |this, _w, cx| this.bump_mouse_number("find_hotkey_window_ms", 100, cx),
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

        // ── 暂停 ──
        let pause = div().flex().flex_col().gap(px(10.)).child(toggle_row(
            "mouse-pause-fullscreen",
            "全屏应用时暂停",
            "前台窗口覆盖整个显示器（全屏应用 / 游戏）时暂停滚轮手势与全部特效；桌面与任务栏不计入",
            ms.pause_on_fullscreen,
            &p,
            cx,
            |this, _w, cx| this.toggle_mouse_bool("pause_on_fullscreen", cx),
        ));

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
            .child(card(&p, "暂停", "全屏应用在前台时暂停手势与特效", pause))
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
        let tile_text = |label: &str, value: String, caption: &str, color: u32| -> Div {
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
                        .child(value),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(rgb(p.faint))
                        .child(caption.to_string()),
                )
        };
        let tile = |label: &str, value: u64, color: u32| {
            tile_text(label, group_digits(value), "累计次数", color)
        };

        // ── 鼠标统计 ──
        let total = snapshot.mouse.total;
        let totals = div()
            .flex()
            .gap(px(8.))
            .child(tile("左键", total.left, STATS_SERIES_COLORS[0]))
            .child(tile("中键", total.middle, STATS_SERIES_COLORS[1]))
            .child(tile("右键", total.right, STATS_SERIES_COLORS[2]))
            .child(tile("滚轮", total.wheel, STATS_WHEEL_COLOR));
        let extended = div()
            .flex()
            .gap(px(8.))
            .child(tile_text(
                "移动距离",
                format_distance(total.move_px),
                "按 1000 DPI 物理位移估算",
                0x22d3ee,
            ))
            .child(tile_text(
                "拖拽次数",
                group_digits(total.drags),
                "按住左键移动超过 5px",
                0xf472b6,
            ))
            .child(tile_text(
                "滚轮上滑",
                group_digits(total.wheel_up),
                "累计格数",
                STATS_WHEEL_COLOR,
            ))
            .child(tile_text(
                "滚轮下滑",
                group_digits(total.wheel_down),
                "累计格数",
                0x818cf8,
            ));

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
        let heat = stats_heat_map(&snapshot.mouse, &p);

        let mouse_card = card(
            &p,
            "鼠标统计",
            "记录点击、滚轮方向、移动距离、拖拽次数与屏幕点击热区；历史按本地日期保存在 data/statistics/mouse",
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(toggle_row(
                    "stats-mouse-enabled",
                    "统计鼠标",
                    "记录点击、滚轮方向、移动距离、拖拽次数与点击热区分布",
                    ss.mouse_enabled,
                    &p,
                    cx,
                    |this, _w, cx| this.toggle_stats_bool("mouse", cx),
                ))
                .child(totals)
                .child(extended)
                .child(section_label_small("点击热区分布", &p))
                .child(heat)
                .child(section_label_small("历史趋势", &p))
                .child(range_row)
                .child(legend)
                .child(chart)
                .child(note(
                    "· 折线图仅展示左键 / 中键 / 右键点击趋势，滚轮不计入折线；热区按主屏幕宽高归一化为 16×9 网格；鼠标开关关闭后不再累计新事件，已有历史保持不变。",
                )),
        );

        // ── 键盘统计 ──
        let kb = &snapshot.keyboard;
        let today = wanx_stats::chart::today_epoch_day();
        let today_str = wanx_stats::chart::format_date(today);
        let (wpm_txt, kpm_txt, active_txt) = match kb.typing_speed_on(&today_str) {
            Some((wpm, kpm, active_ms)) => (
                format!("{wpm:.1}"),
                format!("{kpm:.1}"),
                format_duration((active_ms + 500) / 1000),
            ),
            None => ("--".to_string(), "--".to_string(), "0 秒".to_string()),
        };
        let speed_row = div()
            .flex()
            .gap(px(8.))
            .child(tile_text(
                "打字速度 WPM",
                wpm_txt,
                "今日平均，1 词 = 5 键",
                0x34d399,
            ))
            .child(tile_text(
                "按键速度 KPM",
                kpm_txt,
                "今日每分钟按键数",
                0x3b82f6,
            ))
            .child(tile_text(
                "今日活跃打字",
                active_txt,
                "出现按键的时间累计",
                0xf59e0b,
            ));
        let cats = kb.category_totals();
        let cat_row = div()
            .flex()
            .gap(px(8.))
            .child(tile_text(
                "字母键",
                group_digits(cats[0]),
                "A-Z",
                STATS_SERIES_COLORS[0],
            ))
            .child(tile_text(
                "数字键",
                group_digits(cats[1]),
                "主键盘与数字小键盘",
                STATS_SERIES_COLORS[1],
            ))
            .child(tile_text(
                "功能键",
                group_digits(cats[2]),
                "F1-F12、修饰键、方向键等",
                STATS_SERIES_COLORS[2],
            ))
            .child(tile_text(
                "其他键",
                group_digits(cats[3]),
                "标点与符号键",
                STATS_WHEEL_COLOR,
            ));
        let layout_map = stats_keyboard_heatmap(kb, &p);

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
            "记录每个按键的使用次数（长按自动重复只计一次）、打字速度与按键分类；数据保存在 data/statistics/keyboard",
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(toggle_row(
                    "stats-keyboard-enabled",
                    "统计键盘",
                    "记录每个物理按键按下的次数、活跃打字时长与分类统计",
                    ss.keyboard_enabled,
                    &p,
                    cx,
                    |this, _w, cx| this.toggle_stats_bool("keyboard", cx),
                ))
                .child(section_label_small("今日打字速度", &p))
                .child(speed_row)
                .child(section_label_small("按键分类（累计）", &p))
                .child(cat_row)
                .child(section_label_small(
                    "键盘布局热力图（颜色越深使用越多）",
                    &p,
                ))
                .child(layout_map)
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

        // ── 应用统计 ──
        let report = wanx_stats::app_report(&snapshot.apps, self.stats_app_report, today);
        let mut app_kind_row = div().flex().items_center().flex_wrap().gap(px(8.));
        for kind in AppReportKind::ALL {
            app_kind_row = app_kind_row.child(pill(
                &format!("stats-app-report-{}", kind.days()),
                kind.label(),
                self.stats_app_report == kind,
                &p,
                cx,
                move |this, _w, cx| this.set_stats_app_report(kind, cx),
            ));
        }
        let avg_secs = report.total_secs / self.stats_app_report.days().max(1) as u64;
        let report_tiles = div()
            .flex()
            .gap(px(8.))
            .child(tile_text(
                "使用时长",
                format_duration(report.total_secs),
                self.stats_app_report.label(),
                0x34d399,
            ))
            .child(tile_text(
                "应用切换",
                group_digits(report.switches),
                &format!("{} 次", self.stats_app_report.label()),
                0xf97316,
            ))
            .child(tile_text(
                "日均使用",
                format_duration(avg_secs),
                "按时长周期折算",
                0x3b82f6,
            ));
        let app_list = if report.apps.is_empty() {
            empty_hint(
                "暂无应用使用记录，开启统计前台应用并正常使用电脑后即可生成报告。",
                &p,
            )
        } else {
            let max_secs = report
                .apps
                .iter()
                .map(|(_, secs)| *secs)
                .max()
                .unwrap_or(1)
                .max(1);
            let mut list = div().flex().flex_col().gap(px(8.));
            for (name, secs) in report.apps.iter().take(12) {
                let ratio = (*secs as f32 / max_secs as f32).clamp(0.0, 1.0);
                list = list.child(stats_app_row(name, format_duration(*secs), ratio, &p));
            }
            list
        };
        let daily_note = if self.stats_app_report == AppReportKind::Daily {
            None
        } else {
            let parts: Vec<String> = report
                .daily
                .iter()
                .filter(|(_, secs, _)| *secs > 0)
                .map(|(date, secs, sw)| format!("{date} {}（切换 {}）", format_duration(*secs), sw))
                .collect();
            if parts.is_empty() {
                None
            } else {
                Some(note(&format!("· 每日分布：{}", parts.join("；"))))
            }
        };
        let mut app_card_body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(toggle_row(
                "stats-app-stats-enabled",
                "统计前台应用",
                "每秒采样一次当前前台窗口所属进程，累计使用时长与切换次数",
                ss.app_stats_enabled,
                &p,
                cx,
                |this, _w, cx| this.toggle_stats_bool("app_stats", cx),
            ))
            .child(section_label_small("报告周期", &p))
            .child(app_kind_row)
            .child(report_tiles)
            .child(section_label_small("应用使用排行", &p))
            .child(app_list);
        if let Some(daily) = daily_note {
            app_card_body = app_card_body.child(daily);
        }
        let app_card = card(
            &p,
            "应用统计",
            "统计前台应用使用时长与切换次数，生成日报、三天日报、周报、月报；数据保存在 data/statistics/apps",
            app_card_body,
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
            .child(app_card)
    }

    fn render_health(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        let hs = health_settings(&self.config);
        let note = |text: &str| {
            div()
                .text_size(px(11.))
                .text_color(rgb(p.muted))
                .child(text.to_string())
        };

        let sedentary = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(toggle_row(
                "health-sedentary-enabled",
                "启用久坐提醒",
                "持续坐着工作达到设定时长后提醒起身活动",
                hs.sedentary_enabled,
                &p,
                cx,
                |this, _w, cx| this.toggle_health_bool("sedentary", cx),
            ))
            .child(stepper_row(
                "health-sedentary",
                "久坐提醒间隔",
                &format!("每 {} 分钟", hs.sedentary_minutes),
                &p,
                cx,
                |this, _w, cx| this.bump_health_number("sedentary", -5, cx),
                |this, _w, cx| this.bump_health_number("sedentary", 5, cx),
            ))
            .child(field(
                "提醒内容（留空使用默认文案）",
                self.health_sedentary_msg.clone(),
                &p,
            ))
            .child(note(
                "无输入 3–10 分钟视为短暂离席（暂停累计），超过 10 分钟视为起身活动并清零重算。",
            ));

        let continuous = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(toggle_row(
                "health-continuous-enabled",
                "启用连续使用提醒",
                "检测不间断使用电脑的时长，长时间连续使用后提醒休息",
                hs.continuous_enabled,
                &p,
                cx,
                |this, _w, cx| this.toggle_health_bool("continuous", cx),
            ))
            .child(stepper_row(
                "health-continuous",
                "连续使用提醒间隔（步进 1 分钟）",
                &format!("每 {} 分钟", hs.continuous_minutes),
                &p,
                cx,
                |this, _w, cx| this.bump_health_number("continuous", -1, cx),
                |this, _w, cx| this.bump_health_number("continuous", 1, cx),
            ))
            .child(field(
                "提醒内容（留空使用默认文案）",
                self.health_continuous_msg.clone(),
                &p,
            ))
            .child(note(
                "无键盘与鼠标输入 1–2 分钟暂停累计，超过 2 分钟视为一次休息并清零重算。",
            ));

        let eye = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(toggle_row(
                "health-eye-enabled",
                "启用护眼提醒",
                "按设定时长定时提醒远眺、眨眼放松眼睛",
                hs.eye_enabled,
                &p,
                cx,
                |this, _w, cx| this.toggle_health_bool("eye", cx),
            ))
            .child(stepper_row(
                "health-eye",
                "护眼提醒间隔",
                &format!("每 {} 分钟", hs.eye_minutes),
                &p,
                cx,
                |this, _w, cx| this.bump_health_number("eye", -5, cx),
                |this, _w, cx| this.bump_health_number("eye", 5, cx),
            ))
            .child(field(
                "提醒内容（留空使用默认文案）",
                self.health_eye_msg.clone(),
                &p,
            ))
            .child(note("按固定时间间隔提醒，到点后在屏幕右下角弹出护眼提示。"));

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("健康工作"),
            )
            .child(note(
                "所有提醒均以温馨小卡片显示在屏幕右下角，可手动关闭，30 秒倒计时结束后自动关闭。",
            ))
            .child(div().flex().items_center().gap(px(8.)).child(small_button(
                "health-preview-reminder",
                "查看弹窗示例",
                &p,
                cx,
                |_this, _w, _cx| {
                    wanx_health::preview_reminder();
                },
            )))
            .child(card(
                &p,
                "全屏程序",
                "检测到全屏程序（如游戏、全屏视频）或锁屏时冻结计时并收起弹窗，退出后从冻结点继续",
                toggle_row(
                    "health-suppress-fullscreen",
                    "全屏程序运行时暂停提醒",
                    "默认开启；全屏或锁屏时冻结计时且不弹窗，退出后从冻结点继续",
                    hs.suppress_in_fullscreen,
                    &p,
                    cx,
                    |this, _w, cx| this.toggle_health_bool("suppress_fullscreen", cx),
                ),
            ))
            .child(card(
                &p,
                "久坐提醒",
                "定时提醒起身活动，避免长时间保持坐姿",
                sedentary,
            ))
            .child(card(
                &p,
                "连续使用提醒",
                "检测不间断使用情况，提醒适当休息",
                continuous,
            ))
            .child(card(&p, "护眼提醒", "定时提醒放松眼睛，减少视觉疲劳", eye))
    }

    fn render_keymap(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        let ks = keymap_settings(&self.config);
        let note = |text: &str| {
            div()
                .text_size(px(11.))
                .text_color(rgb(p.muted))
                .child(text.to_string())
        };

        let mut single_list = div().flex().flex_col().gap(px(8.));
        if ks.singles.is_empty() {
            single_list = single_list.child(empty_hint("暂无单键映射", &p));
        }
        for (ix, item) in ks.singles.iter().enumerate() {
            let row = div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .rounded(px(RADIUS))
                .bg(rgb(p.panel_2))
                .px(px(10.))
                .py(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(keycap_chip(&keycap_label(&item.from), &p))
                        .child(div().text_size(px(12.)).text_color(rgb(p.muted)).child("→"))
                        .child(keycap_chip(&keycap_label(&item.to), &p)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(keymap_device_tag(&item.device, &p))
                        .child(pill(
                            &format!("keymap-single-toggle-{ix}"),
                            if item.enabled {
                                "已启用"
                            } else {
                                "已停用"
                            },
                            item.enabled,
                            &p,
                            cx,
                            move |this, _w, cx| this.toggle_single_mapping(ix, cx),
                        ))
                        .child(small_button(
                            &format!("keymap-single-del-{ix}"),
                            "删除",
                            &p,
                            cx,
                            move |this, _w, cx| this.on_remove_single_mapping(ix, cx),
                        )),
                );
            single_list = single_list.child(row);
        }

        let mut combo_list = div().flex().flex_col().gap(px(8.));
        if ks.combos.is_empty() {
            combo_list = combo_list.child(empty_hint("暂无多键映射", &p));
        }
        for (ix, item) in ks.combos.iter().enumerate() {
            let mut from_row = div().flex().items_center().gap(px(4.));
            for (kix, key) in item.from.iter().enumerate() {
                if kix > 0 {
                    from_row = from_row
                        .child(div().text_size(px(11.)).text_color(rgb(p.muted)).child("+"));
                }
                from_row = from_row.child(keycap_chip(&keycap_label(key), &p));
            }
            let mut to_row = div().flex().items_center().gap(px(4.));
            for (kix, key) in item.to.iter().enumerate() {
                if kix > 0 {
                    to_row =
                        to_row.child(div().text_size(px(11.)).text_color(rgb(p.muted)).child("+"));
                }
                to_row = to_row.child(keycap_chip(&keycap_label(key), &p));
            }
            let row = div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .rounded(px(RADIUS))
                .bg(rgb(p.panel_2))
                .px(px(10.))
                .py(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(px(6.))
                        .child(from_row)
                        .child(div().text_size(px(12.)).text_color(rgb(p.muted)).child("→"))
                        .child(to_row),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(keymap_device_tag(&item.device, &p))
                        .child(pill(
                            &format!("keymap-combo-toggle-{ix}"),
                            if item.enabled {
                                "已启用"
                            } else {
                                "已停用"
                            },
                            item.enabled,
                            &p,
                            cx,
                            move |this, _w, cx| this.toggle_combo_mapping(ix, cx),
                        ))
                        .child(small_button(
                            &format!("keymap-combo-del-{ix}"),
                            "删除",
                            &p,
                            cx,
                            move |this, _w, cx| this.on_remove_combo_mapping(ix, cx),
                        )),
                );
            combo_list = combo_list.child(row);
        }

        let single_draft_from: Vec<String> = self.keymap_single_from.iter().cloned().collect();
        let single_draft_to: Vec<String> = self.keymap_single_to.iter().cloned().collect();
        let single_has_draft = self.keymap_single_from.is_some() || self.keymap_single_to.is_some();
        let mut single_actions = div().flex().items_center().gap(px(8.));
        if single_has_draft {
            single_actions = single_actions.child(small_button(
                "keymap-single-reset",
                "清空检测",
                &p,
                cx,
                |this, _w, cx| this.reset_keymap_drafts(true, cx),
            ));
        }
        let single_card = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(keymap_capture_box(
                        "keymap-single-from",
                        "源按键",
                        &single_draft_from,
                        "点击后按下一个按键",
                        KeymapCaptureField::SingleFrom,
                        &p,
                        cx,
                    ))
                    .child(
                        div()
                            .pt(px(18.))
                            .flex_none()
                            .text_size(px(14.))
                            .text_color(rgb(p.muted))
                            .child("→"),
                    )
                    .child(keymap_capture_box(
                        "keymap-single-to",
                        "目标按键",
                        &single_draft_to,
                        "点击后按下一个按键",
                        KeymapCaptureField::SingleTo,
                        &p,
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(note("点击方框后在弹窗中直接按下按键，自动识别后两侧都完成后自动添加映射；支持 CapsLock、PrintScreen 等按键；映射会记录本次检测所用的键盘（本机 / 外部）。")),
                    )
                    .child(div().flex_none().child(single_actions)),
            )
            .child(section_label_small("已有单键映射", &p))
            .child(single_list);

        let combo_has_draft =
            !self.keymap_combo_from.is_empty() || !self.keymap_combo_to.is_empty();
        let mut combo_actions = div().flex().items_center().gap(px(8.));
        if combo_has_draft {
            combo_actions = combo_actions.child(small_button(
                "keymap-combo-reset",
                "清空检测",
                &p,
                cx,
                |this, _w, cx| this.reset_keymap_drafts(false, cx),
            ));
        }
        let combo_card = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(keymap_capture_box(
                        "keymap-combo-from",
                        "源组合键（至少两个按键）",
                        &self.keymap_combo_from,
                        "点击后按下组合键，如 Ctrl+Shift+K",
                        KeymapCaptureField::ComboFrom,
                        &p,
                        cx,
                    ))
                    .child(
                        div()
                            .pt(px(18.))
                            .flex_none()
                            .text_size(px(14.))
                            .text_color(rgb(p.muted))
                            .child("→"),
                    )
                    .child(keymap_capture_box(
                        "keymap-combo-to",
                        "目标按键 / 组合键",
                        &self.keymap_combo_to,
                        "点击后按下目标按键或组合键",
                        KeymapCaptureField::ComboTo,
                        &p,
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div().flex_1().min_w(px(0.)).child(note(
                            "点击方框后在弹窗中直接按下组合键自动识别；源组合键至少两个按键，若只有一个按键请使用单键映射。",
                        )),
                    )
                    .child(div().flex_none().child(combo_actions)),
            )
            .child(section_label_small("已有多键映射", &p))
            .child(combo_list);

        // ── 按键回显 ──
        let (mx, my, mw, mh) = Self::echo_marker_bounds(&ks);
        let align_label = wanx_keymap::key_echo_align(ks.key_echo_pos_x).label();
        let screen_origin = self.key_echo_screen_origin.clone();
        let dragging = self.key_echo_pos_drag.is_some();
        let echo_screen = div()
            .relative()
            .w(px(ECHO_SCREEN_W))
            .h(px(ECHO_SCREEN_H))
            .rounded(px(RADIUS))
            .bg(rgb(p.panel_2))
            .border_1()
            .border_color(rgb(p.border_hi))
            .cursor(if dragging {
                gpui::CursorStyle::ClosedHand
            } else {
                gpui::CursorStyle::OpenHand
            })
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_echo_pos_down))
            .on_mouse_move(cx.listener(Self::on_echo_pos_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_echo_pos_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_echo_pos_up))
            .child(
                canvas(
                    move |b, _w, _cx| {
                        screen_origin.set((b.origin.x.into(), b.origin.y.into()));
                    },
                    move |b, _state: (), window, _cx| {
                        let x: f32 = b.origin.x.into();
                        let y: f32 = b.origin.y.into();
                        let w: f32 = b.size.width.into();
                        let h: f32 = b.size.height.into();
                        for ratio in [1.0 / 3.0, 2.0 / 3.0] {
                            window.paint_quad(fill(
                                Bounds::new(
                                    gpui::point(px(x + w * ratio), px(y)),
                                    gpui::size(px(1.0), px(h)),
                                ),
                                rgb(p.border),
                            ));
                            window.paint_quad(fill(
                                Bounds::new(
                                    gpui::point(px(x), px(y + h * ratio)),
                                    gpui::size(px(w), px(1.0)),
                                ),
                                rgb(p.border),
                            ));
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .child(
                div()
                    .absolute()
                    .left(px(10.))
                    .top(px(8.))
                    .text_size(px(11.))
                    .text_color(rgb(p.faint))
                    .child(format!(
                        "屏幕（拖动「位置」元素设置回显区域 · 当前：{align_label}）"
                    )),
            )
            .child(
                div()
                    .absolute()
                    .left(px(mx))
                    .top(px(my))
                    .w(px(mw))
                    .h(px(mh))
                    .rounded(px(RADIUS))
                    .border_1()
                    .border_color(rgb(p.accent))
                    .bg(rgb(p.accent_dim))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.))
                    .text_color(rgb(p.accent))
                    .child("位置"),
            );
        let key_echo_card = card(
            &p,
            "按键回显",
            "按键时以键帽样式在屏幕指定区域显示按键 / 组合键；「位置」元素可在模拟屏幕内自由拖动（不吸附），实际回显跟随「位置」拖动到的实际位置显示，并按所在分区左 1/3 左对齐、中间 1/3 居中对齐、右 1/3 右对齐，最多同时显示 5 个，超时渐隐，边框跟随主题色",
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(toggle_row(
                    "keymap-key-echo-enabled",
                    "按键回显",
                    "按下任意按键时短暂显示按键名称（组合键显示如 Ctrl + Shift + K），不抢焦点且鼠标可穿透",
                    ks.key_echo_enabled,
                    &p,
                    cx,
                    |this, _w, cx| this.toggle_keymap_echo(cx),
                ))
                .child(toggle_row(
                    "keymap-key-echo-avoid-fullscreen",
                    "全屏避让",
                    "当前台窗口处于全屏（游戏、全屏视频等）时不显示按键回显，避免遮挡画面（默认开启）",
                    ks.key_echo_avoid_fullscreen,
                    &p,
                    cx,
                    |this, _w, cx| this.toggle_keymap_echo_avoid_fullscreen(cx),
                ))
                .child(stepper_row(
                    "keymap-echo-size",
                    &format!(
                        "按键显示大小（{}–{} px，步进 {} px）",
                        wanx_keymap::KEY_ECHO_SIZE_MIN,
                        wanx_keymap::KEY_ECHO_SIZE_MAX,
                        wanx_keymap::KEY_ECHO_SIZE_STEP
                    ),
                    &format!("{} px", ks.key_echo_size_px),
                    &p,
                    cx,
                    |this, _w, cx| {
                        this.bump_keymap_echo_number(
                            "echo_size",
                            -(wanx_keymap::KEY_ECHO_SIZE_STEP as i32),
                            cx,
                        )
                    },
                    |this, _w, cx| {
                        this.bump_keymap_echo_number(
                            "echo_size",
                            wanx_keymap::KEY_ECHO_SIZE_STEP as i32,
                            cx,
                        )
                    },
                ))
                .child(stepper_row(
                    "keymap-echo-duration",
                    &format!(
                        "回显时间（{}–{} ms，步进 {} ms）",
                        wanx_keymap::KEY_ECHO_DURATION_MIN_MS,
                        wanx_keymap::KEY_ECHO_DURATION_MAX_MS,
                        wanx_keymap::KEY_ECHO_DURATION_STEP_MS
                    ),
                    &format!("{} ms", ks.key_echo_duration_ms),
                    &p,
                    cx,
                    |this, _w, cx| {
                        this.bump_keymap_echo_number(
                            "echo_duration",
                            -(wanx_keymap::KEY_ECHO_DURATION_STEP_MS as i32),
                            cx,
                        )
                    },
                    |this, _w, cx| {
                        this.bump_keymap_echo_number(
                            "echo_duration",
                            wanx_keymap::KEY_ECHO_DURATION_STEP_MS as i32,
                            cx,
                        )
                    },
                ))
                .child(self.render_key_echo_transparency_slider(ks.key_echo_transparency, cx))
                .child(section_label_small("显示位置（在模拟屏幕内拖动「位置」元素）", &p))
                .child(echo_screen),
        );

        // ── 快捷键定义 ──
        // 「显示快捷键定义」开关（原在按键回显卡片中）。
        let defs_toggle = toggle_row(
            "keymap-defs-show",
            "显示快捷键定义",
            "在按键键帽后并排显示快捷键作用键帽（样式与按键一致）：优先显示当前软件的自定义定义，其次 Windows 系统快捷键，都没有时仅显示按键",
            ks.key_echo_show_defs,
            &p,
            cx,
            |this, _w, cx| this.toggle_keymap_show_defs(cx),
        );
        // 「显示快捷键」全局快捷键：按下后在当前屏幕居中弹出前台软件的快捷键列表。
        let show_defs_shortcut = self.config.tool("keymap_show_defs").shortcut.clone();
        let defs_shortcut_desc = section_label_small(
            "显示快捷键（按下后在当前操作的屏幕正中弹出前台软件的快捷键列表；浮窗固定居中、不可拖动，大小与列数随快捷键数量自动铺满屏幕；再次按下或点击浮窗任意位置关闭）",
            &p,
        );
        let defs_popup_slider =
            self.render_defs_popup_transparency_slider(ks.defs_popup_transparency, cx);
        let defs_shortcut_bar = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(render_keycaps(&p, show_defs_shortcut.as_deref()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(small_button(
                        "keymap-defs-shortcut-default",
                        "默认快捷键",
                        &p,
                        cx,
                        |this, _w, cx| this.reset_default_shortcut("keymap_show_defs", cx),
                    ))
                    .child(small_button(
                        "keymap-defs-shortcut-set",
                        "设置快捷键",
                        &p,
                        cx,
                        |this, window, cx| {
                            this.begin_shortcut_capture("keymap_show_defs", window, cx)
                        },
                    )),
            );
        let defs_buttons = div()
            .flex()
            .gap(px(8.))
            .child(small_button(
                "keymap-defs-import",
                "导入",
                &p,
                cx,
                |this, _w, cx| this.on_import_hotkey_defs(cx),
            ))
            .child(small_button(
                "keymap-defs-export",
                "导出",
                &p,
                cx,
                |this, _w, cx| this.on_export_hotkey_defs(cx),
            ))
            .child(small_button(
                "keymap-defs-template",
                "保存模板",
                &p,
                cx,
                |this, _w, cx| this.on_save_hotkey_template(cx),
            ));
        // 宫格模式：第一张卡片固定为 Windows 系统快捷键，其余按导入的软件逐行 5 张排布，
        // 卡片只显示软件名与条目数，不显示具体快捷键内容；点击卡片打开编辑二级窗体。
        let def_card_btn = |id: String,
                            title: String,
                            subtitle: String,
                            app_key: String,
                            cx: &mut Context<SettingsView>|
         -> Stateful<Div> {
            div()
                .id(SharedString::from(id))
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(RADIUS))
                .bg(rgb(p.panel_2))
                .border_1()
                .border_color(rgb(p.border_hi))
                .cursor_pointer()
                .hover(move |s| s.border_color(rgb(p.accent)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                    this.open_hotkey_editor(app_key.clone(), cx);
                }))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.text))
                        .text_ellipsis()
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(rgb(p.faint))
                        .text_ellipsis()
                        .child(subtitle),
                )
        };
        let mut cards: Vec<Stateful<Div>> = Vec::new();
        let windows_override = ks
            .hotkey_defs
            .iter()
            .find(|d| d.app == "windows")
            .map(|d| d.entries.len())
            .unwrap_or(0);
        cards.push(def_card_btn(
            "hotkey-def-card-windows".into(),
            "Windows".into(),
            if windows_override > 0 {
                format!("系统快捷键 · {} 条", windows_override)
            } else {
                format!(
                    "系统快捷键 · 内置 {} 条",
                    wanx_keymap::hotkey::WINDOWS_HOTKEYS.len()
                )
            },
            "windows".into(),
            cx,
        ));
        for def in ks.hotkey_defs.iter().filter(|d| d.app != "windows") {
            let title = if def.name.is_empty() {
                def.app.clone()
            } else {
                def.name.clone()
            };
            let subtitle = if def.name.is_empty() {
                format!("{} 条", def.entries.len())
            } else {
                format!("{} · {} 条", def.app, def.entries.len())
            };
            cards.push(def_card_btn(
                format!("hotkey-def-card-{}", def.app),
                title,
                subtitle,
                def.app.clone(),
                cx,
            ));
        }
        let mut defs_grid = div().flex().flex_col().gap(px(8.));
        let mut rest = cards.into_iter();
        loop {
            let group: Vec<Stateful<Div>> = rest.by_ref().take(5).collect();
            if group.is_empty() {
                break;
            }
            let mut row = div().flex().gap(px(8.)).w_full();
            for c in group {
                row = row.child(c);
            }
            defs_grid = defs_grid.child(row);
        }
        let defs_card = card(
            &p,
            "快捷键定义",
            "按软件（exe 文件名）维护快捷键作用，通过 JSON 文件导入 / 导出；点击软件卡片可在二级窗体中增加、删除、修改其快捷键定义",
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(defs_toggle)
                .child(defs_shortcut_desc)
                .child(defs_shortcut_bar)
                .child(defs_popup_slider)
                .child(defs_buttons)
                .child(defs_grid),
        );

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("键盘工具"),
            )
            .child(note("按键通过自动检测识别，无需手动输入。单键映射将一个按键映射为另一个按键（如 CapsLock → Esc）；多键映射将按键组合映射为另一个按键或组合键（如 Ctrl+Shift+K → Ctrl+C）。"))
            .child(card(
                &p,
                "单键映射",
                "将一个按键映射为另一个按键，例如 CapsLock → Esc",
                single_card,
            ))
            .child(card(
                &p,
                "多键映射",
                "将多个按键的组合映射为另一个按键或组合键，例如 Ctrl+Shift+K → Ctrl+C",
                combo_card,
            ))
            .child(key_echo_card)
            .child(defs_card)
    }

    fn render_clipboard(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        let cs = clipboard_settings(&self.config);
        let root = wanx_clipboard::data_root();
        let note = |text: &str| {
            div()
                .text_size(px(11.))
                .text_color(rgb(p.muted))
                .child(text.to_string())
        };

        // ── 呼出快捷键 ──
        let shortcut = self.config.tool(wanx_clipboard::TOOL_ID).shortcut.clone();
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
                        "clipboard-shortcut-default",
                        "默认快捷键",
                        &p,
                        cx,
                        |this, _w, cx| this.reset_default_shortcut(wanx_clipboard::TOOL_ID, cx),
                    ))
                    .child(small_button(
                        "clipboard-shortcut-set",
                        "设置快捷键",
                        &p,
                        cx,
                        |this, window, cx| {
                            this.begin_shortcut_capture(wanx_clipboard::TOOL_ID, window, cx)
                        },
                    )),
            );

        // ── 行为设置 ──
        let behaviour = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(toggle_row(
                "clipboard-replace-win-v",
                "替换 Win+V 热键",
                "开启后按 Win+V 改为呼出自实现剪贴板面板，替代系统剪贴板历史",
                cs.replace_win_v,
                &p,
                cx,
                |this, _w, cx| this.toggle_clipboard_bool("replace_win_v", cx),
            ))
            .child(stepper_row(
                "clipboard-max-items",
                "剪贴板显示最大数量",
                &format!("{} 条", cs.max_items),
                &p,
                cx,
                |this, _w, cx| this.bump_clipboard_max_items(-10, cx),
                |this, _w, cx| this.bump_clipboard_max_items(10, cx),
            ))
            .child(note("记录复制的文本、图片、视频地址、目录路径与文件；超出最大数量时自动移除最旧的非短语记录。"));

        // ── 清除剪贴板（二次确认）──
        let history = wanx_clipboard::history_count(&root);
        let clear_area = if self.clipboard_clear_confirm {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(p.red))
                        .child(format!(
                            "确认清除剪贴板中的 {history} 条自动记录？自定义短语与各分组内容不会被修改。"
                        )),
                )
                .child(small_button(
                    "clipboard-clear-cancel",
                    "取消",
                    &p,
                    cx,
                    |this, _w, cx| this.on_clear_clipboard_cancel(cx),
                ))
                .child(small_button(
                    "clipboard-clear-confirm",
                    "确认清除",
                    &p,
                    cx,
                    |this, _w, cx| this.on_clear_clipboard_confirm(cx),
                ))
        } else {
            div().flex().items_center().gap(px(10.)).child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(p.muted))
                    .child(format!("当前自动记录 {history} 条")),
            )
        };
        let clear_content = div().flex().flex_col().gap(px(10.)).child(clear_area);
        let clear_action = if self.clipboard_clear_confirm {
            None
        } else {
            Some(div().flex().child(small_button(
                "clipboard-clear",
                "清除剪贴板",
                &p,
                cx,
                |this, _w, cx| this.on_clear_clipboard_request(cx),
            )))
        };
        let clear_card = card(
            &p,
            "清除剪贴板",
            "清除自动记录的剪贴板历史；不会修改分组结构与自定义短语",
            clear_content,
        );
        let clear_card = if let Some(action) = clear_action {
            clear_card.child(action)
        } else {
            clear_card
        };

        // ── 分组与自定义短语（统一在分组配置窗口中管理，避免与本页重复）──
        let groups_card_content = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(note(
                "分组管理、快捷短语的新增 / 修改 / 删除 / 导出等操作统一在分组配置窗口中完成；与剪贴板面板右上角的设置按钮打开的是同一个窗口。",
            ))
            .child(
                div().flex().child(small_button(
                    "clipboard-open-group-settings",
                    "打开分组和自定义短语配置",
                    &p,
                    cx,
                    |this, window, cx| this.open_clipboard_settings(window, cx),
                )),
            );

        // ── 页面组装 ──
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("剪贴板"),
            )
            .child(card(
                &p,
                "呼出快捷键",
                "按下快捷键在光标输入位置呼出剪贴板面板；面板中 Tab 切换分组、↑/↓ 选择、Enter 确认、Ctrl+1-9 快选",
                shortcut_bar,
            ))
            .child(card(
                &p,
                "行为设置",
                "自定义剪贴板采集与面板显示",
                behaviour,
            ))
            .child(clear_card)
            .child(card(
                &p,
                "分组与自定义短语",
                "分组内容可添加自定义短语，并可复制到其他分组（值复制，删除互不影响）",
                groups_card_content,
            ))
            .child(note(&format!(
                "数据目录：{}",
                root.display()
            )));
        if let Some(notice) = &self.clipboard_notice {
            body = body.child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(p.accent))
                    .child(notice.clone()),
            );
        }
        body
    }

    /// 截图页隐藏快捷键项（截图翻译 / 快速贴图 / 文件贴图 / 上一个贴图）的快捷键操作条。
    fn render_todo(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        let ts = todo_settings(&self.config);
        let note = |text: &str| {
            div()
                .text_size(px(11.))
                .text_color(rgb(p.muted))
                .child(text.to_string())
        };
        let dock = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(pill(
                        "todo-dock-left",
                        "屏幕左侧",
                        ts.dock_side == wanx_todo::DockSide::Left,
                        &p,
                        cx,
                        |this, _w, cx| this.set_todo_dock_side(wanx_todo::DockSide::Left, cx),
                    ))
                    .child(pill(
                        "todo-dock-right",
                        "屏幕右侧",
                        ts.dock_side == wanx_todo::DockSide::Right,
                        &p,
                        cx,
                        |this, _w, cx| this.set_todo_dock_side(wanx_todo::DockSide::Right, cx),
                    )),
            )
            .child(note(
                "切换贴边位置后，胶囊、菜单与编辑窗口立即移动到对应一侧。",
            ));
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("待办记事"),
            )
            .child(note(
                "单击贴边胶囊展开 / 收起小胶囊；右键胶囊打开管理菜单（失去焦点自动关闭）；点击小胶囊打开对象编辑窗口。",
            ))
            .child(card(
                &p,
                "贴边位置",
                "选择小胶囊贴靠屏幕的左侧或右侧边缘",
                dock,
            ))
            .child(card(
                &p,
                "全屏避让",
                "检测到全屏程序（如游戏、全屏视频）运行时自动隐藏贴边胶囊，退出全屏后恢复显示",
                toggle_row(
                    "todo-hide-fullscreen",
                    "全屏程序运行时隐藏胶囊",
                    "默认开启；隐藏期间待办内容与数据保持不变",
                    ts.hide_in_fullscreen,
                    &p,
                    cx,
                    |this, _w, cx| this.toggle_todo_bool("hide_fullscreen", cx),
                ),
            ))
            .child(card(
                &p,
                "使用说明",
                "",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(note(
                        "· 左键点击主胶囊：展开或收起所有勾选显示的小胶囊（固定宽高、间隔 15px），再次点击收起。",
                    ))
                    .child(note(
                        "· 右键点击主胶囊：打开管理菜单，可新建待办 / 记事、切换显示选框或删除（删除需二次确认）；点击列表项打开编辑窗口，底部「关闭」收起菜单。",
                    ))
                    .child(note(
                        "· 每个待办是一个待办列表，每个记事是一份记事文件；点击小胶囊打开对应编辑窗口，置顶后不随失焦关闭。",
                    ))
                    .child(note(
                        "· 编辑窗口可拖动标题栏移动、从右下角拖动调整大小，位置与大小按对象记住；鼠标悬停小胶囊向左展开「✕」可快速隐藏该项。",
                    ))
                    .child(note(
                        "· 胶囊、菜单与编辑窗口始终置顶且不占任务栏；数据保存在运行目录 data/todo/state.json。",
                    )),
            ))
    }

    fn shot_shortcut_bar(
        &self,
        tool_id: &'static str,
        prefix: &'static str,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette;
        let shortcut = self.config.tool(tool_id).shortcut.clone();
        let default_id = SharedString::from(format!("{prefix}-default"));
        let set_id = SharedString::from(format!("{prefix}-set"));
        div()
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
                    .child(
                        div()
                            .id(default_id)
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
                            .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                this.reset_default_shortcut(tool_id, cx);
                            }))
                            .child("默认快捷键"),
                    )
                    .child(
                        div()
                            .id(set_id)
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
                                this.begin_shortcut_capture(tool_id, window, cx);
                            }))
                            .child("设置快捷键"),
                    ),
            )
    }

    /// 渲染指定方向离线翻译模型的下载状态行（截图翻译与翻译工具共用同一状态机）。
    fn model_status_row(
        &self,
        lang: wanx_shot::translate::Lang,
        btn_id: &'static str,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette;
        let label = match lang {
            wanx_shot::translate::Lang::EnZh => "英译中 en-zh",
            wanx_shot::translate::Lang::ZhEn => "中译英 zh-en",
        };
        let status = wanx_shot::translate::model_status_for(lang);
        let size_mb = wanx_shot::translate::model_size_mb(lang);
        let (status_text, status_color, can_download, download_label) = match &status {
            wanx_shot::translate::ModelStatus::Ready => (
                format!("{label}：已下载（约 {size_mb} MB）"),
                p.text,
                false,
                "下载模型",
            ),
            wanx_shot::translate::ModelStatus::Missing => (
                format!("{label}：未下载（约 {size_mb} MB）"),
                p.text_dim,
                true,
                "下载模型",
            ),
            wanx_shot::translate::ModelStatus::Downloading { done, total } => {
                let pct = status.percent();
                (
                    format!(
                        "{label}：下载中 {}%（{:.1} / {:.1} MB）",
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
                format!("{label}：下载失败：{e}"),
                0xF87171,
                true,
                "重试下载",
            ),
        };
        let mut col = div().flex().flex_col().gap(px(2.)).child(
            div()
                .text_size(px(12.))
                .text_color(rgb(status_color))
                .child(status_text),
        );
        if matches!(
            status,
            wanx_shot::translate::ModelStatus::Downloading { .. }
        ) {
            col = col.child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(p.muted))
                    .child("模型在后台下载，截图翻译与查词工具中的状态实时同步。"),
            );
        }
        let mut row = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(div().flex_1().min_w(px(0.)).child(col));
        if can_download {
            row = row.child(div().flex_none().child(small_button(
                btn_id,
                download_label,
                &p,
                cx,
                move |this, _w, cx| this.start_translate_download_for(lang, cx),
            )));
        }
        row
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
        for mode in wanx_shot::ColorMode::ALL {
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
                .child(self.model_status_row(
                    wanx_shot::translate::Lang::EnZh,
                    "shot-translate-download-en-zh",
                    cx,
                ))
                .child(self.model_status_row(
                    wanx_shot::translate::Lang::ZhEn,
                    "shot-translate-download-zh-en",
                    cx,
                ))
                .child(note(
                    "· 框选完成即自动贴图并原位翻译显示，无需点击确定或其他确认；OCR 识别后会按原文文字位置把相邻行归并成段落，再按原段落区域重新断行、左对齐并统一字号/标点，优化中文排版后显示译文。若尚未下载 en-zh 离线翻译模型（约 56 MB），贴图中央仅显示「未下载翻译模型，请到设置中下载」，请在上方下载模型后再使用。模型由应用程序按需下载到缓存目录，exe 不打包模型文件。",
                ))
                .child(note(
                    "· 推理复用 Windows 11 自带的 onnxruntime.dll 与系统 OCR，无需额外安装运行库；翻译完成后可在贴图右键菜单切换「显示译文」查看原文。贴图上的 OCR 文字选择跟随当前画面：显示译文时识别译文，切回原文时识别原图文字。截图翻译与查词工具共享同一模型下载状态。",
                )),
        );

        // ── 屏幕标注（Alt + Q） ──
        let annot_card = card(
            &p,
            "屏幕标注",
            "在屏幕上直接绘制，所有绘制内容可穿透；工具参考屏幕截图实际像素绘制（非对象绘制），橡皮擦支持局部擦除",
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(section_label_small("屏幕标注快捷键", &p))
                .child(self.shot_shortcut_bar(
                    wanx_shot::ANNOTATION_TOOL_ID,
                    "shot-annotation",
                    cx,
                ))
                .child(toggle_row(
                    "shot-backup-annot",
                    "备份屏幕标注",
                    "保存标注时额外备份一份到运行目录 data/screenshot/annotation 下（按所选格式与质量）",
                    ss.backup_annot,
                    &p,
                    cx,
                    |this, _w, cx| this.toggle_shot_bool("backup_annot", cx),
                ))
                .child(note(
                    "· 默认 Alt + Q 呼出标注工具栏，工具栏可拖动并记住位置；绘制内容位于全屏透明穿透层上，不遮挡下层鼠标操作。工具栏提供：矩形、圆形、直线、荧光笔、箭头、马赛克、文字、序号、橡皮擦（局部擦除像素，不删除对象），以及白板、清屏、保存、关闭。",
                ))
                .child(note(
                    "· 白板在绘制内容底部铺设一层纯色板盖住屏幕内容，所有绘制内容始终显示在白板之上；清屏仅清除绘制内容；保存弹出目录选择将当前屏幕标注画面保存；关闭清屏并销毁标注窗口。",
                )),
        );

        let pin_shortcut_card = card(
            &p,
            "快捷贴图",
            "无需进入标注工具栏：快速贴图框选后直接贴图；文件贴图针对资源管理器中选中的图片文件；上一个贴图再次贴出贴图历史中的最后一张图片",
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(section_label_small(
                    "快速贴图（框选区域或单击窗口后直接贴图，跳过工具栏绘制步骤）",
                    &p,
                ))
                .child(self.shot_shortcut_bar(
                    wanx_shot::QUICK_PIN_TOOL_ID,
                    "shot-quick-pin",
                    cx,
                ))
                .child(section_label_small(
                    "文件贴图（在资源管理器中选中图片文件后按下，直接贴图到屏幕）",
                    &p,
                ))
                .child(self.shot_shortcut_bar(
                    wanx_shot::FILE_PIN_TOOL_ID,
                    "shot-file-pin",
                    cx,
                ))
                .child(section_label_small(
                    "上一个贴图（把贴图历史中的最后一张图片再次贴到屏幕）",
                    &p,
                ))
                .child(self.shot_shortcut_bar(
                    wanx_shot::LAST_PIN_TOOL_ID,
                    "shot-last-pin",
                    cx,
                ))
                .child(note(
                    "· 快速贴图默认 Ctrl+F1：按住快捷键拖选区域或单击高亮窗口，松开后直接把选区贴到屏幕；文件贴图默认 Alt+F2：仅在选中图片文件时生效，未选中文件或非图片文件时不执行任何操作；上一个贴图默认 Ctrl+F2：读取贴图历史中最近的一张（保留最近 50 张，记录截图贴图与文件贴图）。",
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
                    .child("屏幕工具"),
            )
            .child(capture_card)
            .child(pin_shortcut_card)
            .child(translate_card)
            .child(annot_card)
            .child(gif_card)
            .child(video_card)
    }

    /// 翻译工具（Alt + A）独立设置页：设置项不再重复放在屏幕工具中。
    fn render_translate_tool(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        let note = |text: &str| {
            div()
                .text_size(px(11.))
                .text_color(rgb(p.muted))
                .child(text.to_string())
        };
        let translate_tool_card = card(
            &p,
            "查词工具",
            "内置汉英双向词典：双向显示英文音标并支持喇叭朗读；词典未收录时回退本地离线翻译模型",
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(section_label_small("查词工具快捷键", &p))
                .child(self.shot_shortcut_bar(
                    wanx_shot::TRANSLATE_PANEL_TOOL_ID,
                    "shot-translate-panel",
                    cx,
                ))
                .child(section_label_small("离线回退模型（与截图翻译实时同步）", &p))
                .child(self.model_status_row(
                    wanx_shot::translate::Lang::ZhEn,
                    "shot-translate-panel-download-zh-en",
                    cx,
                ))
                .child(self.model_status_row(
                    wanx_shot::translate::Lang::EnZh,
                    "shot-translate-panel-download-en-zh",
                    cx,
                ))
                .child(note(
                    "· 默认 Alt + A 呼出翻译面板；面板可拖动并记住位置，右下角小手柄可拖动缩放并记住尺寸。内置词典以压缩二进制内嵌于 exe（约 4.1 MB，约 12 万词条 + 英→中反查索引，含英文音标），不占用额外磁盘文件；常见英文词直接查词典出中文，无需模型；查词结果按「中文 / 单词 / 音标」三行显示，音标后带喇叭图标，英文点击使用内嵌的 Chotu-TTS 模型（权重约 1 MB，随发布包内嵌，离线推理复用系统 onnxruntime.dll），中文使用系统语音；英译汉的中文词条下同样显示英文音标与喇叭。",
                ))
                .child(note(
                    "· 词典未命中时直接显示离线模型的翻译全文，并在结果末尾放置喇叭图标；模型为 Bergamot int8（zh-en / en-zh 按需在线下载，由应用缓存管理，不上传任何输入内容），与截图翻译共享，切换方向时释放旧模型以控制内存。",
                ))
                .child(div().flex().items_center().child(small_button(
                    "open-translate-model-dir",
                    "打开模型位置",
                    &p,
                    cx,
                    |this, _w, cx| {
                        let dir = wanx_core::Config::tool_cache_dir(wanx_shot::TOOL_ID)
                            .join("models")
                            .to_string_lossy()
                            .to_string();
                        this.open_folder(dir, cx)
                    },
                ))),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("查词工具"),
            )
            .child(translate_tool_card)
    }

    fn render_launcher(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette;
        // MFT 加速依赖管理员权限：未以管理员身份启动时开关置灰不可用。
        let admin = wanx_core::autostart::is_elevated();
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

        // ── 快捷目录：宫格图标（图标 / 名称两行 / 移除按钮），布局与快速启动项一致 ──
        let mut quick_dir_rows = div()
            .id("settings-quick-dir-rows")
            .flex()
            .flex_wrap()
            .gap(px(QUICK_GAP));
        for (ix, d) in ls.quick_dirs.iter().enumerate() {
            let ix_copy = ix;
            let icon = wanx_launcher::icon_for_render(&d.path);
            quick_dir_rows = quick_dir_rows.child(grid_tile(
                format!("quick-dir-{ix}"),
                &d.name,
                icon,
                &p,
                "-",
                cx,
                move |this, _w, cx| this.on_remove_quick_dir(ix_copy, cx),
            ));
        }
        if ls.quick_dirs.is_empty() {
            quick_dir_rows = quick_dir_rows.child(empty_hint("暂无快捷目录", &p));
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
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(12.))
                            .child(setting_cell(toggle_row_state(
                                "scope-mft",
                                "NTFS MFT 加速",
                                if !admin {
                                    "未以管理员身份启动，暂不可用；可在「系统设置 → 运行行为」开启“以管理员身份启动”"
                                } else if wanx_launcher::mft::available() {
                                    "优先读取 NTFS MFT/USN 生成索引；当前已具备管理员权限"
                                } else {
                                    "优先读取 NTFS MFT/USN 生成索引；当前卷未启用 USN 更改日志，将回退目录扫描"
                                },
                                ls.search_mft,
                                admin,
                                &p,
                                cx,
                                |this, _w, cx| this.toggle_launcher_bool("search_mft", cx),
                            )))
                            .child(setting_cell(toggle_row(
                                "scope-devlibs",
                                "排除开发库",
                                "跳过 node_modules、.git、.pip 等开发依赖 / 缓存目录；关闭后这些目录内的文件也会被索引",
                                ls.exclude_dev_libs,
                                &p,
                                cx,
                                |this, _w, cx| this.toggle_launcher_bool("exclude_dev_libs", cx),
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
                "快捷目录",
                "在启动器「快捷目录」选项卡中以宫格展示所选文件夹，点击即可打开；同时加入搜索范围",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(quick_dir_rows)
                    .child(
                        div().flex().items_center().gap(px(8.)).child(small_button(
                            "browse-quick-dir",
                            "选择文件夹…",
                            &p,
                            cx,
                            |this, _w, cx| this.on_browse_quick_dir(cx),
                        )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap(px(8.))
                            .child(div().flex_1().min_w(px(0.)).child(field(
                                "目录路径",
                                self.quick_dir_input.clone(),
                                &p,
                            )))
                            .child(small_button(
                                "add-quick-dir",
                                "添加",
                                &p,
                                cx,
                                |this, window, cx| this.on_add_quick_dir(None, window, cx),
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
            .child(self.render_clipboard_settings_overlay(cx))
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

/// 把鼠标累计像素折算为距离文本（按 96 DPI：1px ≈ 0.2646mm）。
fn format_distance(px: u64) -> String {
    if px == 0 {
        return "0 米".into();
    }
    let meters = px as f64 * 0.000_264_583_3;
    if meters < 1.0 {
        return format!("{px} 像素");
    }
    if meters < 1000.0 {
        format!("{meters:.1} 米")
    } else {
        format!("{:.2} 千米", meters / 1000.0)
    }
}

/// 把秒数格式化为友好的中文时长文本。
fn format_duration(secs: u64) -> String {
    if secs < 60 {
        return format!("{secs} 秒");
    }
    let mins = secs / 60;
    if mins < 60 {
        return format!("{mins} 分 {} 秒", secs % 60);
    }
    let hours = mins / 60;
    if hours < 24 {
        return format!("{hours} 小时 {} 分", mins % 60);
    }
    format!("{} 天 {} 小时", hours / 24, hours % 24)
}

/// 屏幕点击热区：把累计点击按 16×9 网格渲染为色块热力图。
fn stats_heat_map(stats: &wanx_stats::MouseStats, p: &Palette) -> Div {
    let total_clicks: u64 = stats.heat.iter().sum();
    if total_clicks == 0 {
        return empty_hint(
            "暂无点击记录，开启统计鼠标后点击任意位置即可生成热区分布。",
            p,
        );
    }
    let max = stats.heat.iter().copied().max().unwrap_or(1).max(1);
    let mut grid = div().w_full().flex().flex_col().gap(px(3.));
    for row in 0..wanx_stats::HEAT_ROWS {
        let mut line = div().w_full().flex().gap(px(3.));
        for col in 0..wanx_stats::HEAT_COLS {
            let n = stats.heat_at(row * wanx_stats::HEAT_COLS + col);
            let ratio = (n as f32 / max as f32).clamp(0.0, 1.0).sqrt();
            let color = if n == 0 {
                p.panel_3
            } else {
                mix_color(p.panel_3, p.accent, ratio.max(0.18))
            };
            line = line.child(div().flex_1().h(px(16.)).rounded(px(2.)).bg(rgb(color)));
        }
        grid = grid.child(line);
    }
    div()
        .w_full()
        .rounded(px(RADIUS))
        .bg(rgb(p.panel_2))
        .border_1()
        .border_color(rgb(p.border))
        .p(px(10.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(grid)
        .child(
            div()
                .text_size(px(10.))
                .text_color(rgb(p.faint))
                .child(format!(
                    "点击热区：按主屏幕宽高均匀划分为 {}×{} 网格，累计 {} 次点击（颜色越深点击越集中）。",
                    wanx_stats::HEAT_COLS,
                    wanx_stats::HEAT_ROWS,
                    group_digits(total_clicks)
                )),
        )
}

/// 键盘布局热力图：按完整 104 键 `KEYBOARD_LAYOUT` 标准键宽与使用次数着色。
///
/// 以固定的 1u 像素宽度累加定位，不使用 flex gap，保证所有行左右严格对齐。
fn stats_keyboard_heatmap(kb: &wanx_stats::KeyboardStats, p: &Palette) -> Div {
    // UNIT 取 4 的倍数：所有键宽（1、1.25、1.5、2.5 等）换算后都是整数像素，
    // 避免小数像素在不同行被四舍五入到不同位置，导致数字小键盘等区域上下错位。
    const UNIT: f32 = 28.0;
    const KEY_H: f32 = 28.0;
    const KEY_PAD: f32 = 1.5;
    const ROW_GAP: f32 = 3.0;
    let max = kb.keys.values().copied().max().unwrap_or(0).max(1);
    let max_units = wanx_stats::KEYBOARD_LAYOUT
        .iter()
        .map(|row| row.iter().map(|c| c.width).sum::<f32>())
        .fold(0.0_f32, f32::max);
    let mut board = div()
        .flex()
        .flex_col()
        .gap(px(ROW_GAP))
        .w(px(max_units * UNIT));
    for row in wanx_stats::KEYBOARD_LAYOUT {
        let mut line = div().flex().flex_row().items_center().w_full();
        for cap in row.iter() {
            // 每个按键（含占位空隙）占据固定标准宽度，保证各行与主键区 / 编辑区 / 数字区对齐。
            let cell_w = cap.width * UNIT;
            if cap.label.is_empty() {
                line = line.child(div().w(px(cell_w)).h(px(KEY_H)).flex_none());
                continue;
            }
            let count = kb.keys.get(cap.label).copied().unwrap_or(0);
            let ratio = (count as f32 / max as f32).clamp(0.0, 1.0).sqrt();
            let bg = if count == 0 {
                p.panel_2
            } else {
                mix_color(p.panel_2, p.accent, ratio.max(0.2))
            };
            let fg = if count > 0 && ratio > 0.55 {
                p.bg
            } else {
                p.text_dim
            };
            // 单倍宽的窄键文字较多（NumLk / PrtSc / PgUp 等），单独用略小字号避免裁切。
            let fsize = if cap.width <= 1.05 { 9.0 } else { 10.5 };
            line = line.child(
                div()
                    .w(px(cell_w))
                    .h(px(KEY_H))
                    .flex_none()
                    .p(px(KEY_PAD))
                    .child(
                        div()
                            .w_full()
                            .h_full()
                            .rounded(px(5.))
                            .bg(rgb(bg))
                            .border_1()
                            .border_color(rgb(p.border))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(fsize))
                            .line_height(px(12.))
                            .whitespace_nowrap()
                            .text_color(rgb(fg))
                            .child(cap.text.to_string()),
                    ),
            );
        }
        board = board.child(line);
    }
    div()
        .w_full()
        .flex()
        .justify_center()
        .rounded(px(RADIUS))
        .bg(rgb(p.panel_2))
        .border_1()
        .border_color(rgb(p.border))
        .p(px(8.))
        .child(board)
}

/// 应用统计排行中的单行：应用名 + 时长 + 相对占比条。
fn stats_app_row(name: &str, secs_text: String, ratio: f32, p: &Palette) -> Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(3.))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(p.text))
                        .child(name.to_string()),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(p.muted))
                        .child(secs_text),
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
                        .w(relative(ratio.clamp(0.02, 1.0)))
                        .rounded(px(2.))
                        .bg(rgb(p.accent)),
                ),
        )
}

// ───────────────────────────── 通用组件 ─────────────────────────────

fn launcher_settings(config: &Config) -> LauncherSettings {
    LauncherSettings::from_value(&config.tool("quick_launcher").settings)
}

fn stats_settings(config: &Config) -> wanx_stats::StatsSettings {
    let mut ss = wanx_stats::StatsSettings::from_value(&config.tool(wanx_stats::TOOL_ID).settings);
    ss.clamp();
    ss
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

fn health_settings(config: &Config) -> wanx_health::HealthSettings {
    let mut hs =
        wanx_health::HealthSettings::from_value(&config.tool(wanx_health::TOOL_ID).settings);
    // 运行时主题信息（不写入配置）：提醒弹窗配色。
    let palette = Palette::from_theme(config.theme.mode, &config.theme.accent);
    hs.theme_dark = palette.bg < 0x800000;
    hs.theme_accent = palette.accent;
    hs
}

fn keymap_settings(config: &Config) -> wanx_keymap::KeymapSettings {
    let mut ks =
        wanx_keymap::KeymapSettings::from_value(&config.tool(wanx_keymap::TOOL_ID).settings);
    // 运行时主题信息（不写入配置）：按键回显键帽配色。
    let palette = Palette::from_theme(config.theme.mode, &config.theme.accent);
    ks.theme_dark = palette.bg < 0x800000;
    ks.theme_accent = palette.accent;
    ks
}

fn window_settings(config: &Config) -> wanx_window::WindowSettings {
    let mut ws =
        wanx_window::WindowSettings::from_value(&config.tool(wanx_window::TOOL_ID).settings);
    let palette = Palette::from_theme(config.theme.mode, &config.theme.accent);
    ws.theme_dark = palette.bg < 0x800000;
    ws.theme_accent = palette.accent;
    ws
}

fn clipboard_settings(config: &Config) -> wanx_clipboard::ClipboardSettings {
    wanx_clipboard::ClipboardSettings::from_value(&config.tool(wanx_clipboard::TOOL_ID).settings)
}

fn todo_settings(config: &Config) -> wanx_todo::TodoSettings {
    wanx_todo::TodoSettings::from_value(&config.tool(wanx_todo::TOOL_ID).settings)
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
    toggle_row_state(field, label, desc, on, true, p, cx, handler)
}

/// 带可用状态的开关行：`enabled = false` 时置灰且不响应点击（用于依赖管理员权限的开关）。
#[allow(clippy::too_many_arguments)]
fn toggle_row_state(
    field: &'static str,
    label: &str,
    desc: &str,
    on: bool,
    enabled: bool,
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
        .child(
            div()
                .text_size(px(12.))
                .text_color(rgb(if enabled { p.text } else { p.muted }))
                .child(label.to_string()),
        );
    if !desc.is_empty() {
        text = text.child(
            div()
                .text_size(px(11.))
                .text_color(rgb(p.muted))
                .child(desc.to_string()),
        );
    }
    let track = if !enabled {
        p.panel_3
    } else if on {
        p.accent
    } else {
        p.panel_3
    };
    let knob = if !enabled {
        p.border_hi
    } else if on {
        p.bg
    } else {
        p.muted
    };
    let mut switch = div()
        .id(SharedString::from(format!("toggle-{field}")))
        .flex_none()
        .w(px(40.))
        .h(px(22.))
        .rounded(px(RADIUS))
        .bg(rgb(track))
        .flex()
        .items_center()
        .px(px(3.))
        .child(
            div()
                .w(px(16.))
                .h(px(16.))
                .rounded(px(RADIUS))
                .bg(rgb(knob))
                .ml(if on { px(18.) } else { px(0.) }),
        );
    if enabled {
        switch = switch.cursor_pointer().on_click(cx.listener(
            move |this, _: &ClickEvent, window, cx| {
                handler(this, window, cx);
            },
        ));
    }
    div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.))
        .child(text)
        .child(switch)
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

/// 按键映射来源键盘标签：本机 / 外部 / 全部。
fn keymap_device_tag(device: &str, p: &Palette) -> Div {
    let label = match device {
        wanx_keymap::DEVICE_INTERNAL => "本机键盘",
        wanx_keymap::DEVICE_EXTERNAL => "外部键盘",
        _ => "全部键盘",
    };
    div()
        .px(px(6.))
        .py(px(2.))
        .rounded(px(4.))
        .bg(rgb(p.panel_3))
        .text_size(px(10.))
        .text_color(rgb(p.muted))
        .child(label)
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
        "printscreen" | "prtsc" => "PrtSc".into(),
        "capslock" => "CapsLock".into(),
        "numlock" => "NumLock".into(),
        "scrolllock" => "ScrLock".into(),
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

/// 将 gpui 检测到的按键名转换为按键映射使用的按键名（处理 Shift 符号与 Esc 别名）。
fn gpui_key_to_wanx_key(key: &str) -> String {
    let k = key.to_ascii_lowercase();
    match k.as_str() {
        "!" => "1".into(),
        "@" => "2".into(),
        "#" => "3".into(),
        "$" => "4".into(),
        "%" => "5".into(),
        "^" => "6".into(),
        "&" => "7".into(),
        "*" => "8".into(),
        "(" => "9".into(),
        ")" => "0".into(),
        "_" => "-".into(),
        "+" => "=".into(),
        "{" => "[".into(),
        "}" => "]".into(),
        "|" => "\\".into(),
        ":" => ";".into(),
        "\"" => "'".into(),
        "<" => ",".into(),
        ">" => ".".into(),
        "?" => "/".into(),
        "~" => "`".into(),
        "escape" => "esc".into(),
        "menu" => "apps".into(),
        other => other.to_string(),
    }
}

/// 按键映射页的按键检测方框：点击后进入检测弹窗，按物理按键自动识别。
fn keymap_capture_box(
    id: &str,
    label: &str,
    keys: &[String],
    placeholder: &str,
    field: KeymapCaptureField,
    p: &Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let mut inner = div().flex().items_center().gap(px(4.)).flex_wrap();
    if keys.is_empty() {
        inner = inner.child(
            div()
                .text_size(px(12.))
                .text_color(rgb(p.muted))
                .child(placeholder.to_string()),
        );
    } else {
        for (ix, key) in keys.iter().enumerate() {
            if ix > 0 {
                inner = inner.child(div().text_size(px(11.)).text_color(rgb(p.muted)).child("+"));
            }
            inner = inner.child(keycap_chip(&keycap_label(key), p));
        }
    }
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .flex_1()
        .min_w(px(0.))
        .child(
            div()
                .text_size(px(11.))
                .text_color(rgb(p.muted))
                .child(label.to_string()),
        )
        .child(
            div()
                .id(SharedString::from(id.to_string()))
                .w_full()
                .min_h(px(36.))
                .flex()
                .items_center()
                .rounded(px(RADIUS))
                .bg(rgb(p.panel_2))
                .border_1()
                .border_color(rgb(p.border_hi))
                .px(px(10.))
                .py(px(6.))
                .cursor_pointer()
                .hover(move |s| s.border_color(rgb(p.accent)))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.begin_keymap_capture(field, window, cx);
                }))
                .child(inner),
        )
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

/// 紧凑键帽：用于工具箱卡片，尺寸更小、留白更舒展。
/// 工具箱卡片上的内存占用文本：按字节数格式化为 MB / GB。
fn format_tool_memory(bytes: u64) -> String {
    const MB_F: f64 = 1024.0 * 1024.0;
    let mb = bytes as f64 / MB_F;
    if mb >= 1024.0 {
        format!("{:.2} GB", mb / 1024.0)
    } else if mb >= 100.0 {
        format!("{:.0} MB", mb)
    } else {
        format!("{:.1} MB", mb)
    }
}

fn render_keycaps_compact(p: &Palette, shortcut: Option<&str>) -> Div {
    let parts = keycap_parts(shortcut);
    if parts.is_empty() {
        return div()
            .text_size(px(10.))
            .text_color(rgb(p.faint))
            .child("未设置");
    }
    let mut row = div().flex().items_center().gap(px(4.));
    for (ix, part) in parts.iter().enumerate() {
        if ix > 0 {
            row = row.child(div().text_size(px(9.)).text_color(rgb(p.faint)).child("+"));
        }
        row = row.child(
            div()
                .px(px(6.))
                .py(px(2.))
                .min_w(px(22.))
                .rounded(px(5.))
                .bg(rgb(p.panel_2))
                .border_1()
                .border_color(rgb(p.border_hi))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(p.text))
                .child(part.clone()),
        );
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
