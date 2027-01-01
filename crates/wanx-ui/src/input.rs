use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, Corners, CursorStyle, DispatchPhase,
    ElementId, ElementInputHandler, Entity, EntityInputHandler, FocusHandle, Focusable,
    GlobalElementId, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PaintQuad, Pixels, Point, ScrollDelta, ScrollEvent, ShapedLine, SharedString,
    Style, TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine, actions, canvas, div,
    fill, hsla, point, prelude::*, px, relative, rgb, rgba, size,
};
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        SelectToHome,
        SelectToEnd,
        ShowCharacterPalette,
        Paste,
        Cut,
        Copy,
        Quit,
        InsertNewline,
    ]
);

/// 多行布局中的一条逻辑行（按 `\n` 切分，内部可能因宽度换行成多行）。
struct MultiLineCache {
    /// 在完整内容中的字节范围（不含换行符）。
    start: usize,
    end: usize,
    /// 该逻辑行的整形结果（含自动换行）。
    line: WrappedLine,
    /// 视觉行数（自动换行后）。
    rows: usize,
    /// 相对内容顶部的 y 偏移。
    top: Pixels,
    /// 每一视觉行的起始字节偏移（相对逻辑行起点），长度 = rows + 1。
    row_breaks: Vec<usize>,
}

/// 多行输入的布局缓存。
struct MultiLayout {
    lines: Vec<MultiLineCache>,
    total_rows: usize,
}

/// 多行输入框内置纵向滚动条的槽宽（独立占位，不覆盖文字内容区）。
const SCROLLBAR_GUTTER_W: f32 = 9.0;
const SCROLLBAR_THUMB_W: f32 = 5.0;
const SCROLLBAR_THUMB_W_ACTIVE: f32 = 7.0;
const SCROLLBAR_PAD: f32 = 2.0;
const SCROLLBAR_MIN_THUMB: f32 = 24.0;
/// 拖选自动滚动边缘感应距离（逻辑像素）。
const DRAG_EDGE: f32 = 14.0;
/// 拖选自动滚动每帧最大位移（逻辑像素，约 60fps）。
const DRAG_SCROLL_MAX: f32 = 28.0;
/// 撤销栈最大深度（按编辑次数计，连续逐字输入合并为一次）。
const UNDO_LIMIT: usize = 100;
/// 连续逐字输入合并时间窗（毫秒）：窗口内光标连续的单字符插入归为同一撤销点。
const UNDO_COALESCE_MS: u64 = 450;

/// 撤销 / 重做快照：文本内容与选区一并恢复，撤销后光标位置与编辑前一致。
#[derive(Clone, Debug, PartialEq, Eq)]
struct EditSnapshot {
    text: String,
    selection: Range<usize>,
    selection_reversed: bool,
}

/// 本次编辑的类型：仅连续单字符插入参与合并，删除 / 替换 / 换行 / 粘贴各自成点。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditKind {
    Insert,
    Other,
}

#[derive(Clone, Copy, Debug)]
struct LastEdit {
    kind: EditKind,
    at: Instant,
    /// 插入后的光标位置（字节偏移）。
    cursor: usize,
}

#[derive(Default)]
struct EditHistory {
    undo: Vec<EditSnapshot>,
    redo: Vec<EditSnapshot>,
    last_edit: Option<LastEdit>,
}

impl EditHistory {
    /// 在编辑生效前记录快照；连续逐字输入合并到同一撤销点，其他编辑清空重做栈。
    fn record(
        &mut self,
        before: EditSnapshot,
        kind: EditKind,
        start: usize,
        end_cursor: usize,
        at: Instant,
    ) {
        let coalesce = matches!(
            (kind, self.last_edit),
            (EditKind::Insert, Some(prev))
                if prev.kind == EditKind::Insert
                    && prev.cursor == start
                    && at.saturating_duration_since(prev.at)
                        <= Duration::from_millis(UNDO_COALESCE_MS)
        );
        if !coalesce {
            self.undo.push(before);
            if self.undo.len() > UNDO_LIMIT {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
        self.last_edit = Some(LastEdit {
            kind,
            at,
            cursor: end_cursor,
        });
    }

    fn undo(&mut self, current: EditSnapshot) -> Option<EditSnapshot> {
        let prev = self.undo.pop()?;
        self.redo.push(current);
        self.last_edit = None;
        Some(prev)
    }

    fn redo(&mut self, current: EditSnapshot) -> Option<EditSnapshot> {
        let next = self.redo.pop()?;
        self.undo.push(current);
        self.last_edit = None;
        Some(next)
    }

    fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.last_edit = None;
    }
}

#[derive(Clone, Copy)]
struct ScrollbarDrag {
    start_y: f32,
    start_scroll: f32,
    travel: f32,
    max_scroll: f32,
}

/// Home / Shift+Home 的目标偏移：单行到整段开头；多行到当前逻辑行行首。
fn home_offset(content: &str, cursor: usize, multiline: bool) -> usize {
    if !multiline {
        return 0;
    }
    let cur = cursor.min(content.len());
    content[..cur].rfind('\n').map(|i| i + 1).unwrap_or(0)
}

/// End / Shift+End 的目标偏移：单行到整段末尾；多行到当前逻辑行行尾。
fn end_offset(content: &str, cursor: usize, multiline: bool) -> usize {
    if !multiline {
        return content.len();
    }
    let cur = cursor.min(content.len());
    content[cur..]
        .find('\n')
        .map(|i| cur + i)
        .unwrap_or(content.len())
}

/// 逻辑行内某字节索引相对所属视觉行的 x 坐标。
///
/// GPUI 的 `WrappedLine::position_for_index` 对恰好位于自动换行边界的索引会返回
/// 上一视觉行的行尾；当该索引是某视觉行行首时，需要按行首 x=0 处理，否则选区
/// 高亮 / 光标会落到上一视觉行右端，导致自动换行后的下一行看起来无法被选中。
fn wrapped_x_at(line: &MultiLineCache, local: usize, row: usize, line_height: Pixels) -> Pixels {
    if row > 0 && local <= line.row_breaks[row] {
        return px(0.);
    }
    line.line
        .position_for_index(local, line_height)
        .map(|p| p.x)
        .unwrap_or(px(0.))
}

/// 逻辑行内某字节索引的绘制坐标（相对该逻辑行左上角）：边界索引归属下一视觉行行首。
fn wrapped_cursor_position(
    line: &MultiLineCache,
    local: usize,
    line_height: Pixels,
) -> Point<Pixels> {
    let row = line
        .row_breaks
        .iter()
        .take(line.rows)
        .rposition(|&start| local >= start)
        .unwrap_or(0);
    let x = wrapped_x_at(line, local, row, line_height);
    point(x, line_height * row as f32)
}

pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
    // ── 多行支持 ──
    multiline: bool,
    /// 多行输入框是否填满父容器高度（普通文本框模式，高度随窗口大小变化）。
    fill: bool,
    max_lines: usize,
    /// 多行输入框最小显示行数（无内容时也保持该高度）。
    min_rows: usize,
    font_size: Pixels,
    line_height: Pixels,
    multi: Option<MultiLayout>,
    measured_rows: usize,
    scroll_y: Pixels,
    max_scroll: Pixels,
    /// 是否允许按光标位置自动调整滚动（打字 / 键盘移动光标时为 true；
    /// 滚轮 / 滚动条 / 鼠标拖选滚动时置 false，避免光标把视图拉回原位）。
    ensure_cursor_visible: bool,
    /// 内置纵向滚动条（多行 + fill 模式）：放在右侧独立槽内，仅内容超出时绘制。
    scrollbar: bool,
    scrollbar_hover: bool,
    scrollbar_drag: Option<ScrollbarDrag>,
    /// 拖选自动滚动任务代号：每次按下递增，旧任务据此自动退出。
    drag_gen: u64,
    /// 撤销 / 重做历史（仅用户编辑入栈，外部 set_text / reset 会清空）。
    history: EditHistory,
}

