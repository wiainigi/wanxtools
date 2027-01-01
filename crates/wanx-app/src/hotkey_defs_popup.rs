//! 「显示快捷键」居中弹窗：按全局快捷键在当前操作屏幕正中显示前台软件的快捷键列表。
//!
//! - 多列纵向布局（列内自上而下、列间从左到右），列数 / 行数与窗口尺寸由
//!   `wanx_keymap::hotkey::defs_popup_layout` 按条目数量计算；
//! - 按键键帽样式与按键回显一致（主题色描边 + 圆角键帽），说明文字多行显示；
//! - 窗口不抢焦点、鼠标点击弹窗任意位置关闭，再次按快捷键也可关闭。

use crate::settings_view::SettingsView;
use gpui::{
    ClickEvent, Context, Div, Entity, FontWeight, InteractiveElement, StatefulInteractiveElement,
    Window, div, prelude::*, px, rgb,
};
use wanx_keymap::hotkey::{DEFS_POPUP_COL_W, DEFS_POPUP_ROW_H};
use wanx_ui::{Palette, RADIUS};

/// 「显示快捷键」弹窗视图。
pub(crate) struct HotkeyDefsPopupView {
    settings: Entity<SettingsView>,
    /// 标题：软件说明或 exe 名称。
    title: String,
    /// 副标题：来源提示（软件定义 / Windows 系统快捷键）。
    source: String,
    /// 条目按列分组（列内自上而下）。
    columns: Vec<Vec<(String, String)>>,
    palette: Palette,
}

impl HotkeyDefsPopupView {
    pub(crate) fn new(
        settings: Entity<SettingsView>,
        title: String,
        source: String,
        columns: Vec<Vec<(String, String)>>,
        palette: Palette,
    ) -> Self {
        Self {
            settings,
            title,
            source,
            columns,
            palette,
        }
    }

    /// 关闭弹窗：清理设置页持有的窗口句柄后移除窗口。
    fn close(&mut self, _ev: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.settings.clone();
        settings.update(cx, |sv, _cx| sv.close_defs_popup());
        window.remove_window();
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

        let mut cols_el = div().flex().items_start().gap(px(10.)).w_full();
        for column in &self.columns {
            let mut col_el = div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .w(px(DEFS_POPUP_COL_W - 24.0))
                .min_w(px(0.));
            for (keys, desc) in column {
                col_el = col_el.child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .min_h(px(DEFS_POPUP_ROW_H - 10.0))
                        .child(keycap(keys.clone(), &p))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .pt(px(2.))
                                .text_size(px(12.))
                                .line_height(px(18.))
                                .text_color(rgb(p.text_dim))
                                .child(desc.clone()),
                        ),
                );
            }
            cols_el = cols_el.child(col_el);
        }

        div()
            .id("hotkey-defs-popup")
            .size_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(p.border_hi))
            .bg(rgb(p.panel))
            .p(px(16.))
            .cursor_pointer()
            .on_click(cx.listener(Self::close))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(8.))
                    .h(px(DEFS_POPUP_ROW_H - 4.0))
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
            .child(cols_el)
    }
}

impl gpui::Render for HotkeyDefsPopupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render(window, cx)
    }
}
