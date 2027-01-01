//! 快速启动器 GPUI 视图：居中无边框面板 + 大输入框 + 胶囊选项卡
//! （「快速启动」宫格 / 「搜索」统一检索）。

use crate::index::{
    BuiltinCommand, LauncherAction, LauncherItem, build_index, filter_items, history_items,
    icon_for_render, quick_matches_target, search_files, warm_icons_in_background,
};
use crate::settings::{
    HISTORY_MAX, LaunchHistoryEntry, LauncherSettings, QuickDirItem, QuickLaunchItem,
};
use gpui::{
    Animation, AnimationExt, Bounds, ClickEvent, Context, Div, DragMoveEvent, ElementId, Entity,
    Focusable, FontWeight, MouseButton, MouseDownEvent, MouseUpEvent, PathBuilder, Pixels, Point,
    ScrollHandle, SharedString, Subscription, Window, actions, canvas, div, img, point, prelude::*,
    px, rgb, rgba,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

/// 后台文件搜索或待应用结果是否活跃；主循环据此跳过空闲轮询时的实体访问。
static FILE_WORK_ACTIVE: AtomicBool = AtomicBool::new(false);

/// 是否存在需要主循环处理的文件搜索工作（无锁原子读取）。
pub fn file_work_pending() -> bool {
    FILE_WORK_ACTIVE.load(Ordering::Acquire)
}
use std::time::{Duration, Instant};
use wanx_ui::{Palette, RADIUS, TextInput};

actions!(
    wanx_launcher,
    [
        MoveUp,
        MoveDown,
        MoveLeft,
        MoveRight,
        Confirm,
        Dismiss,
        NextTab,
        PrevTab,
        QuickLaunch1,
        QuickLaunch2,
        QuickLaunch3,
        QuickLaunch4,
        QuickLaunch5,
        QuickLaunch6,
        QuickLaunch7,
        QuickLaunch8,
        QuickLaunch9
    ]
);

/// 快速启动宫格单格宽度（图标 60×60 + 名称两行）。
const QUICK_TILE_WIDTH: f32 = 92.0;
/// 快速启动宫格图标框边长。
const QUICK_ICON_SIZE: f32 = 60.0;
/// 快速启动数字快捷键数量（Ctrl+1-9）。
const QUICK_HOTKEY_COUNT: usize = 9;
/// 宫格间距。
const QUICK_GAP: f32 = 6.0;
/// 单格总高度：上下内边距 7*2 + 边框 1*2 + 图标 60 + 间距 6 + 名称两行 32。
const QUICK_TILE_HEIGHT: f32 = 114.0;
/// 补位动画时长（毫秒）。
const QUICK_SLIDE_MS: u64 = 170;

/// 快速启动宫格方向键移动方向。
#[derive(Clone, Copy)]
enum QuickStep {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Debug, Clone)]
pub enum LauncherCommand {
    OpenSettings,
    QuitApp,
    OpenConfigFile,
    OpenConfigDir,
    HideLauncher,
    ShowError(String),
    /// 宫格拖动排序后回写配置：按目标路径顺序排列。
    ReorderQuick(Vec<String>),
    /// 快捷目录宫格拖动排序后回写配置：按目录路径顺序排列。
    ReorderQuickDirs(Vec<String>),
    /// 搜索结果收藏到快速启动：由设置页持久化并同步。
    AddQuick(QuickLaunchItem),
    /// 快捷目录新增（启动器「+」按钮选择目录）：由设置页持久化并同步。
    AddQuickDir(QuickDirItem),
    /// 记录一次启动历史：由设置页持久化并同步。
    RecordHistory(LaunchHistoryEntry),
    /// 移除单条启动历史（目标路径）：由设置页持久化并同步。
    RemoveHistory(String),
    /// 清空全部启动历史。
    ClearHistory,
}

/// 宫格拖动载荷：源格子下标。
#[derive(Clone)]
struct QuickTileDrag {
    from: usize,
}

/// 快捷目录宫格拖动载荷：源格子下标。
#[derive(Clone)]
struct QuickDirDrag {
    from: usize,
}

/// 宫格拖拽时跟随指针的名称标签。
struct QuickDragGhost {
    label: String,
    palette: Palette,
}

