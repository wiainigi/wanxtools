//! 「显示快捷键」居中弹窗：按全局快捷键在当前操作屏幕正中显示前台软件的快捷键列表。
//!
//! - 多列纵向布局（列内自上而下、列间从左到右），列数 / 行数与窗口尺寸由
//!   `wanx_keymap::hotkey::defs_popup_layout` 按条目数量计算（最大宽 70%、
//!   最大高 80%）；布局以「不出现滚动条」为目的，常规尺寸放不下时先收窄
//!   单元格，仅条目超过最大窗口容量时内容区才纵向滚动（滚轮 / 拖拽滑块 /
//!   点击轨道均可滚动），窗口整体内边距始终完整；
//! - 按键键帽样式与按键回显一致（主题色描边 + 圆角键帽），说明文字多行显示；
//! - 窗口不抢焦点、鼠标点击弹窗任意位置关闭，再次按快捷键也可关闭；
//! - 窗口整体透明度 250ms 淡入 / 250ms 淡出（缓出三次），淡出结束后移除窗口。

use crate::settings_view::SettingsView;
use gpui::{
    Bounds, ClickEvent, Context, Corners, DispatchPhase, Div, Entity, FontWeight,
    InteractiveElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollHandle,
    StatefulInteractiveElement, Window, canvas, div, fill, point, prelude::*, px, rgb, size,
};
use std::cell::Cell;
use std::rc::Rc;
use wanx_keymap::hotkey::{
    DEFS_POPUP_COL_GAP, DEFS_POPUP_HEADER_H, DEFS_POPUP_PAD_BOTTOM, DEFS_POPUP_PAD_TOP,
    DEFS_POPUP_PAD_X, DEFS_POPUP_ROW_GAP, DEFS_POPUP_SCROLLBAR_W,
};
use wanx_ui::{Palette, RADIUS};

/// 滑块最小高度（逻辑像素）与宽度：细条样式，颜色随拖拽态加深。
const THUMB_MIN_H: f32 = 24.0;
const THUMB_W: f32 = 4.0;

/// 弹窗淡入 / 淡出时长（毫秒）。
pub const DEFS_POPUP_FADE_MS: u64 = 250;
/// 淡入淡出动画帧间隔（毫秒，约 60fps）。
pub const DEFS_POPUP_FADE_TICK_MS: u64 = 16;

/// 弹窗淡入淡出缓动曲线（缓出三次）：进度 0..1 映射为透明度系数 0..1，
/// 起步快、收尾稳。
pub(crate) fn defs_popup_fade_curve(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t) * (1.0 - t) * (1.0 - t)
}

/// 颜色线性插值（0xRRGGBB）：t=0 取 a，t=1 取 b。
fn mix_rgb(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |shift: u32| {
        let ca = ((a >> shift) & 0xFF) as f32;
        let cb = ((b >> shift) & 0xFF) as f32;
        ((ca + (cb - ca) * t).round() as u32).clamp(0, 255) << shift
    };
    ch(16) | ch(8) | ch(0)
}

/// 依据滚动句柄当前视口高度与偏移计算滚动条几何：
/// 返回 (滑块高度, 滑块顶部偏移, 最大滚动距离)；内容未超出视口时返回 None。
fn popup_scrollbar_geometry(
    scroll: &ScrollHandle,
    viewport_h: f32,
) -> Option<(f32, f32, f32)> {
    let max_scroll = f32::from(scroll.max_offset().y);
    if viewport_h <= 1.0 || max_scroll <= 0.5 {
        return None;
    }
    let scrolled = (-f32::from(scroll.offset().y)).clamp(0.0, max_scroll);
    let content_h = viewport_h + max_scroll;
    let thumb_h = (viewport_h * viewport_h / content_h).clamp(THUMB_MIN_H, viewport_h);
    let travel = (viewport_h - thumb_h).max(0.0);
    let ratio = (scrolled / max_scroll).clamp(0.0, 1.0);
    Some((thumb_h, travel * ratio, max_scroll))
}

/// 滚动条滑块拖拽中的会话状态。
#[derive(Clone, Copy)]
struct ScrollDrag {
    /// 按下时的鼠标 y（窗口坐标）。
    start_y: f32,
    /// 按下时的滚动偏移（0..max_scroll）。
    start_scroll: f32,
    /// 滑块可移动行程。
    travel: f32,
    /// 最大滚动距离。
    max_scroll: f32,
}

