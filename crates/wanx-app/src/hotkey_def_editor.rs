//! 快捷键定义编辑二级窗体：依附主程序的弹出窗口，按软件维护快捷键作用列表。
//!
//! - 窗口顶部可编辑 exe 名称与说明（`windows` 卡片的 exe 名称固定不可改）；
//! - 快捷键列表支持增加、删除、修改（快捷键输入框 + 作用输入框）；
//! - 任何修改实时写回 `SettingsView::apply_hotkey_def`，由其统一持久化并同步到按键回显。

use crate::settings_view::SettingsView;
use gpui::{
    ClickEvent, Context, Div, Entity, Focusable, FontWeight, InteractiveElement, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement, Subscription, Window, WindowControlArea,
    div, prelude::*, px, rgb,
};
use wanx_keymap::hotkey::{AppHotkeyDef, HotkeyEntry, WINDOWS_HOTKEYS};
use wanx_ui::{Palette, RADIUS, TextInput};

/// 编辑窗默认尺寸。
pub(crate) const EDITOR_WIDTH: f32 = 600.0;
pub(crate) const EDITOR_HEIGHT: f32 = 640.0;

/// 一条快捷键定义的输入行。
struct DefRow {
    id: u64,
    keys: Entity<TextInput>,
    desc: Entity<TextInput>,
    _keys_sub: Option<Subscription>,
    _desc_sub: Option<Subscription>,
}

/// 快捷键定义编辑窗视图。
pub(crate) struct HotkeyDefEditorView {
    settings: Entity<SettingsView>,
    /// 编辑目标的原始软件标识（写回时按它定位替换，允许 exe 名称被改成新值）。
    orig_app: String,
    /// 是否为 `windows` 系统快捷键卡片（只读展示，不允许编辑）。
    is_windows: bool,
    /// windows 卡片的只读条目（用户覆盖定义优先，回退内置系统快捷键表）。
    ro_entries: Vec<(String, String)>,
    app_input: Entity<TextInput>,
    name_input: Entity<TextInput>,
    rows: Vec<DefRow>,
    next_row_id: u64,
    scroll: ScrollHandle,
    palette: Palette,
}