impl Render for QuickDragGhost {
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

/// 单格补位动画：从 (dx, dy) 的偏移量回到 0（ease-out quint）。
#[derive(Clone, Copy)]
struct QuickSlide {
    ticket: u64,
    dx: f32,
    dy: f32,
    started: Instant,
}

impl QuickSlide {
    /// 按与 GPUI 动画相同的缓动计算当前剩余偏移，用于连续改目标时保持视觉连续。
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

/// 宫格拖动中的排序预览状态。
struct QuickDragState {
    source_target: String,
    /// 拖动开始前的顺序，取消拖动时恢复。
    origin: Vec<QuickLaunchItem>,
    /// 宫格容器在窗口中的边界，用于换算指针指向的槽位。
    grid_bounds: Bounds<Pixels>,
    last_pos: Point<Pixels>,
}

/// 快捷目录宫格拖动中的排序预览状态。
struct DirDragState {
    source_path: String,
    /// 拖动开始前的顺序，取消拖动时恢复。
    origin: Vec<QuickDirItem>,
    /// 宫格容器在窗口中的边界，用于换算指针指向的槽位。
    grid_bounds: Bounds<Pixels>,
    last_pos: Point<Pixels>,
}

/// 宫格槽位坐标（相对宫格内容区左上角）。
fn quick_slot_xy(slot: usize, cols: usize) -> (f32, f32) {
    let cols = cols.max(1);
    let col = slot % cols;
    let row = slot / cols;
    (
        col as f32 * (QUICK_TILE_WIDTH + QUICK_GAP),
        row as f32 * (QUICK_TILE_HEIGHT + QUICK_GAP),
    )
}

/// 根据宫格可用宽度计算每行列数。
fn quick_columns(grid_width: f32) -> usize {
    let pitch = QUICK_TILE_WIDTH + QUICK_GAP;
    (((grid_width + QUICK_GAP) / pitch).floor() as usize).max(1)
}

/// 把窗口坐标换算为最近槽位下标。
fn quick_slot_at(pos: Point<Pixels>, bounds: Bounds<Pixels>, cols: usize, len: usize) -> usize {
    if len <= 1 {
        return 0;
    }
    let rel_x: f32 = (pos.x - bounds.origin.x).into();
    let rel_y: f32 = (pos.y - bounds.origin.y).into();
    let pitch_x = QUICK_TILE_WIDTH + QUICK_GAP;
    let pitch_y = QUICK_TILE_HEIGHT + QUICK_GAP;
    let col = ((rel_x - QUICK_TILE_WIDTH * 0.5) / pitch_x)
        .round()
        .clamp(0.0, (cols.max(1) - 1) as f32) as usize;
    let row = ((rel_y - QUICK_TILE_HEIGHT * 0.5) / pitch_y)
        .round()
        .max(0.0) as usize;
    (row * cols.max(1) + col).min(len - 1)
}

/// 计算重排后各发生位移项的补位动画：`old_keys` / `new_keys` 为项在重排前后的稳定标识，
/// `skip_key` 为当前被拖动的项（不加补位动画）。
fn compute_reorder_slides(
    old_keys: &[String],
    new_keys: &[String],
    cols: usize,
    skip_key: Option<&str>,
    prev: &HashMap<String, QuickSlide>,
    anim_seq: &mut u64,
    now: Instant,
) -> Vec<(String, QuickSlide)> {
    let old_slots: HashMap<&str, usize> = old_keys
        .iter()
        .enumerate()
        .map(|(i, k)| (k.as_str(), i))
        .collect();
    let mut updates = Vec::new();
    for (new_ix, key) in new_keys.iter().enumerate() {
        if skip_key.is_some_and(|s| s == key.as_str()) {
            continue;
        }
        let Some(&old_ix) = old_slots.get(key.as_str()) else {
            continue;
        };
        if old_ix == new_ix {
            continue;
        }
        let (ox, oy) = quick_slot_xy(old_ix, cols);
        let (nx, ny) = quick_slot_xy(new_ix, cols);
        let (rx, ry) = prev
            .get(key)
            .map(|a| a.remaining(now))
            .unwrap_or((0.0, 0.0));
        *anim_seq = anim_seq.wrapping_add(1);
        updates.push((
            key.clone(),
            QuickSlide {
                ticket: *anim_seq,
                dx: ox - nx + rx,
                dy: oy - ny + ry,
                started: now,
            },
        ));
    }
    updates
}

/// 宫格方向键导航：上下按列移动、左右线性移动，边界处循环。
fn grid_step(cur: usize, len: usize, cols: usize, step: QuickStep) -> usize {
    if len == 0 {
        return 0;
    }
    let cols = cols.max(1);
    let cur = cur.min(len - 1);
    match step {
        QuickStep::Up => {
            if cur >= cols {
                cur - cols
            } else {
                let last_row_start = ((len - 1) / cols) * cols;
                let cand = last_row_start + cur % cols;
                if cand < len { cand } else { len - 1 }
            }
        }
        QuickStep::Down => {
            let down = cur + cols;
            if down < len { down } else { cur % cols }
        }
        QuickStep::Left => {
            if cur == 0 {
                len - 1
            } else {
                cur - 1
            }
        }
        QuickStep::Right => (cur + 1) % len,
    }
}

pub struct LauncherView {
    input: Entity<TextInput>,
    input_subscription: Option<Subscription>,
    settings: LauncherSettings,
    base_items: Vec<Arc<LauncherItem>>,
    file_items: Vec<Arc<LauncherItem>>,
    items: Vec<Arc<LauncherItem>>,
    matches: Vec<usize>,
    active: usize,
    active_tab: String,
    palette: Palette,
    notice: Option<String>,
    tx: mpsc::Sender<LauncherCommand>,
    search_seq: u64,
    pending_search: Option<String>,
    search_in_flight: Arc<AtomicBool>,
    file_results: Arc<Mutex<Option<(u64, Vec<Arc<LauncherItem>>)>>>,
    /// 视图内部清空输入框时忽略本次观察回调（不切换选项卡、不重置提示）。
    suppress_input: bool,
    /// 宫格拖动中的实时排序预览。
    drag_state: Option<QuickDragState>,
    /// 每个快速启动项（按 target）的补位动画。
    slide_anims: HashMap<String, QuickSlide>,
    /// 快捷目录宫格拖动中的实时排序预览。
    dir_drag_state: Option<DirDragState>,
    /// 每个快捷目录（按 path）的补位动画。
    dir_slide_anims: HashMap<String, QuickSlide>,
    anim_seq: u64,
    /// 快速启动宫格中由方向键选中的项（0 起）。
    quick_active: usize,
    /// 当前宫格每行列数（渲染时按窗口宽度更新）。
    quick_cols: usize,
    quick_scroll: ScrollHandle,
    /// 「快捷目录」宫格中由方向键选中的项（下标等于目录数量时表示末尾的「+」按钮）。
    dir_active: usize,
    dir_scroll: ScrollHandle,
    /// 目录选择对话框是否已打开，避免重复触发。
    dir_picking: bool,
    search_scroll: ScrollHandle,
    /// 即时计算结果 / 命令执行动态条目在 `items` 中的下标。
    dynamic_indices: Vec<usize>,
}

impl LauncherView {
    /// 估算启动器视图当前常驻数据（条目索引、匹配结果、历史与设置快照）占用字节。
    pub fn memory_estimate_bytes(&self) -> usize {
        fn action_bytes(action: &LauncherAction) -> usize {
            match action {
                LauncherAction::Builtin(_) => 0,
                LauncherAction::Open(s)
                | LauncherAction::CopyText(s)
                | LauncherAction::RunCommand(s) => s.capacity(),
            }
        }
        fn item_bytes(it: &LauncherItem) -> usize {
            std::mem::size_of::<LauncherItem>()
                + it.id.capacity()
                + it.title.capacity()
                + it.subtitle.capacity()
                + it.keywords.capacity()
                + it.tab.capacity()
                + it.tag.capacity()
                + it.initials.capacity()
                + it.full_pinyin.capacity() * std::mem::size_of::<String>()
                + it.full_pinyin.iter().map(|s| s.capacity()).sum::<usize>()
                + action_bytes(&it.action)
        }
        let mut bytes = std::mem::size_of::<Self>();
        bytes += (self.base_items.capacity() + self.file_items.capacity() + self.items.capacity())
            * std::mem::size_of::<Arc<LauncherItem>>();
        bytes += self.matches.capacity() * std::mem::size_of::<usize>();
        bytes += self.dynamic_indices.capacity() * std::mem::size_of::<usize>();
        bytes += self.slide_anims.capacity()
            * (std::mem::size_of::<String>() + std::mem::size_of::<QuickSlide>());
        bytes += self.slide_anims.keys().map(|k| k.capacity()).sum::<usize>();
        bytes += self.dir_slide_anims.capacity()
            * (std::mem::size_of::<String>() + std::mem::size_of::<QuickSlide>());
        bytes += self.dir_slide_anims.keys().map(|k| k.capacity()).sum::<usize>();
        bytes += self.active_tab.capacity()
            + self.notice.as_ref().map_or(0, |s| s.capacity())
            + self.pending_search.as_ref().map_or(0, |s| s.capacity());
        // base_items / file_items / items 之间共享 Arc，按指针去重，避免同一条目重复计入。
        let mut seen = std::collections::HashSet::new();
        for it in self
            .base_items
            .iter()
            .chain(self.file_items.iter())
            .chain(self.items.iter())
        {
            let ptr = Arc::as_ptr(it);
            if seen.insert(ptr as usize) {
                bytes += item_bytes(it);
            }
        }
        bytes
    }

    pub fn new(
        settings: LauncherSettings,
        palette: Palette,
        tx: mpsc::Sender<LauncherCommand>,
    ) -> impl FnOnce(&mut Context<Self>) -> Self {
        move |cx: &mut Context<Self>| {
            let input = cx.new(|cx| TextInput::new(cx, &settings.placeholder));
            let active_tab = settings
                .tabs
                .first()
                .map(|t| t.id.clone())
                .unwrap_or_else(|| "quick".into());
            let mut this = Self {
                input,
                input_subscription: None,
                settings,
                base_items: Vec::new(),
                file_items: Vec::new(),
                items: Vec::new(),
                matches: Vec::new(),
                active: 0,
                active_tab,
                palette,
                notice: None,
                tx,
                search_seq: 0,
                pending_search: None,
                search_in_flight: Arc::new(AtomicBool::new(false)),
                file_results: Arc::new(Mutex::new(None)),
                suppress_input: false,
                drag_state: None,
                slide_anims: HashMap::new(),
                dir_drag_state: None,
                dir_slide_anims: HashMap::new(),
                anim_seq: 0,
                quick_active: 0,
                quick_cols: 1,
                quick_scroll: ScrollHandle::new(),
                dir_active: 0,
                dir_scroll: ScrollHandle::new(),
                dir_picking: false,
                search_scroll: ScrollHandle::new(),
                dynamic_indices: Vec::new(),
            };
            this.refresh("");
            this
        }
    }

    /// 仅更新色板（主题切换），不触碰索引与后台搜索。
    pub fn update_appearance(&mut self, palette: Palette, notify: bool, cx: &mut Context<Self>) {
        self.palette = palette;
        if notify {
            cx.notify();
        }
    }

    /// 更新工具配置；隐藏状态下仅缓存配置，待 on_show 时统一应用，避免无谓重绘。
    pub fn update_settings(
        &mut self,
        settings: LauncherSettings,
        palette: Palette,
        reindex: bool,
        notify: bool,
        cx: &mut Context<Self>,
    ) {
        let old_sig = self.settings.index_signature();
        self.settings = settings;
        self.palette = palette;
        let ph = self.settings.placeholder.clone();
        self.input
            .update(cx, |input, cx| input.set_placeholder(&ph, cx));
        if !self.settings.tabs.iter().any(|t| t.id == self.active_tab) {
            self.active_tab = self
                .settings
                .tabs
                .first()
                .map(|t| t.id.clone())
                .unwrap_or_else(|| "quick".into());
        }
        if !notify {
            return;
        }
        let q = self.input.read(cx).text();
        if reindex || old_sig != self.settings.index_signature() {
            self.refresh(&q);
        } else {
            self.rebuild_items(&q);
        }
        cx.notify();
    }

    /// 是否存在后台文件搜索任务或待应用结果；主循环据此跳过空轮询。
    pub fn has_file_work(&self) -> bool {
        self.search_in_flight.load(Ordering::Acquire)
            || self.pending_search.is_some()
            || self
                .file_results
                .lock()
                .map(|g| g.is_some())
                .unwrap_or(false)
    }

    pub fn refresh(&mut self, query: &str) {
        self.base_items = build_index(&self.settings)
            .into_iter()
            .map(Arc::new)
            .collect();
        self.warm_icons();
        self.trigger_file_search(query);
        self.rebuild_items(query);
    }

    /// 后台预热应用图标缓存（快速启动项与开始菜单应用），避免列表首次渲染时卡顿。
    fn warm_icons(&self) {
        warm_icons_in_background(
            self.base_items
                .iter()
                .filter_map(|item| match &item.action {
                    LauncherAction::Open(target)
                        if matches!(item.tab.as_str(), "quick" | "dirs" | "apps") =>
                    {
                        Some(target.as_str())
                    }
                    _ => None,
                }),
        );
    }