/// 「显示快捷键」弹窗视图。
pub(crate) struct HotkeyDefsPopupView {
    settings: Entity<SettingsView>,
    /// 标题：软件说明或 exe 名称。
    title: String,
    /// 副标题：来源提示（软件定义 / Windows 系统快捷键）。
    source: String,
    /// 条目按列分组（列内自上而下）。
    columns: Vec<Vec<(String, String)>>,
    /// 拉伸后的单元格尺寸（逻辑像素）：按布局函数计算的结果铺排。
    cell_w: f32,
    cell_h: f32,
    /// 条目是否超出最大窗口容量：仅此时启用纵向滚动并显示滚动条；
    /// 条目装得下时不启用滚动容器，避免亚像素误差误触发滚动条。
    scrollable: bool,
    palette: Palette,
    /// 条目内容区的纵向滚动句柄（超高时滚动条出现）。
    scroll: ScrollHandle,
    /// 滚动条槽在窗口中的实时边界（canvas 布局期回写，供按下定位）。
    scrollbar_bounds: Rc<Cell<Bounds<gpui::Pixels>>>,
    /// 滑块拖拽会话；None 表示未拖拽。
    scroll_drag: Option<ScrollDrag>,
}

impl HotkeyDefsPopupView {
    pub(crate) fn new(
        settings: Entity<SettingsView>,
        title: String,
        source: String,
        columns: Vec<Vec<(String, String)>>,
        cell_w: f32,
        cell_h: f32,
        scrollable: bool,
        palette: Palette,
    ) -> Self {
        Self {
            settings,
            title,
            source,
            columns,
            cell_w,
            cell_h,
            scrollable,
            palette,
            scroll: ScrollHandle::new(),
            scrollbar_bounds: Rc::new(Cell::new(Bounds::default())),
            scroll_drag: None,
        }
    }

    /// 关闭弹窗：走统一淡出流程（解除登记，250ms 淡出结束后移除窗口）。
    fn close(&mut self, _ev: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.settings.clone();
        settings.update(cx, |sv, cx| sv.dismiss_defs_popup(cx));
    }

    /// 滚动条槽按下：点击轨道空白处先跳转，随后进入拖拽。
    fn on_scrollbar_down(
        &mut self,
        ev: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bounds = self.scrollbar_bounds.get();
        let viewport_h = f32::from(bounds.size.height);
        let Some((thumb_h, thumb_top, max_scroll)) =
            popup_scrollbar_geometry(&self.scroll, viewport_h)
        else {
            return;
        };
        cx.stop_propagation();
        let local_y = f32::from(ev.position.y) - f32::from(bounds.origin.y);
        let travel = (viewport_h - thumb_h).max(0.0);
        // 点击滑块以外的轨道：先将滑块中心移至点击处。
        if local_y < thumb_top || local_y > thumb_top + thumb_h {
            let target = (local_y - thumb_h * 0.5).clamp(0.0, travel);
            let ratio = if travel > 0.0 { target / travel } else { 0.0 };
            let offset = self.scroll.offset();
            self.scroll.set_offset(point(offset.x, px(-(ratio * max_scroll))));
        }
        let start_scroll = (-f32::from(self.scroll.offset().y)).clamp(0.0, max_scroll);
        self.scroll_drag = Some(ScrollDrag {
            start_y: f32::from(ev.position.y),
            start_scroll,
            travel,
            max_scroll,
        });
        cx.notify();
    }

    /// 滚动条拖拽中：按鼠标位移换算滚动偏移。
    fn on_scrollbar_move(
        &mut self,
        ev: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(d) = self.scroll_drag else {
            return;
        };
        let bounds = self.scrollbar_bounds.get();
        let local_y = f32::from(ev.position.y) - f32::from(bounds.origin.y);
        let delta = local_y - d.start_y;
        let step = if d.travel > 0.0 {
            delta / d.travel * d.max_scroll
        } else {
            0.0
        };
        let new_scroll = (d.start_scroll + step).clamp(0.0, d.max_scroll);
        let offset = self.scroll.offset();
        self.scroll.set_offset(point(offset.x, px(-new_scroll)));
        cx.notify();
    }

    /// 滚动条松开：结束拖拽会话。
    fn on_scrollbar_up(
        &mut self,
        _ev: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.scroll_drag.take().is_some() {
            cx.notify();
        }
    }

    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let total: usize = self.columns.iter().map(|c| c.len()).sum();

