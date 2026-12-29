//! 待办记事 GPUI 视图：
//! - `TodoCapsuleView`：固定宽高的贴边半边胶囊 + 展开的待办 / 记事小胶囊；
//! - `TodoPopupView`：右键管理菜单（新建、显示选框、删除、退出）；
//! - `TodoEditorView`：点击小胶囊打开的对象编辑窗口（标题 + 待办列表 / 记事文件）。

use crate::TodoCommand;
use crate::interaction::WindowDragKind;
use crate::settings::{DockSide, TodoSettings};
use crate::store::{TodoData, TodoEntry, TodoItem, TodoKind};
use gpui::prelude::*;
use gpui::{
    Bounds, ClickEvent, Context, Corners, CursorStyle, DispatchPhase, Div, Entity, Focusable, Font,
    FontStyle, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Render, ScrollHandle, SharedString, Subscription, TextRun, Window, canvas, div, fill,
    point, px, rgb, size, svg,
};
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wanx_ui::{Palette, RADIUS, TextInput, win32};

// ── 几何常量（逻辑像素，固定尺寸，不允许手动调整宽高）──
/// 待办 / 记事小胶囊统一高度（在原 26px 基础之上上下各增加 2px）。
pub const ITEM_H: f32 = 30.0;
/// 主胶囊高度与子胶囊统一（30px）。
pub const MAIN_H: f32 = ITEM_H;
/// 主胶囊固定宽度（文字区域固定宽度，展开 / 收起与数量变化均不改变胶囊宽度）；
/// 在 62px 基础上再向右收窄 2px：右缘贴屏幕边不变，左缘向右收 2px。
pub const MAIN_W: f32 = 60.0;
/// 主胶囊文字区域固定宽度。
const MAIN_TEXT_W: f32 = 39.0;
/// 主胶囊箭头图形边长（展开 / 收起共用同一 8×8 画布与 6×6 三角形，宽高完全一致）。
const MAIN_ARROW: f32 = 8.0;
/// 主胶囊箭头与文字间距（3px → 1px：图标向右靠近文字 2px）。
const MAIN_ARROW_GAP: f32 = 1.0;
/// 主胶囊内侧（圆角侧、远离屏幕边）水平内边距：10px → 8px，配合宽度再收窄 2px。
const MAIN_PAD_INNER: f32 = 8.0;
/// 主胶囊外侧（贴屏幕边）水平内边距：5px → 3px，使文字整体右移 2px。
const MAIN_PAD_OUTER: f32 = 3.0;
/// 子胶囊悬停时向左（向屏幕内侧）滑动展开的关闭按钮宽度。
pub const CLOSE_BTN_W: f32 = ITEM_H * 0.75;
/// 子胶囊悬停展开 / 折叠关闭按钮每帧逼近系数（约 60fps 下快速收敛）。
const EXPAND_EASE: f32 = 0.30;
/// 胶囊文字字号。
const CAPSULE_FONT: f32 = 12.0;
/// 小胶囊图标边长（待办 / 记事统一尺寸、统一线宽）。
const ICON_SIZE: f32 = 14.0;
/// 胶囊内侧（远离屏幕边）水平内边距。
const PAD_INNER: f32 = 8.0;
/// 胶囊外侧（贴屏幕边）水平内边距。
const PAD_OUTER: f32 = 5.0;
/// 小胶囊图标与标题间距。
const ICON_GAP: f32 = 4.0;
/// 胶囊描边宽度（仅上、下、内侧）。
const BORDER_W: f32 = 1.0;
/// 宽度余量：补偿文字排版在小数像素上的取整误差，避免文字恰好差 1px 被截断。
const WIDTH_SLACK: f32 = 1.5;
/// 胶囊之间的垂直间隔。
const ITEM_GAP: f32 = 15.0;
/// 胶囊堆叠与工作区上下边缘的最小间距。
const EDGE_MARGIN: f32 = 8.0;
/// 主胶囊内侧圆角半径（外侧贴边为直角）。
const MAIN_RADIUS: f32 = MAIN_H / 2.0;
/// 小胶囊内侧圆角半径（外侧贴边为直角）。
const ITEM_RADIUS: f32 = ITEM_H / 2.0;
/// 胶囊文字 / 图标默认颜色：暗色主题为浅灰，亮色主题为深色。
const CAPSULE_FG_DARK: u32 = 0x8A929E;
const CAPSULE_FG_LIGHT: u32 = 0x151821;
/// 拖拽子胶囊换位 / 吸附动画每帧逼近系数（约 60fps 下 100ms 左右收敛）。
const ANIM_EASE: f32 = 0.28;
/// 展开 / 折叠渐显动画总时长（毫秒）：按真实时间推进，不受帧率影响，约 300ms 完成。
const REVEAL_DURATION_MS: f32 = 200.0;
/// 单个子胶囊渐显 / 渐隐所占的进度跨度（以相邻条目的错峰间隔为 1 个单位；
/// 大于 1 使相邻条目的渐显过程平滑重叠）。
const REVEAL_FADE_UNITS: f32 = 2.0;
/// 编辑窗口展开 / 折叠消失动画总时长（毫秒）：按真实时间推进，不受帧率影响。
const EDITOR_ANIM_DURATION_MS: f32 = 200.0;
/// 编辑窗口内容列表右侧纵向滚动条参数（放在列表与窗口边框之间的独立槽内，不遮挡文字）。
const LIST_SCROLLBAR_PAD: f32 = 4.0;
const LIST_SCROLLBAR_MIN_THUMB: f32 = 28.0;
const LIST_SCROLLBAR_THUMB_W: f32 = 5.0;
const LIST_SCROLLBAR_THUMB_W_ACTIVE: f32 = 7.0;
const LIST_SCROLLBAR_GUTTER_W: f32 = 10.0;

fn mix_rgb(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |shift: u32| {
        let ca = ((a >> shift) & 0xFF) as f32;
        let cb = ((b >> shift) & 0xFF) as f32;
        ((ca + (cb - ca) * t).round() as u32).clamp(0, 255) << shift
    };
    ch(16) | ch(8) | ch(0)
}

#[derive(Clone, Copy)]
struct ListScrollDrag {
    start_y: f32,
    start_scroll: f32,
    travel: f32,
    max_scroll: f32,
}

/// 依据 ScrollHandle 当前视口高度与偏移计算滚动条几何：
/// 返回 (轨道高度, 滑块顶部偏移, 滑块高度, 滑块可移动行程, 最大滚动距离)；未超出时返回 None。
fn list_scrollbar_geometry(
    scroll: &ScrollHandle,
    viewport_h: f32,
) -> Option<(f32, f32, f32, f32, f32)> {
    let max_scroll = f32::from(scroll.max_offset().y);
    if viewport_h <= 1.0 || max_scroll <= 0.5 {
        return None;
    }
    let scrolled = (-f32::from(scroll.offset().y)).clamp(0.0, max_scroll);
    let track_h = (viewport_h - LIST_SCROLLBAR_PAD * 2.0).max(1.0);
    let content_h = viewport_h + max_scroll;
    let thumb_h =
        (track_h * viewport_h / content_h).clamp(LIST_SCROLLBAR_MIN_THUMB.min(track_h), track_h);
    let travel = (track_h - thumb_h).max(0.0);
    let ratio = (scrolled / max_scroll).clamp(0.0, 1.0);
    Some((
        track_h,
        LIST_SCROLLBAR_PAD + travel * ratio,
        thumb_h,
        travel,
        max_scroll,
    ))
}
/// 子胶囊新增显示时从槽位上方滑入的偏移（逻辑像素）。
const SHOW_SLIDE: f32 = 12.0;
/// 编辑窗口（子胶囊界面）标题与内容文本字号：标准 14px 基础上缩小一号。
const EDITOR_FONT: f32 = 13.0;
/// 编辑窗口最小尺寸（右下角缩放时钳制下限）。
pub const EDITOR_MIN_W: f32 = 300.0;
pub const EDITOR_MIN_H: f32 = 220.0;

// ── 内联矢量图形（统一画布与线宽，由 text_color 着色）──
/// 主胶囊箭头：8×8 画布内的等腰直角三角形（6×6 包围盒），仅方向不同，宽高完全一致。
const ARROW_SVG_LEFT: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8" width="8" height="8"><path d="M1 4 L7 1 L7 7 Z" fill="#000000"/></svg>"##;
const ARROW_SVG_RIGHT: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8" width="8" height="8"><path d="M7 4 L1 7 L1 1 Z" fill="#000000"/></svg>"##;
const ARROW_SVG_DOWN: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8" width="8" height="8"><path d="M4 7 L1 1 L7 1 Z" fill="#000000"/></svg>"##;
/// 待办图标（对勾）与记事图标（铅笔）：16×16 画布、统一 1.6 线宽与圆角端点。
const ICON_TODO_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" width="16" height="16"><path d="M2.6 8.0 L6.2 11.8 L13.4 3.2" fill="none" stroke="#000000" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
const ICON_NOTE_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" width="16" height="16"><g fill="none" stroke="#000000" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12.9 L4.1 9.3 L10.9 2.5 L13.5 5.1 L6.7 11.9 Z"/><path d="M9.3 4.1 L11.9 6.7"/></g></svg>"##;

/// 右键管理菜单宽度（布局更紧凑）。
pub const MENU_W: f32 = 224.0;
/// 右键管理菜单标题栏高度。
const MENU_HEADER_H: f32 = 32.0;
/// 右键管理菜单列表行高度。
const MENU_ROW_H: f32 = 26.0;
/// 右键管理菜单底部栏高度。
const MENU_FOOTER_H: f32 = 32.0;
/// 右键管理菜单列表区上下内边距之和。
const MENU_BODY_PAD: f32 = 6.0;
/// 右键管理菜单空列表占位高度。
const MENU_EMPTY_H: f32 = 36.0;
/// 右键管理菜单默认高度（用于窗口初始尺寸）。
pub const MENU_H: f32 = MENU_HEADER_H + 3.0 * MENU_ROW_H + MENU_BODY_PAD + MENU_FOOTER_H;
/// 菜单 / 编辑窗口与贴边胶囊之间的距离。
const POPUP_GAP: f32 = 8.0;
/// 对象编辑窗口默认尺寸。
pub const EDITOR_W: f32 = 400.0;
pub const EDITOR_H: f32 = 360.0;

/// 单个对象编辑窗口的运行时状态（多窗口并存，各自独立动画 / 置顶 / 位置大小）。
#[derive(Debug, Clone, Copy)]
pub struct EditorWindow {
    /// 目标矩形（逻辑像素 x, y, w, h）。
    pub rect: (f32, f32, f32, f32),
    /// 展开 / 折叠动画进度 0..1。
    pub anim: f32,
    pub anim_target: f32,
    /// 本轮展开 / 折叠动画的起始进度与起始时刻（按真实时间推进，总时长固定 200ms）。
    pub anim_from: f32,
    pub anim_started: Instant,
    pub closing: bool,
    /// 是否置顶（置顶时不随失焦关闭）。
    pub pinned: bool,
}

/// 胶囊、菜单与编辑窗口共享的待办记事状态。
pub struct TodoShared {
    pub settings: TodoSettings,
    pub palette: Palette,
    pub data: TodoData,
    /// 主胶囊是否处于展开状态（不持久化，重启后恢复收起）。
    pub expanded: bool,
    /// 当前打开的对象编辑窗口（每个对象独立一个窗口）。
    pub editors: HashMap<u64, EditorWindow>,
    /// 主胶囊是否被全局光标悬停（由宿主轮询统一驱动，避免 GPUI hover 残留）。
    pub main_hovered: bool,
    /// 各子胶囊本体是否被悬停（由宿主轮询统一驱动）。
    pub item_capsule_hover: HashMap<u64, bool>,
    /// 各子胶囊关闭按钮区域是否被悬停（由宿主轮询统一驱动）。
    pub item_close_hover: HashMap<u64, bool>,
    /// 各子胶囊悬停向左滑出关闭按钮的进度（0..1）与目标值。
    pub item_expand: HashMap<u64, f32>,
    pub item_expand_target: HashMap<u64, f32>,
    /// 各对象小胶囊按「图标 + 标题」实测的胶囊本体宽度。
    pub item_w: HashMap<u64, f32>,
    /// 用户上下拖动后的主胶囊顶部 y（逻辑屏幕坐标；None 表示默认居中）。
    pub main_y: Option<f32>,
    /// 拖拽子胶囊排序 / 吸附动画期间的当前屏幕 y（逻辑坐标）。
    pub item_anim_y: HashMap<u64, f32>,
    /// 展开 / 折叠动画进度（0=完全收起，1=完全展开）与目标值。
    pub reveal: f32,
    pub reveal_target: f32,
    /// 本轮展开 / 折叠动画的起始进度与起始时刻（按真实时间推进，帧率低也能按时完成）。
    reveal_start: f32,
    reveal_started: Instant,
    /// 全屏避让隐藏状态：为 true 时贴边胶囊窗口全部隐藏。
    pub hidden_fullscreen: bool,
    /// 主胶囊窗口句柄（0 表示尚未创建）。
    pub main_hwnd: isize,
}

impl TodoShared {
    pub fn new(settings: TodoSettings, palette: Palette) -> Self {
        let data = TodoData::load();
        let main_y = data.main_y.map(|v| v as f32);
        let mut shared = Self {
            settings,
            palette,
            data,
            expanded: false,
            editors: HashMap::new(),
            main_hovered: false,
            item_capsule_hover: HashMap::new(),
            item_close_hover: HashMap::new(),
            item_expand: HashMap::new(),
            item_expand_target: HashMap::new(),
            item_w: HashMap::new(),
            main_y,
            item_anim_y: HashMap::new(),
            reveal: 0.0,
            reveal_target: 0.0,
            reveal_start: 0.0,
            reveal_started: Instant::now(),
            hidden_fullscreen: false,
            main_hwnd: 0,
        };
        let entries: Vec<(u64, String)> = shared
            .data
            .items
            .iter()
            .map(|it| (it.id, display_title(it)))
            .collect();
        for (id, title) in entries {
            let w = item_capsule_width(None, &title);
            shared.item_w.insert(id, w);
        }
        shared
    }

    pub fn visible_count(&self) -> usize {
        self.data.visible_items().count()
    }

    /// 指定对象的小胶囊宽度（尚未实测时回退到最小宽度）。
    pub fn item_width(&self, id: u64) -> f32 {
        self.item_w.get(&id).copied().unwrap_or(ITEM_H + PAD_OUTER)
    }

    pub fn set_item_width(&mut self, id: u64, w: f32) {
        self.item_w.insert(id, w);
    }

    /// 指定对象在展开小胶囊列表中的序号（0 起）；未勾选显示时返回 None。
    pub fn visible_index(&self, id: u64) -> Option<usize> {
        self.data.visible_items().position(|it| it.id == id)
    }

    /// 主胶囊实际使用的宽度（固定宽度，不随文案变化）。
    pub fn main_width(&self) -> f32 {
        MAIN_W
    }

    /// 当前可见项在展开列表中的槽位顶部 y（逻辑屏幕坐标，对应物理像素整数取整）。
    pub fn item_slot_y(&self, index: usize) -> f32 {
        let layout = PixelLayout::current();
        layout.to_logical(layout.item_slot_top(self, index))
    }

    /// 子胶囊列表当前是否应该显示（展开中 / 展开完成，或折叠动画尚未结束）。
    pub fn shows_items(&self) -> bool {
        self.expanded || self.reveal > 0.001
    }