    fn rebuild_items(&mut self, query: &str) {
        self.items.clear();
        self.dynamic_indices.clear();
        self.items.extend(self.base_items.iter().cloned());
        self.items.extend(self.file_items.iter().cloned());
        self.items
            .extend(history_items(&self.settings).into_iter().map(Arc::new));
        // 即时计算与命令执行：仅在搜索 / 命令相关页签生效。
        let trimmed = query.trim();
        if !trimmed.is_empty() && matches!(self.active_tab.as_str(), "search" | "all" | "commands")
        {
            if let Some(rest) = trimmed
                .strip_prefix('>')
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let item = Arc::new(LauncherItem {
                    id: "dyn-command".into(),
                    title: rest.to_string(),
                    subtitle: "命令执行 · 回车运行".into(),
                    keywords: "命令 执行 command".into(),
                    tab: "all".into(),
                    tag: "命令执行".into(),
                    initials: String::new(),
                    full_pinyin: Vec::new(),
                    action: LauncherAction::RunCommand(rest.to_string()),
                });
                self.dynamic_indices.push(self.items.len());
                self.items.push(item);
            } else if let Some(v) = crate::calc::eval(trimmed) {
                let result = crate::calc::format_result(v);
                let item = Arc::new(LauncherItem {
                    id: "dyn-calc".into(),
                    title: result.clone(),
                    subtitle: format!("{trimmed} = {result} · 回车复制结果"),
                    keywords: "计算 结果".into(),
                    tab: "all".into(),
                    tag: "计算结果".into(),
                    initials: String::new(),
                    full_pinyin: Vec::new(),
                    action: LauncherAction::CopyText(result),
                });
                self.dynamic_indices.push(self.items.len());
                self.items.push(item);
            }
        }
        let quick_len = self.settings.quick_items.len();
        if quick_len == 0 {
            self.quick_active = 0;
        } else if self.quick_active >= quick_len {
            self.quick_active = quick_len - 1;
        }
        // 快捷键目录宫格末位固定为「+」按钮，合法选中范围为 0..=目录数量。
        let dir_slots = self.settings.quick_dirs.len() + 1;
        if self.dir_active >= dir_slots {
            self.dir_active = dir_slots - 1;
        }
        self.recompute_matches(query);
    }

    fn recompute_matches(&mut self, query: &str) {
        let limit = if self.active_tab == "history" {
            HISTORY_MAX
        } else {
            self.settings.max_results
        };
        let dyn_n = self.dynamic_indices.len();
        let dyn_match: Vec<usize> = self
            .dynamic_indices
            .iter()
            .copied()
            .filter(|&i| i < self.items.len())
            .collect();
        let item_limit = limit.saturating_sub(dyn_match.len()).max(1);
        let mut matches = filter_items(
            &self.items,
            query,
            &self.active_tab,
            item_limit,
            &self.settings,
        );
        // 动态条目优先置顶，不参与关键词匹配过滤。
        if !dyn_match.is_empty() {
            matches.retain(|i| !dyn_match.contains(i));
            for &i in dyn_match.iter().rev() {
                matches.insert(0, i);
            }
        }
        self.matches = matches;
        let _ = dyn_n;
        if self.active >= self.matches.len() {
            self.active = 0;
        }
    }

    /// 后台执行文件名 / 文件内容搜索，避免阻塞 GPUI 输入线程。
    fn trigger_file_search(&mut self, query: &str) {
        self.search_seq += 1;
        self.pending_search = None;
        let q = query.trim().to_string();
        if q.is_empty()
            || self.active_tab == "history"
            || (!self.settings.search_filenames && !self.settings.search_contents)
            || self.settings.search_dirs.is_empty()
        {
            self.file_items.clear();
            FILE_WORK_ACTIVE.store(self.has_file_work(), Ordering::Release);
            return;
        }
        self.pending_search = Some(q);
        self.try_spawn_file_search();
        FILE_WORK_ACTIVE.store(self.has_file_work(), Ordering::Release);
    }

    fn try_spawn_file_search(&mut self) {
        if self.search_in_flight.load(Ordering::Acquire) {
            return;
        }
        let Some(q) = self.pending_search.take() else {
            return;
        };
        if self
            .search_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            self.pending_search = Some(q);
            return;
        }
        let seq = self.search_seq;
        let settings = self.settings.clone();
        let slot = self.file_results.clone();
        let flag = self.search_in_flight.clone();
        struct FlagGuard(Arc<AtomicBool>);
        impl Drop for FlagGuard {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        std::thread::Builder::new()
            .name("wanx-file-search".into())
            .spawn(move || {
                let _guard = FlagGuard(flag);
                let found = search_files(&settings, &q)
                    .into_iter()
                    .map(Arc::new)
                    .collect();
                if let Ok(mut g) = slot.lock() {
                    *g = Some((seq, found));
                }
            })
            .ok();
    }

    /// 由主循环定期调用，应用后台文件搜索结果并在必要时启动排队中的搜索。
    pub fn poll_file_results(&mut self, cx: &mut Context<Self>) {
        let result = self.file_results.lock().ok().and_then(|mut g| g.take());
        if let Some((seq, items)) = result {
            if seq == self.search_seq {
                self.file_items = items;
                let q = self.input.read(cx).text();
                self.rebuild_items(&q);
                cx.notify();
            }
        }
        self.try_spawn_file_search();
        FILE_WORK_ACTIVE.store(self.has_file_work(), Ordering::Release);
    }

    fn on_input_changed(
        &mut self,
        input: Entity<TextInput>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let q = input.read(cx).text();
        if self.suppress_input {
            self.suppress_input = false;
            self.trigger_file_search(&q);
            self.rebuild_items(&q);
            cx.notify();
            return;
        }
        self.notice = None;
        if matches!(self.active_tab.as_str(), "quick" | "dirs") {
            // 快速启动 / 快捷目录页：输入非空内容即跳转到搜索页统一检索；
            // 普通数字输入不触发启动，避免中文输入法选字时误启动应用。
            let trimmed = q.trim();
            if !trimmed.is_empty() {
                self.active_tab = "search".into();
                self.active = 0;
            }
        }
        self.active = 0;
        self.trigger_file_search(&q);
        self.rebuild_items(&q);
        cx.notify();
    }

    /// 每次快捷键唤出时重置查询与选项卡并聚焦输入框。
    pub fn on_show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.input_subscription.is_none() {
            self.input_subscription =
                Some(
                    cx.observe_in(&self.input, window, |this, input, window, cx| {
                        this.on_input_changed(input, window, cx);
                    }),
                );
        }
        // 若上次拖动未正常结束，恢复原顺序并清理补位动画。
        if let Some(drag) = self.drag_state.take() {
            self.settings.quick_items = drag.origin;
        }
        if let Some(drag) = self.dir_drag_state.take() {
            self.settings.quick_dirs = drag.origin;
        }
        self.slide_anims.clear();
        self.dir_slide_anims.clear();
        self.active_tab = "quick".into();
        self.notice = None;
        self.active = 0;
        self.quick_active = 0;
        self.dir_active = 0;
        self.quick_scroll.set_offset(point(px(0.), px(0.)));
        self.dir_scroll.set_offset(point(px(0.), px(0.)));
        self.search_scroll.set_offset(point(px(0.), px(0.)));
        self.suppress_input = true;
        self.input.update(cx, |input, cx| input.clear(window, cx));
        self.refresh("");
        window.focus(&self.input.focus_handle(cx), cx);
        cx.notify();
    }