        // 键帽：与按键回显一致的样式（主题色描边 + 圆角 + 半粗文本）。
        let keycap = |label: String, p: &Palette| -> Div {
            div()
                .flex()
                .items_center()
                .justify_center()
                .px(px(10.))
                .h(px(24.))
                .rounded(px(RADIUS))
                .bg(rgb(p.panel_2))
                .border_1()
                .border_color(rgb(p.accent))
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.text))
                .child(label)
        };

        let mut cols_el = div().flex().items_start().gap(px(DEFS_POPUP_COL_GAP)).w_full();
        // 描述文字可用行数：按单元格高度推导（行高 18px + 顶部 2px），
        // 保证「行内容实际高度 ≤ cell_h」——否则换行的行会撑高整列，
        // 内容溢出窗口底部、盖掉 20px 底部内边距。
        let desc_lines = (((self.cell_h - 2.0) / 18.0).floor().max(1.0)) as usize;
        for column in &self.columns {
            let mut col_el = div()
                .flex()
                .flex_col()
                .gap(px(DEFS_POPUP_ROW_GAP))
                .w(px(self.cell_w))
                .min_w(px(0.));
            for (keys, desc) in column {
                col_el = col_el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        // 行高锁死为 cell_h（而非 min_h）：配合描述文字行数
                        // 限制，行内容恰好铺满、底部内边距始终可见。
                        .h(px(self.cell_h))
                        .overflow_hidden()
                        .child(keycap(keys.clone(), &p))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .pt(px(2.))
                                .text_size(px(12.))
                                .line_height(px(18.))
                                .line_clamp(desc_lines)
                                .text_color(rgb(p.text_dim))
                                .child(desc.clone()),
                        ),
                );
            }
            cols_el = cols_el.child(col_el);
        }

        // 条目容器：仅当条目超出最大窗口容量时启用纵向滚动（超高超宽才出
        // 滚动条）；装得下时直接裁剪，不产生任何滚动偏移。滚动条槽固定在
        // 内容区右侧、不随内容滚动（窗口内边距始终完整）；按下槽时阻止冒泡，
        // 避免触发根节点「点击任意处关闭」。
        let scroll_el = if self.scrollable {
            div()
                .id("defs-popup-scroll")
                .flex_1()
                .min_w(px(0.))
                .min_h(px(0.))
                .w_full()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child(cols_el)
        } else {
            div()
                .id("defs-popup-scroll")
                .flex_1()
                .min_w(px(0.))
                .min_h(px(0.))
                .w_full()
                .overflow_hidden()
                .child(cols_el)
        };

        let scroll = self.scroll.clone();
        let bounds_cell = self.scrollbar_bounds.clone();
        let view = cx.entity();
        let dragging = self.scroll_drag.is_some();
        let gutter = div()
            .flex_none()
            .w(px(DEFS_POPUP_SCROLLBAR_W))
            .h_full()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_scrollbar_down))
            .child(
                canvas(
                    move |b, _w, _cx| {
                        bounds_cell.set(b);
                    },
                    move |b, _state: (), window, _cx| {
                        // 拖拽中的鼠标移动 / 松开事件（冒泡期分发到视图）。
                        window.on_mouse_event({
                            let view = view.clone();
                            move |ev: &MouseMoveEvent, phase, _w, cx| {
                                if phase != DispatchPhase::Bubble {
                                    return;
                                }
                                let _ = view.update(cx, |this, cx| this.on_scrollbar_move(ev, _w, cx));
                            }
                        });
                        window.on_mouse_event({
                            let view = view.clone();
                            move |ev: &MouseUpEvent, phase, _w, cx| {
                                if phase != DispatchPhase::Bubble {
                                    return;
                                }
                                let _ = view.update(cx, |this, cx| this.on_scrollbar_up(ev, _w, cx));
                            }
                        });
                        let Some((thumb_h, thumb_top, _max)) =
                            popup_scrollbar_geometry(&scroll, f32::from(b.size.height))
                        else {
                            return;
                        };
                        let thumb_color = if dragging {
                            p.accent
                        } else {
                            mix_rgb(p.panel_2, p.text_dim, 0.55)
                        };
                        let rect = Bounds::new(
                            point(
                                b.origin.x + (b.size.width - px(THUMB_W)) * 0.5,
                                b.origin.y + px(thumb_top),
                            ),
                            size(px(THUMB_W), px(thumb_h)),
                        );
                        window.paint_quad(
                            fill(rect, rgb(thumb_color))
                                .corner_radii(Corners::all(px(THUMB_W * 0.5))),
                        );
                    },
                )
                .w_full()
                .h_full(),
            );

        div()
            .id("hotkey-defs-popup")
            .size_full()
            .flex()
            .flex_col()
            .gap(px(DEFS_POPUP_ROW_GAP))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(p.border_hi))
            .bg(rgb(p.panel))
            .px(px(DEFS_POPUP_PAD_X))
            .pt(px(DEFS_POPUP_PAD_TOP))
            .pb(px(DEFS_POPUP_PAD_BOTTOM))
            .cursor_pointer()
            .on_click(cx.listener(Self::close))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(8.))
                    .h(px(DEFS_POPUP_HEADER_H))
                    .flex_none()
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text))
                            .child(self.title.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(p.faint))
                            .child(format!("{} · {} 条 · 点击关闭", self.source, total)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .child(scroll_el)
                    .child(gutter),
            )
    }
}

impl gpui::Render for HotkeyDefsPopupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render(window, cx)
    }
}