    /// 指定对象的编辑窗口是否已打开（正在关闭动画中视为不再激活）。
    pub fn is_editing(&self, id: u64) -> bool {
        self.editors.get(&id).map(|e| !e.closing).unwrap_or(false)
    }

    /// 当前是否有任何对象编辑窗口处于打开状态（含正在播放展开 / 折叠动画）。
    pub fn any_editor_open(&self) -> bool {
        !self.editors.is_empty()
    }

    /// 当前打开的对象编辑窗口数量（用于新窗口默认位置级联错开）。
    pub fn open_editor_count(&self) -> usize {
        self.editors.values().filter(|e| !e.closing).count()
    }

    /// 估算待办共享数据（对象条目、编辑状态与悬停/动画表等）当前占用字节，供工具箱显示。
    pub fn memory_estimate_bytes(&self) -> u64 {
        let t_item = std::mem::size_of::<crate::store::TodoItem>() as u64;
        let t_entry = std::mem::size_of::<crate::store::TodoEntry>() as u64;
        let mut bytes = std::mem::size_of::<Self>() as u64;
        bytes += self.data.items.capacity() as u64 * t_item;
        for it in &self.data.items {
            bytes += (it.title.capacity() + it.content.capacity()) as u64;
            bytes += it.entries.capacity() as u64 * t_entry;
            bytes += it
                .entries
                .iter()
                .map(|e| e.text.capacity() as u64)
                .sum::<u64>();
        }
        bytes += self.editors.len() as u64
            * (std::mem::size_of::<EditorWindow>() as u64 + std::mem::size_of::<u64>() as u64 + 16);
        bytes += (self.item_capsule_hover.len()
            + self.item_close_hover.len()
            + self.item_expand.len()
            + self.item_expand_target.len()
            + self.item_w.len()
            + self.item_anim_y.len()) as u64
            * 48;
        bytes
    }

    /// 关闭指定对象的编辑窗口（播放折叠动画，动画结束后由宿主隐藏窗口并移除状态）。
    pub fn close_editor(&mut self, id: u64) -> bool {
        let Some(editor) = self.editors.get_mut(&id) else {
            return false;
        };
        if editor.closing {
            return false;
        }
        editor.closing = true;
        editor.anim_from = editor.anim;
        editor.anim_target = 0.0;
        editor.anim_started = Instant::now();
        crate::kick_anim();
        true
    }

    /// 取走已完成折叠动画的编辑窗口 id，并移除其运行状态。
    pub fn take_finished_editors(&mut self) -> Vec<u64> {
        let finished: Vec<u64> = self
            .editors
            .iter()
            .filter(|(_, e)| e.closing && e.anim <= 0.001)
            .map(|(id, _)| *id)
            .collect();
        for id in &finished {
            self.editors.remove(id);
        }
        finished
    }

    /// 切换展开 / 收起：子胶囊保持各自纵向槽位不动，展开时自上而下依次渐显，
    /// 折叠时自下而上依次渐隐。
    /// 指定子胶囊悬停展开进度（0=折叠，1=完全展开关闭按钮）。
    pub fn item_expand_t(&self, id: u64) -> f32 {
        self.item_expand
            .get(&id)
            .copied()
            .unwrap_or(0.0)
            .clamp(0.0, 1.0)
    }

    /// 设置子胶囊悬停展开目标并启动动画。
    pub fn set_item_expand_target(&mut self, id: u64, expanded: bool) {
        let target = if expanded { 1.0 } else { 0.0 };
        let prev = self.item_expand_target.insert(id, target).unwrap_or(0.0);
        self.item_expand.entry(id).or_insert(0.0);
        if prev != target {
            crate::kick_anim();
        }
    }

    pub fn toggle_expanded(&mut self) {
        self.expanded = !self.expanded;
        self.item_anim_y.clear();
        // 展开 / 折叠时所有子胶囊的悬停关闭按钮复位。
        for v in self.item_expand_target.values_mut() {
            *v = 0.0;
        }
        if self.expanded {
            self.start_reveal(1.0);
            crate::kick_anim();
        } else if self.reveal > 0.0 {
            self.start_reveal(0.0);
            crate::kick_anim();
        } else {
            self.reveal_target = 0.0;
        }
    }

    /// 从当前进度启动一次展开 / 折叠动画：往返打断时从当前值继续，剩余时长按距离折算，
    /// 保证整段动画（含中途反向）在 `REVEAL_DURATION_MS` 以内结束。
    fn start_reveal(&mut self, target: f32) {
        self.reveal_start = self.reveal;
        self.reveal_target = target;
        self.reveal_started = Instant::now();
    }

    /// 显示 / 隐藏某个子胶囊（带占位 / 位移过渡）：其余子胶囊从原位置缓动到新槽位，
    /// 新显示的子胶囊从槽位上方滑入；隐藏时立即移除窗口。返回是否需要启动动画。
    pub fn set_visible_animated(&mut self, id: u64, show: bool) -> bool {
        let before: HashMap<u64, f32> = self
            .data
            .visible_items()
            .enumerate()
            .map(|(i, it)| {
                (
                    it.id,
                    self.item_anim_y
                        .get(&it.id)
                        .copied()
                        .unwrap_or_else(|| self.item_slot_y(i)),
                )
            })
            .collect();
        let Some(item) = self.data.item_mut(id) else {
            return false;
        };
        if item.visible == show {
            return false;
        }
        item.visible = show;
        self.data.save();
        // 隐藏项清理悬停展开关闭按钮状态。
        if !show {
            self.item_expand.remove(&id);
            self.item_expand_target.remove(&id);
        }
        if !self.shows_items() {
            self.item_anim_y.clear();
            return false;
        }
        let after: Vec<u64> = self.data.visible_items().map(|it| it.id).collect();
        self.item_anim_y.clear();
        for (index, item_id) in after.iter().copied().enumerate() {
            let target = self.item_slot_y(index);
            match before.get(&item_id) {
                Some(&old) if (old - target).abs() > 0.5 => {
                    self.item_anim_y.insert(item_id, old);
                }
                Some(_) => {}
                None => {
                    // 新显示的子胶囊：从槽位上方滑入。
                    self.item_anim_y.insert(item_id, target - SHOW_SLIDE);
                }
            }
        }
        let anim = !self.item_anim_y.is_empty();
        if anim {
            crate::kick_anim();
        }
        anim
    }

    /// 按真实时间推进展开 / 折叠动画，返回是否仍在动画中。
    fn step_reveal(&mut self) -> bool {
        if self.reveal == self.reveal_target {
            return false;
        }
        let distance = (self.reveal_target - self.reveal_start).abs();
        if distance <= f32::EPSILON {
            self.reveal = self.reveal_target;
            return false;
        }
        // 剩余时长按进度距离折算（整段 0→1 为 REVEAL_DURATION_MS）。
        let duration_ms = REVEAL_DURATION_MS * distance;
        let elapsed_ms = self.reveal_started.elapsed().as_secs_f32() * 1000.0;
        let t = (elapsed_ms / duration_ms).clamp(0.0, 1.0);
        self.reveal = if t >= 1.0 {
            self.reveal_target
        } else {
            self.reveal_start + (self.reveal_target - self.reveal_start) * t
        };
        self.reveal != self.reveal_target
    }

    /// 推进子胶囊悬停展开 / 折叠关闭按钮动画一帧，返回是否仍在动画中。
    fn step_item_expand(&mut self) -> bool {
        let visible: Vec<u64> = self.data.visible_items().map(|it| it.id).collect();
        let show = self.shows_items();
        self.item_expand
            .retain(|id, _| show && visible.contains(id));
        self.item_expand_target
            .retain(|id, _| show && visible.contains(id));
        let mut still = false;
        for id in visible {
            let target = self.item_expand_target.get(&id).copied().unwrap_or(0.0);
            let cur = self.item_expand.get(&id).copied().unwrap_or(0.0);
            let diff = target - cur;
            if diff.abs() > 0.012 {
                let next = cur + diff * EXPAND_EASE;
                self.item_expand
                    .insert(id, (next * 1000.0).round() / 1000.0);
                still = true;
            } else if cur != target {
                if target == 0.0 {
                    self.item_expand.remove(&id);
                } else {
                    self.item_expand.insert(id, target);
                }
            }
        }
        still
    }

    /// 本帧需要刷新重绘的悬停展开条目（当前值与目标不同，或目标已置 1 尚未起步）。
    pub fn expand_active_ids(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self
            .item_expand
            .iter()
            .filter(|(id, cur)| {
                let target = self.item_expand_target.get(id).copied().unwrap_or(0.0);
                (**cur - target).abs() > 1e-4
            })
            .map(|(id, _)| *id)
            .collect();
        for (id, target) in &self.item_expand_target {
            if *target > 0.0 && !self.item_expand.contains_key(id) {
                ids.push(*id);
            }
        }
        ids
    }

    /// 推进全部编辑窗口的展开 / 折叠动画，返回是否仍有动画未结束。
    /// 按真实时间推进（整段 0→1 固定 EDITOR_ANIM_DURATION_MS），不依赖帧率。
    fn step_editor_anim(&mut self) -> bool {
        let mut still = false;
        for editor in self.editors.values_mut() {
            if editor.anim == editor.anim_target {
                continue;
            }
            let distance = (editor.anim_target - editor.anim_from).abs();
            if distance <= f32::EPSILON {
                editor.anim = editor.anim_target;
                continue;
            }
            let duration_ms = EDITOR_ANIM_DURATION_MS * distance;
            let elapsed_ms = editor.anim_started.elapsed().as_secs_f32() * 1000.0;
            let t = (elapsed_ms / duration_ms).clamp(0.0, 1.0);
            editor.anim = if t >= 1.0 {
                editor.anim_target
            } else {
                editor.anim_from + (editor.anim_target - editor.anim_from) * t
            };
            if editor.anim != editor.anim_target {
                still = true;
            }
        }
        still
    }

    /// 推进全部胶囊动画（展开 / 折叠渐显、悬停展开关闭按钮、子胶囊换位 / 占位位移、编辑窗口展开 / 折叠）一帧。
    /// 返回 true 表示仍有动画未结束。
    pub fn step_animations(&mut self) -> bool {
        let mut still = self.step_reveal();
        still |= self.step_item_expand();
        still |= self.step_editor_anim();
        if !self.item_anim_y.is_empty() {
            still |= self.step_item_animations(None);
        }
        still
    }

    /// 开始拖拽子胶囊：以当前槽位初始化全部可见项的动画 y。
    pub fn begin_item_drag(&mut self) {
        let ids: Vec<u64> = self.data.visible_items().map(|it| it.id).collect();
        let mut anim = HashMap::with_capacity(ids.len());
        for (index, id) in ids.into_iter().enumerate() {
            let slot = self.item_slot_y(index);
            anim.insert(id, slot);
        }
        self.item_anim_y = anim;
    }

    /// 拖动小胶囊到指定屏幕 y：被拖项直接跟随光标，落入其他槽位时重排可见顺序。
    /// 返回 true 表示可见顺序发生了变化（已持久化）。
    pub fn drag_item_to(&mut self, id: u64, y: f32) -> bool {
        let layout = PixelLayout::current();
        let count = self.visible_count();
        if count == 0 {
            return false;
        }
        let first = layout.to_logical(layout.item_slot_top(self, 0));
        let last = layout.to_logical(layout.item_slot_top(self, count - 1));
        let y = y.clamp(first, last);
        self.item_anim_y.insert(id, y);
        // 目标槽位：按被拖项顶部越过哪个槽位边界判定。
        let step_px = (layout.item_h + layout.gap) as f32;
        let top_px = layout.item_slot_top(self, 0) as f32;
        let raw = (((y * layout.scale).round()) - top_px) / step_px;
        let target = (raw.round().max(0.0) as usize).min(count - 1);
        let Some(current) = self.visible_index(id) else {
            return false;
        };
        if current == target {
            return false;
        }
        self.move_visible_item(id, target);
        true
    }

    /// 把可见项 `id` 移动到可见顺序的 `target` 位置（不可见项位置保持不变）。
    fn move_visible_item(&mut self, id: u64, target: usize) {
        let mut order: Vec<u64> = self.data.visible_items().map(|it| it.id).collect();
        let Some(from) = order.iter().position(|&v| v == id) else {
            return;
        };
        let target = target.min(order.len().saturating_sub(1));
        if from == target {
            return;
        }
        order.remove(from);
        order.insert(target, id);
        let mut next = order.into_iter();
        let mut new_items = Vec::with_capacity(self.data.items.len());
        for old in &self.data.items {
            if old.visible {
                if let Some(next_id) = next.next() {
                    if let Some(item) = self.data.items.iter().find(|t| t.id == next_id) {
                        new_items.push(item.clone());
                        continue;
                    }
                }
            }
            new_items.push(old.clone());
        }
        self.data.items = new_items;
        self.data.save();
    }

    /// 推进小胶囊动画一帧：每个可见项从当前动画 y 向槽位 y 缓动（`skip` 项保持不动）。
    /// 返回 true 表示仍有未收敛的项。
    pub fn step_item_animations(&mut self, skip: Option<u64>) -> bool {
        let visible_ids: Vec<u64> = self.data.visible_items().map(|it| it.id).collect();
        let mut still = false;
        for (index, id) in visible_ids.iter().copied().enumerate() {
            if Some(id) == skip {
                still = true;
                continue;
            }
            let target = self.item_slot_y(index);
            if let Some(cur) = self.item_anim_y.get_mut(&id) {
                let diff = target - *cur;
                if diff.abs() > 0.1 {
                    *cur += diff * ANIM_EASE;
                    still = true;
                } else {
                    *cur = target;
                }
            }
        }
        self.item_anim_y.retain(|id, _| visible_ids.contains(id));
        // 全部收敛后清空动画值：后续几何直接按当前顺序的槽位计算，避免数据变化后残留旧位置。
        if !still {
            self.item_anim_y.clear();
        }
        still
    }
}

/// 主胶囊显示文本（箭头由独立矢量图形绘制）：展开时「收起」，收起时「N 个」。
fn main_label(shared: &TodoShared) -> String {
    if shared.expanded {
        "收起".to_string()
    } else {
        format!("{} 个", shared.visible_count())
    }
}

/// 与界面默认文字渲染一致的字体（系统 UI 字体）。
fn measure_font(weight: FontWeight) -> Font {
    Font {
        family: ".SystemUIFont".into(),
        features: Default::default(),
        fallbacks: None,
        weight,
        style: FontStyle::default(),
    }
}

/// 无窗口时的近似文字宽度（用于窗口创建前的初始定位）。
fn estimate_text_width(text: &str, size: f32) -> f32 {
    text.chars()
        .map(|c| if c.is_ascii() { size * 0.58 } else { size })
        .sum()
}