    pub fn focus_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.input.focus_handle(cx), cx);
    }

    fn on_move_up(&mut self, _: &MoveUp, _window: &mut Window, cx: &mut Context<Self>) {
        if self.active_tab == "quick" {
            self.move_quick_selection(QuickStep::Up, cx);
            return;
        }
        if self.active_tab == "dirs" {
            self.move_dir_selection(QuickStep::Up, cx);
            return;
        }
        if !self.matches.is_empty() {
            if self.active == 0 {
                self.active = self.matches.len() - 1;
            } else {
                self.active -= 1;
            }
            self.search_scroll.scroll_to_item(self.active);
            cx.notify();
        }
    }

    fn on_move_down(&mut self, _: &MoveDown, _window: &mut Window, cx: &mut Context<Self>) {
        if self.active_tab == "quick" {
            self.move_quick_selection(QuickStep::Down, cx);
            return;
        }
        if self.active_tab == "dirs" {
            self.move_dir_selection(QuickStep::Down, cx);
            return;
        }
        if !self.matches.is_empty() {
            self.active = (self.active + 1) % self.matches.len();
            self.search_scroll.scroll_to_item(self.active);
            cx.notify();
        }
    }

    fn on_move_left(&mut self, _: &MoveLeft, _window: &mut Window, cx: &mut Context<Self>) {
        if self.active_tab == "quick" {
            self.move_quick_selection(QuickStep::Left, cx);
        } else if self.active_tab == "dirs" {
            self.move_dir_selection(QuickStep::Left, cx);
        }
    }

    fn on_move_right(&mut self, _: &MoveRight, _window: &mut Window, cx: &mut Context<Self>) {
        if self.active_tab == "quick" {
            self.move_quick_selection(QuickStep::Right, cx);
        } else if self.active_tab == "dirs" {
            self.move_dir_selection(QuickStep::Right, cx);
        }
    }

    fn on_confirm(&mut self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_tab == "quick" {
            if self.quick_active < self.settings.quick_items.len() {
                self.launch_quick(self.quick_active, cx);
            }
            return;
        }
        if self.active_tab == "dirs" {
            if self.dir_active < self.settings.quick_dirs.len() {
                self.launch_quick_dir(self.dir_active, cx);
            } else {
                self.on_add_dir_click(window, cx);
            }
            return;
        }
        let Some(&ix) = self.matches.get(self.active) else {
            return;
        };
        self.execute(ix, cx);
    }

    /// Ctrl+1-9 快捷键：按当前选项卡可见列表的序号启动对应条目
    /// （快速启动项 / 快捷目录 / 搜索结果 / 历史记录），序号超出范围时忽略。
    fn launch_by_action(&mut self, ix: usize, cx: &mut Context<Self>) {
        cx.stop_propagation();
        match self.active_tab.as_str() {
            "quick" => self.launch_quick(ix, cx),
            "dirs" => self.launch_quick_dir(ix, cx),
            "history" | "search" | "all" => {
                let Some(&item_ix) = self.matches.get(ix) else {
                    return;
                };
                self.execute(item_ix, cx);
            }
            _ => {}
        }
    }

    /// 快速启动宫格方向键导航：上下按列移动、左右线性移动，边界处循环。
    fn move_quick_selection(&mut self, step: QuickStep, cx: &mut Context<Self>) {
        let len = self.settings.quick_items.len();
        if len == 0 {
            return;
        }
        let cols = self.quick_cols.max(1);
        let next = grid_step(self.quick_active.min(len - 1), len, cols, step);
        if next != self.quick_active {
            self.quick_active = next;
            self.quick_scroll.scroll_to_item(next);
            cx.notify();
        }
    }

    /// 快捷目录宫格方向键导航：末尾包含「+」按钮（下标为目录数量）。
    fn move_dir_selection(&mut self, step: QuickStep, cx: &mut Context<Self>) {
        let len = self.settings.quick_dirs.len() + 1;
        let cols = self.quick_cols.max(1);
        let next = grid_step(self.dir_active.min(len - 1), len, cols, step);
        if next != self.dir_active {
            self.dir_active = next;
            self.dir_scroll.scroll_to_item(next);
            cx.notify();
        }
    }

    fn on_dismiss(&mut self, _: &Dismiss, _window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.tx.send(LauncherCommand::HideLauncher);
        cx.notify();
    }

    /// Tab / Shift+Tab：在「快速启动」「搜索」选项卡之间循环切换。
    fn cycle_tab(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let len = self.settings.tabs.len();
        if len < 2 {
            return;
        }
        let cur = self
            .settings
            .tabs
            .iter()
            .position(|t| t.id == self.active_tab)
            .unwrap_or(0);
        let next = (cur as isize + delta).rem_euclid(len as isize) as usize;
        let id = self.settings.tabs[next].id.clone();
        if id != self.active_tab {
            self.on_tab_click(id, window, cx);
        }
    }

    fn on_next_tab(&mut self, _: &NextTab, window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_tab(1, window, cx);
    }

    fn on_prev_tab(&mut self, _: &PrevTab, window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_tab(-1, window, cx);
    }

    fn on_tab_click(&mut self, tab: String, window: &mut Window, cx: &mut Context<Self>) {
        self.active_tab = tab;
        self.active = 0;
        self.notice = None;
        self.search_scroll.set_offset(point(px(0.), px(0.)));
        self.suppress_input = true;
        self.input.update(cx, |input, cx| input.clear(window, cx));
        self.trigger_file_search("");
        self.rebuild_items("");
        cx.notify();
    }

    fn on_item_click(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.execute(ix, cx);
    }

    /// 移除单条启动历史：本地立即更新界面，并通知设置页持久化与同步。
    fn remove_history_item(&mut self, target: String, cx: &mut Context<Self>) {
        let target = target.trim().to_string();
        if target.is_empty() {
            return;
        }
        let before = self.settings.history.len();
        self.settings.remove_history(&target);
        if self.settings.history.len() == before {
            return;
        }
        let _ = self.tx.send(LauncherCommand::RemoveHistory(target));
        let q = self.input.read(cx).text();
        self.rebuild_items(&q);
        cx.notify();
    }

    /// 清空启动历史：本地立即更新界面，并通知设置页持久化与同步。
    fn on_clear_history(&mut self, cx: &mut Context<Self>) {
        if self.settings.history.is_empty() {
            return;
        }
        self.settings.clear_history();
        let _ = self.tx.send(LauncherCommand::ClearHistory);
        self.active = 0;
        self.search_scroll.set_offset(point(px(0.), px(0.)));
        let q = self.input.read(cx).text();
        self.rebuild_items(&q);
        cx.notify();
    }

    /// 搜索结果右键：打开目标（应用安装目录 / 文件所在目录）；无本地路径时静默忽略。
    fn open_item_dir(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(ix) else {
            return;
        };
        let LauncherAction::Open(target) = &item.action else {
            return;
        };
        let target = target.trim().trim_matches('"').to_string();
        if target.is_empty() {
            return;
        }
        if wanx_ui::win32::open_containing_folder(&target).is_ok() {
            self.notice = None;
            cx.notify();
        }
    }

    fn execute(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(ix).cloned() else {
            return;
        };
        match &item.action {
            LauncherAction::Builtin(cmd) => {
                let msg = match cmd {
                    BuiltinCommand::OpenSettings => Some(LauncherCommand::OpenSettings),
                    BuiltinCommand::QuitApp => Some(LauncherCommand::QuitApp),
                    BuiltinCommand::OpenConfigFile => Some(LauncherCommand::OpenConfigFile),
                    BuiltinCommand::OpenConfigDir => Some(LauncherCommand::OpenConfigDir),
                    BuiltinCommand::HideLauncher => Some(LauncherCommand::HideLauncher),
                    BuiltinCommand::RefreshIndex => {
                        let q = self.input.read(cx).text();
                        crate::index::refresh_start_menu_cache();
                        self.refresh(&q);
                        self.notice = Some("索引已刷新".into());
                        cx.notify();
                        None
                    }
                };
                if let Some(m) = msg {
                    let _ = self.tx.send(m);
                }
            }
            LauncherAction::Open(target) => {
                self.spawn_launch(item.title.clone(), target.clone(), cx)
            }
            LauncherAction::CopyText(text) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                self.notice = Some(format!("已复制：{text}"));
                cx.notify();
            }
            LauncherAction::RunCommand(cmdline) => {
                self.spawn_command(cmdline.clone(), cx);
            }
        }
    }

    /// 在后台线程执行 `>` 前缀命令（无窗口），成功后隐藏启动器。
    fn spawn_command(&mut self, cmdline: String, cx: &mut Context<Self>) {
        let tx = self.tx.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    #[cfg(target_os = "windows")]
                    {
                        use std::os::windows::process::CommandExt;
                        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                        let shell = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into());
                        std::process::Command::new(shell)
                            .args(["/C", &cmdline])
                            .creation_flags(CREATE_NO_WINDOW)
                            .spawn()
                            .map(|_| ())
                            .map_err(|e| format!("命令执行失败：{e}"))
                    }
                    #[cfg(not(target_os = "windows"))]
                    {
                        let _ = cmdline;
                        Err("仅 Windows 支持命令执行".to_string())
                    }
                })
                .await;
            match res {
                Ok(()) => {
                    let _ = tx.send(LauncherCommand::HideLauncher);
                }
                Err(e) => {
                    let _ = this.update(cx, |this, cx| {
                        this.notice = Some(e);
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    /// 启动快速启动宫格中第 `ix` 项。
    fn launch_quick(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(q) = self.settings.quick_items.get(ix).cloned() else {
            return;
        };
        self.spawn_launch(q.name, q.target, cx);
    }

    /// 打开快捷目录宫中第 `ix` 个目录。
    fn launch_quick_dir(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(d) = self.settings.quick_dirs.get(ix).cloned() else {
            return;
        };
        self.spawn_launch(d.name, d.path, cx);
    }

    /// 点击「+」按钮：在后台打开系统文件夹选择对话框，选中后加入快捷目录。
    fn on_add_dir_click(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dir_picking {
            return;
        }
        self.dir_picking = true;
        let hwnd = wanx_ui::win32::window_hwnd(window)
            .map(|h| h as isize)
            .unwrap_or(0);
        // 启动器窗口以置顶方式显示，系统文件夹选择框会被其遮挡：
        // 打开对话框前临时取消置顶并屏蔽「点击外部」隐藏，选择结束后恢复。
        if hwnd != 0 {
            wanx_ui::win32::set_topmost(hwnd as *mut core::ffi::c_void, false);
        }
        wanx_hotkey::set_click_outside_hold(true);
        cx.spawn(async move |this, cx| {
            // 无论正常返回还是实体销毁等异常路径，都恢复置顶并解除点击外部屏蔽。
            struct PickGuard(isize);
            impl Drop for PickGuard {
                fn drop(&mut self) {
                    wanx_hotkey::set_click_outside_hold(false);
                    if self.0 != 0 {
                        wanx_ui::win32::set_topmost(self.0 as *mut core::ffi::c_void, true);
                    }
                }
            }
            let _guard = PickGuard(hwnd);
            let picked = cx
                .background_executor()
                .spawn(async move {
                    wanx_ui::win32::pick_folder_with_title(
                        hwnd as *mut core::ffi::c_void,
                        "选择要添加到快捷目录的文件夹",
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.dir_picking = false;
                if let Some(path) = picked {
                    this.add_quick_dir_local(path, cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 本地先加入快捷目录（立即显示），并交由设置页持久化与同步；索引同步更新以支持搜索。
    fn add_quick_dir_local(&mut self, path: String, cx: &mut Context<Self>) {
        let path = path.trim().trim_matches('"').to_string();
        if path.is_empty()
            || self
                .settings
                .quick_dirs
                .iter()
                .any(|d| d.path.eq_ignore_ascii_case(&path))
        {
            return;
        }
        let name = std::path::Path::new(&path)
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| path.clone());
        let item = QuickDirItem { name, path };
        self.settings.quick_dirs.push(item.clone());
        let _ = self.tx.send(LauncherCommand::AddQuickDir(item));
        let q = self.input.read(cx).text();
        self.refresh(&q);
        cx.notify();
    }

    /// 右键打开快速启动项的安装目录。
    fn open_quick_dir(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(q) = self.settings.quick_items.get(ix).cloned() else {
            return;
        };
        let target = q.target.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { wanx_ui::win32::open_containing_folder(&target) })
                .await;
            match res {
                Ok(()) => {
                    let _ = this.update(cx, |this, cx| {
                        this.notice = None;
                        cx.notify();
                    });
                }
                Err(e) => {
                    let _ = this.update(cx, |this, cx| {
                        this.notice = Some(e);
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    /// 在后台线程执行 ShellExecute 启动：ShellExecute 内部会泵送窗口消息，
    /// 若在 GPUI 输入分发（已持有 App 可变借用）期间同步调用，会重入主循环并崩溃。
    fn spawn_launch(&mut self, title: String, target: String, cx: &mut Context<Self>) {
        let tx = self.tx.clone();
        let record_target = target.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { wanx_ui::win32::launch_target(&target) })
                .await;
            match res {
                Ok(()) => {
                    // 启动成功后记录历史（先记录再隐藏，主循环按顺序处理）。
                    let _ = tx.send(LauncherCommand::RecordHistory(LaunchHistoryEntry {
                        title,
                        target: record_target,
                        launched_at: crate::cache::now_secs(),
                    }));
                    let _ = tx.send(LauncherCommand::HideLauncher);
                }
                Err(e) => {
                    let _ = this.update(cx, |this, cx| {
                        this.notice = Some(e);
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn is_quick_target(&self, title: &str, target: &str) -> bool {
        self.settings
            .quick_items
            .iter()
            .any(|q| quick_matches_target(&q.name, &q.target, title, target))
    }

    /// 搜索结果收藏到快速启动：本地先更新（五角星立即变为填充），并交由设置页持久化与同步。
    fn add_quick_from_search(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(ix).cloned() else {
            return;
        };
        let LauncherAction::Open(target) = &item.action else {
            return;
        };
        if self.is_quick_target(&item.title, target) {
            return;
        }
        let entry = QuickLaunchItem {
            name: item.title.clone(),
            target: target.clone(),
            source: if item.tab == "apps" {
                "start_menu".into()
            } else {
                "custom".into()
            },
        };
        self.settings.quick_items.push(entry.clone());
        let _ = self.tx.send(LauncherCommand::AddQuick(entry));
        cx.notify();
    }

    /// 宫格拖动过程中的指针移动：实时计算目标槽位并触发补位动画。
    fn on_quick_drag_move(&mut self, event: &DragMoveEvent<QuickTileDrag>, cx: &mut Context<Self>) {
        let pos = event.event.position;
        if self.drag_state.is_none() {
            let from = event.drag(cx).from;
            let Some(src) = self.settings.quick_items.get(from) else {
                return;
            };
            let source_target = src.target.clone();
            self.slide_anims.clear();
            self.drag_state = Some(QuickDragState {
                source_target,
                origin: self.settings.quick_items.clone(),
                grid_bounds: event.bounds,
                last_pos: pos,
            });
        }
        let Some(state) = self.drag_state.as_mut() else {
            return;
        };
        state.grid_bounds = event.bounds;
        state.last_pos = pos;
        let width: f32 = event.bounds.size.width.into();
        let cols = quick_columns(width);
        let len = self.settings.quick_items.len();
        let target = quick_slot_at(pos, event.bounds, cols, len);
        let source_target = state.source_target.clone();
        let Some(cur) = self
            .settings
            .quick_items
            .iter()
            .position(|q| q.target == source_target)
        else {
            return;
        };
        if cur == target {
            return;
        }
        let mut new_items = self.settings.quick_items.clone();
        let item = new_items.remove(cur);
        new_items.insert(target, item);
        self.animate_reorder_to(new_items, cols, Some(&source_target));
        cx.notify();
    }

    /// 结束拖动：落在宫格内则提交预览顺序，落在宫格外则动画还原。
    fn finish_quick_drag(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(state) = self.drag_state.take() else {
            return;
        };
        if state.grid_bounds.contains(&pos) {
            let changed = self.settings.quick_items.len() == state.origin.len()
                && self
                    .settings
                    .quick_items
                    .iter()
                    .zip(state.origin.iter())
                    .any(|(q, o)| !q.target.eq_ignore_ascii_case(&o.target));
            if changed {
                let order: Vec<String> = self
                    .settings
                    .quick_items
                    .iter()
                    .map(|q| q.target.clone())
                    .collect();
                let _ = self.tx.send(LauncherCommand::ReorderQuick(order));
            }
        } else {
            let width: f32 = state.grid_bounds.size.width.into();
            let cols = quick_columns(width);
            self.animate_reorder_to(state.origin, cols, None);
        }
        cx.notify();
    }

    /// 把快速启动项切换到 `new_items` 顺序，并为发生位移的项登记补位动画。
    fn animate_reorder_to(
        &mut self,
        new_items: Vec<QuickLaunchItem>,
        cols: usize,
        skip_target: Option<&str>,
    ) {
        let old_order = std::mem::replace(&mut self.settings.quick_items, new_items);
        let old_keys: Vec<String> = old_order.into_iter().map(|q| q.target).collect();
        let new_keys: Vec<String> = self
            .settings
            .quick_items
            .iter()
            .map(|q| q.target.clone())
            .collect();
        let now = Instant::now();
        let updates = compute_reorder_slides(
            &old_keys,
            &new_keys,
            cols,
            skip_target,
            &self.slide_anims,
            &mut self.anim_seq,
            now,
        );
        for (target, slide) in updates {
            self.slide_anims.insert(target, slide);
        }
    }

    /// 快捷目录宫格拖动过程中的指针移动：实时计算目标槽位并触发补位动画。
    fn on_dir_drag_move(&mut self, event: &DragMoveEvent<QuickDirDrag>, cx: &mut Context<Self>) {
        let pos = event.event.position;
        if self.dir_drag_state.is_none() {
            let from = event.drag(cx).from;
            let Some(src) = self.settings.quick_dirs.get(from) else {
                return;
            };
            let source_path = src.path.clone();
            self.dir_slide_anims.clear();
            self.dir_drag_state = Some(DirDragState {
                source_path,
                origin: self.settings.quick_dirs.clone(),
                grid_bounds: event.bounds,
                last_pos: pos,
            });
        }
        let Some(state) = self.dir_drag_state.as_mut() else {
            return;
        };
        state.grid_bounds = event.bounds;
        state.last_pos = pos;
        let width: f32 = event.bounds.size.width.into();
        let cols = quick_columns(width);
        let len = self.settings.quick_dirs.len();
        let target = quick_slot_at(pos, event.bounds, cols, len);
        let source_path = state.source_path.clone();
        let Some(cur) = self
            .settings
            .quick_dirs
            .iter()
            .position(|d| d.path == source_path)
        else {
            return;
        };
        if cur == target {
            return;
        }
        let mut new_items = self.settings.quick_dirs.clone();
        let item = new_items.remove(cur);
        new_items.insert(target, item);
        self.animate_dir_reorder_to(new_items, cols, Some(&source_path));
        cx.notify();
    }

    /// 结束快捷目录拖动：落在宫格内则提交预览顺序，落在宫格外则动画还原。
    fn finish_dir_drag(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(state) = self.dir_drag_state.take() else {
            return;
        };
        if state.grid_bounds.contains(&pos) {
            let changed = self.settings.quick_dirs.len() == state.origin.len()
                && self
                    .settings
                    .quick_dirs
                    .iter()
                    .zip(state.origin.iter())
                    .any(|(d, o)| !d.path.eq_ignore_ascii_case(&o.path));
            if changed {
                let order: Vec<String> = self
                    .settings
                    .quick_dirs
                    .iter()
                    .map(|d| d.path.clone())
                    .collect();
                let _ = self.tx.send(LauncherCommand::ReorderQuickDirs(order));
            }
        } else {
            let width: f32 = state.grid_bounds.size.width.into();
            let cols = quick_columns(width);
            self.animate_dir_reorder_to(state.origin, cols, None);
        }
        cx.notify();
    }

    /// 把快捷目录切换到 `new_items` 顺序，并为发生位移的项登记补位动画。
    fn animate_dir_reorder_to(
        &mut self,
        new_items: Vec<QuickDirItem>,
        cols: usize,
        skip_path: Option<&str>,
    ) {
        let old_order = std::mem::replace(&mut self.settings.quick_dirs, new_items);
        let old_keys: Vec<String> = old_order.into_iter().map(|d| d.path).collect();
        let new_keys: Vec<String> = self
            .settings
            .quick_dirs
            .iter()
            .map(|d| d.path.clone())
            .collect();
        let now = Instant::now();
        let updates = compute_reorder_slides(
            &old_keys,
            &new_keys,
            cols,
            skip_path,
            &self.dir_slide_anims,
            &mut self.anim_seq,
            now,
        );
        for (path, slide) in updates {
            self.dir_slide_anims.insert(path, slide);
        }
    }

    fn render_quick_grid(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let p = self.palette;
        if self.settings.quick_items.is_empty() {
            return div()
                .id("quick-grid-empty")
                .h(px(120.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS))
                .border_1()
                .border_color(rgb(p.border))
                .text_size(px(12.))
                .text_color(rgb(p.muted))
                .child("在设置中添加开始菜单项目或自选应用以固定到快速启动");
        }
        let mut grid = div()
            .id("quick-grid")
            .flex()
            .flex_wrap()
            .content_start()
            .gap(px(QUICK_GAP))
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .track_scroll(&self.quick_scroll)
            .on_drag_move::<QuickTileDrag>(cx.listener(
                |this, event: &DragMoveEvent<QuickTileDrag>, _window, cx| {
                    this.on_quick_drag_move(event, cx);
                },
            ));
        let dragging_target = self.drag_state.as_ref().map(|s| s.source_target.as_str());
        for (ix, q) in self.settings.quick_items.iter().enumerate() {
            let icon = icon_for_render(&q.target);
            let name: SharedString = q.name.clone().into();
            let drag_label = q.name.clone();
            let is_dragged = dragging_target == Some(q.target.as_str());
            let is_selected = ix == self.quick_active;
            let icon_box = div()
                .relative()
                .w(px(QUICK_ICON_SIZE))
                .h(px(QUICK_ICON_SIZE))
                .flex()
                .items_center()
                .justify_center()
                .child(icon_tile(icon, &q.name, &p));
            let mut tile = div()
                .id(SharedString::from(format!("quick-tile-{ix}")))
                .relative()
                .w(px(QUICK_TILE_WIDTH))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.))
                .p(px(7.))
                .rounded(px(RADIUS))
                .border_1()
                // 默认透明边框占位，避免 hover / 选中出现边框时布局跳动。
                .border_color(if is_selected {
                    rgb(p.accent)
                } else {
                    rgba(0x00000000)
                })
                .cursor_pointer()
                .hover(move |s| s.border_color(rgb(p.accent)))
                .on_drag(
                    QuickTileDrag { from: ix },
                    move |_drag, _offset, _window, cx| {
                        let label = drag_label.clone();
                        cx.new(move |_| QuickDragGhost { label, palette: p })
                    },
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _: &MouseDownEvent, _w, cx| {
                        this.open_quick_dir(ix, cx);
                    }),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                    this.launch_quick(ix, cx);
                }))
                .child(icon_box)
                .child(
                    div()
                        .w_full()
                        .h(px(32.))
                        .px(px(4.))
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .w_full()
                                .line_clamp(2)
                                .text_ellipsis()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .text_color(rgb(p.text_dim))
                                .child(name),
                        ),
                );
            if ix < QUICK_HOTKEY_COUNT {
                // 快捷键指示器：只显示序号（对应 Ctrl+N），置于卡片左上角，无背景，采用强调色的浅色版本。
                tile = tile.child(
                    div()
                        .absolute()
                        .top(px(3.))
                        .left(px(5.))
                        .child(shortcut_number(ix + 1, p)),
                );
            }
            if is_dragged {
                tile = tile.opacity(0.25);
            }
            let wrapper = if !is_dragged && let Some(&slide) = self.slide_anims.get(&q.target) {
                // 只对发生位移的格子做位移动画：仅改变绘制偏移，不参与布局重排。
                let k = slide;
                div()
                    .relative()
                    .child(tile)
                    .with_animation(
                        ElementId::from(("quick-slide", k.ticket)),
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
            grid = grid.child(wrapper);
        }
        grid
    }

    /// 「快捷目录」宫格：与快速启动一致的单格布局，末尾固定为「+」图标按钮。
    fn render_dir_grid(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let p = self.palette;
        let mut grid = div()
            .id("dir-grid")
            .flex()
            .flex_wrap()
            .content_start()
            .gap(px(QUICK_GAP))
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .track_scroll(&self.dir_scroll)
            .on_drag_move::<QuickDirDrag>(cx.listener(
                |this, event: &DragMoveEvent<QuickDirDrag>, _window, cx| {
                    this.on_dir_drag_move(event, cx);
                },
            ));
        let dragging_path = self
            .dir_drag_state
            .as_ref()
            .map(|s| s.source_path.as_str());
        for (ix, d) in self.settings.quick_dirs.iter().enumerate() {
            let icon = icon_for_render(&d.path);
            let name: SharedString = d.name.clone().into();
            let drag_label = d.name.clone();
            let is_dragged = dragging_path == Some(d.path.as_str());
            let is_selected = ix == self.dir_active;
            let mut tile = div()
                .id(SharedString::from(format!("dir-tile-{ix}")))
                .relative()
                .w(px(QUICK_TILE_WIDTH))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.))
                .p(px(7.))
                .rounded(px(RADIUS))
                .border_1()
                .border_color(if is_selected {
                    rgb(p.accent)
                } else {
                    rgba(0x00000000)
                })
                .cursor_pointer()
                .hover(move |s| s.border_color(rgb(p.accent)))
                .on_drag(
                    QuickDirDrag { from: ix },
                    move |_drag, _offset, _window, cx| {
                        let label = drag_label.clone();
                        cx.new(move |_| QuickDragGhost { label, palette: p })
                    },
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                    this.launch_quick_dir(ix, cx);
                }))
                .child(
                    div()
                        .w(px(QUICK_ICON_SIZE))
                        .h(px(QUICK_ICON_SIZE))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon_tile(icon, &d.name, &p)),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(32.))
                        .px(px(4.))
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .w_full()
                                .line_clamp(2)
                                .text_ellipsis()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .text_color(rgb(p.text_dim))
                                .child(name),
                        ),
                );
            if ix < QUICK_HOTKEY_COUNT {
                // 快捷键指示器：与快速启动项一致，卡片左上角显示序号（对应 Ctrl+N）。
                tile = tile.child(
                    div()
                        .absolute()
                        .top(px(3.))
                        .left(px(5.))
                        .child(shortcut_number(ix + 1, p)),
                );
            }
            if is_dragged {
                tile = tile.opacity(0.25);
            }
            let wrapper = if !is_dragged && let Some(&slide) = self.dir_slide_anims.get(&d.path) {
                // 只对发生位移的格子做位移动画：仅改变绘制偏移，不参与布局重排。
                let k = slide;
                div()
                    .relative()
                    .child(tile)
                    .with_animation(
                        ElementId::from(("dir-slide", k.ticket)),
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
            grid = grid.child(wrapper);
        }
        // 末尾「+」图标按钮：点击选择目录加入快捷目录。
        let plus_selected = self.dir_active >= self.settings.quick_dirs.len();
        let bar = |w: f32, h: f32| {
            div()
                .absolute()
                .left(px((24.0 - w) * 0.5))
                .top(px((24.0 - h) * 0.5))
                .w(px(w))
                .h(px(h))
                .rounded(px(1.5))
                .bg(rgb(p.muted))
        };
        let plus_glyph = div()
            .relative()
            .w(px(24.))
            .h(px(24.))
            .child(bar(24., 2.4))
            .child(bar(2.4, 24.));
        let plus_tile = div()
            .id("dir-tile-add")
            .relative()
            .w(px(QUICK_TILE_WIDTH))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .p(px(7.))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(if plus_selected {
                rgb(p.accent)
            } else {
                rgba(0x00000000)
            })
            .cursor_pointer()
            .hover(move |s| s.border_color(rgb(p.accent)))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.on_add_dir_click(window, cx);
            }))
            .child(
                div()
                    .w(px(QUICK_ICON_SIZE))
                    .h(px(QUICK_ICON_SIZE))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .w(px(48.))
                            .h(px(48.))
                            .rounded(px(RADIUS))
                            .bg(rgb(p.panel_2))
                            .border_1()
                            .border_color(rgb(p.border_hi))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(plus_glyph),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(32.))
                    .px(px(4.))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .w_full()
                            .line_clamp(2)
                            .text_ellipsis()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(rgb(p.text_dim))
                            .child("添加目录"),
                    ),
            );
        grid.child(plus_tile)
    }
}

impl Render for LauncherView {
    fn render(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let tab_id = self.active_tab.clone();
        let active = self.active;
        // 记录当前窗口宽度对应的宫格列数，供方向键导航使用（左右各 12px 内边距）。
        let grid_width: f32 = f32::from(window.viewport_size().width) - 24.0;
        self.quick_cols = quick_columns(grid_width);
        let mut root = div()
            .id("wanx-launcher-root")
            .key_context("WanxLauncher")
            .on_action(cx.listener(Self::on_move_up))
            .on_action(cx.listener(Self::on_move_down))
            .on_action(cx.listener(Self::on_confirm))
            .on_action(cx.listener(Self::on_dismiss))
            .on_action(cx.listener(Self::on_next_tab))
            .on_action(cx.listener(Self::on_prev_tab));
        // 「快速启动」「快捷目录」选项卡接管左右方向键；搜索页不注册左右键处理器，
        // 动作未被处理时会自然回落到输入框的默认行为。Ctrl+1-9 在所有选项卡生效。
        if tab_id == "quick" || tab_id == "dirs" {
            root = root
                .on_action(cx.listener(Self::on_move_left))
                .on_action(cx.listener(Self::on_move_right));
        }
        root = root
            .on_action(cx.listener(|this, _: &QuickLaunch1, _w, cx| {
                this.launch_by_action(0, cx)
            }))
            .on_action(cx.listener(|this, _: &QuickLaunch2, _w, cx| {
                this.launch_by_action(1, cx)
            }))
            .on_action(cx.listener(|this, _: &QuickLaunch3, _w, cx| {
                this.launch_by_action(2, cx)
            }))
            .on_action(cx.listener(|this, _: &QuickLaunch4, _w, cx| {
                this.launch_by_action(3, cx)
            }))
            .on_action(cx.listener(|this, _: &QuickLaunch5, _w, cx| {
                this.launch_by_action(4, cx)
            }))
            .on_action(cx.listener(|this, _: &QuickLaunch6, _w, cx| {
                this.launch_by_action(5, cx)
            }))
            .on_action(cx.listener(|this, _: &QuickLaunch7, _w, cx| {
                this.launch_by_action(6, cx)
            }))
            .on_action(cx.listener(|this, _: &QuickLaunch8, _w, cx| {
                this.launch_by_action(7, cx)
            }))
            .on_action(cx.listener(|this, _: &QuickLaunch9, _w, cx| {
                this.launch_by_action(8, cx)
            }));
        let mut root = root
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _window, cx| {
                    this.finish_quick_drag(event.position, cx);
                    this.finish_dir_drag(event.position, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _window, cx| {
                    this.finish_quick_drag(event.position, cx);
                    this.finish_dir_drag(event.position, cx);
                }),
            )
            .relative()
            .size_full()
            .rounded(px(RADIUS))
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(12.))
            .bg(rgb(p.panel))
            .text_color(rgb(p.text))
            .text_size(px(13.));

        // 大输入框：8px 圆角，紧凑内边距与高度
        root = root.child(
            div()
                .h(px(44.))
                .w_full()
                .rounded(px(RADIUS))
                .bg(rgb(p.panel_2))
                .border_1()
                .border_color(rgb(p.border_hi))
                .px(px(10.))
                .flex()
                .items_center()
                .text_size(px(16.))
                .child(self.input.clone()),
        );

        // 胶囊选项卡：「快速启动」「搜索」「历史记录」；历史记录页右侧显示「清空记录」。
        let mut tabs_left = div().flex().flex_row().items_center().gap(px(8.));
        for tab in &self.settings.tabs {
            let is_active = tab.id == tab_id;
            let tid = tab.id.clone();
            let label: SharedString = tab.label.clone().into();
            tabs_left = tabs_left.child(
                div()
                    .id(SharedString::from(format!("launcher-tab-{}", tab.id)))
                    .px(px(14.))
                    .py(px(5.))
                    .rounded(px(RADIUS))
                    .bg(rgb(if is_active { p.accent_dim } else { p.panel_2 }))
                    .border_1()
                    .border_color(rgb(if is_active { p.accent } else { p.border }))
                    .text_size(px(12.))
                    .font_weight(if is_active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(rgb(if is_active { p.accent } else { p.text_dim }))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                        this.on_tab_click(tid.clone(), w, cx);
                    }))
                    .child(label),
            );
        }
        let clear_action = if tab_id == "history" {
            div()
                .id("launcher-clear-history")
                .px(px(10.))
                .py(px(4.))
                .rounded(px(RADIUS))
                .bg(rgb(p.panel_2))
                .border_1()
                .border_color(rgb(p.border))
                .text_size(px(11.))
                .text_color(rgb(p.text_dim))
                .cursor_pointer()
                .hover(move |s| s.border_color(rgb(p.accent)).text_color(rgb(p.accent)))
                .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                    this.on_clear_history(cx);
                }))
                .child("清空记录")
                .into_any_element()
        } else {
            div().into_any_element()
        };
        let tabs_row = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(tabs_left)
            .child(clear_action);
        root = root.child(tabs_row);

        if tab_id == "quick" {
            root = root.child(self.render_quick_grid(cx));
        } else if tab_id == "dirs" {
            root = root.child(self.render_dir_grid(cx));
        } else {
            // 搜索结果列表（应用 / 文件 / 命令）：限定在剩余高度内并可上下滚动，避免遮挡底部提示。
            let mut list = div()
                .id("launcher-search-list")
                .flex()
                .flex_col()
                .gap(px(4.))
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_y_scroll()
                .track_scroll(&self.search_scroll);
            for (pos, &ix) in self.matches.iter().enumerate() {
                let item = &self.items[ix];
                let selected = pos == active;
                let bg = if selected { p.accent_dim } else { p.panel };
                let bd = if selected { p.accent_border } else { p.border };
                let title: SharedString = item.title.clone().into();
                let subtitle: SharedString = clip(&item.subtitle, 72).into();
                let badge = icon_badge(item_icon(item), &item.title, &p);
                let mut right = div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .ml(px(8.))
                    .flex_none();
                if tab_id == "history" {
                    // 历史记录页：右侧显示最近启动时间，不显示标签与收藏按钮。
                    let launched_at = match &item.action {
                        LauncherAction::Open(target) => self
                            .settings
                            .history
                            .iter()
                            .find(|h| h.target.trim().eq_ignore_ascii_case(target.trim()))
                            .map(|h| h.launched_at)
                            .unwrap_or(0),
                        _ => 0,
                    };
                    let when: SharedString = format_history_time(launched_at).into();
                    right = right.child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(p.muted))
                            .child(when),
                    );
                    if let LauncherAction::Open(target) = &item.action {
                        let target = target.clone();
                        right = right.child(
                            div()
                                .id(SharedString::from(format!("launcher-history-remove-{ix}")))
                                .w(px(24.))
                                .h(px(24.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(RADIUS))
                                .text_size(px(12.))
                                .text_color(rgb(p.muted))
                                .cursor_pointer()
                                .hover(move |s| s.bg(rgb(p.panel_3)).text_color(rgb(p.accent)))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                    cx.stop_propagation();
                                    this.remove_history_item(target.clone(), cx);
                                }))
                                .child("✕"),
                        );
                    }
                } else {
                    let tag: SharedString = item.tag.clone().into();
                    right = right.child(
                        div()
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(RADIUS))
                            .bg(rgb(p.panel_2))
                            .text_size(px(11.))
                            .text_color(rgb(p.muted))
                            .child(tag),
                    );
                    if let LauncherAction::Open(target) = &item.action {
                        let pinned = self.is_quick_target(&item.title, target);
                        let ix_star = ix;
                        right = right.child(
                            div()
                                .id(SharedString::from(format!("search-star-{ix}")))
                                .w(px(26.))
                                .h(px(26.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(RADIUS))
                                .cursor_pointer()
                                .hover(move |s| s.bg(rgb(p.panel_3)))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                                    cx.stop_propagation();
                                    this.add_quick_from_search(ix_star, cx);
                                }))
                                .child(star_icon(pinned, p)),
                        );
                    }
                }
                list = list.child(
                    div()
                        .id(SharedString::from(format!("launcher-item-{ix}")))
                        .h(px(48.))
                        .flex_none()
                        .w_full()
                        .rounded(px(RADIUS))
                        .bg(rgb(bg))
                        .border_1()
                        .border_color(rgb(bd))
                        .px(px(12.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, _: &MouseDownEvent, _w, cx| {
                                this.open_item_dir(ix, cx);
                            }),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                            this.on_item_click(ix, cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .min_w(px(0.))
                                // 快捷键序号列：前 9 行显示数字（对应 Ctrl+N），其余行保留同宽占位以保持对齐。
                                .child(
                                    div()
                                        .w(px(12.))
                                        .flex_none()
                                        .flex()
                                        .justify_end()
                                        .when(pos < QUICK_HOTKEY_COUNT, |d| {
                                            d.child(shortcut_number(pos + 1, p))
                                        }),
                                )
                                .child(badge)
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.))
                                        .min_w(px(0.))
                                        .child(
                                            div()
                                                .text_size(px(14.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(rgb(if selected {
                                                    p.accent
                                                } else {
                                                    p.text
                                                }))
                                                .child(title),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(rgb(p.muted))
                                                .child(subtitle),
                                        ),
                                ),
                        )
                        .child(right),
                );
            }
            if self.matches.is_empty() {
                let empty_text = if tab_id == "history" {
                    if self.input.read(cx).text().trim().is_empty() {
                        "暂无启动记录"
                    } else {
                        "没有匹配的历史记录"
                    }
                } else {
                    "没有匹配结果"
                };
                list = list.child(
                    div()
                        .h(px(80.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(RADIUS))
                        .border_1()
                        .border_color(rgb(p.border))
                        .text_size(px(12.))
                        .text_color(rgb(p.muted))
                        .child(empty_text),
                );
            }
            root = root.child(list);
        }

        // 底部提示 / 错误信息：固定为不收缩，结果列表滚动时始终可见。
        let footer = if let Some(err) = &self.notice {
            div()
                .flex_none()
                .text_size(px(11.))
                .text_color(rgb(p.red))
                .child(err.clone())
        } else if self.settings.show_hint {
            let (hint, count_text) = if tab_id == "quick" {
                (
                    "Ctrl+1-9 启动  ·  方向键选择  ·  Enter 打开  ·  右键打开安装目录  ·  Tab 切换  ·  拖动排序",
                    format!("{} 个快速启动项", self.settings.quick_items.len()),
                )
            } else if tab_id == "dirs" {
                (
                    "Ctrl+1-9 启动  ·  方向键选择  ·  Enter 打开  ·  点击 + 添加目录  ·  拖动排序  ·  Tab 切换",
                    format!("{} 个快捷目录", self.settings.quick_dirs.len()),
                )
            } else if tab_id == "history" {
                (
                    "Ctrl+1-9 启动  ·  ↑↓ 选择  ·  Enter 打开  ·  右键打开位置  ·  Tab 切换",
                    format!("{} 条记录", self.matches.len()),
                )
            } else {
                (
                    "Ctrl+1-9 启动  ·  ↑↓ 选择  ·  Enter 打开  ·  ★ 收藏  ·  右键打开位置  ·  Tab 切换",
                    format!("{} 项结果", self.matches.len()),
                )
            };
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(11.))
                .text_color(rgb(p.faint))
                .child(hint)
                .child(SharedString::from(count_text))
        } else {
            div().flex_none()
        };
        root.child(footer)
    }
}