impl HotkeyDefEditorView {
    pub(crate) fn new(
        settings: Entity<SettingsView>,
        app: String,
        palette: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            settings,
            orig_app: String::new(),
            is_windows: false,
            ro_entries: Vec::new(),
            app_input: cx.new(|cx| TextInput::new(cx, "如 chrome.exe")),
            name_input: cx.new(|cx| TextInput::new(cx, "软件显示名（可选）")),
            rows: Vec::new(),
            next_row_id: 1,
            scroll: ScrollHandle::new(),
            palette,
        };
        view.load_app(app, window, cx);
        view
    }

    /// 载入指定软件的定义（首次打开与切换编辑目标时调用）。
    pub(crate) fn load_app(&mut self, app: String, window: &mut Window, cx: &mut Context<Self>) {
        let is_windows = app == "windows";
        let def = self
            .settings
            .read(cx)
            .hotkey_def_for(&app)
            .unwrap_or(AppHotkeyDef {
                app: app.clone(),
                name: String::new(),
                entries: Vec::new(),
            });
        self.orig_app = app;
        self.is_windows = is_windows;

        // windows 卡片：只读展示（用户覆盖定义优先，回退内置系统快捷键表），不允许编辑。
        if is_windows {
            self.ro_entries = {
                let defs: Vec<wanx_keymap::hotkey::AppHotkeyDef> = self
                    .settings
                    .read(cx)
                    .hotkey_def_for("windows")
                    .into_iter()
                    .collect();
                wanx_keymap::hotkey::display_entries(&defs, "windows")
            };
            self.rows.clear();
            self.scroll = ScrollHandle::new();
            cx.notify();
            return;
        }
        self.ro_entries.clear();

        // exe 名称与说明。
        self.app_input = cx.new(|cx| TextInput::new(cx, "如 chrome.exe"));
        self.app_input.update(cx, |inp, cx| {
            inp.set_text(&def.app, window, cx);
        });
        self.name_input = cx.new(|cx| TextInput::new(cx, "软件显示名（可选）"));
        self.name_input.update(cx, |inp, cx| {
            inp.set_text(&def.name, window, cx);
        });

        // 条目列表：用户定义优先；`windows` 无用户定义时预置内置系统快捷键表。
        let entries: Vec<HotkeyEntry> = if def.entries.is_empty() && is_windows {
            WINDOWS_HOTKEYS
                .iter()
                .map(|(keys, desc)| HotkeyEntry {
                    keys: keys.iter().map(|s| s.to_string()).collect(),
                    desc: desc.to_string(),
                })
                .collect()
        } else {
            def.entries.clone()
        };

        // 重建订阅。
        self.rows.clear();
        self.next_row_id = 1;
        for e in &entries {
            let row = self.make_row(&e.keys.join("+"), &e.desc, window, cx);
            self.rows.push(row);
        }
        if self.rows.is_empty() {
            let row = self.make_row("", "", window, cx);
            self.rows.push(row);
        }
        self.scroll = ScrollHandle::new();
        cx.notify();
    }

    /// 创建一条输入行（快捷键 + 作用），并订阅其实时写回。
    fn make_row(
        &mut self,
        keys: &str,
        desc: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DefRow {
        let id = self.next_row_id;
        self.next_row_id += 1;
        let keys_input = cx.new(|cx| TextInput::new(cx, "如 ctrl+shift+k").with_font_size(px(11.)));
        keys_input.update(cx, |inp, cx| inp.set_text(keys, window, cx));
        let desc_input =
            cx.new(|cx| TextInput::new(cx, "快捷键作用（必填）").with_font_size(px(11.)));
        desc_input.update(cx, |inp, cx| inp.set_text(desc, window, cx));

        let keys_sub = cx.observe(&keys_input, move |this, _inp, cx| {
            this.apply(cx);
        });
        let desc_sub = cx.observe(&desc_input, move |this, _inp, cx| {
            this.apply(cx);
        });
        DefRow {
            id,
            keys: keys_input,
            desc: desc_input,
            _keys_sub: Some(keys_sub),
            _desc_sub: Some(desc_sub),
        }
    }

    /// 从当前输入控件组装定义并写回设置（由设置页统一持久化与同步）。
    fn apply(&mut self, cx: &mut Context<Self>) {
        let def = self.build_def(cx);
        let orig = self.orig_app.clone();
        let settings = self.settings.clone();
        settings.update(cx, |sv, cx| sv.apply_hotkey_def(&orig, def, cx));
    }

    fn build_def(&self, cx: &Context<Self>) -> AppHotkeyDef {
        let app = if self.is_windows {
            "windows".to_string()
        } else {
            self.app_input.read(cx).text()
        };
        let name = self.name_input.read(cx).text();
        let mut entries: Vec<HotkeyEntry> = Vec::new();
        for row in &self.rows {
            let keys = parse_keys_raw(&row.keys.read(cx).text());
            let desc = row.desc.read(cx).text();
            entries.push(HotkeyEntry { keys, desc });
        }
        AppHotkeyDef { app, name, entries }
    }

    /// 追加一条空快捷键定义并聚焦其快捷键输入框。
    fn add_row(&mut self, _ev: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.make_row("", "", window, cx);
        let focus = row.keys.focus_handle(cx);
        self.rows.push(row);
        window.focus(&focus, cx);
        self.apply(cx);
    }

    /// 删除指定输入行。
    fn remove_row(&mut self, id: u64, _window: &mut Window, cx: &mut Context<Self>) {
        self.rows.retain(|r| r.id != id);
        self.apply(cx);
    }

    /// 关闭编辑窗：清理设置页持有的窗口句柄后移除窗口。
    fn close(&mut self, _ev: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.settings.clone();
        settings.update(cx, |sv, _cx| sv.close_hotkey_editor());
        window.remove_window();
    }

    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let app_label = if self.is_windows {
            "windows（系统快捷键）".to_string()
        } else {
            self.app_input.read(cx).text()
        };
        let title = if self.is_windows {
            "Windows 系统快捷键".to_string()
        } else if let Some(def) = self.settings.read(cx).hotkey_def_for(&self.orig_app) {
            if def.name.is_empty() {
                self.orig_app.clone()
            } else {
                def.name.clone()
            }
        } else {
            self.orig_app.clone()
        };

        // ── windows 卡片：只读展示，不允许编辑 ──
        if self.is_windows {
            let mut ro_rows = div().flex().flex_col().gap(px(6.)).w_full();
            for (keys, desc) in &self.ro_entries {
                ro_rows = ro_rows.child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .w_full()
                        .child(
                            div()
                                .flex_none()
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
                                .child(keys.clone()),
                        )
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
            return div()
                .size_full()
                .flex()
                .flex_col()
                .rounded(px(RADIUS))
                .border_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.bg))
                .overflow_hidden()
                .child(
                    div()
                        .h(px(38.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(12.))
                        .bg(rgb(p.titlebar))
                        .border_b_1()
                        .border_color(rgb(p.border))
                        .child(
                            div()
                                .window_control_area(WindowControlArea::Drag)
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(p.text))
                                        .child("Windows 系统快捷键"),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(rgb(p.faint))
                                        .child("快捷键定义 · 只读"),
                                ),
                        )
                        .child(
                            div()
                                .id("hotkey-def-editor-close")
                                .window_control_area(WindowControlArea::Close)
                                .w(px(30.))
                                .h(px(24.))
                                .flex_none()
                                .rounded(px(RADIUS))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(12.))
                                .text_color(rgb(p.muted))
                                .cursor_pointer()
                                .hover(move |s| s.bg(rgb(p.close_hover)).text_color(rgb(0xffffff)))
                                .on_click(cx.listener(Self::close))
                                .child("✕"),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .p(px(12.))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(p.muted))
                                .child(format!(
                                    "系统快捷键列表（{} 条，只读，不可编辑）",
                                    self.ro_entries.len()
                                )),
                        )
                        .child(
                            div()
                                .id("hotkey-def-editor-list")
                                .flex_1()
                                .min_h(px(0.))
                                .overflow_y_scroll()
                                .track_scroll(&self.scroll)
                                .child(ro_rows),
                        )
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(rgb(p.faint))
                                .child("Windows 默认快捷键为内置只读列表，不允许编辑；如需覆盖，请通过导入 JSON 定义文件（app 填 windows）实现。"),
                        ),
                );
        }

        // ── 顶部：exe 名称与说明 ──
        let app_field = if self.is_windows {
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(p.muted))
                        .child("exe 名称（固定）"),
                )
                .child(
                    div()
                        .w_full()
                        .rounded(px(RADIUS))
                        .bg(rgb(p.panel_3))
                        .border_1()
                        .border_color(rgb(p.border))
                        .px(px(8.))
                        .py(px(4.))
                        .text_size(px(12.))
                        .text_color(rgb(p.muted))
                        .child(app_label),
                )
        } else {
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(p.muted))
                        .child("exe 名称"),
                )
                .child(input_shell(self.app_input.clone(), &p))
        };
        let name_field = div()
            .flex_1()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(p.muted))
                    .child("说明"),
            )
            .child(input_shell(self.name_input.clone(), &p));

        // ── 快捷键列表 ──
        let entry_count = self.rows.len();
        let mut rows_el = div().flex().flex_col().gap(px(6.)).w_full();
        for row in &self.rows {
            let row_id = row.id;
            rows_el = rows_el.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .w_full()
                    .child(
                        div()
                            .w(px(170.))
                            .flex_none()
                            .child(input_shell(row.keys.clone(), &p)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(input_shell(row.desc.clone(), &p)),
                    )
                    .child(delete_button(
                        row_id,
                        &p,
                        cx,
                        move |this, id, window, cx| {
                            this.remove_row(id, window, cx);
                        },
                    )),
            );
        }

        let add_btn = div()
            .id("hotkey-def-editor-add")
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
            .on_click(cx.listener(Self::add_row))
            .child("＋ 添加快捷键");

        div()
            .size_full()
            .flex()
            .flex_col()
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.bg))
            .overflow_hidden()
            .child(
                // 标题栏：拖动区 + 关闭按钮。
                div()
                    .h(px(38.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .bg(rgb(p.titlebar))
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .child(
                        div()
                            .window_control_area(WindowControlArea::Drag)
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .overflow_hidden()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.text))
                                    .text_ellipsis()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(p.faint))
                                    .child("快捷键定义"),
                            ),
                    )
                    .child(
                        div()
                            .id("hotkey-def-editor-close")
                            .window_control_area(WindowControlArea::Close)
                            .w(px(30.))
                            .h(px(24.))
                            .flex_none()
                            .rounded(px(RADIUS))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.))
                            .text_color(rgb(p.muted))
                            .cursor_pointer()
                            .hover(move |s| {
                                s.bg(rgb(p.close_hover)).text_color(rgb(0xffffff))
                            })
                            .on_click(cx.listener(Self::close))
                            .child("✕"),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .p(px(12.))
                    .child(
                        div().flex().gap(px(10.)).child(app_field).child(name_field),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(p.muted))
                                    .child(format!("快捷键列表（{} 条）", entry_count)),
                            )
                            .child(add_btn),
                    )
                    .child(
                        div()
                            .id("hotkey-def-editor-list")
                            .flex_1()
                            .min_h(px(0.))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .child(rows_el),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(rgb(p.faint))
                            .child("快捷键用 + 连接修饰键与主键（如 ctrl+shift+k）；作用为空或按键无效的条目不会被保存。修改实时生效并同步到按键回显。"),
                    ),
            )
    }
}

impl gpui::Render for HotkeyDefEditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render(window, cx)
    }
}

/// 输入框外壳：与设置页输入样式一致。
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

/// 行内删除按钮（－）。
fn delete_button(
    id: u64,
    p: &Palette,
    cx: &mut Context<HotkeyDefEditorView>,
    handler: impl Fn(&mut HotkeyDefEditorView, u64, &mut Window, &mut Context<HotkeyDefEditorView>)
    + 'static,
) -> Stateful<Div> {
    div()
        .id(SharedString::from(format!("hotkey-def-row-del-{id}")))
        .w(px(24.))
        .h(px(24.))
        .flex_none()
        .rounded(px(RADIUS))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.))
        .text_color(rgb(p.muted))
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(p.close_hover)).text_color(rgb(0xffffff)))
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            handler(this, id, window, cx);
        }))
        .child("－")
}

/// 解析快捷键输入：按 + / 空格 / 逗号分隔，逐个规范化并去重。
fn parse_keys_raw(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in raw.split(['+', ' ', '\t', ',', '，']) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let name = wanx_keymap::normalize_key(part).unwrap_or_else(|| part.to_lowercase());
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out
}