/// 单行文字宽度：优先使用 GPUI 文本系统实际排版宽度。
fn text_width(window: Option<&Window>, text: &str, size: f32, weight: FontWeight) -> f32 {
    let line = text.lines().next().unwrap_or("");
    if line.is_empty() {
        return 0.0;
    }
    if let Some(window) = window {
        let run = TextRun {
            len: line.len(),
            font: measure_font(weight),
            color: gpui::Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let layout = window
            .text_system()
            .layout_line(line.to_string(), px(size), &[run], None);
        return layout.width.as_f32();
    }
    estimate_text_width(line, size)
}

/// 小胶囊宽度：图标尺寸固定，仅标题按实测文字宽度自适应。
fn item_capsule_width(window: Option<&Window>, title: &str) -> f32 {
    let tw = text_width(window, title, CAPSULE_FONT, FontWeight::NORMAL);
    (PAD_INNER + ICON_SIZE + ICON_GAP + tw + PAD_OUTER + BORDER_W + WIDTH_SLACK).ceil()
}

/// 主显示器物理像素布局：所有胶囊位置与尺寸在设备像素上取整，
/// 保证同一缩放比例下主胶囊高度、小胶囊高度与子胶囊间隔逐像素一致。
struct PixelLayout {
    scale: f32,
    work_left: i32,
    work_top: i32,
    work_right: i32,
    work_bottom: i32,
    edge: i32,
    main_w: i32,
    main_h: i32,
    item_h: i32,
    gap: i32,
}

impl PixelLayout {
    fn current() -> Self {
        let (left, top, right, bottom, scale) = win32::primary_layout_metrics();
        Self::from_metrics(left, top, right, bottom, scale)
    }

    /// 由工作区物理像素矩形与缩放系数构造布局；所有逻辑尺寸在物理像素上取整。
    fn from_metrics(left: i32, top: i32, right: i32, bottom: i32, scale: f32) -> Self {
        let px = |v: f32| (v * scale).round() as i32;
        Self {
            scale,
            work_left: left,
            work_top: top,
            work_right: right,
            work_bottom: bottom,
            edge: px(EDGE_MARGIN),
            main_w: px(MAIN_W),
            main_h: px(MAIN_H),
            item_h: px(ITEM_H),
            gap: px(ITEM_GAP),
        }
    }

    /// 主胶囊允许的顶部物理像素范围：始终位于工作区内。
    /// 展开 / 折叠不改变主胶囊的纵向位置（子胶囊在当前主胶囊下方原位渐显 / 渐隐）。
    fn main_top_range(&self, _shared: &TodoShared) -> (i32, i32) {
        let min_top = self.work_top + self.edge;
        let max_top = (self.work_bottom - self.edge - self.main_h).max(min_top);
        (min_top, max_top)
    }

    /// 主胶囊顶部物理像素：用户拖动过则保持其位置（始终贴边、不越界）；
    /// 未拖动过时默认垂直居中，展开且下方空间不足时上移。
    fn main_top(&self, shared: &TodoShared) -> i32 {
        let (min_top, max_top) = self.main_top_range(shared);
        match shared.main_y {
            Some(y) => ((y * self.scale).round() as i32).clamp(min_top, max_top),
            None => {
                let center = self.work_top as f32
                    + (self.work_bottom - self.work_top - self.main_h) as f32 / 2.0;
                (center.round() as i32).clamp(min_top, max_top)
            }
        }
    }

    /// 第 `index` 个小胶囊槽位顶部的物理像素 y。
    fn item_slot_top(&self, shared: &TodoShared, index: usize) -> i32 {
        self.main_top(shared) + self.main_h + self.gap + index as i32 * (self.item_h + self.gap)
    }

    fn to_logical(&self, px: i32) -> f32 {
        px as f32 / self.scale
    }
}

/// 子胶囊在展开 / 折叠动画中的渐显进度（0..1）。
/// - 展开时（reveal 增大）自上而下依次渐显：最上方的条目先出现，下方条目依次跟进；
/// - 折叠时（reveal 减小）自下而上依次渐隐：最下方的条目先消失，最上方条目最后消失；
/// - 各条目始终停留在自己的纵向槽位上，不产生纵向位移。
fn item_reveal_progress(shared: &TodoShared, index: usize) -> f32 {
    let count = shared.visible_count();
    if count == 0 {
        return 0.0;
    }
    let last = (count - 1) as f32;
    // 总进度跨度：前 count-1 个错峰间隔 + 单个条目的渐显跨度。
    let span = last + REVEAL_FADE_UNITS;
    let raw = ((shared.reveal * span - index as f32) / REVEAL_FADE_UNITS).clamp(0.0, 1.0);
    // 平滑过渡（smoothstep），避免透明度线性变化带来生硬感。
    raw * raw * (3.0 - 2.0 * raw)
}

/// 将期望的主胶囊顶部 y 限制在允许的拖动范围内（返回与物理像素对齐的逻辑坐标）。
pub fn clamp_main_y(shared: &TodoShared, y: f32) -> f32 {
    let layout = PixelLayout::current();
    let (min_top, max_top) = layout.main_top_range(shared);
    let phys = (y * layout.scale).round() as i32;
    layout.to_logical(phys.clamp(min_top, max_top))
}

/// 主胶囊独立窗口的逻辑坐标矩形（固定宽度、紧贴主胶囊本身）。
pub fn capsule_bounds_logical(shared: &TodoShared) -> (f32, f32, f32, f32) {
    let layout = PixelLayout::current();
    let top = layout.main_top(shared);
    let x = match shared.settings.dock_side {
        DockSide::Left => layout.work_left,
        DockSide::Right => layout.work_right - layout.main_w,
    };
    (
        layout.to_logical(x),
        layout.to_logical(top),
        layout.to_logical(layout.main_w),
        layout.to_logical(layout.main_h),
    )
}

/// 缓出三次曲线：编辑窗口展开动画使用，起步快、收尾稳。
fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t) * (1.0 - t) * (1.0 - t)
}

/// 单个小胶囊独立窗口的逻辑坐标矩形：与主胶囊同侧贴边、高度统一，
/// 位于主胶囊下方按固定像素间隔依次排列；展开 / 折叠期间位置始终固定，
/// 仅通过窗口内透明度渐显 / 渐隐（由 `item_reveal_progress` 驱动）。
/// 排序 / 占位动画期间使用动画中的当前 y。
pub fn item_bounds_logical(
    shared: &TodoShared,
    id: u64,
    width: f32,
) -> Option<(f32, f32, f32, f32)> {
    let index = shared.visible_index(id)?;
    let layout = PixelLayout::current();
    let total_w = width.max(ITEM_H) + CLOSE_BTN_W;
    let phys_w = ((total_w * layout.scale).round() as i32).max(1);
    let x = match shared.settings.dock_side {
        DockSide::Left => layout.work_left,
        DockSide::Right => layout.work_right - phys_w,
    };
    let top = match shared.item_anim_y.get(&id) {
        Some(y) => (y * layout.scale).round() as i32,
        None => {
            // 展开 / 折叠渐显尚未开始的条目：隐藏窗口（不参与显示与交互）。
            if shared.reveal < 0.999 && item_reveal_progress(shared, index) <= 0.001 {
                return None;
            }
            layout.item_slot_top(shared, index)
        }
    };
    Some((
        layout.to_logical(x),
        layout.to_logical(top),
        layout.to_logical(phys_w),
        layout.to_logical(layout.item_h),
    ))
}

/// 小胶囊实际绘制 / 可交互区域的逻辑坐标矩形：固定宽度窗口内折叠时只占胶囊本体，
/// 悬停展开时随关闭区向屏幕内侧增长，贴边侧（右缘 / 左缘）始终与工作区边缘重合。
pub fn item_painted_bounds_logical(
    shared: &TodoShared,
    id: u64,
    width: f32,
) -> Option<(f32, f32, f32, f32)> {
    let (_, y, _, _) = item_bounds_logical(shared, id, width)?;
    let layout = PixelLayout::current();
    let painted = width.max(ITEM_H) + CLOSE_BTN_W * shared.item_expand_t(id);
    let phys_w = ((painted * layout.scale).round() as i32).max(1);
    let x = match shared.settings.dock_side {
        DockSide::Left => layout.work_left,
        DockSide::Right => layout.work_right - phys_w,
    };
    Some((
        layout.to_logical(x),
        y,
        layout.to_logical(phys_w),
        layout.to_logical(layout.item_h),
    ))
}

/// 全部小胶囊共用的单个覆盖层窗口逻辑矩形：覆盖全部可见槽位、顶部滑入余量与
/// 关闭按钮预留宽度，贴边对齐；未展开 / 全屏隐藏 / 无可见项时返回 None（隐藏覆盖层）。
pub fn items_overlay_bounds_logical(shared: &TodoShared) -> Option<(f32, f32, f32, f32)> {
    if !shared.shows_items() || shared.hidden_fullscreen {
        return None;
    }
    let ids: Vec<u64> = shared.data.visible_items().map(|it| it.id).collect();
    if ids.is_empty() {
        return None;
    }
    let layout = PixelLayout::current();
    let max_w = ids
        .iter()
        .map(|&id| shared.item_width(id).max(ITEM_H) + CLOSE_BTN_W)
        .fold(0.0f32, f32::max);
    let w_px = ((max_w * layout.scale).round() as i32).max(1);
    let x_px = match shared.settings.dock_side {
        DockSide::Left => layout.work_left,
        DockSide::Right => layout.work_right - w_px,
    };
    let first = layout.item_slot_top(shared, 0);
    let last = layout.item_slot_top(shared, ids.len() - 1) + layout.item_h;
    let slide_px = ((SHOW_SLIDE * layout.scale).round() as i32).max(0);
    let mut top = first - slide_px;
    let mut bottom = last;
    for (index, id) in ids.iter().enumerate() {
        if let Some(y) = shared.item_anim_y.get(id) {
            let y_px = (y * layout.scale).round() as i32;
            top = top.min(y_px);
            bottom = bottom.max(y_px + layout.item_h);
        } else if shared.reveal >= 0.999 || item_reveal_progress(shared, index) > 0.001 {
            let y_px = layout.item_slot_top(shared, index);
            top = top.min(y_px);
            bottom = bottom.max(y_px + layout.item_h);
        }
    }
    let h_px = (bottom - top).max(layout.item_h);
    Some((
        layout.to_logical(x_px),
        layout.to_logical(top),
        layout.to_logical(w_px),
        layout.to_logical(h_px),
    ))
}

/// 覆盖层窗口命中区域：每个可见子胶囊按实际可交互范围生成矩形（折叠时仅胶囊本体，
/// 展开 / 动画期间包含关闭按钮预留区）；矩形之间与透明预留区不响应鼠标、点击穿透。
fn items_overlay_regions(shared: &TodoShared) -> Vec<(i32, i32, i32, i32)> {
    let Some((_, oy, _, _)) = items_overlay_bounds_logical(shared) else {
        return Vec::new();
    };
    let layout = PixelLayout::current();
    let oy_px = (oy * layout.scale).round() as i32;
    let side_left = shared.settings.dock_side == DockSide::Left;
    let mut rects = Vec::new();
    for item in shared.data.visible_items() {
        let id = item.id;
        let width = shared.item_width(id).max(ITEM_H);
        let Some((_, iy, _, _)) = item_bounds_logical(shared, id, width) else {
            continue;
        };
        let rel_y_px = (iy * layout.scale).round() as i32 - oy_px;
        let h_px = (ITEM_H * layout.scale).round() as i32;
        let capsule_px = (width * layout.scale).round() as i32;
        let full_px = ((width + CLOSE_BTN_W) * layout.scale).round() as i32;
        let hit_w = if shared.item_expand_t(id) <= 0.001 {
            capsule_px
        } else {
            full_px
        };
        let (x0, x1) = if side_left { (0, hit_w) } else { (-hit_w, 0) };
        rects.push((x0, rel_y_px, x1, rel_y_px + h_px));
    }
    // 相对覆盖层窗口右缘的负坐标需换算为以左缘为原点（窗口宽度 = 最宽项总宽）。
    if !side_left {
        let max_full_px = shared
            .data
            .visible_items()
            .map(|it| {
                let w = shared.item_width(it.id).max(ITEM_H);
                ((w + CLOSE_BTN_W) * layout.scale).round() as i32
            })
            .fold(0i32, i32::max);
        for r in rects.iter_mut() {
            r.0 += max_full_px;
            r.2 += max_full_px;
        }
    }
    rects
}

/// 编辑窗口动画矩形：以目标矩形左上角为原点，按动画进度从左上方展开到右下方
/// （折叠时反向收缩回左上角）。`anim` 取值 0..1。
pub fn editor_anim_bounds(rect: (f32, f32, f32, f32), anim: f32) -> (f32, f32, f32, f32) {
    let e = ease_out_cubic(anim);
    let w = (rect.2 * e).max(1.0);
    let h = (rect.3 * e).max(1.0);
    (rect.0, rect.1, w, h)
}

/// 胶囊文字 / 图标默认颜色：暗色主题 #8A929E（浅灰），亮色主题 #151821（深色）。
fn capsule_fg(p: Palette) -> u32 {
    if p.bg < 0x800000 {
        CAPSULE_FG_DARK
    } else {
        CAPSULE_FG_LIGHT
    }
}

/// 小胶囊内联矢量图标（待办 / 记事统一尺寸与线宽）。
fn icon_svg(kind: TodoKind) -> &'static [u8] {
    match kind {
        TodoKind::Todo => ICON_TODO_SVG,
        TodoKind::Note => ICON_NOTE_SVG,
    }
}

/// 小胶囊单行文本：空标题回退。
fn display_title(item: &TodoItem) -> String {
    if item.title.trim().is_empty() {
        "（未命名）".to_string()
    } else {
        item.title.trim().to_string()
    }
}

/// 子胶囊状态配色（描边 / 背景 / 前景）：悬停或正在编辑（对应编辑窗口已打开）时
/// 统一使用当前主题强调色，空闲时使用主题自适应前景与面板色。
fn capsule_colors(
    capsule_hovered: bool,
    close_hovered: bool,
    active: bool,
    p: Palette,
) -> (u32, u32, u32) {
    let lit = capsule_hovered || active;
    let border = if lit || close_hovered {
        p.accent
    } else {
        p.border_hi
    };
    let bg = if lit { p.accent_dim } else { p.panel };
    let fg = if lit { p.accent } else { capsule_fg(p) };
    (border, bg, fg)
}

/// 胶囊左右内边距：外侧（贴屏幕边）小、内侧（圆角侧）略大。
fn capsule_padding(side_left: bool) -> (f32, f32) {
    if side_left {
        (PAD_OUTER, PAD_INNER)
    } else {
        (PAD_INNER, PAD_OUTER)
    }
}

/// 去边框弹出窗口首次显示后，在下一个事件循环补一次显隐循环以提交首帧画面。
fn reveal_overlay_later<V: 'static>(hwnd: isize, cx: &mut Context<V>) {
    if hwnd == 0 {
        return;
    }
    cx.spawn(async move |_this, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(60))
            .await;
        win32::nudge_overlay(hwnd as *mut core::ffi::c_void);
    })
    .detach();
}

// ───────────────────────── 贴边半边胶囊（主胶囊 + 独立小胶囊窗口）─────────────────────────

/// 贴边主胶囊窗口：固定宽高；左键点击展开 / 收起，按住上下拖动改变位置（始终贴边）；
/// 右键打开管理菜单。小胶囊由各自独立窗口承载并跟随主胶囊定位。
pub struct TodoCapsuleView {
    shared: Arc<Mutex<TodoShared>>,
    hwnd: isize,
}

impl TodoCapsuleView {
    pub fn new(shared: Arc<Mutex<TodoShared>>, hwnd: isize, _cx: &mut Context<Self>) -> Self {
        if hwnd != 0 {
            if let Ok(mut guard) = shared.lock() {
                guard.main_hwnd = hwnd;
            }
        }
        Self { shared, hwnd }
    }