/// Ctrl+N 序号指示器：与快速启动项角标同款式的纯数字文本（无背景、强调色浅色版本）。
fn shortcut_number(n: usize, p: Palette) -> Div {
    div()
        .line_height(px(11.))
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(p.accent_soft()))
        .child(SharedString::from(n.to_string()))
}

/// 五角星图标：`filled` 为填充态（已收藏），否则为镂空描边；颜色使用主题强调色。
fn star_icon(filled: bool, p: Palette) -> impl IntoElement {
    let color = p.accent;
    canvas(
        |_b, _w, _cx| {},
        move |b, _state: (), window, _cx| {
            let w: f32 = b.size.width.into();
            let h: f32 = b.size.height.into();
            let cx0: f32 = b.origin.x.into();
            let cy0: f32 = b.origin.y.into();
            let center_x = cx0 + w * 0.5;
            let center_y = cy0 + h * 0.5;
            let outer = w.min(h) * 0.47;
            let inner = outer * 0.43;
            let mut pts = Vec::with_capacity(10);
            for i in 0..10 {
                let ang = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
                let r = if i % 2 == 0 { outer } else { inner };
                pts.push(point(
                    px(center_x + ang.cos() * r),
                    px(center_y + ang.sin() * r),
                ));
            }
            let mut builder = if filled {
                PathBuilder::fill()
            } else {
                PathBuilder::stroke(px(1.4))
            };
            builder.add_polygon(&pts, true);
            if let Ok(path) = builder.build() {
                window.paint_path(path, rgb(color));
            }
        },
    )
    .w(px(18.))
    .h(px(18.))
}