impl TextInput {
    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx)
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx)
        }
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx)
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        let target = home_offset(&self.content, self.cursor_offset(), self.multiline);
        self.move_to(target, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        let target = end_offset(&self.content, self.cursor_offset(), self.multiline);
        self.move_to(target, window, cx);
    }

    /// Shift+Home：从当前光标位置选择到当前行首（单行时为整段开头）。
    fn select_to_home(&mut self, _: &SelectToHome, window: &mut Window, cx: &mut Context<Self>) {
        let target = home_offset(&self.content, self.cursor_offset(), self.multiline);
        self.select_to(target, window, cx);
    }

    /// Shift+End：从当前光标位置选择到当前行尾（单行时为整段末尾）。
    fn select_to_end(&mut self, _: &SelectToEnd, window: &mut Window, cx: &mut Context<Self>) {
        let target = end_offset(&self.content, self.cursor_offset(), self.multiline);
        self.select_to(target, window, cx);
    }

    /// 计算按上下方向键移动后的目标光标偏移；已到首/尾行时返回 None。
    /// 优先按视觉行（自动换行后）移动并保持水平像素位置，布局缓存尚未就绪时
    /// 退化为按 `\n` 分隔的逻辑行移动并保持字节列偏移。
    fn vertical_target(&self, down: bool) -> Option<usize> {
        if !self.multiline {
            return None;
        }
        let cur = self.cursor_offset();
        if let Some(layout) = self.multi.as_ref() {
            let line_idx = layout
                .lines
                .iter()
                .position(|l| cur >= l.start && cur <= l.end)?;
            let line = &layout.lines[line_idx];
            let local = (cur - line.start).min(line.end - line.start);
            let pos = wrapped_cursor_position(line, local, self.line_height);
            {
                let row = ((pos.y / self.line_height) as usize).min(line.rows.saturating_sub(1));
                let x = pos.x;
                let (target_line, target_row) = if down {
                    if row + 1 < line.rows {
                        (line, row + 1)
                    } else {
                        let next = layout.lines.get(line_idx + 1)?;
                        (next, 0)
                    }
                } else if row > 0 {
                    (line, row - 1)
                } else {
                    let prev = line_idx.checked_sub(1).and_then(|i| layout.lines.get(i))?;
                    (prev, prev.rows.saturating_sub(1))
                };
                let row_start = target_line.row_breaks.get(target_row).copied().unwrap_or(0);
                let row_end = target_line
                    .row_breaks
                    .get(target_row + 1)
                    .copied()
                    .unwrap_or_else(|| target_line.end - target_line.start);
                let row_y = self.line_height * target_row as f32 + self.line_height * 0.5;
                let target_local = match target_line
                    .line
                    .closest_index_for_position(point(x, row_y), self.line_height)
                {
                    Ok(i) | Err(i) => i,
                }
                .clamp(row_start, row_end);
                return Some(target_line.start + target_local);
            }
        }
        // 布局缓存不可用：按逻辑行移动。
        let line_start = self.content[..cur].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let line_end = self.content[cur..]
            .find('\n')
            .map(|i| cur + i)
            .unwrap_or(self.content.len());
        let col = cur - line_start;
        let target = if down {
            if line_end >= self.content.len() {
                return None;
            }
            let start = line_end + 1;
            let end = self.content[start..]
                .find('\n')
                .map(|i| start + i)
                .unwrap_or(self.content.len());
            (start, end)
        } else {
            if line_start == 0 {
                return None;
            }
            let end = line_start - 1;
            let start = self.content[..end].rfind('\n').map(|i| i + 1).unwrap_or(0);
            (start, end)
        };
        Some((target.0 + col).min(target.1))
    }

    fn move_vertical(
        &mut self,
        down: bool,
        extend_selection: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.vertical_target(down) else {
            return;
        };
        if extend_selection {
            self.select_to(target, window, cx);
        } else {
            self.move_to(target, window, cx);
        }
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical(false, false, window, cx);
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical(true, false, window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if self.cursor_offset() == prev {
                window.play_system_bell();
                return;
            }
            self.select_to(prev, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if self.cursor_offset() == next {
                window.play_system_bell();
                return;
            }
            self.select_to(next, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    /// 键盘事件：
    /// - Ctrl+Z 撤销，Ctrl+Y / Ctrl+Shift+Z 重做（输入法组合中除外）；
    /// - 多行输入框普通 Enter 直接换行（输入法组合中除外）；
    /// - 多行输入框上下方向键按视觉行移动光标，Shift+上下扩展选区。
    ///   （全局按键表把 up/down 绑定给启动器的 MoveUp/MoveDown，未在待办等窗口注册
    ///   处理器时事件会回落到这里处理。）
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        // Ctrl+Z 撤销，Ctrl+Y / Ctrl+Shift+Z 重做；输入法组合期间不拦截。
        if mods.control
            && !mods.alt
            && !mods.platform
            && self.marked_range.is_none()
            && (key.eq_ignore_ascii_case("z") || key.eq_ignore_ascii_case("y"))
        {
            if key.eq_ignore_ascii_case("y") || mods.shift {
                self.redo(window, cx);
            } else {
                self.undo(window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if !self.multiline || self.marked_range.is_some() {
            return;
        }
        if key.eq_ignore_ascii_case("enter") {
            self.replace_text_in_range(None, "\n", window, cx);
            cx.stop_propagation();
        } else if key.eq_ignore_ascii_case("up") || key.eq_ignore_ascii_case("down") {
            if !event.keystroke.modifiers.control
                && !event.keystroke.modifiers.alt
                && !event.keystroke.modifiers.platform
            {
                let down = key.eq_ignore_ascii_case("down");
                self.move_vertical(down, event.keystroke.modifiers.shift, window, cx);
            }
            cx.stop_propagation();
        }
    }

    /// 捕获当前文本与选区，作为撤销 / 重做快照。
    fn snapshot(&self) -> EditSnapshot {
        EditSnapshot {
            text: self.content.to_string(),
            selection: self.selected_range.clone(),
            selection_reversed: self.selection_reversed,
        }
    }

    fn apply_snapshot(&mut self, snap: EditSnapshot, window: &mut Window, cx: &mut Context<Self>) {
        self.content = snap.text.into();
        self.selected_range = snap.selection;
        self.selection_reversed = snap.selection_reversed;
        self.marked_range = None;
        self.ensure_cursor_visible = true;
        window.notify_text_input_changed(&self.focus_handle);
        window.invalidate_character_coordinates();
        cx.notify();
    }

    /// 撤销一步编辑（恢复文本与选区）；无历史时响铃提示。
    fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.snapshot();
        if let Some(prev) = self.history.undo(current) {
            self.apply_snapshot(prev, window, cx);
        } else {
            window.play_system_bell();
        }
    }

    /// 重做一步编辑；无可重做操作时响铃提示。
    fn redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.snapshot();
        if let Some(next) = self.history.redo(current) {
            self.apply_snapshot(next, window, cx);
        } else {
            window.play_system_bell();
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_selecting = true;
        self.ensure_cursor_visible = false;
        window.focus(&self.focus_handle, cx);
        window.request_virtual_keyboard();

        if event.modifiers.shift {
            self.select_to_internal(
                self.index_for_mouse_position(event.position),
                false,
                window,
                cx,
            );
        } else {
            self.move_to_internal(
                self.index_for_mouse_position(event.position),
                false,
                window,
                cx,
            )
        }
        self.spawn_drag_autoscroll(cx);
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        self.is_selecting = false;
        self.scrollbar_drag = None;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.scrollbar_drag.is_some() {
            return;
        }
        if self.is_selecting {
            let pos = self.clamp_to_bounds(event.position);
            self.select_to_internal(self.index_for_mouse_position(pos), false, window, cx);
        }
    }

    fn on_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.multiline || self.max_scroll <= px(0.) {
            return;
        }
        let dy = match event.delta {
            ScrollDelta::Pixels(p) => p.y,
            ScrollDelta::Lines(p) => px(p.y * 24.),
        };
        // GPUI 约定：滚轮向上滚动时 delta.y 为正，对应内容向下滚动（scroll_y 减小）。
        let next = (self.scroll_y - dy).clamp(px(0.), self.max_scroll);
        if next != self.scroll_y {
            self.scroll_y = next;
            self.ensure_cursor_visible = false;
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// 把拖选指针位置限制在文本框可视区域内，指针移出时仍映射到最近的可视行。
    fn clamp_to_bounds(&self, pos: Point<Pixels>) -> Point<Pixels> {
        let Some(bounds) = self.last_bounds.as_ref() else {
            return pos;
        };
        point(
            pos.x.clamp(bounds.left(), bounds.right()),
            pos.y.clamp(bounds.top(), bounds.bottom() - px(1.)),
        )
    }

    /// 鼠标按下后启动拖选自动滚动循环（~60fps）：指针拖到文本框上 / 下边缘以外时
    /// 持续滚动内容并同步更新选区终点，直到松开鼠标或开始新的拖选。
    fn spawn_drag_autoscroll(&mut self, cx: &mut Context<Self>) {
        if !self.multiline {
            return;
        }
        self.drag_gen = self.drag_gen.wrapping_add(1);
        let drag_id = self.drag_gen;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let Ok(keep) = this.update_in(cx, |this, window, cx| {
                    if !this.is_selecting || this.drag_gen != drag_id {
                        return false;
                    }
                    this.autoscroll_drag(window, cx);
                    true
                }) else {
                    break;
                };
                if !keep {
                    break;
                }
            }
        })
        .detach();
    }

    fn autoscroll_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bounds) = self.last_bounds else {
            return;
        };
        let cursor = window.mouse_position();
        let mut changed = false;
        if self.max_scroll > px(0.) {
            let top_edge = bounds.top() + px(DRAG_EDGE);
            let bottom_edge = bounds.bottom() - px(DRAG_EDGE);
            let mut dy = px(0.);
            if cursor.y < top_edge {
                let over = f32::from(top_edge - cursor.y);
                dy = -px((over * 0.45).clamp(2.0, DRAG_SCROLL_MAX));
            } else if cursor.y > bottom_edge {
                let over = f32::from(cursor.y - bottom_edge);
                dy = px((over * 0.45).clamp(2.0, DRAG_SCROLL_MAX));
            }
            if dy != px(0.) {
                let next = (self.scroll_y + dy).clamp(px(0.), self.max_scroll);
                if next != self.scroll_y {
                    self.scroll_y = next;
                    self.ensure_cursor_visible = false;
                    changed = true;
                }
            }
        }
        let pos = self.clamp_to_bounds(cursor);
        let index = self.index_for_mouse_position(pos);
        self.select_to_internal(index, false, window, cx);
        if changed {
            cx.notify();
        }
    }

    fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.show_character_palette();
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = text.replace("\r\n", "\n").replace('\r', "\n");
            let text = if self.multiline {
                text
            } else {
                text.replace('\n', " ")
            };
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }
    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    /// Shift/Ctrl + Enter：插入换行（仅多行输入）。
    fn insert_newline(&mut self, _: &InsertNewline, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            self.replace_text_in_range(None, "\n", window, cx);
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.move_to_internal(offset, true, window, cx)
    }

    fn move_to_internal(
        &mut self,
        offset: usize,
        ensure_visible: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        if ensure_visible {
            self.ensure_cursor_visible = true;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }

        let Some(bounds) = self.last_bounds.as_ref() else {
            return 0;
        };

        if self.multiline {
            let Some(layout) = self.multi.as_ref() else {
                return self.content.len();
            };
            let local_y = position.y - bounds.top() + self.scroll_y;
            for line in &layout.lines {
                let height = self.line_height * line.rows as f32;
                if local_y >= line.top && local_y < line.top + height {
                    let row = (((local_y - line.top) / self.line_height) as usize)
                        .min(line.rows.saturating_sub(1));
                    let row_y = self.line_height * row as f32 + self.line_height * 0.5;
                    let x = position.x - bounds.left();
                    let local = match line
                        .line
                        .closest_index_for_position(point(x, row_y), self.line_height)
                    {
                        Ok(i) | Err(i) => i,
                    }
                    .min(line.end - line.start);
                    return (line.start + local).min(self.content.len());
                }
            }
            return if local_y < px(0.) {
                0
            } else {
                self.content.len()
            };
        }

        let Some(line) = self.last_layout.as_ref() else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        // 空内容时 last_layout 为占位文案的排版结果，索引可能超出内容长度，必须钳制。
        line.closest_index_for_x(position.x - bounds.left())
            .min(self.content.len())
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.select_to_internal(offset, true, window, cx)
    }

    fn select_to_internal(
        &mut self,
        offset: usize,
        ensure_visible: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        if ensure_visible {
            self.ensure_cursor_visible = true;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    /// 滚动条几何：返回 (track 高度, thumb 顶部偏移, thumb 高度, 可移动行程, max_scroll)。
    /// 内容未超出视口时返回 None（不显示滚动条）。
    fn scrollbar_geometry(&self, viewport_h: f32) -> Option<(f32, f32, f32, f32, f32)> {
        let max_scroll = f32::from(self.max_scroll);
        if viewport_h <= 1.0 || max_scroll <= 0.5 {
            return None;
        }
        let track_h = (viewport_h - SCROLLBAR_PAD * 2.0).max(1.0);
        let content_h = viewport_h + max_scroll;
        let thumb_h =
            (track_h * viewport_h / content_h).clamp(SCROLLBAR_MIN_THUMB.min(track_h), track_h);
        let travel = (track_h - thumb_h).max(0.0);
        let ratio = (f32::from(self.scroll_y) / max_scroll).clamp(0.0, 1.0);
        Some((
            track_h,
            SCROLLBAR_PAD + travel * ratio,
            thumb_h,
            travel,
            max_scroll,
        ))
    }

    fn on_scrollbar_hover(&mut self, hovered: &bool, _w: &mut Window, cx: &mut Context<Self>) {
        if self.scrollbar_hover != *hovered {
            self.scrollbar_hover = *hovered;
            cx.notify();
        }
    }

    fn on_scrollbar_down(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(bounds) = self.last_bounds else {
            return;
        };
        let Some((_track_h, thumb_top, thumb_h, travel, max_scroll)) =
            self.scrollbar_geometry(f32::from(bounds.size.height))
        else {
            return;
        };
        cx.stop_propagation();
        self.is_selecting = false;
        let local_y = f32::from(event.position.y - bounds.top());
        if local_y >= thumb_top && local_y <= thumb_top + thumb_h {
            // 拖动滑块。
        } else {
            // 点击轨道：先把滑块中心移到点击位置。
            let target_top = (local_y - thumb_h * 0.5 - SCROLLBAR_PAD).clamp(0.0, travel);
            let ratio = if travel > 0.0 {
                target_top / travel
            } else {
                0.0
            };
            self.scroll_y = px(ratio * max_scroll);
            self.ensure_cursor_visible = false;
        }
        self.scrollbar_drag = Some(ScrollbarDrag {
            start_y: f32::from(event.position.y),
            start_scroll: f32::from(self.scroll_y),
            travel,
            max_scroll,
        });
        cx.notify();
    }

    fn on_scrollbar_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.scrollbar_drag else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.scrollbar_drag = None;
            cx.notify();
            return;
        }
        let dy = f32::from(event.position.y) - drag.start_y;
        let scrolled = if drag.travel > 0.0 {
            (drag.start_scroll + dy / drag.travel * drag.max_scroll).clamp(0.0, drag.max_scroll)
        } else {
            drag.start_scroll
        };
        self.scroll_y = px(scrolled);
        self.ensure_cursor_visible = false;
        cx.notify();
    }

    /// 窗口级鼠标移动：拖选与滚动条拖动即使指针移出控件区域也能持续更新。
    fn on_window_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.scrollbar_drag.is_some() {
            self.on_scrollbar_move(event, cx);
            return;
        }
        if self.is_selecting && self.multiline {
            let pos = self.clamp_to_bounds(event.position);
            let index = self.index_for_mouse_position(pos);
            self.select_to_internal(index, false, window, cx);
        }
    }

    fn on_window_mouse_up(&mut self, cx: &mut Context<Self>) {
        let changed = self.is_selecting || self.scrollbar_drag.is_some();
        self.is_selecting = false;
        self.scrollbar_drag = None;
        if changed {
            cx.notify();
        }
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;

        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }

        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;

        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }

        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

    fn reset(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.content = "".into();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.last_layout = None;
        self.last_bounds = None;
        self.is_selecting = false;
        self.multi = None;
        self.measured_rows = 1;
        self.scroll_y = px(0.);
        self.max_scroll = px(0.);
        self.ensure_cursor_visible = true;
        self.scrollbar_drag = None;
        self.history.clear();
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        window.invalidate_character_coordinates();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sanitized;
        let new_text = if self.multiline {
            new_text
        } else {
            sanitized = new_text.replace(['\r', '\n'], "");
            sanitized.as_str()
        };
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        let len = self.content.len();
        let start = range.start.min(len);
        let end = range.end.min(len).max(start);
        let before = self.snapshot();
        let kind = if range.is_empty()
            && new_text.chars().count() == 1
            && !new_text.contains(['\r', '\n'])
        {
            EditKind::Insert
        } else {
            EditKind::Other
        };
        self.content = (self.content[..start].to_owned() + new_text + &self.content[end..]).into();
        self.selected_range = start + new_text.len()..start + new_text.len();
        self.selection_reversed = false;
        self.marked_range.take();
        self.ensure_cursor_visible = true;
        self.history
            .record(before, kind, start, start + new_text.len(), Instant::now());
        window.notify_text_input_changed(&self.focus_handle);
        // 内容变化后光标位置随之改变，立即通知平台刷新输入法候选窗位置。
        window.invalidate_character_coordinates();
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sanitized;
        let new_text = if self.multiline {
            new_text
        } else {
            sanitized = new_text.replace(['\r', '\n'], "");
            sanitized.as_str()
        };
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        let len = self.content.len();
        let start = range.start.min(len);
        let end = range.end.min(len).max(start);
        // IME 组合过程不记录历史，提交时由 replace_text_in_range 统一入栈；
        // 同时断开与上一次普通输入的合并链，避免组合文字被误并入此前撤销点。
        self.history.last_edit = None;
        self.content = (self.content[..start].to_owned() + new_text + &self.content[end..]).into();
        if !new_text.is_empty() {
            self.marked_range = Some(start..start + new_text.len());
        } else {
            self.marked_range = None;
        }
        let insertion_start_utf16 = self.offset_to_utf16(start);
        let inserted_length_utf16 = new_text.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|selected| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + selected.start.min(inserted_length_utf16)
                        ..insertion_start_utf16 + selected.end.min(inserted_length_utf16)),
                )
            })
            .unwrap_or_else(|| start + new_text.len()..start + new_text.len());
        self.selection_reversed = false;
        self.ensure_cursor_visible = true;

        window.notify_text_input_changed(&self.focus_handle);
        // 组合输入每次更新都重新定位 IME 候选窗，避免其停留在旧位置或闪烁消失。
        window.invalidate_character_coordinates();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let start = range.start.min(self.content.len());
        let end = range.end.min(self.content.len());

        if !self.multiline {
            // 优先复用上一帧排版；若文本已变化（输入法组合中、占位符状态等）布局尚未更新，
            // 则按当前样式即时排版，确保 IME 候选窗始终取得准确的光标位置，不漂移不闪烁。
            if let Some(line) = self
                .last_layout
                .as_ref()
                .filter(|line| line.text == self.content)
            {
                return Some(Bounds::from_corners(
                    point(bounds.left() + line.x_for_index(start), bounds.top()),
                    point(bounds.left() + line.x_for_index(end), bounds.bottom()),
                ));
            }
            let style = window.text_style();
            let base_run = TextRun {
                len: self.content.len(),
                font: style.font(),
                color: style.color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let font_size = style.font_size.to_pixels(window.rem_size());
            let line =
                window
                    .text_system()
                    .shape_line(self.content.clone(), font_size, &[base_run], None);
            return Some(Bounds::from_corners(
                point(bounds.left() + line.x_for_index(start), bounds.top()),
                point(bounds.left() + line.x_for_index(end), bounds.bottom()),
            ));
        }

        // 多行输入：基于最近一次布局定位光标所在的逻辑行。
        let layout = self.multi.as_ref()?;
        let line = layout
            .lines
            .iter()
            .find(|line| start >= line.start && start <= line.end)
            .or_else(|| layout.lines.last())?;
        let y = bounds.top() + line.top - self.scroll_y;
        let line_start = line.start;
        let line_len = line.end - line.start;
        let local_start = start.saturating_sub(line_start).min(line_len);
        let local_end = end.saturating_sub(line_start).min(line_len);
        let p1 = wrapped_cursor_position(line, local_start, self.line_height);
        let p2 = wrapped_cursor_position(line, local_end, self.line_height);
        Some(Bounds::from_corners(
            point(bounds.left() + p1.x, y + p1.y),
            point(bounds.left() + p2.x, y + p2.y + self.line_height),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range_utf16, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let line_point = self.last_bounds?.localize(&point)?;
        let last_layout = self.last_layout.as_ref()?;

        if last_layout.text != self.content {
            return None;
        }
        let utf8_index = last_layout.closest_index_for_x(line_point.x);
        Some(self.offset_to_utf16(utf8_index))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

enum PrepaintState {
    Single {
        line: Option<ShapedLine>,
        cursor: Option<PaintQuad>,
        selection: Option<PaintQuad>,
    },
    Multi {
        layout: MultiLayout,
        scroll_y: Pixels,
        max_scroll: Pixels,
        /// 行盒高度小于字形上下伸部时，内容遮罩需要上下额外扩展的像素（避免首行顶部被裁切）。
        mask_pad: Pixels,
        cursor: Option<PaintQuad>,
        selection: Vec<PaintQuad>,
    },
}

/// 为某条逻辑行生成 run（仅处理输入法组合的下划线）。
fn line_runs(
    base: &TextRun,
    line_start: usize,
    line_end: usize,
    marked: Option<&Range<usize>>,
) -> Vec<TextRun> {
    let len = line_end - line_start;
    if len == 0 {
        return Vec::new();
    }
    if let Some(m) = marked {
        let ms = m.start.max(line_start);
        let me = m.end.min(line_end);
        if ms < me {
            let mut out = Vec::new();
            if ms > line_start {
                out.push(TextRun {
                    len: ms - line_start,
                    ..base.clone()
                });
            }
            out.push(TextRun {
                len: me - ms,
                underline: Some(UnderlineStyle {
                    color: Some(base.color),
                    thickness: px(1.0),
                    wavy: false,
                }),
                ..base.clone()
            });
            if me < line_end {
                out.push(TextRun {
                    len: line_end - me,
                    ..base.clone()
                });
            }
            return out;
        }
    }
    vec![TextRun {
        len,
        ..base.clone()
    }]
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let input = self.input.read(cx);
        let line_height = input.line_height;
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        if input.multiline {
            if input.fill {
                // 普通多行文本框：填满父容器高度，高度随窗口大小变化。
                style.size.height = relative(1.).into();
            } else {
                let rows = input
                    .measured_rows
                    .clamp(1, input.max_lines.max(1))
                    .max(input.min_rows);
                style.size.height = (line_height * rows as f32).into();
            }
        } else {
            style.size.height = line_height.into();
        }
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let content = input.content.clone();
        let selected_range = input.selected_range.clone();
        let cursor = input.cursor_offset();
        let style = window.text_style();

        let (display_text, text_color) = if content.is_empty() {
            (
                input.placeholder.clone(),
                hsla(220.0 / 360.0, 0.10, 0.50, 0.95),
            )
        } else {
            (content, style.color)
        };

        let base_run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let font_size = style.font_size.to_pixels(window.rem_size());

        if !input.multiline {
            let runs = if let Some(marked_range) = input.marked_range.as_ref() {
                vec![
                    TextRun {
                        len: marked_range.start,
                        ..base_run.clone()
                    },
                    TextRun {
                        len: marked_range.end - marked_range.start,
                        underline: Some(UnderlineStyle {
                            color: Some(base_run.color),
                            thickness: px(1.0),
                            wavy: false,
                        }),
                        ..base_run.clone()
                    },
                    TextRun {
                        len: display_text.len() - marked_range.end,
                        ..base_run.clone()
                    },
                ]
                .into_iter()
                .filter(|run| run.len > 0)
                .collect()
            } else {
                vec![base_run.clone()]
            };

            let line = window
                .text_system()
                .shape_line(display_text, font_size, &runs, None);

            let cursor_pos = line.x_for_index(cursor);
            let (selection, cursor) = if selected_range.is_empty() {
                (
                    None,
                    Some(fill(
                        Bounds::new(
                            point(bounds.left() + cursor_pos, bounds.top()),
                            size(px(2.), bounds.bottom() - bounds.top()),
                        ),
                        rgb(crate::theme::active_accent()),
                    )),
                )
            } else {
                (
                    Some(fill(
                        Bounds::from_corners(
                            point(
                                bounds.left() + line.x_for_index(selected_range.start),
                                bounds.top(),
                            ),
                            point(
                                bounds.left() + line.x_for_index(selected_range.end),
                                bounds.bottom(),
                            ),
                        ),
                        rgba((crate::theme::active_accent() << 8) | 0x48),
                    )),
                    None,
                )
            };
            return PrepaintState::Single {
                line: Some(line),
                cursor,
                selection,
            };
        }

        // ───────────── 多行布局 ─────────────
        let line_height = input.line_height;
        let max_lines = input.max_lines.max(1);
        let wrap_width = bounds.size.width.max(px(40.));
        let marked = input.marked_range.clone();

        // 按 '\n' 切分逻辑行（同时记录在完整文本中的字节范围）。
        let mut spans: Vec<(usize, usize)> = Vec::new();
        let mut start = 0usize;
        for (i, ch) in display_text.char_indices() {
            if ch == '\n' {
                spans.push((start, i));
                start = i + 1;
            }
        }
        spans.push((start, display_text.len()));

        let mut lines: Vec<MultiLineCache> = Vec::new();
        let mut total_rows = 0usize;
        let mut total_height = px(0.);
        let mut cursor_line: Option<(usize, usize)> = None; // (line index, local byte)
        let mut cursor_xy: Option<Point<Pixels>> = None;
        let mut mask_pad = px(0.);

        for (line_start, line_end) in spans {
            let text: SharedString = display_text[line_start..line_end].to_string().into();
            let runs = line_runs(&base_run, line_start, line_end, marked.as_ref());
            let line = window
                .text_system()
                .shape_text(text, font_size, &runs, Some(wrap_width), None)
                .ok()
                .and_then(|mut v| {
                    if v.is_empty() {
                        None
                    } else {
                        Some(v.remove(0))
                    }
                })
                .unwrap_or_default();
            // 行盒上下留白为 (line_height - ascent - descent)/2；若字形上下伸部超过行高，
            // 该值为负、字形顶部会超出行盒并被内容遮罩裁掉，这里记录需要额外扩展的遮罩量。
            let glyph_pad = (line_height - line.ascent() - line.descent()) / 2.0;
            if glyph_pad < px(0.) {
                mask_pad = mask_pad.max(-glyph_pad);
            }
            let rows = line.wrap_boundaries().len() + 1;
            let line_len = line_end - line_start;
            let mut row_breaks: Vec<usize> = Vec::with_capacity(rows + 1);
            row_breaks.push(0);
            for b in line.wrap_boundaries() {
                let idx = line
                    .runs()
                    .get(b.run_ix)
                    .and_then(|r| r.glyphs.get(b.glyph_ix))
                    .map(|g| g.index)
                    .unwrap_or(line_len)
                    .min(line_len);
                row_breaks.push(idx);
            }
            row_breaks.push(line_len);

            let top = total_height;
            total_height += line_height * rows as f32;
            total_rows += rows;
            lines.push(MultiLineCache {
                start: line_start,
                end: line_end,
                line,
                rows,
                top,
                row_breaks,
            });
            // 光标定位：优先选择光标所在逻辑行（含行尾、换行符前）。
            if cursor_xy.is_none() && cursor >= line_start && cursor <= line_end {
                let cache = lines.last().expect("just pushed");
                let local = (cursor - line_start).min(line_len);
                let pos = wrapped_cursor_position(cache, local, line_height);
                cursor_xy = Some(point(bounds.left() + pos.x, bounds.top() + top + pos.y));
                cursor_line = Some((lines.len() - 1, local));
            }
        }
        // 光标在末尾或越界时兜底到最后一行末尾。
        if cursor_xy.is_none() {
            if let Some(last) = lines.last() {
                let local = last.end - last.start;
                let pos = wrapped_cursor_position(last, local, line_height);
                cursor_xy = Some(point(
                    bounds.left() + pos.x,
                    bounds.top() + last.top + pos.y,
                ));
            }
        }
        let _ = cursor_line;

        let visible_rows = if input.fill {
            ((bounds.size.height / line_height).floor() as usize).max(1)
        } else {
            total_rows.min(max_lines).max(1)
        };
        let visible_height = if input.fill {
            bounds.size.height.max(line_height)
        } else {
            line_height * visible_rows as f32
        };
        let max_scroll = (total_height - visible_height).max(px(0.));
        let mut scroll_y = input.scroll_y.clamp(px(0.), max_scroll);
        if input.ensure_cursor_visible
            && let Some(pos) = cursor_xy
        {
            let cy = pos.y - bounds.top();
            if cy < scroll_y {
                scroll_y = cy;
            } else if cy + line_height > scroll_y + visible_height {
                scroll_y = cy + line_height - visible_height;
            }
            scroll_y = scroll_y.clamp(px(0.), max_scroll);
        }
        if mask_pad > px(0.) {
            mask_pad += px(1.);
        }

        // 选区高亮（按视觉行拆分）。
        let mut selection = Vec::new();
        if !selected_range.is_empty() {
            for line in &lines {
                let s = selected_range.start.max(line.start);
                let e = selected_range.end.min(line.end);
                if s >= e {
                    continue;
                }
                let ls = s - line.start;
                let le = e - line.start;
                for row in 0..line.rows {
                    let rs = line.row_breaks[row];
                    let re = line.row_breaks[row + 1];
                    let a = ls.max(rs);
                    let b = le.min(re);
                    if a >= b {
                        continue;
                    }
                    let x1 = bounds.left() + wrapped_x_at(line, a, row, line_height);
                    let x2 = bounds.left() + wrapped_x_at(line, b, row, line_height);
                    let y = bounds.top() + line.top - scroll_y + line_height * row as f32;
                    if x2 > x1 {
                        selection.push(fill(
                            Bounds::from_corners(point(x1, y), point(x2, y + line_height)),
                            rgba((crate::theme::active_accent() << 8) | 0x48),
                        ));
                    }
                }
            }
        }

        let cursor = cursor_xy.map(|pos| {
            fill(
                Bounds::new(point(pos.x, pos.y - scroll_y), size(px(2.), line_height)),
                rgb(crate::theme::active_accent()),
            )
        });

        PrepaintState::Multi {
            layout: MultiLayout { lines, total_rows },
            scroll_y,
            max_scroll,
            mask_pad,
            cursor,
            selection,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );

        match prepaint {
            PrepaintState::Single {
                line,
                cursor,
                selection,
            } => {
                if let Some(selection) = selection.take() {
                    window.paint_quad(selection)
                }
                let line = line.take().unwrap();
                line.paint(
                    bounds.origin,
                    window.line_height(),
                    gpui::TextAlign::Left,
                    None,
                    window,
                    cx,
                )
                .unwrap();

                if focus_handle.is_focused(window)
                    && let Some(cursor) = cursor.take()
                {
                    window.paint_quad(cursor);
                }

                self.input.update(cx, |input, _cx| {
                    input.last_layout = Some(line);
                    input.last_bounds = Some(bounds);
                });
            }
            PrepaintState::Multi {
                layout,
                scroll_y,
                max_scroll,
                mask_pad,
                cursor,
                selection,
            } => {
                let line_height = self.input.read(cx).line_height;
                let focused = focus_handle.is_focused(window);
                let scroll = *scroll_y;
                let mask_pad = *mask_pad;
                // 窗口级鼠标监听：拖选 / 滚动条拖动时指针离开控件区域（甚至移出窗口）仍能更新。
                if self.input.read(cx).multiline {
                    let input_entity = self.input.clone();
                    let move_entity = input_entity.clone();
                    window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble {
                            return;
                        }
                        let _ = move_entity.update(cx, |input, cx| {
                            input.on_window_mouse_move(ev, window, cx);
                        });
                    });
                    let up_entity = input_entity.clone();
                    window.on_mouse_event(move |_ev: &MouseUpEvent, phase, _window, cx| {
                        if phase != DispatchPhase::Bubble {
                            return;
                        }
                        let _ = up_entity.update(cx, |input, cx| {
                            input.on_window_mouse_up(cx);
                        });
                    });
                }
                let mask_bounds = Bounds {
                    origin: point(bounds.left(), bounds.top() - mask_pad),
                    size: gpui::size(bounds.size.width, bounds.size.height + mask_pad * 2.0),
                };
                window.with_content_mask(
                    Some(ContentMask {
                        bounds: mask_bounds,
                    }),
                    |window| {
                        for quad in selection.drain(..) {
                            window.paint_quad(quad);
                        }
                        for line in &layout.lines {
                            let origin = point(bounds.left(), bounds.top() + line.top - scroll);
                            let _ = line.line.paint(
                                origin,
                                line_height,
                                gpui::TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                        }
                        if focused && let Some(cursor) = cursor.take() {
                            window.paint_quad(cursor);
                        }
                    },
                );

                let total_rows = layout.total_rows;
                let scroll_y = *scroll_y;
                let max_scroll = *max_scroll;
                let layout = std::mem::replace(
                    layout,
                    MultiLayout {
                        lines: Vec::new(),
                        total_rows: 0,
                    },
                );
                self.input.update(cx, |input, cx| {
                    input.last_layout = None;
                    input.last_bounds = Some(bounds);
                    input.multi = Some(layout);
                    let scroll_changed =
                        input.scroll_y != scroll_y || input.max_scroll != max_scroll;
                    input.scroll_y = scroll_y;
                    input.max_scroll = max_scroll;
                    if scroll_changed {
                        cx.notify();
                    }
                    if input.measured_rows != total_rows {
                        input.measured_rows = total_rows;
                        cx.notify();
                    }
                });
            }
        }
    }
}

impl Render for TextInput {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let multiline = self.multiline;
        let is_fill = self.fill;
        let line_height = self.line_height;
        let root = div()
            .flex()
            .key_context("TextInput")
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_to_home))
            .on_action(cx.listener(Self::select_to_end))
            .on_action(cx.listener(Self::insert_newline))
            .on_action(cx.listener(Self::show_character_palette))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_scroll(cx.listener(Self::on_scroll_wheel))
            .line_height(line_height)
            .text_size(self.font_size)
            .text_color(rgb(crate::theme::active_text()));

        if multiline {
            let root = root.w_full().when(is_fill, |d| d.h_full());
            let text_col = div()
                .flex()
                .flex_1()
                .min_w(px(0.))
                .when(is_fill, |d| d.h_full())
                .child(TextElement { input: cx.entity() });
            if self.scrollbar && is_fill {
                let entity = cx.entity();
                let accent = crate::theme::active_accent();
                let hovered = self.scrollbar_hover;
                let dragging = self.scrollbar_drag.is_some();
                let gutter = div()
                    .id("text-input-scrollbar")
                    .flex_none()
                    .w(px(SCROLLBAR_GUTTER_W))
                    .h_full()
                    .cursor_pointer()
                    .on_hover(cx.listener(Self::on_scrollbar_hover))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_scrollbar_down))
                    .child(
                        canvas(
                            |_b, _w, _cx| {},
                            move |b, _state: (), window, cx| {
                                let input = entity.read(cx);
                                let Some((_track_h, thumb_top, thumb_h, _travel, _max)) =
                                    input.scrollbar_geometry(f32::from(b.size.height))
                                else {
                                    return;
                                };
                                let center_x = b.origin.x + b.size.width * 0.5;
                                let thumb_w = if dragging || hovered {
                                    SCROLLBAR_THUMB_W_ACTIVE
                                } else {
                                    SCROLLBAR_THUMB_W
                                };
                                if hovered || dragging {
                                    let track_w = px(SCROLLBAR_THUMB_W);
                                    let track = Bounds::new(
                                        point(
                                            center_x - track_w * 0.5,
                                            b.origin.y + px(SCROLLBAR_PAD),
                                        ),
                                        size(
                                            track_w,
                                            px(f32::from(b.size.height) - SCROLLBAR_PAD * 2.0),
                                        ),
                                    );
                                    window.paint_quad(
                                        fill(track, rgba(0x8A929E33))
                                            .corner_radii(Corners::all(track_w * 0.5)),
                                    );
                                }
                                let thumb = Bounds::new(
                                    point(center_x - px(thumb_w) * 0.5, b.origin.y + px(thumb_top)),
                                    size(px(thumb_w), px(thumb_h)),
                                );
                                let color = if dragging || hovered {
                                    rgba((accent << 8) | 0xCC)
                                } else {
                                    rgba(0x8A929E88)
                                };
                                window.paint_quad(
                                    fill(thumb, color)
                                        .corner_radii(Corners::all(px(thumb_w * 0.5))),
                                );
                            },
                        )
                        .w_full()
                        .h_full(),
                    );
                root.child(div().flex().flex_1().min_w(px(0.)).h_full().child(text_col))
                    .child(gutter)
            } else {
                root.child(text_col)
            }
        } else {
            root.child(
                div()
                    .h(px(24. + 4. * 2.))
                    .w_full()
                    .p(px(4.))
                    .child(TextElement { input: cx.entity() }),
            )
        }
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TextInput {
    /// 创建一个单行输入框（支持中文输入法组合、选择、剪贴板）。
    pub fn new(cx: &mut Context<Self>, placeholder: &str) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: "".into(),
            placeholder: placeholder.to_string().into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            is_selecting: false,
            multiline: false,
            fill: false,
            max_lines: 1,
            min_rows: 1,
            font_size: px(14.),
            line_height: px(24.),
            multi: None,
            measured_rows: 1,
            scroll_y: px(0.),
            max_scroll: px(0.),
            ensure_cursor_visible: true,
            scrollbar: false,
            scrollbar_hover: false,
            scrollbar_drag: None,
            drag_gen: 0,
            history: EditHistory::default(),
        }
    }

    /// 创建带初始内容的单行输入框（无需窗口即可预填文本，用于设置页回显已保存内容）。
    pub fn new_with_text(cx: &mut Context<Self>, text: &str, placeholder: &str) -> Self {
        let mut this = Self::new(cx, placeholder);
        this.content = text.replace(['\r', '\n'], " ").into();
        let end = this.content.len();
        this.selected_range = end..end;
        this
    }

    /// 创建多行输入框：Enter 换行、高度自适应，最多显示 `max_lines` 行，超出可滚动。
    pub fn new_multiline(cx: &mut Context<Self>, placeholder: &str, max_lines: usize) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: "".into(),
            placeholder: placeholder.to_string().into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            is_selecting: false,
            multiline: true,
            fill: false,
            max_lines: max_lines.max(1),
            min_rows: max_lines.max(1),
            font_size: px(14.),
            line_height: px(22.),
            multi: None,
            measured_rows: 1,
            scroll_y: px(0.),
            max_scroll: px(0.),
            ensure_cursor_visible: true,
            scrollbar: false,
            scrollbar_hover: false,
            scrollbar_drag: None,
            drag_gen: 0,
            history: EditHistory::default(),
        }
    }

    /// 创建填满父容器高度的多行文本框（普通文本框行为：Enter 换行、超出高度内部滚动）。
    pub fn new_multiline_fill(cx: &mut Context<Self>, placeholder: &str) -> Self {
        let mut this = Self::new_multiline(cx, placeholder, 1);
        this.fill = true;
        this.min_rows = 1;
        // 填满高度模式默认自带右侧纵向滚动条（内容超出时显示）。
        this.scrollbar = true;
        this
    }

    /// 开启 / 关闭多行填满模式下的内置纵向滚动条。
    pub fn with_scrollbar(mut self, enabled: bool) -> Self {
        self.scrollbar = enabled;
        self
    }

    pub fn text(&self) -> String {
        self.content.to_string()
    }

    /// 设置输入框文本字号（默认 14px）；可在构造链中按场景缩小一号。
    pub fn with_font_size(mut self, size: Pixels) -> Self {
        self.font_size = size;
        self
    }

    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = if self.multiline {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text.replace(['\r', '\n'], " ")
        };
        self.content = text.into();
        let end = self.content.len();
        self.selected_range = end..end;
        self.selection_reversed = false;
        self.marked_range = None;
        self.scroll_y = px(0.);
        self.ensure_cursor_visible = true;
        // 外部装载新文本（例如打开新对象 / 切换设置页）不属于用户编辑序列。
        self.history.clear();
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reset(window, cx);
    }

    /// 更新占位文案（例如启动器设置中的提示文案变更）。
    pub fn set_placeholder(&mut self, placeholder: &str, cx: &mut Context<Self>) {
        if self.placeholder.as_ref() != placeholder {
            self.placeholder = placeholder.to_string().into();
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_and_end_offsets_follow_line_in_multiline() {
        let text = "第一行\n第二行内容\nthird";
        let second_line_start = "第一行\n".len();
        let second_line_end = second_line_start + "第二行内容".len();
        let cursor = second_line_start + "第二".len();
        assert_eq!(home_offset(text, cursor, true), second_line_start);
        assert_eq!(end_offset(text, cursor, true), second_line_end);
        // 光标恰在换行符处：Home 回到当前行首，End 停在换行符前。
        assert_eq!(home_offset(text, second_line_end, true), second_line_start);
        assert_eq!(end_offset(text, second_line_end, true), second_line_end);
        // 末行没有换行符：End 到全文末尾。
        let last_cursor = text.len() - 2;
        let last_start = text.rfind('\n').unwrap() + 1;
        assert_eq!(home_offset(text, last_cursor, true), last_start);
        assert_eq!(end_offset(text, last_cursor, true), text.len());
        // 单行输入：Home/End 覆盖整段内容。
        assert_eq!(home_offset(text, cursor, false), 0);
        assert_eq!(end_offset(text, cursor, false), text.len());
    }

    fn snap(text: &str, cursor: usize) -> EditSnapshot {
        EditSnapshot {
            text: text.to_string(),
            selection: cursor..cursor,
            selection_reversed: false,
        }
    }

    #[test]
    fn undo_history_coalesces_typing_and_restores_selection() {
        let mut h = EditHistory::default();
        let t0 = Instant::now();
        // 连续输入 "abc"：只有第一笔入撤销栈，后续合并。
        let before = snap("", 0);
        h.record(before.clone(), EditKind::Insert, 0, 1, t0);
        h.record(
            snap("a", 1),
            EditKind::Insert,
            1,
            2,
            t0 + Duration::from_millis(80),
        );
        h.record(
            snap("ab", 2),
            EditKind::Insert,
            2,
            3,
            t0 + Duration::from_millis(160),
        );
        assert_eq!(h.undo.len(), 1);
        assert_eq!(h.undo(snap("abc", 3)), Some(before.clone()));
        assert_eq!(h.redo(snap("", 0)), Some(snap("abc", 3)));
        // 重做后仍可再次撤销；连续两次撤销后历史耗尽。
        assert_eq!(h.undo(snap("abc", 3)), Some(before.clone()));
        assert_eq!(h.undo(snap("", 0)), None);
        assert_eq!(h.redo(snap("", 0)), Some(snap("abc", 3)));
    }

    #[test]
    fn undo_history_separates_distinct_edits_and_clears_redo() {
        let mut h = EditHistory::default();
        let t0 = Instant::now();
        let a = snap("hello", 5);
        h.record(a.clone(), EditKind::Insert, 5, 6, t0);
        let b = snap("hello ", 6);
        h.record(
            b.clone(),
            EditKind::Other,
            6,
            7,
            t0 + Duration::from_millis(100),
        );
        assert_eq!(h.undo.len(), 2);
        assert_eq!(h.undo(snap("hello world", 11)), Some(b));
        assert_eq!(h.undo(snap("hello ", 6)), Some(a));
        assert_eq!(h.redo.len(), 2);
        // 撤销后产生新编辑：重做栈必须清空。
        h.record(
            snap("", 0),
            EditKind::Insert,
            0,
            1,
            t0 + Duration::from_millis(200),
        );
        assert!(h.redo.is_empty());
        assert_eq!(h.undo.len(), 1);
        h.clear();
        assert_eq!(h.undo(snap("x", 1)), None);
    }

    #[test]
    fn undo_history_respects_limit_and_coalesce_window() {
        let mut h = EditHistory::default();
        let t0 = Instant::now();
        for i in 0..UNDO_LIMIT + 5 {
            h.record(
                snap(&format!("v{i}"), 2),
                EditKind::Insert,
                0,
                1,
                t0 + Duration::from_millis((i * 600) as u64),
            );
        }
        assert_eq!(h.undo.len(), UNDO_LIMIT);
        assert_eq!(h.undo.first().unwrap().text, "v5");
    }
}