    /// 窗口创建完成后定位并显示（不抢焦点）。
    pub fn on_ready(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.apply_position();
        if self.hwnd != 0 {
            win32::show_overlay_no_activate(self.hwnd as *mut core::ffi::c_void);
            win32::request_repaint(self.hwnd as *mut core::ffi::c_void);
            reveal_overlay_later(self.hwnd, cx);
        }
        cx.notify();
    }

    /// 外部数据 / 设置变化：重新定位并重绘；若此前因全屏避让被隐藏则恢复显示。
    pub fn refresh(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.apply_position();
        if self.hwnd != 0 {
            let ptr = self.hwnd as *mut core::ffi::c_void;
            let hidden = self
                .shared
                .lock()
                .map(|g| g.hidden_fullscreen)
                .unwrap_or(false);
            if !hidden && !win32::is_visible(ptr) {
                win32::show_overlay_no_activate(ptr);
                reveal_overlay_later(self.hwnd, cx);
            }
            win32::request_repaint(ptr);
        }
        cx.notify();
    }

    fn apply_position(&self) {
        if self.hwnd == 0 {
            return;
        }
        let Ok(guard) = self.shared.lock() else {
            return;
        };
        let (x, y, w, h) = capsule_bounds_logical(&guard);
        win32::position_overlay_window(self.hwnd as *mut core::ffi::c_void, x, y, w, h);
    }

    fn on_main_hover(&mut self, _hovered: &bool, _window: &mut Window, _cx: &mut Context<Self>) {
        // 悬停状态统一由宿主主循环按全局光标位置轮询写入共享状态并触发重绘，
        // 不依赖 GPUI hover 事件，避免光标移出后样式残留。
    }

    /// 左键按下：记录起点，由宿主主循环区分「点击展开 / 收起」与「上下拖动」。
    fn on_main_left_down(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        let (origin_y, cursor_y) =
            match win32::window_origin_logical(self.hwnd as *mut core::ffi::c_void) {
                Some((_, oy)) => (oy, oy + event.position.y.as_f32()),
                None => {
                    let cy = win32::cursor_logical().1;
                    (cy, cy)
                }
            };
        crate::press_main(cursor_y, origin_y);
    }

    fn on_main_right_click(
        &mut self,
        _event: &MouseDownEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        crate::push_command(TodoCommand::OpenPopup);
    }
}

impl Render for TodoCapsuleView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (p, side_left, label, expanded, hovered) = {
            let Ok(guard) = self.shared.lock() else {
                return div().into_any_element();
            };
            (
                guard.palette,
                guard.settings.dock_side == DockSide::Left,
                main_label(&guard),
                guard.expanded,
                guard.main_hovered,
            )
        };
        let (pl, pr) = {
            // 主胶囊使用独立的内外边距：图标右移靠近文字，文字整体右移 2px。
            if side_left {
                (MAIN_PAD_OUTER, MAIN_PAD_INNER)
            } else {
                (MAIN_PAD_INNER, MAIN_PAD_OUTER)
            }
        };
        let fg = if hovered { p.accent } else { capsule_fg(p) };
        let border_color = if hovered { p.accent } else { p.border_hi };
        let bg = if hovered { p.panel_2 } else { p.panel };
        // 展开与收起仅箭头方向不同：同一 8×8 画布、同一 6×6 三角形。
        let arrow = match (expanded, side_left) {
            (true, _) => ARROW_SVG_DOWN,
            (false, true) => ARROW_SVG_RIGHT,
            (false, false) => ARROW_SVG_LEFT,
        };

        // 主胶囊：固定宽度与文字区域宽度，箭头 + 文字居中；仅上 / 下 / 内侧描边。
        div()
            .id("todo-capsule-main")
            .size_full()
            .when(!side_left, |d| {
                d.rounded_l(px(MAIN_RADIUS))
                    .border_t_1()
                    .border_b_1()
                    .border_l_1()
            })
            .when(side_left, |d| {
                d.rounded_r(px(MAIN_RADIUS))
                    .border_t_1()
                    .border_b_1()
                    .border_r_1()
            })
            .pl(px(pl))
            .pr(px(pr))
            .bg(rgb(bg))
            .border_color(rgb(border_color))
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(MAIN_ARROW_GAP))
            .text_size(px(CAPSULE_FONT))
            .text_color(rgb(fg))
            .cursor_pointer()
            .on_hover(cx.listener(Self::on_main_hover))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_main_left_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_main_right_click))
            .child(
                svg()
                    .data(arrow)
                    .flex_none()
                    .w(px(MAIN_ARROW))
                    .h(px(MAIN_ARROW))
                    .text_color(rgb(fg)),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(MAIN_TEXT_W))
                    .flex()
                    .justify_center()
                    .child(label),
            )
            .into_any_element()
    }
}

/// 全部待办 / 记事小胶囊共用的单个透明覆盖层窗口：所有小胶囊在同一窗口内按槽位绝对定位，
/// 统一绘制与命中测试（不再为每个对象创建独立 GPUI 窗口，避免每个窗口一套 D3D11 /
/// DirectComposition 渲染资源的固定内存开销）。
/// 统一高度，贴边侧无圆角（直角贴屏幕边缘）、内侧半圆；鼠标悬停时胶囊向屏幕内侧滑出
/// 关闭按钮「✕」，移开后滑回贴边；点击胶囊打开 / 关闭对应对象编辑窗口，按住可上下拖动排序。
pub struct TodoItemsView {
    shared: Arc<Mutex<TodoShared>>,
    hwnd: isize,
    /// 最近一次已同步给 GPUI 视口的窗口逻辑尺寸。
    synced_size: Option<(f32, f32)>,
    /// 最近一次写入窗口的命中区域（相对客户区物理像素）；未变化时不重复设置。
    region_sig: Vec<(i32, i32, i32, i32)>,
}

/// 单个小胶囊在覆盖层窗口内绘制所需的状态快照。
struct ItemVisual {
    id: u64,
    kind: TodoKind,
    title: String,
    active: bool,
    expand_t: f32,
    capsule_w: f32,
    capsule_hovered: bool,
    close_hovered: bool,
    opacity: f32,
    rel_y: f32,
}

impl TodoItemsView {
    pub fn new(shared: Arc<Mutex<TodoShared>>, hwnd: isize, _cx: &mut Context<Self>) -> Self {
        Self {
            shared,
            hwnd,
            synced_size: None,
            region_sig: Vec::new(),
        }
    }

    /// 窗口创建完成后首次定位、同步窗口尺寸 / 命中区域并按需显示（不抢焦点）。
    pub fn on_ready(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync(window, cx);
    }

    /// 数据 / 设置 / 主胶囊状态变化后重新定位、同步显隐并重绘。
    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync(window, cx);
    }

    /// 动画逐帧通知：窗口跟随主胶囊移动、重排子胶囊位置、重算命中区域并重绘。
    pub fn on_anim_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync(window, cx);
    }

    /// 同步覆盖层窗口的位置、尺寸、显隐、命中区域与重绘。
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hwnd == 0 {
            cx.notify();
            return;
        }
        // 用 GPUI 文本系统实测每个对象小胶囊宽度（标题 / 主题变化后跟随更新）。
        let titles: Vec<(u64, String)> = match self.shared.lock() {
            Ok(guard) => guard
                .data
                .items
                .iter()
                .map(|it| (it.id, display_title(it)))
                .collect(),
            Err(_) => Vec::new(),
        };
        if !titles.is_empty() {
            let measured: Vec<(u64, f32)> = titles
                .into_iter()
                .map(|(id, title)| (id, item_capsule_width(Some(window), &title)))
                .collect();
            if let Ok(mut guard) = self.shared.lock() {
                for (id, w) in measured {
                    guard.set_item_width(id, w);
                }
            }
        }
        let hwnd = self.hwnd as *mut core::ffi::c_void;
        let (bounds, regions) = match self.shared.lock() {
            Ok(guard) => (
                items_overlay_bounds_logical(&guard),
                items_overlay_regions(&guard),
            ),
            Err(_) => (None, Vec::new()),
        };
        match bounds {
            Some((x, y, w, h)) => {
                win32::position_overlay_window(hwnd, x, y, w, h);
                if !win32::is_visible(hwnd) {
                    win32::show_overlay_no_activate(hwnd);
                }
                let resized = self.synced_size != Some((w, h));
                if resized {
                    self.synced_size = Some((w, h));
                    window.bounds_changed(cx);
                }
                if regions.is_empty() {
                    if !self.region_sig.is_empty() {
                        win32::set_window_regions(hwnd, &[]);
                        self.region_sig.clear();
                    }
                } else if self.region_sig != regions {
                    win32::set_window_regions(hwnd, &regions);
                    self.region_sig = regions;
                }
                // 标记该窗口脏并异步失效：首次显示时视图尚未被 GPUI 跟踪，仅 cx.notify()
                // 不会让窗口产生帧请求；同步 UpdateWindow 又会在 App 借用期间丢失帧请求。
                window.refresh();
                win32::request_repaint_async(hwnd);
            }
            None => {
                if win32::is_visible(hwnd) {
                    win32::hide(hwnd);
                }
                if !self.region_sig.is_empty() {
                    win32::set_window_regions(hwnd, &[]);
                    self.region_sig.clear();
                }
                // 隐藏状态下缩到小胶囊最小尺寸：避免保留展开后大尺寸的交换链 / 深度缓冲。
                let (side_left, x, y) = match self.shared.lock() {
                    Ok(guard) => {
                        let (cx0, cy0, _, ch) = capsule_bounds_logical(&guard);
                        (
                            guard.settings.dock_side == DockSide::Left,
                            cx0,
                            cy0 + ch + ITEM_GAP,
                        )
                    }
                    Err(_) => (false, 0.0, 0.0),
                };
                let (w, h) = (ITEM_H + CLOSE_BTN_W + PAD_INNER, ITEM_H);
                let x = if side_left { x } else { x + MAIN_W - w };
                win32::position_overlay_window(hwnd, x, y, w, h);
                if self.synced_size != Some((w, h)) {
                    self.synced_size = Some((w, h));
                    window.bounds_changed(cx);
                }
            }
        }
        cx.notify();
    }

    /// 左键按下指定子胶囊本体：记录起点，由宿主主循环区分「点击打开编辑」与「上下拖动排序」。
    fn on_item_left_down(
        &mut self,
        id: u64,
        event: &MouseDownEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        let cursor_y = match win32::window_origin_logical(self.hwnd as *mut core::ffi::c_void) {
            Some((_, oy)) => oy + event.position.y.as_f32(),
            None => win32::cursor_logical().1,
        };
        // 记录该小胶囊当前的屏幕顶部 y（而非覆盖层窗口顶部），拖动 / 排序按项定位。
        let start_y = match self.shared.lock() {
            Ok(guard) => {
                let width = guard.item_width(id).max(ITEM_H);
                item_bounds_logical(&guard, id, width).map(|b| b.1)
            }
            Err(_) => None,
        }
        .unwrap_or(cursor_y);
        crate::press_item(id, cursor_y, start_y);
    }

    /// 点击关闭按钮：隐藏此子胶囊（其余子胶囊以占位动画移动到新槽位）。
    fn hide_item(&mut self, id: u64, cx: &mut Context<Self>) {
        let visible = self
            .shared
            .lock()
            .ok()
            .and_then(|g| g.data.item(id).map(|it| it.visible))
            .unwrap_or(false);
        if visible {
            if let Ok(mut guard) = self.shared.lock() {
                guard.set_visible_animated(id, false);
            }
            crate::request_refresh();
        }
        cx.notify();
    }
}

impl Render for TodoItemsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (p, side_left, visuals) = {
            let Ok(guard) = self.shared.lock() else {
                return div().into_any_element();
            };
            let Some((_, oy, _, _)) = items_overlay_bounds_logical(&guard) else {
                return div().into_any_element();
            };
            let p = guard.palette;
            let side_left = guard.settings.dock_side == DockSide::Left;
            let mut visuals: Vec<ItemVisual> = Vec::new();
            for (index, item) in guard.data.visible_items().enumerate() {
                let id = item.id;
                let opacity = item_reveal_progress(&guard, index);
                if opacity <= 0.001 {
                    continue;
                }
                let title = display_title(item);
                let capsule_w = guard.item_width(id).max(ITEM_H);
                let Some((_, iy, _, _)) = item_bounds_logical(&guard, id, capsule_w) else {
                    continue;
                };
                visuals.push(ItemVisual {
                    id,
                    kind: item.kind,
                    title,
                    active: guard.is_editing(id),
                    expand_t: guard.item_expand_t(id),
                    capsule_w,
                    capsule_hovered: guard.item_capsule_hover.get(&id).copied().unwrap_or(false),
                    close_hovered: guard.item_close_hover.get(&id).copied().unwrap_or(false),
                    opacity,
                    rel_y: iy - oy,
                });
            }
            (p, side_left, visuals)
        };
        let fg = capsule_fg(p);
        let (pl, pr) = capsule_padding(side_left);
        let mut root = div().id("todo-items-overlay").relative().size_full();
        for v in visuals {
            let (border_color, capsule_bg, capsule_text) =
                capsule_colors(v.capsule_hovered, v.close_hovered, v.active, p);
            let icon_color = capsule_text;
            let close_bg = if v.close_hovered {
                p.accent_dim
            } else {
                p.panel
            };
            let close_text = if v.close_hovered { p.accent } else { fg };
            let expand = v.expand_t.clamp(0.0, 1.0);
            let reveal_w = (expand * CLOSE_BTN_W).max(0.0);
            let id = v.id;

            let capsule_region = div()
                .id(SharedString::from(format!("todo-item-capsule-body-{}", id)))
                .flex_none()
                .h_full()
                .w(px((v.capsule_w - BORDER_W).max(1.0)))
                .when(!side_left, |d| d.rounded_l(px(ITEM_RADIUS - BORDER_W)))
                .when(side_left, |d| d.rounded_r(px(ITEM_RADIUS - BORDER_W)))
                .pl(px(pl))
                .pr(px(pr))
                .bg(rgb(capsule_bg))
                .overflow_hidden()
                .flex()
                .items_center()
                .gap(px(ICON_GAP))
                .when(side_left, |d| d.flex_row_reverse())
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(
                        move |this: &mut Self,
                              event: &MouseDownEvent,
                              window: &mut Window,
                              cx: &mut Context<Self>| {
                            this.on_item_left_down(id, event, window, cx);
                        },
                    ),
                )
                .child(
                    svg()
                        .data(icon_svg(v.kind))
                        .flex_none()
                        .w(px(ICON_SIZE))
                        .h(px(ICON_SIZE))
                        .text_color(rgb(icon_color)),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(CAPSULE_FONT))
                        .text_color(rgb(capsule_text))
                        .whitespace_nowrap()
                        .child(v.title.clone()),
                );

            let close_region = div()
                .id(SharedString::from(format!("todo-item-close-{}", id)))
                .flex_none()
                .h_full()
                .w(px(reveal_w))
                .bg(rgb(close_bg))
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_click(cx.listener(
                    move |this: &mut Self,
                          _: &ClickEvent,
                          _window: &mut Window,
                          cx: &mut Context<Self>| {
                        this.hide_item(id, cx);
                    },
                ))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(close_text))
                        .child("✕"),
                );

            let container = div()
                .id(SharedString::from(format!("todo-item-capsule-{}", id)))
                .absolute()
                .top(px(v.rel_y))
                .h(px(ITEM_H))
                .when(!side_left, |d| {
                    d.right_0().rounded_l(px(ITEM_RADIUS)).border_l_1()
                })
                .when(side_left, |d| {
                    d.left_0().rounded_r(px(ITEM_RADIUS)).border_r_1()
                })
                .w(px(v.capsule_w + reveal_w))
                .border_t_1()
                .border_b_1()
                .border_color(rgb(border_color))
                .bg(rgb(capsule_bg))
                .opacity(v.opacity)
                .overflow_hidden()
                .flex()
                .items_center()
                .when(side_left, |d| d.flex_row_reverse())
                .child(capsule_region)
                .child(close_region);
            root = root.child(container);
        }
        root.into_any_element()
    }
}