fn item_icon(item: &LauncherItem) -> Option<String> {
    match &item.action {
        LauncherAction::Open(target) => icon_for_render(target),
        LauncherAction::Builtin(_)
        | LauncherAction::CopyText(_)
        | LauncherAction::RunCommand(_) => None,
    }
}

/// 快速启动宫格图标：60×60 应用图标，失败回退首字母徽标。
fn icon_tile(icon: Option<String>, title: &str, p: &Palette) -> Div {
    if let Some(path) = icon {
        return div()
            .w(px(QUICK_ICON_SIZE))
            .h(px(QUICK_ICON_SIZE))
            .flex()
            .items_center()
            .justify_center()
            .child(
                img(std::path::PathBuf::from(path))
                    .w(px(QUICK_ICON_SIZE - 8.0))
                    .h(px(QUICK_ICON_SIZE - 8.0)),
            );
    }
    let initial = title
        .chars()
        .find(|c| !c.is_whitespace())
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    div()
        .w(px(QUICK_ICON_SIZE))
        .h(px(QUICK_ICON_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(24.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(p.muted))
        .child(initial)
}

/// 搜索结果项左侧应用图标：优先显示缓存 PNG，失败回退首字母徽标。
fn icon_badge(icon: Option<String>, title: &str, p: &Palette) -> Div {
    if let Some(path) = icon {
        return div()
            .w(px(24.))
            .h(px(24.))
            .flex()
            .items_center()
            .justify_center()
            .child(img(std::path::PathBuf::from(path)).w(px(20.)).h(px(20.)));
    }
    let initial = title
        .chars()
        .find(|c| !c.is_whitespace())
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    div()
        .w(px(24.))
        .h(px(24.))
        .rounded(px(RADIUS))
        .bg(rgb(p.panel_3))
        .border_1()
        .border_color(rgb(p.border))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(p.muted))
        .child(initial)
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let t: String = s.chars().take(max).collect();
        format!("{t}…")
    }
}

