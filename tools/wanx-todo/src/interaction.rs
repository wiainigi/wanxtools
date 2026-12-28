//! 胶囊按压 / 拖拽 / 排序动画与悬停轮询的全局交互状态。
//!
//! 贴边胶囊窗口被鼠标按住后，即使光标移出窗口仍需持续跟踪拖动，
//! 因此按压与拖动不直接依赖 GPUI 的窗口内事件，而是记录按压起点后，
//! 由宿主主循环按全局光标位置与左键状态轮询推进（手势或动画期间主循环提速）。

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// 被按下的目标：主胶囊或某个待办 / 记事对象的小胶囊。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PressTarget {
    Main,
    Item(u64),
}

/// 一次按压的当前状态。
#[derive(Debug, Clone, Copy)]
pub struct PressInfo {
    pub target: PressTarget,
    /// 按下瞬间的光标屏幕 y（主显示器逻辑坐标）。
    pub start_cursor_y: f32,
    /// 按下瞬间目标窗口顶部 y（主显示器逻辑坐标）。
    pub start_y: f32,
    /// 是否已越过拖动阈值进入拖动状态。
    pub dragging: bool,
}

static PRESS: Mutex<Option<PressInfo>> = Mutex::new(None);
static GESTURE: AtomicBool = AtomicBool::new(false);
static ANIM: AtomicBool = AtomicBool::new(false);
static HOVER_WATCH: AtomicBool = AtomicBool::new(false);

fn begin(target: PressTarget, start_cursor_y: f32, start_y: f32) {
    if let Ok(mut guard) = PRESS.lock() {
        *guard = Some(PressInfo {
            target,
            start_cursor_y,
            start_y,
            dragging: false,
        });
        GESTURE.store(true, Ordering::Release);
    }
}

/// 记录主胶囊左键按下（由宿主主循环判定点击或上下拖动）。
pub fn press_main(start_cursor_y: f32, start_y: f32) {
    begin(PressTarget::Main, start_cursor_y, start_y);
}

/// 记录指定小胶囊左键按下（由宿主主循环判定点击打开编辑或上下拖动排序）。
pub fn press_item(id: u64, start_cursor_y: f32, start_y: f32) {
    begin(PressTarget::Item(id), start_cursor_y, start_y);
}

pub fn press_info() -> Option<PressInfo> {
    PRESS.lock().ok().and_then(|guard| *guard)
}

/// 标记当前按压已越过阈值进入拖动状态。
pub fn set_press_dragging() {
    if let Ok(mut guard) = PRESS.lock() {
        if let Some(press) = guard.as_mut() {
            press.dragging = true;
        }
    }
}

/// 结束当前按压（松开或取消）。
pub fn end_press() {
    if let Ok(mut guard) = PRESS.lock() {
        *guard = None;
    }
    GESTURE.store(false, Ordering::Release);
}

pub fn gesture_active() -> bool {
    GESTURE.load(Ordering::Acquire)
}

pub fn set_anim_active(active: bool) {
    ANIM.store(active, Ordering::Release);
}

pub fn anim_active() -> bool {
    ANIM.load(Ordering::Acquire)
}

/// 请求主循环在下一帧推进动画（展开 / 折叠渐显、重排、编辑窗口动画等）。
pub fn kick_anim() {
    ANIM.store(true, Ordering::Release);
}

/// 请求主循环在悬停期间轮询光标是否已离开胶囊窗口（兜底清除残留 hover 样式）。
pub fn watch_hover() {
    HOVER_WATCH.store(true, Ordering::Release);
}

pub fn hover_watch() -> bool {
    HOVER_WATCH.load(Ordering::Acquire)
}

pub fn clear_hover_watch() {
    HOVER_WATCH.store(false, Ordering::Release);
}

// ── 弹出窗口（右键管理菜单 / 编辑窗口）拖动与缩放 ──

/// 弹出窗口拖动 / 缩放类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowDragKind {
    /// 拖动右键管理菜单。
    PopupMove,
    /// 拖动对象编辑窗口（标题栏）。
    EditorMove,
    /// 从右下角缩放对象编辑窗口。
    EditorResize,
}

/// 一次窗口拖动 / 缩放的状态（逻辑坐标）。
#[derive(Debug, Clone, Copy)]
pub struct WindowDrag {
    pub kind: WindowDragKind,
    /// 拖动 / 缩放目标对象 id（对象编辑窗口使用；右键菜单为 None）。
    pub item: Option<u64>,
    pub start_cursor_x: f32,
    pub start_cursor_y: f32,
    pub start_x: f32,
    pub start_y: f32,
    pub start_w: f32,
    pub start_h: f32,
    /// 是否已越过拖动阈值开始实际移动 / 缩放。
    pub moved: bool,
}

static WIN_DRAG: Mutex<Option<WindowDrag>> = Mutex::new(None);

/// 开始一次弹出窗口拖动 / 缩放（记录光标起点与窗口起始矩形）。
pub fn begin_window_drag(kind: WindowDragKind, cursor: (f32, f32), rect: (f32, f32, f32, f32)) {
    begin_window_drag_for(kind, cursor, rect, None);
}

/// 开始一次指定对象的窗口拖动 / 缩放（多编辑窗口各自独立记录目标 id）。
pub fn begin_window_drag_for(
    kind: WindowDragKind,
    cursor: (f32, f32),
    rect: (f32, f32, f32, f32),
    item: Option<u64>,
) {
    if let Ok(mut guard) = WIN_DRAG.lock() {
        *guard = Some(WindowDrag {
            kind,
            item,
            start_cursor_x: cursor.0,
            start_cursor_y: cursor.1,
            start_x: rect.0,
            start_y: rect.1,
            start_w: rect.2,
            start_h: rect.3,
            moved: false,
        });
    }
}

pub fn window_drag() -> Option<WindowDrag> {
    WIN_DRAG.lock().ok().and_then(|guard| *guard)
}

/// 标记当前窗口拖动已越过阈值。
pub fn set_window_drag_moved() {
    if let Ok(mut guard) = WIN_DRAG.lock() {
        if let Some(drag) = guard.as_mut() {
            drag.moved = true;
        }
    }
}

pub fn end_window_drag() {
    if let Ok(mut guard) = WIN_DRAG.lock() {
        *guard = None;
    }
}

pub fn window_drag_active() -> bool {
    WIN_DRAG.lock().map(|g| g.is_some()).unwrap_or(false)
}

/// 交互是否进行中（按压 / 拖动、窗口拖动或动画）：宿主主循环需要高帧率轮询。
pub fn tick_fast() -> bool {
    gesture_active() || anim_active() || window_drag_active()
}