// ───────────────────────── 右键管理菜单 ─────────────────────────

struct TodoTip {
    text: SharedString,
    palette: Palette,
}

impl Render for TodoTip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        div()
            .rounded(px(RADIUS))
            .bg(rgb(p.panel_3))
            .border_1()
            .border_color(rgb(p.border_hi))
            .px(px(8.))
            .py(px(4.))
            .text_size(px(11.))
            .text_color(rgb(p.text))
            .child(self.text.clone())
    }
}

fn tooltip_for(
    text: &'static str,
    p: Palette,
) -> impl Fn(&mut Window, &mut gpui::App) -> gpui::AnyView + 'static {
    move |_window, cx| {
        cx.new(|_| TodoTip {
            text: text.into(),
            palette: p,
        })
        .into()
    }
}

pub struct TodoPopupView {
    shared: Arc<Mutex<TodoShared>>,
    hwnd: isize,
    scroll: ScrollHandle,
    /// 等待二次确认删除的对象 id（首次点击删除后进入确认状态）。
    pending_delete: Option<u64>,
}

impl TodoPopupView {
    pub fn new(
        shared: Arc<Mutex<TodoShared>>,
        hwnd: isize,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Self {
        Self {
            shared,
            hwnd,
            scroll: ScrollHandle::new(),
            pending_delete: None,
        }
    }

    /// 按当前条目数量计算菜单尺寸与位置（固定宽度，高度随条目数量自适应并限制上限）。
    /// 若用户拖动过菜单则优先使用记住的位置（钳制在工作区内）。
    fn layout(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hwnd == 0 {
            return;
        }
        let (count, side_left, main_w, menu_pos) = match self.shared.lock() {
            Ok(g) => (
                g.data.items.len(),
                g.settings.dock_side == DockSide::Left,
                g.main_width(),
                g.data.menu_pos,
            ),
            Err(_) => return,
        };
        let (wx, wy, ww, wh) = win32::primary_work_area_logical();
        let w = MENU_W.min((ww - EDGE_MARGIN * 2.0).max(180.0));
        let body_h = if count == 0 {
            MENU_EMPTY_H + MENU_BODY_PAD
        } else {
            count as f32 * MENU_ROW_H + MENU_BODY_PAD
        };
        let want_h = MENU_HEADER_H + body_h + MENU_FOOTER_H;
        let max_h = (wh - EDGE_MARGIN * 2.0).max(160.0);
        let h = want_h.min(max_h).max(140.0_f32.min(max_h));
        let min_x = wx + EDGE_MARGIN;
        let max_x = (wx + ww - w - EDGE_MARGIN).max(min_x);
        let min_y = wy + EDGE_MARGIN;
        let max_y = (wy + wh - h - EDGE_MARGIN).max(min_y);
        let (x, y) = match menu_pos {
            Some([mx, my]) => (
                (mx as f32).clamp(min_x, max_x),
                (my as f32).clamp(min_y, max_y),
            ),
            None => {
                let x = if side_left {
                    (wx + main_w + POPUP_GAP).min(max_x)
                } else {
                    (wx + ww - main_w - POPUP_GAP - w).max(min_x)
                };
                (x, wy + (wh - h) / 2.0)
            }
        };
        win32::position_overlay_window(self.hwnd as *mut core::ffi::c_void, x, y, w, h);
        // 窗口高度随条目数变化后，显式按最新客户区刷新 GPUI 视口，避免仍按旧高度布局
        // 导致底部「关闭」栏被裁掉。
        window.bounds_changed(cx);
    }

    /// 打开并激活管理菜单：贴在胶囊内侧（或记住的位置），失去焦点由宿主轮询关闭。
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hwnd == 0 {
            return;
        }
        self.pending_delete = None;
        self.layout(window, cx);
        let hwnd = self.hwnd as *mut core::ffi::c_void;
        win32::show_ready(hwnd, true);
        win32::request_repaint(hwnd);
        cx.notify();
    }

    /// 主题 / 数据变化后刷新菜单（重新计算尺寸与位置）。
    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.layout(window, cx);
        if self.hwnd != 0 {
            win32::request_repaint(self.hwnd as *mut core::ffi::c_void);
        }
        cx.notify();
    }

    /// 标题栏按下：开始拖动菜单窗口（松开时由宿主保存位置）。
    fn on_header_down(
        &mut self,
        _event: &MouseDownEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if self.hwnd == 0 {
            return;
        }
        let Some(rect) = win32::window_client_rect_logical(self.hwnd as *mut core::ffi::c_void)
        else {
            return;
        };
        crate::begin_window_drag(WindowDragKind::PopupMove, win32::cursor_logical(), rect);
    }

    fn on_new_item(&mut self, kind: TodoKind, window: &mut Window, cx: &mut Context<Self>) {
        if let Ok(mut guard) = self.shared.lock() {
            guard.data.add(kind);
            guard.data.save();
        }
        self.pending_delete = None;
        // 新建后立即按最新条目数量重算菜单高度并定位。
        self.layout(window, cx);
        crate::request_refresh();
        cx.notify();
    }

    fn toggle_visible(&mut self, id: u64, cx: &mut Context<Self>) {
        impl_visible(&self.shared, id);
        self.pending_delete = None;
        crate::request_refresh();
        cx.notify();
    }

    /// 首次点击删除：进入二次确认状态。
    fn request_delete(&mut self, id: u64, cx: &mut Context<Self>) {
        self.pending_delete = Some(id);
        cx.notify();
    }

    fn cancel_delete(&mut self, cx: &mut Context<Self>) {
        self.pending_delete = None;
        cx.notify();
    }

    /// 二次确认后真正删除对象。
    fn confirm_delete(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let editing = {
            let Ok(mut guard) = self.shared.lock() else {
                return;
            };
            if !guard.data.remove_item(id) {
                return;
            }
            guard.data.save();
            guard.editors.contains_key(&id)
        };
        self.pending_delete = None;
        // 删除后立即按最新条目数量重算菜单高度并定位。
        self.layout(window, cx);
        if editing {
            crate::push_command(TodoCommand::CloseEditor(id));
        }
        crate::request_refresh();
        cx.notify();
    }

    fn open_editor(&mut self, id: u64, cx: &mut Context<Self>) {
        self.pending_delete = None;
        crate::push_command(TodoCommand::ClosePopup);
        crate::push_command(TodoCommand::OpenEditor(id));
        cx.notify();
    }

    fn close_popup(&mut self, _event: &ClickEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        crate::push_command(TodoCommand::ClosePopup);
    }

    /// 右上角新建按钮：统一 14×14 线性图标 + 更小号的「+」符号。
    fn new_item_button(
        &self,
        id: &'static str,
        tip: &'static str,
        kind: TodoKind,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(id)
            .flex_none()
            .w(px(24.))
            .h(px(24.))
            .rounded(px(5.))
            .flex()
            .items_center()
            .justify_center()
            .text_color(rgb(p.text_dim))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(p.panel_2)).text_color(rgb(p.accent)))
            .tooltip(tooltip_for(tip, p))
            .tooltip_show_delay(Duration::from_millis(300))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.on_new_item(kind, window, cx)
            }))
            .child(
                svg()
                    .data(icon_svg(kind))
                    .flex_none()
                    .w(px(ICON_SIZE))
                    .h(px(ICON_SIZE))
                    .text_color(rgb(p.text_dim)),
            )
            .child(
                div()
                    .flex_none()
                    .mt(px(4.))
                    .ml(px(1.))
                    .text_size(px(9.))
                    .line_height(px(9.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.accent))
                    .child("+"),
            )
    }

    fn render_row(
        &self,
        item: &TodoMenuRow,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = item.id;
        let visible = item.visible;
        let glyph_color = p.accent;
        let title = item.title.clone();
        let pending = self.pending_delete == Some(id);

        let check = div()
            .id(SharedString::from(format!("todo-menu-check-{}", id)))
            .flex_none()
            .w(px(15.))
            .h(px(15.))
            .rounded(px(4.))
            .border_1()
            .border_color(rgb(if visible { p.accent } else { p.border_hi }))
            .bg(rgb(if visible { p.accent } else { p.panel }))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(10.))
            .text_color(rgb(0xffffff))
            .cursor_pointer()
            .hover(move |s| s.border_color(rgb(p.accent)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| this.toggle_visible(id, cx)))
            .child(if visible { "✓" } else { "" });

        let open_area = div()
            .id(SharedString::from(format!("todo-menu-open-{}", id)))
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .items_center()
            .gap(px(6.))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| this.open_editor(id, cx)))
            .child(
                svg()
                    .data(icon_svg(item.kind))
                    .flex_none()
                    .w(px(ICON_SIZE))
                    .h(px(ICON_SIZE))
                    .text_color(rgb(glyph_color)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_size(px(12.))
                    .text_color(rgb(p.text))
                    .text_ellipsis()
                    .child(title),
            );

        let delete: gpui::AnyElement = if pending {
            let confirm = div()
                .id(SharedString::from(format!("todo-menu-del-ok-{}", id)))
                .flex_none()
                .h(px(19.))
                .px(px(5.))
                .rounded(px(4.))
                .bg(rgb(p.close_hover))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.5))
                .text_color(rgb(0xffffff))
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(p.red)))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.confirm_delete(id, window, cx)
                }))
                .child("删除");
            let cancel = div()
                .id(SharedString::from(format!("todo-menu-del-cancel-{}", id)))
                .flex_none()
                .h(px(19.))
                .px(px(5.))
                .rounded(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.5))
                .text_color(rgb(p.muted))
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(p.panel_3)).text_color(rgb(p.text)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| this.cancel_delete(cx)))
                .child("取消");
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(3.))
                .child(confirm)
                .child(cancel)
                .into_any_element()
        } else {
            div()
                .id(SharedString::from(format!("todo-menu-del-{}", id)))
                .flex_none()
                .w(px(20.))
                .h(px(20.))
                .rounded(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .text_color(rgb(p.muted))
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(p.close_hover)).text_color(rgb(0xffffff)))
                .on_click(
                    cx.listener(move |this, _: &ClickEvent, _w, cx| this.request_delete(id, cx)),
                )
                .child("×")
                .into_any_element()
        };

        div()
            .id(SharedString::from(format!("todo-menu-row-{}", id)))
            .flex_none()
            .w_full()
            .h(px(MENU_ROW_H))
            .px(px(6.))
            .rounded(px(6.))
            .flex()
            .items_center()
            .gap(px(6.))
            .hover(move |s| s.bg(rgb(p.panel_2)))
            .child(check)
            .child(open_area)
            .child(delete)
    }
}

/// 切换显示状态并触发其它子胶囊的占位 / 位移动画。
fn impl_visible(shared: &Arc<Mutex<TodoShared>>, id: u64) {
    if let Ok(mut guard) = shared.lock() {
        if let Some(show) = guard.data.item(id).map(|it| !it.visible) {
            guard.set_visible_animated(id, show);
        }
    }
}

/// 右键菜单行快照：仅保留列表渲染需要的字段，避免每次重绘复制全部记事正文。
struct TodoMenuRow {
    id: u64,
    kind: TodoKind,
    title: String,
    visible: bool,
}

impl Render for TodoPopupView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (p, items) = match self.shared.lock() {
            Ok(guard) => (
                guard.palette,
                guard
                    .data
                    .items
                    .iter()
                    .map(|item| TodoMenuRow {
                        id: item.id,
                        kind: item.kind,
                        title: display_title(item),
                        visible: item.visible,
                    })
                    .collect::<Vec<_>>(),
            ),
            Err(_) => (
                Palette::from_theme(wanx_core::ThemeMode::Dark, "60a5fa"),
                Vec::new(),
            ),
        };

        // 标题栏：左侧图标 + 标题（按住拖动菜单窗口），右侧两个新建图标按钮。
        let header = div()
            .id("todo-popup-header")
            .flex_none()
            .h(px(MENU_HEADER_H))
            .px(px(10.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .border_b_1()
            .border_color(rgb(p.border))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_header_down))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        svg()
                            .data(ICON_TODO_SVG)
                            .flex_none()
                            .w(px(13.))
                            .h(px(13.))
                            .text_color(rgb(p.accent)),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.text_dim))
                            .child("待办记事"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .child(self.new_item_button("todo-new-todo", "新建待办", TodoKind::Todo, p, cx))
                    .child(self.new_item_button(
                        "todo-new-note",
                        "新建记事",
                        TodoKind::Note,
                        p,
                        cx,
                    )),
            );

        let mut body = div()
            .id("todo-menu-body")
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px(px(6.))
            .py(px(MENU_BODY_PAD / 2.0))
            .flex()
            .flex_col()
            .gap(px(0.));
        if items.is_empty() {
            body = body.child(
                div()
                    .w_full()
                    .h(px(MENU_EMPTY_H))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.))
                    .text_color(rgb(p.faint))
                    .child("暂无待办或记事"),
            );
        } else {
            for item in &items {
                body = body.child(self.render_row(item, p, cx));
            }
        }

        let footer = div()
            .flex_none()
            .h(px(MENU_FOOTER_H))
            .px(px(6.))
            .border_t_1()
            .border_color(rgb(p.border))
            .flex()
            .items_center()
            .child(
                div()
                    .id("todo-menu-exit")
                    .w_full()
                    .h(px(24.))
                    .px(px(6.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .text_size(px(12.))
                    .text_color(rgb(p.text_dim))
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(p.panel_2)).text_color(rgb(p.text)))
                    .on_click(cx.listener(Self::close_popup))
                    .child("关闭"),
            );

        div()
            .size_full()
            .rounded(px(10.))
            .overflow_hidden()
            .bg(rgb(p.bg))
            .border_1()
            .border_color(rgb(p.border_hi))
            .flex()
            .flex_col()
            .child(header)
            .child(body)
            .child(footer)
    }
}

// ───────────────────────── 对象编辑窗口 ─────────────────────────

struct EntryInput {
    id: u64,
    input: Entity<TextInput>,
    _sub: Subscription,
}

/// 待办条目拖动排序的载荷。
#[derive(Clone)]
struct EntryDrag {
    id: u64,
    text: String,
}

/// 待办条目拖动时跟随光标的轻量预览。
struct EntryDragPreview {
    text: SharedString,
    palette: Palette,
}

impl Render for EntryDragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        div()
            .px(px(8.))
            .py(px(3.))
            .rounded(px(5.))
            .bg(rgb(p.panel_2))
            .border_1()
            .border_color(rgb(p.border_hi))
            .text_size(px(12.))
            .text_color(rgb(p.text))
            .child(self.text.clone())
    }
}