/// 历史记录右侧的相对启动时间文案。
fn format_history_time(launched_at: u64) -> String {
    format_history_time_at(launched_at, crate::cache::now_secs())
}

fn format_history_time_at(launched_at: u64, now: u64) -> String {
    if launched_at == 0 {
        return String::new();
    }
    let diff = now.saturating_sub(launched_at);
    if diff < 60 {
        "刚刚".into()
    } else if diff < 3600 {
        format!("{} 分钟前", diff / 60)
    } else if diff < 86_400 {
        format!("{} 小时前", diff / 3600)
    } else {
        format!("{} 天前", diff / 86_400)
    }
}

#[cfg(test)]
mod tests {
    use super::{compute_reorder_slides, format_history_time_at, quick_slot_xy};
    use std::collections::HashMap;
    use std::time::Instant;

    #[test]
    fn formats_relative_history_time() {
        assert_eq!(format_history_time_at(0, 1000), "");
        assert_eq!(format_history_time_at(1000, 1030), "刚刚");
        assert_eq!(format_history_time_at(1000, 1000 + 300), "5 分钟前");
        assert_eq!(format_history_time_at(1000, 1000 + 7200), "2 小时前");
        assert_eq!(format_history_time_at(1000, 1000 + 3 * 86_400), "3 天前");
    }

    #[test]
    fn reorder_slides_only_animate_displaced_items() {
        let keys = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<String>>();
        let old = keys(&["a", "b", "c"]);
        let new = keys(&["b", "a", "c"]);
        let prev = HashMap::new();
        let mut seq = 0;
        let now = Instant::now();
        let updates = compute_reorder_slides(&old, &new, 3, Some("b"), &prev, &mut seq, now);
        // 被拖动项不加补位动画，未位移项不登记，仅位移的 a 从槽位 0 补位到槽位 1。
        assert_eq!(updates.len(), 1);
        let (key, slide) = &updates[0];
        assert_eq!(key, "a");
        let (ox, oy) = quick_slot_xy(0, 3);
        let (nx, ny) = quick_slot_xy(1, 3);
        assert_eq!((slide.dx, slide.dy), (ox - nx, oy - ny));
    }
}
