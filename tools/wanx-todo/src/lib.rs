//! WanxTools 待办记事工具：屏幕贴边半边胶囊 + 右键管理菜单 + 对象编辑窗口。
//!
//! - 半边胶囊固定宽高、贴靠主显示器工作区左/右侧边缘：左键展开/收起显示的小胶囊，
//!   右键打开管理菜单（失去焦点自动关闭）；
//! - 每个待办 / 记事都是一个独立完整对象：待办对象是一个待办列表，记事对象是一份记事文件；
//! - 点击小胶囊打开该对象对应的编辑窗口，可编辑标题与该对象内容。

pub mod interaction;
pub mod settings;
pub mod store;
pub mod view;

pub use interaction::{
    PressInfo, PressTarget, WindowDrag, WindowDragKind, anim_active, begin_window_drag,
    begin_window_drag_for, clear_hover_watch, end_press, end_window_drag, gesture_active,
    hover_watch, kick_anim, press_info, press_item, press_main, set_anim_active,
    set_press_dragging, set_window_drag_moved, tick_fast, watch_hover, window_drag,
    window_drag_active,
};
pub use settings::{DockSide, TodoSettings};
pub use store::{TodoData, TodoEntry, TodoItem, TodoKind, data_root, state_file};
pub use view::{
    EditorWindow, TodoCapsuleView, TodoEditorView, TodoItemsView, TodoPopupView, TodoShared,
    capsule_bounds_logical, clamp_main_y, editor_anim_bounds, editor_target_rect_for,
    item_bounds_logical, item_painted_bounds_logical, items_overlay_bounds_logical,
};

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// 工具注册表 id。
pub const TOOL_ID: &str = "todo_tool";

/// 数据目录名：`data/todo`。
pub const FEATURE_DIR: &str = "todo";

/// 视图向宿主主循环投递的命令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TodoCommand {
    /// 右键主胶囊：打开并激活管理菜单。
    OpenPopup,
    /// 关闭管理菜单（退出按钮 / 左键点击主胶囊 / 失焦）。
    ClosePopup,
    /// 点击小胶囊或管理菜单条目：打开该对象的编辑窗口。
    OpenEditor(u64),
    /// 点击小胶囊切换：未打开则打开，已打开则关闭（多窗口可同时存在）。
    ToggleEditor(u64),
    /// 关闭指定对象的编辑窗口（收起按钮 / 失焦 / 对象被删除）。
    CloseEditor(u64),
}

static COMMANDS: Mutex<VecDeque<TodoCommand>> = Mutex::new(VecDeque::new());

/// 投递一条待办记事命令，由宿主主循环在下一轮取出处理。
pub fn push_command(cmd: TodoCommand) {
    if let Ok(mut q) = COMMANDS.lock() {
        q.push_back(cmd);
        // 防御性上限：主循环短时间内未处理时不无限积压。
        while q.len() > 32 {
            q.pop_front();
        }
    }
}

/// 取出最早的一条待处理命令。
pub fn next_command() -> Option<TodoCommand> {
    COMMANDS.lock().ok().and_then(|mut q| q.pop_front())
}

/// 是否存在待处理命令（不消耗队列）。
pub fn has_commands() -> bool {
    COMMANDS.lock().map(|q| !q.is_empty()).unwrap_or(false)
}

/// 丢弃全部待处理命令（工具卸载时调用）。
pub fn clear_commands() {
    if let Ok(mut q) = COMMANDS.lock() {
        q.clear();
    }
}

static REFRESH_PENDING: AtomicBool = AtomicBool::new(false);

/// 数据或显示状态变化后请求宿主刷新胶囊、菜单与编辑窗口。
pub fn request_refresh() {
    REFRESH_PENDING.store(true, Ordering::Release);
}

/// 是否存在待处理的刷新请求。
pub fn refresh_pending() -> bool {
    REFRESH_PENDING.load(Ordering::Acquire)
}

/// 取走刷新请求标记（返回 true 表示需要通知全部视图重绘/重新定位）。
pub fn take_refresh() -> bool {
    REFRESH_PENDING.swap(false, Ordering::AcqRel)
}