/// 编辑窗口目标矩形：优先使用对象记住的位置与大小（钳制在工作区内），
/// 否则默认贴在胶囊内侧并垂直居中；`cascade` 使同时打开的多个窗口默认位置错开。
fn editor_target_rect(
    saved: Option<[i32; 4]>,
    side_left: bool,
    main_w: f32,
    cascade: f32,
) -> (f32, f32, f32, f32) {
    let (wx, wy, ww, wh) = win32::primary_work_area_logical();
    let max_w = (ww - EDGE_MARGIN * 2.0).max(EDITOR_MIN_W);
    let max_h = (wh - EDGE_MARGIN * 2.0).max(EDITOR_MIN_H);
    let min_x = wx + EDGE_MARGIN;
    let min_y = wy + EDGE_MARGIN;
    if let Some([rx, ry, rw, rh]) = saved {
        let w = (rw as f32).clamp(EDITOR_MIN_W, max_w);
        let h = (rh as f32).clamp(EDITOR_MIN_H, max_h);
        let max_x = (wx + ww - w - EDGE_MARGIN).max(min_x);
        let max_y = (wy + wh - h - EDGE_MARGIN).max(min_y);
        return (
            (rx as f32).clamp(min_x, max_x),
            (ry as f32).clamp(min_y, max_y),
            w,
            h,
        );
    }
    let w = EDITOR_W.min((ww - EDGE_MARGIN * 2.0 - main_w - POPUP_GAP).max(EDITOR_MIN_W));
    let h = EDITOR_H.min(max_h);
    let base_x = if side_left {
        (wx + main_w + POPUP_GAP).min((wx + ww - w - EDGE_MARGIN).max(min_x))
    } else {
        (wx + ww - main_w - POPUP_GAP - w).max(min_x)
    };
    let max_x = (wx + ww - w - EDGE_MARGIN).max(min_x);
    let max_y = (wy + wh - h - EDGE_MARGIN).max(min_y);
    let x = (base_x + cascade).clamp(min_x, max_x);
    let y = ((wy + (wh - h) / 2.0) + cascade).clamp(min_y, max_y);
    (x, y, w, h)
}

/// 指定对象编辑窗口的目标矩形（记住的位置 / 大小优先，否则按贴边侧与级联偏移计算）。
pub fn editor_target_rect_for(shared: &TodoShared, item_id: u64) -> Option<(f32, f32, f32, f32)> {
    let item = shared.data.item(item_id)?;
    let side_left = shared.settings.dock_side == DockSide::Left;
    let main_w = shared.main_width();
    let cascade = shared.open_editor_count() as f32 * 26.0;
    Some(editor_target_rect(
        item.editor_rect,
        side_left,
        main_w,
        cascade,
    ))
}

pub struct TodoEditorView {
    shared: Arc<Mutex<TodoShared>>,
    hwnd: isize,
    item_id: u64,
    title_input: Option<Entity<TextInput>>,
    note_input: Option<Entity<TextInput>>,
    entries: Vec<EntryInput>,
    _title_sub: Option<Subscription>,
    _note_sub: Option<Subscription>,
    scroll: ScrollHandle,
    scrollbar_bounds: Rc<Cell<Bounds<Pixels>>>,
    scrollbar_hover: bool,
    scrollbar_drag: Option<ListScrollDrag>,
    pinned: bool,
}

impl TodoEditorView {
    pub fn new(
        shared: Arc<Mutex<TodoShared>>,
        hwnd: isize,
        item_id: u64,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Self {
        Self {
            shared,
            hwnd,
            item_id,
            title_input: None,
            note_input: None,
            entries: Vec::new(),
            _title_sub: None,
            _note_sub: None,
            scroll: ScrollHandle::new(),
            scrollbar_bounds: Rc::new(Cell::new(Bounds::default())),
            scrollbar_hover: false,
            scrollbar_drag: None,
            pinned: false,
        }
    }

    /// 打开并聚焦此对象的编辑窗口（可重复调用：关闭后再次打开会重建输入控件）。
    /// 从记住的位置 / 大小（或默认位置）以「左上角 → 右下角」动画展开。
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hwnd == 0 {
            return;
        }
        let id = self.item_id;
        let (item, side_left, main_w, cascade) = match self.shared.lock() {
            Ok(mut guard) => {
                let Some(item) = guard.data.item(id).cloned() else {
                    return;
                };
                // 待办窗口默认始终至少保留一条空待办事项。
                let item = if item.kind == TodoKind::Todo && item.entries.is_empty() {
                    guard.data.add_entry(id);
                    guard.data.save();
                    guard.data.item(id).cloned().unwrap_or(item)
                } else {
                    item
                };
                let side_left = guard.settings.dock_side == DockSide::Left;
                let main_w = guard.main_width();
                let cascade = guard.open_editor_count() as f32 * 26.0;
                (item, side_left, main_w, cascade)
            }
            Err(_) => return,
        };

        // 清理上一次打开时的输入控件与订阅。
        self.title_input = None;
        self.note_input = None;
        self._title_sub = None;
        self._note_sub = None;
        self.entries.clear();
        self.scroll = ScrollHandle::new();
        self.scrollbar_hover = false;
        self.scrollbar_drag = None;
        self.pinned = false;

        let item_id = id;
        let title = cx.new(|cx| TextInput::new(cx, "标题").with_font_size(px(EDITOR_FONT)));
        title.update(cx, |input, cx| input.set_text(&item.title, window, cx));
        let shared_title = self.shared.clone();
        let title_sub = cx.observe(&title, move |_this, input, cx| {
            let text = input.read(cx).text();
            let changed = if let Ok(mut guard) = shared_title.lock() {
                if let Some(it) = guard.data.item_mut(item_id) {
                    if it.title != text {
                        it.title = text;
                        guard.data.save();
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            };
            if changed {
                crate::request_refresh();
            }
        });
        self.title_input = Some(title);
        self._title_sub = Some(title_sub);

        match item.kind {
            TodoKind::Note => {
                // 记事正文：多行普通文本框，填满内容区，Enter 直接换行。
                let note = cx.new(|cx| {
                    TextInput::new_multiline_fill(cx, "开始记录…").with_font_size(px(EDITOR_FONT))
                });
                note.update(cx, |input, cx| input.set_text(&item.content, window, cx));
                let shared_note = self.shared.clone();
                let note_sub = cx.observe(&note, move |_this, input, cx| {
                    let text = input.read(cx).text();
                    let changed = if let Ok(mut guard) = shared_note.lock() {
                        if let Some(it) = guard.data.item_mut(item_id) {
                            if it.content != text {
                                it.content = text;
                                guard.data.save();
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if changed {
                        crate::request_refresh();
                    }
                });
                self.note_input = Some(note);
                self._note_sub = Some(note_sub);
            }
            TodoKind::Todo => {
                for entry in &item.entries {
                    let ei = self.make_entry_input(entry, window, cx);
                    self.entries.push(ei);
                }
            }
        }

        // 目标矩形：记住的位置与大小优先；从左上角 1×1 展开到右下角（宿主逐帧写入窗口）。
        let target = editor_target_rect(item.editor_rect, side_left, main_w, cascade);
        if let Ok(mut guard) = self.shared.lock() {
            guard.editors.insert(
                id,
                EditorWindow {
                    rect: target,
                    anim: 0.0,
                    anim_target: 1.0,
                    anim_from: 0.0,
                    anim_started: Instant::now(),
                    closing: false,
                    pinned: false,
                },
            );
        }
        crate::kick_anim();
        let (x, y, w, h) = editor_anim_bounds(target, 0.0);
        let hwnd = self.hwnd as *mut core::ffi::c_void;
        // 先定位到动画起点再显示；同步 GPUI 视口，避免以旧尺寸 / 旧位置闪现一帧。
        win32::position_overlay_window(hwnd, x, y, w, h);
        window.bounds_changed(cx);
        // 仅由 show_ready 完成置顶与前台激活：不要调用 GPUI 的 activate_window，
        // 它会在首次激活时把窗口重置回创建时的默认边界，导致闪现到默认位置后才回到这里。
        win32::show_ready(hwnd, true);
        // 显示后异步失效窗口（不在 App 借用期间同步重入帧请求），确保首帧按新视口提交。
        window.refresh();
        win32::request_repaint_async(hwnd);

        // 聚焦：记事聚焦正文，待办聚焦第一条待办（空条目即待输入状态）。
        match item.kind {
            TodoKind::Note => {
                if let Some(note) = self.note_input.clone() {
                    let handle = note.focus_handle(cx);
                    window.focus(&handle, cx);
                }
            }
            TodoKind::Todo => {
                if let Some(first) = self.entries.first() {
                    let handle = first.input.focus_handle(cx);
                    window.focus(&handle, cx);
                } else if let Some(title) = self.title_input.clone() {
                    let handle = title.focus_handle(cx);
                    window.focus(&handle, cx);
                }
            }
        }
        cx.notify();
    }

    fn make_entry_input(
        &self,
        entry: &TodoEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> EntryInput {
        let item_id = self.item_id;
        let entry_id = entry.id;
        let input = cx.new(|cx| TextInput::new(cx, "待办事项").with_font_size(px(EDITOR_FONT)));
        input.update(cx, |inp, cx| inp.set_text(&entry.text, window, cx));
        let shared = self.shared.clone();
        let sub = cx.observe(&input, move |_this, inp, cx| {
            let text = inp.read(cx).text();
            let changed = if let Ok(mut guard) = shared.lock() {
                if let Some(e) = guard.data.entry_mut(item_id, entry_id) {
                    if e.text != text {
                        e.text = text;
                        guard.data.save();
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            };
            if changed {
                crate::request_refresh();
            }
        });
        EntryInput {
            id: entry_id,
            input,
            _sub: sub,
        }
    }

    /// 按数据中的条目顺序重建输入控件列表（保留已有输入实体，只为新增条目创建控件）。
    fn sync_entry_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entries: Vec<TodoEntry> = match self.shared.lock() {
            Ok(g) => g
                .data
                .item(self.item_id)
                .map(|it| it.entries.clone())
                .unwrap_or_default(),
            Err(_) => return,
        };
        let mut old = std::mem::take(&mut self.entries);
        let mut next = Vec::with_capacity(entries.len());
        for entry in &entries {
            if let Some(pos) = old.iter().position(|e| e.id == entry.id) {
                next.push(old.remove(pos));
            } else {
                next.push(self.make_entry_input(entry, window, cx));
            }
        }
        self.entries = next;
    }

    /// 主题 / 外部数据变化后刷新编辑窗口（不重建输入控件，避免打断输入）。
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.hwnd != 0 {
            win32::request_repaint(self.hwnd as *mut core::ffi::c_void);
        }
        cx.notify();
    }

    fn toggle_pin(&mut self, cx: &mut Context<Self>) {
        self.pinned = !self.pinned;
        if let Ok(mut guard) = self.shared.lock() {
            if let Some(editor) = guard.editors.get_mut(&self.item_id) {
                editor.pinned = self.pinned;
            }
        }
        cx.notify();
    }

    fn close_editor(&mut self, _event: &ClickEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        crate::push_command(TodoCommand::CloseEditor(self.item_id));
    }

    /// 标题栏按下：开始拖动编辑窗口（松开时由宿主保存位置）。
    fn on_header_down(
        &mut self,
        _event: &MouseDownEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        let rect = match self.shared.lock() {
            Ok(g) => g.editors.get(&self.item_id).map(|e| e.rect),
            Err(_) => None,
        };
        let Some(rect) = rect else { return };
        crate::begin_window_drag_for(
            WindowDragKind::EditorMove,
            win32::cursor_logical(),
            rect,
            Some(self.item_id),
        );
    }

    /// 右下角拖动：开始调整编辑窗口大小（松开时由宿主保存大小）。
    fn on_resize_down(
        &mut self,
        _event: &MouseDownEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        let rect = match self.shared.lock() {
            Ok(g) => g.editors.get(&self.item_id).map(|e| e.rect),
            Err(_) => None,
        };
        let Some(rect) = rect else { return };
        crate::begin_window_drag_for(
            WindowDragKind::EditorResize,
            win32::cursor_logical(),
            rect,
            Some(self.item_id),
        );
    }

    /// 右上角 +：追加一条空待办并聚焦。
    fn add_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entry = {
            let Ok(mut guard) = self.shared.lock() else {
                return;
            };
            let Some(entry) = guard.data.add_entry(self.item_id) else {
                return;
            };
            guard.data.save();
            entry
        };
        self.sync_entry_inputs(window, cx);
        self.scroll_entry_into_view(entry.id);
        if let Some(ei) = self.entries.iter().find(|e| e.id == entry.id) {
            let handle = ei.input.focus_handle(cx);
            window.focus(&handle, cx);
        }
        crate::request_refresh();
        cx.notify();
    }

    /// 待办条目新增后滚动到可见位置（条目较多时保证新条目出现在视口内）。
    fn scroll_entry_into_view(&self, entry_id: u64) {
        let index = self.shared.lock().ok().and_then(|g| {
            g.data
                .item(self.item_id)
                .and_then(|it| it.entries.iter().position(|e| e.id == entry_id))
        });
        if let Some(index) = index {
            self.scroll.scroll_to_item(index);
        }
    }

    /// 待办条目按 Enter：内容非空时在当前条目下方新建一条空待办并聚焦。
    fn on_entry_enter(&mut self, entry_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ei) = self.entries.iter().find(|e| e.id == entry_id) else {
            return;
        };
        let text = ei.input.read(cx).text();
        if text.trim().is_empty() {
            return;
        }
        let new_entry = {
            let Ok(mut guard) = self.shared.lock() else {
                return;
            };
            if let Some(e) = guard.data.entry_mut(self.item_id, entry_id) {
                e.text = text;
            }
            let Some(entry) = guard.data.add_entry_after(self.item_id, Some(entry_id)) else {
                return;
            };
            guard.data.save();
            entry
        };
        self.sync_entry_inputs(window, cx);
        self.scroll_entry_into_view(new_entry.id);
        if let Some(ei) = self.entries.iter().find(|e| e.id == new_entry.id) {
            let handle = ei.input.focus_handle(cx);
            window.focus(&handle, cx);
        }
        crate::request_refresh();
        cx.notify();
    }

    fn toggle_entry_done(&mut self, item_id: u64, entry_id: u64, cx: &mut Context<Self>) {
        if let Ok(mut guard) = self.shared.lock() {
            if let Some(entry) = guard.data.entry_mut(item_id, entry_id) {
                entry.done = !entry.done;
                guard.data.save();
            }
        }
        crate::request_refresh();
        cx.notify();
    }

    fn remove_entry(
        &mut self,
        item_id: u64,
        entry_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        {
            let Ok(mut guard) = self.shared.lock() else {
                return;
            };
            if guard.data.remove_entry(item_id, entry_id) {
                // 删除最后一条后仍保持默认的一条空待办。
                if guard
                    .data
                    .item(item_id)
                    .map(|it| it.entries.is_empty())
                    .unwrap_or(false)
                {
                    guard.data.add_entry(item_id);
                }
                guard.data.save();
            }
        }
        self.sync_entry_inputs(window, cx);
        crate::request_refresh();
        cx.notify();
    }

    fn reorder_entry(
        &mut self,
        dragged_id: u64,
        target_id: u64,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if dragged_id == target_id {
            return;
        }
        let changed = if let Ok(mut guard) = self.shared.lock() {
            let changed = guard
                .data
                .reorder_entry(self.item_id, dragged_id, target_id);
            if changed {
                guard.data.save();
            }
            changed
        } else {
            false
        };
        if changed {
            cx.notify();
        }
    }

    fn icon_button(
        &self,
        id: SharedString,
        glyph: &'static str,
        tip: &'static str,
        active: bool,
        p: Palette,
    ) -> gpui::Stateful<Div> {
        div()
            .id(id)
            .flex_none()
            .w(px(22.))
            .h(px(22.))
            .rounded(px(5.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.))
            .text_color(rgb(if active { p.accent } else { p.text_dim }))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(p.panel_2)).text_color(rgb(p.accent)))
            .tooltip(tooltip_for(tip, p))
            .tooltip_show_delay(Duration::from_millis(300))
            .child(glyph)
    }

    fn render_entry_row(
        &self,
        item_id: u64,
        entry: &TodoEntry,
        input: Entity<TextInput>,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let entry_id = entry.id;
        let done = entry.done;

        let grip = div()
            .id(SharedString::from(format!("todo-entry-grip-{}", entry_id)))
            .flex_none()
            .w(px(14.))
            .h(px(22.))
            .rounded(px(3.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(11.))
            .text_color(rgb(p.faint))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(p.panel_3)).text_color(rgb(p.muted)))
            .tooltip(tooltip_for("拖动排序", p))
            .tooltip_show_delay(Duration::from_millis(300))
            .on_drag(
                EntryDrag {
                    id: entry_id,
                    text: entry.text.clone(),
                },
                move |drag, _pos, _window, cx| {
                    let text: SharedString = drag.text.clone().into();
                    cx.new(|_| EntryDragPreview { text, palette: p })
                },
            )
            .child("⋮⋮");

        let check = div()
            .id(SharedString::from(format!("todo-entry-check-{}", entry_id)))
            .flex_none()
            .w(px(15.))
            .h(px(15.))
            .rounded(px(4.))
            .border_1()
            .border_color(rgb(if done { p.accent } else { p.border_hi }))
            .bg(rgb(if done { p.accent } else { p.panel }))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(10.))
            .text_color(rgb(0xffffff))
            .cursor_pointer()
            .hover(move |s| s.border_color(rgb(p.accent)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                this.toggle_entry_done(item_id, entry_id, cx)
            }))
            .child(if done { "✓" } else { "" });

        let delete = div()
            .id(SharedString::from(format!("todo-entry-del-{}", entry_id)))
            .flex_none()
            .w(px(18.))
            .h(px(18.))
            .rounded(px(4.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.))
            .text_color(rgb(p.muted))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(p.close_hover)).text_color(rgb(0xffffff)))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.remove_entry(item_id, entry_id, window, cx)
            }))
            .child("×");

        div()
            .id(SharedString::from(format!("todo-entry-row-{}", entry_id)))
            .w_full()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(3.))
            .py(px(1.))
            .rounded(px(5.))
            .hover(move |s| s.bg(rgb(p.panel_2)))
            .on_drop(cx.listener(move |this, drag: &EntryDrag, window, cx| {
                this.reorder_entry(drag.id, entry_id, window, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key.eq_ignore_ascii_case("enter")
                    && !event.keystroke.modifiers.control
                    && !event.keystroke.modifiers.alt
                    && !event.keystroke.modifiers.platform
                {
                    this.on_entry_enter(entry_id, window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(grip)
            .child(check)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .opacity(if done { 0.55 } else { 1.0 })
                    .child(input),
            )
            .child(delete)
    }
    /// 列表右侧纵向滚动条：放在列表与窗口边框之间的独立槽内（不遮挡正文），
    /// 仅当列表内容超出视口时绘制滑块；支持悬停高亮、拖动与点击轨道跳转。
    fn render_list_scrollbar(&self, p: Palette, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let handle = self.scroll.clone();
        let bounds_cell = self.scrollbar_bounds.clone();
        let app = cx.entity();
        let hovered = self.scrollbar_hover;
        let dragging = self.scrollbar_drag.is_some();
        let track_color = mix_rgb(p.bg, p.border_hi, 0.36);
        let thumb_color = if dragging {
            p.accent
        } else if hovered {
            mix_rgb(p.bg, p.muted, 0.72)
        } else {
            mix_rgb(p.bg, p.muted, 0.46)
        };
        let thumb_w = if hovered || dragging {
            LIST_SCROLLBAR_THUMB_W_ACTIVE
        } else {
            LIST_SCROLLBAR_THUMB_W
        };
        let show_track = hovered || dragging;
        div()
            .id("todo-editor-list-scrollbar")
            .flex_none()
            .w(px(LIST_SCROLLBAR_GUTTER_W))
            .h_full()
            .cursor_pointer()
            .on_hover(cx.listener(|this, hovered: &bool, _w, cx| {
                if this.scrollbar_hover != *hovered {
                    this.scrollbar_hover = *hovered;
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_list_scrollbar_down))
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
                                    || app.read(cx).scrollbar_drag.is_none()
                                {
                                    return;
                                }
                                let _ = app.update(cx, |this, cx| {
                                    this.on_list_scrollbar_move(ev, cx);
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
                                let _ = app.update(cx, |this, cx| this.on_list_scrollbar_up(cx));
                            }
                        });
                        let Some((_track_h, thumb_top, thumb_h, _travel, _max)) =
                            list_scrollbar_geometry(&handle, f32::from(b.size.height))
                        else {
                            return;
                        };
                        let center_x = b.origin.x + b.size.width * 0.5;
                        if show_track {
                            let track_w = px(LIST_SCROLLBAR_THUMB_W);
                            let track = Bounds::new(
                                point(
                                    center_x - track_w * 0.5,
                                    b.origin.y + px(LIST_SCROLLBAR_PAD),
                                ),
                                size(
                                    track_w,
                                    px(f32::from(b.size.height) - LIST_SCROLLBAR_PAD * 2.0),
                                ),
                            );
                            window.paint_quad(
                                fill(track, rgb(track_color))
                                    .corner_radii(Corners::all(px(LIST_SCROLLBAR_THUMB_W * 0.5))),
                            );
                        }
                        let thumb = Bounds::new(
                            point(center_x - px(thumb_w) * 0.5, b.origin.y + px(thumb_top)),
                            size(px(thumb_w), px(thumb_h)),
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

    fn on_list_scrollbar_down(
        &mut self,
        ev: &MouseDownEvent,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bounds = self.scrollbar_bounds.get();
        let Some((_track_h, thumb_top, thumb_h, travel, max_scroll)) =
            list_scrollbar_geometry(&self.scroll, f32::from(bounds.size.height))
        else {
            return;
        };
        cx.stop_propagation();
        let local_y = f32::from(ev.position.y) - f32::from(bounds.origin.y);
        // 点击滑块以外的轨道：先将滑块中心移至点击处，再进入拖拽。
        if local_y < thumb_top || local_y > thumb_top + thumb_h {
            let target_top = (local_y - LIST_SCROLLBAR_PAD - thumb_h * 0.5).clamp(0.0, travel);
            let ratio = if travel > 0.0 {
                target_top / travel
            } else {
                0.0
            };
            let offset = self.scroll.offset();
            self.scroll
                .set_offset(point(offset.x, px(-(ratio * max_scroll))));
        }
        let start_scroll = (-f32::from(self.scroll.offset().y)).clamp(0.0, max_scroll);
        self.scrollbar_drag = Some(ListScrollDrag {
            start_y: f32::from(ev.position.y),
            start_scroll,
            travel,
            max_scroll,
        });
        cx.notify();
    }

    fn on_list_scrollbar_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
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
        let offset = self.scroll.offset();
        self.scroll.set_offset(point(offset.x, px(-scrolled)));
        cx.notify();
    }

    fn on_list_scrollbar_up(&mut self, cx: &mut Context<Self>) {
        if self.scrollbar_drag.take().is_some() {
            cx.notify();
        }
    }
}

impl Render for TodoEditorView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (p, snapshot, fade) = match self.shared.lock() {
            Ok(guard) => {
                // 关闭消失动画期间内容随窗口缩小同步渐隐。
                let fade = guard
                    .editors
                    .get(&self.item_id)
                    .filter(|e| e.closing)
                    .map(|e| e.anim.clamp(0.0, 1.0))
                    .unwrap_or(1.0);
                // 仅复制渲染所需字段（记事正文由独立输入控件持有，避免每帧克隆全文）。
                let snapshot = guard.data.item(self.item_id).map(|item| {
                    let entries = if item.kind == TodoKind::Todo {
                        item.entries.clone()
                    } else {
                        Vec::new()
                    };
                    (item.id, item.kind, entries)
                });
                (guard.palette, snapshot, fade)
            }
            Err(_) => (
                Palette::from_theme(wanx_core::ThemeMode::Dark, "60a5fa"),
                None,
                1.0,
            ),
        };
        let Some((item_id, kind, entries)) = snapshot else {
            return div()
                .size_full()
                .rounded(px(10.))
                .bg(rgb(p.bg))
                .border_1()
                .border_color(rgb(p.border_hi));
        };

        // 标题栏：可拖动移动窗口；左侧待办 / 记事图标 + 标题输入框，右侧添加 / 置顶 / 收起按钮。
        let mut right_icons = div().flex().items_center().gap(px(1.));
        if kind == TodoKind::Todo {
            right_icons = right_icons.child(
                self.icon_button(
                    SharedString::from("todo-editor-add-entry"),
                    "+",
                    "添加待办项",
                    false,
                    p,
                )
                .on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.add_entry(window, cx)),
                ),
            );
        }
        right_icons = right_icons
            .child(
                self.icon_button(
                    SharedString::from("todo-editor-pin"),
                    "✦",
                    if self.pinned {
                        "取消置顶"
                    } else {
                        "置顶（不随失焦关闭）"
                    },
                    self.pinned,
                    p,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.toggle_pin(cx))),
            )
            .child(
                self.icon_button(
                    SharedString::from("todo-editor-close"),
                    "−",
                    "收起",
                    false,
                    p,
                )
                .on_click(cx.listener(Self::close_editor)),
            );

        let header = div()
            .id("todo-editor-header")
            .flex_none()
            .h(px(38.))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(4.))
            .border_b_1()
            .border_color(rgb(p.border))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_header_down))
            .child(
                svg()
                    .data(icon_svg(kind))
                    .flex_none()
                    .w(px(ICON_SIZE))
                    .h(px(ICON_SIZE))
                    .text_color(rgb(p.accent)),
            )
            .child(
                // 标题输入框占满标题栏中段；按下同样冒泡到标题栏以支持整栏拖动窗口
                // （单击仍聚焦输入框并定位光标，越过阈值才真正移动窗口）。
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .when_some(self.title_input.clone(), |d, input| d.child(input)),
            )
            .child(right_icons);

        let body = match kind {
            TodoKind::Note => {
                // 记事正文：普通多行文本框填满内容区，支持 Enter 换行、滚动等完整编辑。
                div()
                    .id("todo-editor-body")
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .flex()
                    .flex_col()
                    .when_some(self.note_input.clone(), |d, input| {
                        d.child(div().flex_1().min_h(px(0.)).w_full().child(input))
                    })
            }
            TodoKind::Todo => {
                let mut list = div()
                    .id("todo-editor-list")
                    .flex_1()
                    .min_w(px(0.))
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px(px(10.))
                    .py(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(1.));
                if entries.is_empty() {
                    list = list.child(
                        div()
                            .w_full()
                            .py(px(6.))
                            .text_size(px(12.))
                            .text_color(rgb(p.faint))
                            .child("暂无待办项，点击右上角 + 添加"),
                    );
                } else {
                    for entry in &entries {
                        if let Some(ei) = self.entries.iter().find(|e| e.id == entry.id) {
                            list = list.child(self.render_entry_row(
                                item_id,
                                entry,
                                ei.input.clone(),
                                p,
                                cx,
                            ));
                        }
                    }
                }
                // 列表区 + 右侧独立滚动条槽：滚动条位于列表与窗口边框之间，不遮挡文字内容。
                div()
                    .id("todo-editor-body")
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .flex()
                    .flex_row()
                    .child(list)
                    .child(self.render_list_scrollbar(p, cx))
            }
        };

        // 右下角缩放把手：按住拖动调整窗口大小。
        let resize_handle = div()
            .id("todo-editor-resize")
            .absolute()
            .right(px(2.))
            .bottom(px(2.))
            .w(px(16.))
            .h(px(16.))
            .flex()
            .items_end()
            .justify_end()
            .cursor(CursorStyle::ResizeUpLeftDownRight)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_resize_down))
            .child(
                div()
                    .w(px(8.))
                    .h(px(8.))
                    .border_r_2()
                    .border_b_2()
                    .border_color(rgb(p.muted))
                    .rounded_br(px(2.)),
            );

        div()
            .relative()
            .size_full()
            .rounded(px(10.))
            .overflow_hidden()
            .bg(rgb(p.bg))
            .border_1()
            .border_color(rgb(p.border_hi))
            .opacity(fade)
            .flex()
            .flex_col()
            .child(header)
            .child(body)
            .child(resize_handle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCALE: f32 = 1.25;

    fn layout() -> PixelLayout {
        PixelLayout::from_metrics(0, 0, 2560, 1392, SCALE)
    }

    fn item(id: u64, visible: bool) -> TodoItem {
        TodoItem {
            id,
            kind: TodoKind::Todo,
            title: format!("t{id}"),
            content: String::new(),
            entries: Vec::new(),
            visible,
            editor_rect: None,
        }
    }

    fn shared(items: Vec<TodoItem>, expanded: bool, main_y: Option<f32>) -> TodoShared {
        TodoShared {
            settings: TodoSettings::default(),
            palette: Palette::from_theme(wanx_core::ThemeMode::Dark, "#14B8A6"),
            data: TodoData {
                version: 1,
                next_id: 100,
                next_entry_id: 1,
                main_y: main_y.map(|v| v.round() as i32),
                menu_pos: None,
                items,
            },
            expanded,
            editors: HashMap::new(),
            main_hovered: false,
            item_capsule_hover: HashMap::new(),
            item_close_hover: HashMap::new(),
            item_expand: HashMap::new(),
            item_expand_target: HashMap::new(),
            item_w: HashMap::new(),
            main_y,
            item_anim_y: HashMap::new(),
            reveal: if expanded { 1.0 } else { 0.0 },
            reveal_target: if expanded { 1.0 } else { 0.0 },
            reveal_start: if expanded { 1.0 } else { 0.0 },
            reveal_started: Instant::now(),
            hidden_fullscreen: false,
            main_hwnd: 0,
        }
    }

    #[test]
    fn sizes_are_pixel_aligned_at_125_percent() {
        let l = layout();
        assert_eq!(l.main_h, 38, "主胶囊高度与子胶囊统一 30 * 1.25 = 37.5 → 38");
        assert_eq!(l.item_h, 38, "子胶囊高度 30 * 1.25 = 37.5 → 38");
        assert_eq!(l.gap, 19, "间隔 15 * 1.25 = 18.75 → 19");
        assert_eq!(l.main_w, 75, "主胶囊宽度 60 * 1.25 = 75");
        assert_eq!(l.edge, 10);
    }

    #[test]
    fn main_capsule_content_fits_exact_width() {
        // 描边 1 + 内侧 8 + 箭头 8 + 间距 1 + 文字区 39 + 外侧 3 = 60，恰好等于主胶囊宽度。
        let content =
            BORDER_W + MAIN_PAD_INNER + MAIN_ARROW + MAIN_ARROW_GAP + MAIN_TEXT_W + MAIN_PAD_OUTER;
        assert_eq!(content, MAIN_W);
        assert_eq!(MAIN_H, ITEM_H, "主胶囊高度与子胶囊统一");
        assert!(
            (CLOSE_BTN_W - ITEM_H * 0.75).abs() < 0.01,
            "关闭按钮宽度为胶囊高度的 3/4"
        );
    }

    #[test]
    fn item_slots_keep_uniform_height_and_gap() {
        let l = layout();
        let s = shared(
            vec![item(1, true), item(2, true), item(3, true)],
            true,
            Some(500.0),
        );
        let step = l.item_h + l.gap;
        assert_eq!(step, 57);
        let base = l.main_top(&s) + l.main_h + l.gap;
        for i in 0..3 {
            assert_eq!(l.item_slot_top(&s, i), base + i as i32 * step);
        }
        // 槽位之间净间隔恒为 gap
        for i in 0..2 {
            let bottom = l.item_slot_top(&s, i) + l.item_h;
            assert_eq!(l.item_slot_top(&s, i + 1) - bottom, l.gap);
        }
    }

    #[test]
    fn main_top_defaults_to_vertical_center() {
        let l = layout();
        let s = shared(vec![item(1, true)], false, None);
        // (1392 - 38) / 2 = 677
        assert_eq!(l.main_top(&s), 677);
        // 收起状态不预留子胶囊空间：允许贴到工作区底部
        let s2 = shared(vec![item(1, true)], false, Some(2000.0));
        assert_eq!(l.main_top(&s2), 1392 - 10 - 38);
    }

    #[test]
    fn main_top_stays_fixed_when_expanding() {
        let l = layout();
        let items = vec![item(1, true), item(2, true), item(3, true)];
        let top = shared(items.clone(), true, Some(-500.0));
        assert_eq!(l.main_top(&top), 10);

        let bottom = shared(items.clone(), true, Some(5000.0));
        let max_top = 1392 - 10 - 38;
        assert_eq!(l.main_top(&bottom), max_top);
        // 展开与折叠状态下主胶囊顶部位置完全一致（展开 / 折叠不移动主胶囊）。
        let bottom_collapsed = shared(items, false, Some(5000.0));
        assert_eq!(l.main_top(&bottom_collapsed), max_top);
        let default_expanded = shared(vec![item(1, true)], true, None);
        let default_collapsed = shared(vec![item(1, true)], false, None);
        assert_eq!(
            l.main_top(&default_expanded),
            l.main_top(&default_collapsed)
        );
    }

    #[test]
    fn hidden_items_do_not_occupy_slots() {
        let l = layout();
        let s = shared(
            vec![item(1, true), item(2, false), item(3, true)],
            true,
            Some(500.0),
        );
        assert_eq!(s.visible_count(), 2);
        assert_eq!(s.visible_index(1), Some(0));
        assert_eq!(s.visible_index(2), None);
        assert_eq!(s.visible_index(3), Some(1));
        let first = l.item_slot_top(&s, 0);
        assert_eq!(l.item_slot_top(&s, 1), first + l.item_h + l.gap);
    }

    #[test]
    fn capsule_default_foreground_follows_theme() {
        let dark = Palette::from_theme(wanx_core::ThemeMode::Dark, "#14B8A6");
        let light = Palette::from_theme(wanx_core::ThemeMode::Light, "#14B8A6");
        assert_eq!(capsule_fg(dark), CAPSULE_FG_DARK);
        assert_eq!(capsule_fg(light), CAPSULE_FG_LIGHT);
        assert_eq!(CAPSULE_FG_DARK, 0x8A929E);
        assert_eq!(CAPSULE_FG_LIGHT, 0x151821);
    }

    /// 子胶囊激活（编辑窗口打开）时与悬停一样使用主题强调色，空闲时使用主题自适应前景色。
    #[test]
    fn active_capsule_and_editor_accent_follow_theme() {
        let dark = Palette::from_theme(wanx_core::ThemeMode::Dark, "#F59E0B");
        let light = Palette::from_theme(wanx_core::ThemeMode::Light, "#2563EB");
        // 空闲：描边 border_hi、底色 panel、前景自适应暗/亮。
        let idle_dark = capsule_colors(false, false, false, dark);
        assert_eq!(idle_dark, (dark.border_hi, dark.panel, CAPSULE_FG_DARK));
        let idle_light = capsule_colors(false, false, false, light);
        assert_eq!(idle_light, (light.border_hi, light.panel, CAPSULE_FG_LIGHT));
        // 激活（打开编辑窗口）：胶囊描边/底色/前景均跟随当前主题强调色。
        for p in [dark, light] {
            let active = capsule_colors(false, false, true, p);
            assert_eq!(active, (p.accent, p.accent_dim, p.accent));
            // 仅悬停关闭区时描边仍为强调色，本体色不随之点亮（与既有行为一致）。
            let close_only = capsule_colors(false, true, false, p);
            assert_eq!(close_only, (p.accent, p.panel, capsule_fg(p)));
        }
        // 暗 / 亮主题与强调色变化时激活色随之变化。
        assert_eq!(dark.accent, 0xF59E0B);
        assert_eq!(light.accent, 0x2563EB);
    }

    #[test]
    fn item_width_depends_only_on_title_text_width() {
        // 固定图标尺寸与内边距，无窗口时估算宽度随字符宽度线性变化
        let a = item_capsule_width(None, "ab");
        let b = item_capsule_width(None, "cd");
        assert_eq!(a, b);
        let c = item_capsule_width(None, "abcd");
        assert!(c > a);
    }

    #[test]
    fn item_window_stays_flush_and_painted_grows_leftward() {
        let s = shared(vec![item(1, true)], true, Some(500.0));
        let (x0, y0, w0, _h0) = item_bounds_logical(&s, 1, 100.0).unwrap();
        // 窗口始终按「胶囊 + 关闭按钮区」最大宽度创建，悬停前后几何不变（不重设窗口）。
        assert!(
            (w0 - (100.0 + CLOSE_BTN_W)).abs() < 1.0,
            "窗口最大宽度约 122.5，实际 {w0}"
        );
        assert!((x0 + w0 - 2560.0 / SCALE).abs() < 0.01);
        let l = layout();
        let slot = l.to_logical(l.item_slot_top(&s, 0));
        assert!((y0 - slot).abs() < 0.01);

        // 折叠态绘制区域仅为胶囊本体，右缘贴边。
        let (px0, _py0, pw0, _) = item_painted_bounds_logical(&s, 1, 100.0).unwrap();
        assert_eq!(pw0, 100.0);
        assert!((px0 + pw0 - 2560.0 / SCALE).abs() < 0.01);

        let mut s2 = shared(vec![item(1, true)], true, Some(500.0));
        s2.item_expand.insert(1, 1.0);
        let (x1, _y1, w1, _h1) = item_bounds_logical(&s2, 1, 100.0).unwrap();
        assert_eq!((x1, w1), (x0, w0), "悬停滑出关闭按钮不改变窗口几何");
        // 展开态绘制区域向屏幕内侧增长 22.5px（关闭区），贴边右缘保持不动。
        let (px1, _, pw1, _) = item_painted_bounds_logical(&s2, 1, 100.0).unwrap();
        assert!(
            (pw1 - (100.0 + CLOSE_BTN_W)).abs() < 1.0,
            "展开绘制宽度约 122.5，实际 {pw1}"
        );
        assert!((px1 + pw1 - 2560.0 / SCALE).abs() < 0.01);
        assert!(px1 < px0);
    }

    #[test]
    fn reveal_keeps_vertical_positions_and_fades_in_order() {
        let mut s = shared(
            vec![item(1, true), item(2, true), item(3, true)],
            true,
            Some(500.0),
        );
        let ids = [1u64, 2, 3];
        s.reveal = 1.0;
        let final_y: Vec<f32> = ids
            .iter()
            .map(|&id| item_bounds_logical(&s, id, 80.0).unwrap().1)
            .collect();
        for i in 0..3 {
            assert!((item_reveal_progress(&s, i) - 1.0).abs() < 1e-6);
        }

        // 展开（reveal 0→1）：自上而下依次渐显；一旦显示即位于最终槽位，全程无纵向位移。
        let mut prev = [0.0f32; 3];
        for reveal in [0.05f32, 0.15, 0.3, 0.5, 0.7, 0.85, 1.0] {
            s.reveal = reveal;
            let alpha: Vec<f32> = (0..3).map(|i| item_reveal_progress(&s, i)).collect();
            prev = [alpha[0], alpha[1], alpha[2]];
            for i in 0..3 {
                assert!(alpha[i] + 1e-6 >= prev[i], "展开透明度单调不减");
                match item_bounds_logical(&s, ids[i], 80.0) {
                    Some((_, y, _, _)) => {
                        assert_eq!(y, final_y[i], "纵向位置始终固定在最终槽位");
                        assert!(alpha[i] > 0.001);
                    }
                    None => assert!(alpha[i] <= 0.001, "透明度大于 0 的条目应当显示"),
                }
            }
            assert!(
                alpha[0] >= alpha[1] && alpha[1] >= alpha[2],
                "向下展开：上方条目先渐显，reveal={reveal}"
            );
        }
        assert!(prev.iter().all(|&a| (a - 1.0).abs() < 1e-6));

        // 折叠（reveal 1→0）：自下而上依次渐隐；位置仍然固定，下方条目先变淡。
        for reveal in [0.8f32, 0.5, 0.3, 0.15, 0.05] {
            s.reveal = reveal;
            let alpha: Vec<f32> = (0..3).map(|i| item_reveal_progress(&s, i)).collect();
            assert!(
                alpha[0] >= alpha[1] && alpha[1] >= alpha[2],
                "向上收缩：下方条目先渐隐，reveal={reveal}"
            );
            for i in 0..3 {
                if let Some((_, y, _, _)) = item_bounds_logical(&s, ids[i], 80.0) {
                    assert_eq!(y, final_y[i], "折叠期间纵向位置保持不变");
                }
            }
        }
        // 完全折叠后全部隐藏。
        s.reveal = 0.0;
        for id in ids {
            assert!(item_bounds_logical(&s, id, 80.0).is_none());
        }
    }

    #[test]
    fn toggle_expanded_animates_reveal() {
        let mut s = shared(vec![item(1, true)], false, None);
        assert!(!s.shows_items());
        let t0 = Instant::now();
        s.toggle_expanded();
        assert!(s.expanded && s.shows_items());
        assert_eq!(s.reveal, 0.0);
        assert_eq!(s.reveal_target, 1.0);
        // 逐帧推进至完全展开，整段动画须在 500ms 内完成。
        while s.step_animations() {
            assert!(
                t0.elapsed() < Duration::from_millis(500),
                "展开动画超过 500ms"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(s.reveal, 1.0);
        assert!(t0.elapsed() < Duration::from_millis(500));

        let t1 = Instant::now();
        s.toggle_expanded();
        assert!(!s.expanded);
        assert!(s.shows_items(), "折叠动画进行期间仍需显示子胶囊");
        while s.step_animations() {
            assert!(
                t1.elapsed() < Duration::from_millis(500),
                "折叠动画超过 500ms"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(s.reveal, 0.0);
        assert!(!s.shows_items(), "折叠动画结束后隐藏子胶囊");
        assert!(t1.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn editor_anim_bounds_expands_from_top_left() {
        let rect = (100.0, 120.0, 400.0, 300.0);
        let (x0, y0, w0, h0) = editor_anim_bounds(rect, 0.0);
        assert_eq!((x0, y0), (100.0, 120.0));
        assert_eq!((w0, h0), (1.0, 1.0));
        let (x1, y1, w1, h1) = editor_anim_bounds(rect, 1.0);
        assert_eq!((x1, y1), (100.0, 120.0));
        assert_eq!((w1, h1), (400.0, 300.0));
        let (_, _, wm, hm) = editor_anim_bounds(rect, 0.5);
        assert!(wm > 1.0 && wm < 400.0 && hm > 1.0 && hm < 300.0);
    }

    #[test]
    fn multiple_editors_are_independent() {
        let mut s = shared(vec![item(1, true), item(2, true)], true, Some(500.0));
        s.editors.insert(
            1,
            EditorWindow {
                rect: (10.0, 20.0, 320.0, 240.0),
                anim: 1.0,
                anim_target: 1.0,
                anim_from: 1.0,
                anim_started: std::time::Instant::now(),
                closing: false,
                pinned: false,
            },
        );
        s.editors.insert(
            2,
            EditorWindow {
                rect: (400.0, 120.0, 360.0, 300.0),
                anim: 1.0,
                anim_target: 1.0,
                anim_from: 1.0,
                anim_started: std::time::Instant::now(),
                closing: false,
                pinned: true,
            },
        );
        assert!(s.is_editing(1) && s.is_editing(2));
        assert_eq!(s.open_editor_count(), 2);
        // 关闭其中一个不影响另一个。
        assert!(s.close_editor(1));
        assert!(!s.is_editing(1));
        assert!(s.is_editing(2));
        // 折叠动画按真实时间推进：约 200ms 内完成并移除状态。
        let t0 = std::time::Instant::now();
        let mut finished = Vec::new();
        while finished.is_empty() && t0.elapsed() < Duration::from_millis(500) {
            s.step_animations();
            finished = s.take_finished_editors();
            if finished.is_empty() {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        assert_eq!(finished, vec![1]);
        assert!(
            t0.elapsed() < Duration::from_millis(400),
            "折叠动画约 200ms 完成"
        );
        assert!(t0.elapsed() >= Duration::from_millis(180), "不应瞬间消失");
        assert!(s.editors.contains_key(&2), "另一个编辑窗口保持打开");
    }

    #[test]
    fn editor_open_anim_takes_about_200ms() {
        let mut s = shared(vec![item(1, true)], true, Some(500.0));
        s.editors.insert(
            1,
            EditorWindow {
                rect: (10.0, 20.0, 320.0, 240.0),
                anim: 0.0,
                anim_target: 1.0,
                anim_from: 0.0,
                anim_started: std::time::Instant::now(),
                closing: false,
                pinned: false,
            },
        );
        // 起始：刚打开时尚未展开。
        assert!(s.step_animations());
        let early = s.editors.get(&1).unwrap().anim;
        assert!(early < 0.5, "刚开始展开时进度较小：{early}");
        let t0 = std::time::Instant::now();
        while s.step_animations() && t0.elapsed() < Duration::from_millis(500) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let anim = s.editors.get(&1).unwrap().anim;
        assert!((anim - 1.0).abs() < 0.001, "展开完成：{anim}");
        assert!(
            t0.elapsed() < Duration::from_millis(350),
            "展开动画约 200ms 完成"
        );
    }

    #[test]
    fn menu_height_follows_item_count() {
        // 菜单高度 = 标题栏 + 列表区（行数 × 行高 + 上下内边距）+ 底部栏。
        let h = |count: usize| {
            MENU_HEADER_H
                + if count == 0 {
                    MENU_EMPTY_H + MENU_BODY_PAD
                } else {
                    count as f32 * MENU_ROW_H + MENU_BODY_PAD
                }
                + MENU_FOOTER_H
        };
        assert_eq!(h(0), 32.0 + 42.0 + 32.0);
        assert_eq!(h(2) - h(1), MENU_ROW_H);
        assert_eq!(h(4) - h(2), 2.0 * MENU_ROW_H);
    }
}
