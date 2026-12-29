//! 覆盖层绘制：选区 / 放大镜 / 尺寸标签 / 标注编辑 / 工具栏 / 长截图预览 / 弹窗。

use super::{
    Dialog, Edit, Mode, NumEdit, NumField, Session, TOOLBAR_ACTIONS, TbAction, ToolbarLayout,
    toolbar_indices, toolbar_label,
};
use crate::annot::{AnnoKind, Tool, draw_icon, draw_style_sample};
use crate::gdi::{
    Dib, Rect, blend_rect, blit_between, blit_dib, draw_line, fill_rect, measure_text, now_ms, rgb,
    round_rect, stretch_dib, stroke_rect, text_at, text_block, text_in_rect,
};
use crate::settings::{DrawStyle, LineStyle, PRESET_COLORS, Quality};
use crate::theme::ShotPalette;
use windows_sys::Win32::Graphics::Gdi::HDC;

// ───────────────────────────── 配色 ─────────────────────────────

const COL_PANEL: u32 = 0xFF16_1C28;
const COL_BORDER: u32 = 0xFF2F_3C54;
const COL_TEXT: u32 = 0xFFE8_EBF2;
const COL_TEXT_DIM: u32 = 0xFF8E_9BB3;
const COL_CHIP: u32 = 0xFF22_2B3C;
const COL_CHIP_BORDER: u32 = 0xFF3A_4863;
const COL_CHIP_HOVER: u32 = 0xFF2C_374D;
const COL_DARK: u32 = 0xFF0B_0E14;

fn opaque(c: u32) -> u32 {
    0xFF00_0000 | (c & 0x00FF_FFFF)
}

fn hovered(r: Rect, cursor: (i32, i32)) -> bool {
    r.contains(cursor.0, cursor.1)
}

// ───────────────────────────── 放大镜几何 ─────────────────────────────

const MAG_SRC_W: i32 = 21;
const MAG_SRC_H: i32 = 13;
const MAG_ZOOM: i32 = 8;
const MAG_VW: i32 = MAG_SRC_W * MAG_ZOOM; // 168
const MAG_VH: i32 = MAG_SRC_H * MAG_ZOOM; // 104
const MAG_PAD: i32 = 8;
const MAG_W: i32 = MAG_VW + MAG_PAD * 2; // 184
const MAG_H: i32 = MAG_PAD + MAG_VH + 8 + 24 + 6 + 16 + MAG_PAD; // 174

// ───────────────────────────── 绘制设置栏 ─────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DrawHit {
    WidthDec,
    WidthInc,
    WidthInput,
    OpacityDec,
    OpacityInc,
    OpacityInput,
    Style(LineStyle),
    Color(u32),
    Custom,
}

#[derive(Clone)]
pub(crate) struct DrawBarLayout {
    pub bar: Rect,
    pub valid: bool,
    pub show_styles: bool,
    pub show_opacity: bool,
    pub show_colors: bool,
    pub width_dec: Rect,
    pub width_input: Rect,
    pub width_inc: Rect,
    pub styles: [(LineStyle, Rect); 5],
    pub opacity_dec: Rect,
    pub opacity_input: Rect,
    pub opacity_inc: Rect,
    pub colors: [(u32, Rect); 7],
    pub custom: Rect,
}

impl Default for DrawBarLayout {
    fn default() -> Self {
        Self {
            bar: Rect::default(),
            valid: false,
            show_styles: false,
            show_opacity: true,
            show_colors: true,
            width_dec: Rect::default(),
            width_input: Rect::default(),
            width_inc: Rect::default(),
            styles: [(LineStyle::Solid, Rect::default()); 5],
            opacity_dec: Rect::default(),
            opacity_input: Rect::default(),
            opacity_inc: Rect::default(),
            colors: [(0, Rect::default()); 7],
            custom: Rect::default(),
        }
    }
}

pub(crate) fn draw_hit(dl: &DrawBarLayout, x: i32, y: i32) -> Option<DrawHit> {
    if !dl.valid || !dl.bar.contains(x, y) {
        return None;
    }
    if dl.width_dec.contains(x, y) {
        return Some(DrawHit::WidthDec);
    }
    if dl.width_input.contains(x, y) {
        return Some(DrawHit::WidthInput);
    }
    if dl.width_inc.contains(x, y) {
        return Some(DrawHit::WidthInc);
    }
    if dl.show_styles {
        for (st, r) in dl.styles.iter() {
            if r.contains(x, y) {
                return Some(DrawHit::Style(*st));
            }
        }
    }
    if dl.show_opacity {
        if dl.opacity_dec.contains(x, y) {
            return Some(DrawHit::OpacityDec);
        }
        if dl.opacity_input.contains(x, y) {
            return Some(DrawHit::OpacityInput);
        }
        if dl.opacity_inc.contains(x, y) {
            return Some(DrawHit::OpacityInc);
        }
    }
    if dl.show_colors {
        for (c, r) in dl.colors.iter() {
            if r.contains(x, y) {
                return Some(DrawHit::Color(*c));
            }
        }
        if dl.custom.contains(x, y) {
            return Some(DrawHit::Custom);
        }
    }
    None
}

/// 二级绘制设置栏高度。
pub(crate) const DRAW_BAR_H: i32 = 42;
/// 一级工具栏与二级设置栏之间的垂直间隔。
pub(crate) const DRAW_BAR_GAP: i32 = 8;
/// 二级设置栏底部投影占用的高度（避免投影被工具栏窗口裁切）。
pub(crate) const DRAW_BAR_SHADOW: i32 = 4;
/// 展开二级设置栏后工具栏窗口相对一级工具栏增加的高度（间隔 + 设置栏 + 投影）。
pub(crate) const DRAW_BAR_EXTRA_H: i32 = DRAW_BAR_GAP + DRAW_BAR_H + DRAW_BAR_SHADOW;
const DRAW_BAR_PAD: i32 = 10;

/// 二级设置栏内容自然宽度（不含左右内边距）：粗细 / 线条样式 / 透明度 / 7 个预设色 / 自定义色。
fn draw_bar_content_width(show_styles: bool, show_opacity: bool, show_colors: bool) -> i32 {
    let mut cur = 0;
    cur += 28; // “粗细”标签
    cur += 24 + 2;
    cur += 42 + 2;
    cur += 24 + 8;
    if show_styles {
        cur += 5 * 32 - 2 + 20;
    } else {
        cur += 12;
    }
    if show_opacity {
        cur += 28; // “透明”标签
        cur += 24 + 2;
        cur += 42 + 2;
        cur += 24 + 20;
    }
    if show_colors {
        cur += 7 * 26; // 预设颜色
        cur += 24; // 自定义颜色
    }
    cur
}

/// 完整显示二级设置栏（含全部颜色设置项）所需的工具栏窗口宽度。
pub(crate) fn draw_bar_window_width(show_styles: bool) -> i32 {
    draw_bar_window_width_opts(show_styles, true, true)
}

/// 按实际显示的设置项计算二级设置栏所需窗口宽度。
pub(crate) fn draw_bar_window_width_opts(
    show_styles: bool,
    show_opacity: bool,
    show_colors: bool,
) -> i32 {
    draw_bar_content_width(show_styles, show_opacity, show_colors) + DRAW_BAR_PAD * 2
}

fn draw_bar_layout(
    area: Rect,
    sel: Rect,
    tb: &ToolbarLayout,
    active: bool,
    show_styles: bool,
) -> DrawBarLayout {
    let dl = draw_bar_layout_at_opts(
        area,
        tb,
        active,
        show_styles,
        true,
        true,
        tb.bar.bottom() <= sel.y + 6,
    );
    dl
}

/// 供贴图工具栏 / 标注工具栏复用的绘制设置栏布局（坐标相对各自窗口）。
pub(crate) fn draw_bar_layout_at(
    area: Rect,
    tb: &ToolbarLayout,
    active: bool,
    show_styles: bool,
    prefer_above: bool,
) -> DrawBarLayout {
    draw_bar_layout_at_opts(area, tb, active, show_styles, true, true, prefer_above)
}

/// 可选显示透明度 / 颜色设置项的二级设置栏布局（如标注橡皮擦仅保留擦除粗细）。
pub(crate) fn draw_bar_layout_at_opts(
    area: Rect,
    tb: &ToolbarLayout,
    active: bool,
    show_styles: bool,
    show_opacity: bool,
    show_colors: bool,
    prefer_above: bool,
) -> DrawBarLayout {
    if !active || !tb.valid || area.w < 220 || area.h < 96 {
        return DrawBarLayout::default();
    }
    const H: i32 = DRAW_BAR_H;
    const PAD: i32 = DRAW_BAR_PAD;
    // 先在局部坐标排布（0 为内容起点），按实际显示的设置项排布
    let mut cur = 0;
    cur += 28; // “粗细”标签
    let width_dec_x = cur;
    cur += 24 + 2;
    let width_input_x = cur;
    cur += 42 + 2;
    let width_inc_x = cur;
    cur += 24 + 8;
    let mut style_x = [0i32; 5];
    if show_styles {
        for (i, sx) in style_x.iter_mut().enumerate() {
            *sx = cur + i as i32 * 32;
        }
        cur += 5 * 32 - 2 + 20;
    } else {
        cur += 12;
    }
    let mut opacity_dec_x = 0;
    let mut opacity_input_x = 0;
    let mut opacity_inc_x = 0;
    if show_opacity {
        cur += 28; // “透明”标签
        opacity_dec_x = cur;
        cur += 24 + 2;
        opacity_input_x = cur;
        cur += 42 + 2;
        opacity_inc_x = cur;
        cur += 24 + 20;
    }
    let mut colors_x = 0;
    let mut custom_x = 0;
    if show_colors {
        colors_x = cur;
        cur += 7 * 26;
        custom_x = cur;
        cur += 24;
    }

    // 宽度按内容自然宽度显示全部设置项（仅当所在区域确实过窄时才收缩）。
    let natural = cur + PAD * 2;
    let max_bw = area.w.max(1);
    let bw = natural.min(max_bw).max(120.min(max_bw));
    // 二级设置栏与一级工具栏左对齐（不再相对一级工具栏居中），
    // 同时限制在所在区域内，避免越出窗口。
    let x = tb.bar.x.clamp(area.x, (area.right() - bw).max(area.x));
    // 优先显示在一级工具栏下方（设置栏整体放在下方，不覆盖一级工具栏）；
    // 当前面板底部空间不足时翻到上方。
    let min_y = area.y + 8;
    let max_y = area.bottom() - H - 8;
    let fits = |y: i32| y >= min_y && y <= max_y;
    let below = tb.bar.bottom() + DRAW_BAR_GAP;
    let above = tb.bar.y - DRAW_BAR_GAP - H;
    let y = if prefer_above {
        if fits(above) {
            above
        } else if fits(below) {
            below
        } else if below + H <= area.bottom() {
            below.max(area.y)
        } else {
            above.clamp(area.y, (area.bottom() - H).max(area.y))
        }
    } else if fits(below) {
        below
    } else if fits(above) {
        above
    } else if below + H <= area.bottom() {
        below
    } else if above >= area.y {
        above
    } else {
        below.clamp(area.y, (area.bottom() - H).max(area.y))
    };
    let bar = Rect::new(x, y, bw, H);
    let cy = y + (H - 28) / 2;
    let ox = x + PAD;
    let btn = |lx: i32| Rect::new(ox + lx, cy, 24, 28);
    let input = |lx: i32| Rect::new(ox + lx, cy, 42, 28);
    let mut styles = [(LineStyle::Solid, Rect::default()); 5];
    if show_styles {
        for (i, st) in LineStyle::ALL.iter().enumerate() {
            styles[i] = (*st, Rect::new(ox + style_x[i], cy, 30, 28));
        }
    }
    let mut colors = [(0u32, Rect::default()); 7];
    if show_colors {
        for (i, c) in PRESET_COLORS.iter().enumerate() {
            colors[i] = (*c, Rect::new(ox + colors_x + i as i32 * 26, cy + 2, 22, 24));
        }
    }
    DrawBarLayout {
        bar,
        valid: true,
        show_styles,
        show_opacity,
        show_colors,
        width_dec: btn(width_dec_x),
        width_input: input(width_input_x),
        width_inc: btn(width_inc_x),
        styles,
        opacity_dec: if show_opacity {
            btn(opacity_dec_x)
        } else {
            Rect::default()
        },
        opacity_input: if show_opacity {
            input(opacity_input_x)
        } else {
            Rect::default()
        },
        opacity_inc: if show_opacity {
            btn(opacity_inc_x)
        } else {
            Rect::default()
        },
        colors,
        custom: if show_colors {
            Rect::new(ox + custom_x, cy + 2, 24, 24)
        } else {
            Rect::default()
        },
    }
}

fn draw_step_button(hdc: HDC, r: Rect, label: &str, hov: bool, p: &ShotPalette) {
    let fill = if hov { p.chip_hover } else { p.chip };
    round_rect(
        hdc,
        r,
        7,
        Some(fill),
        Some((if hov { p.border } else { p.chip_border }, 1)),
    );
    text_in_rect(hdc, r, label, 15, p.text, 600, 1, 1, false);
}

fn draw_num_box(
    hdc: HDC,
    r: Rect,
    text: &str,
    editing: bool,
    hov: bool,
    accent: u32,
    p: &ShotPalette,
) {
    let border = if editing {
        accent
    } else if hov {
        p.border
    } else {
        p.chip_border
    };
    let fill = if editing { p.edit_focus_bg } else { p.chip };
    round_rect(
        hdc,
        r,
        7,
        Some(fill),
        Some((border, if editing { 2 } else { 1 })),
    );
    let shown = if editing {
        format!("{text}|")
    } else {
        text.to_string()
    };
    text_in_rect(hdc, r, &shown, 12, p.text, 600, 1, 1, false);
}

pub(crate) fn draw_draw_bar(
    hdc: HDC,
    dl: &DrawBarLayout,
    style: &DrawStyle,
    num_edit: Option<&NumEdit>,
    hover: Option<&DrawHit>,
    accent: u32,
    p: &ShotPalette,
) {
    if !dl.valid {
        return;
    }
    round_rect(hdc, dl.bar.offset(0, 4), 11, Some(p.shadow), None);
    round_rect(hdc, dl.bar, 9, Some(p.panel), Some((p.border, 1)));
    let color = opaque(style.color);
    let is_hover = |h: &DrawHit| hover == Some(h);
    let hov_style = |st: LineStyle| hover == Some(&DrawHit::Style(st));
    let hov_color = |c: u32| hover == Some(&DrawHit::Color(c));

    // 粗细
    let wl = dl.width_dec.x - 32;
    text_at(hdc, wl, dl.width_dec.y + 7, "粗细", 11, p.text_dim, 500);
    draw_step_button(hdc, dl.width_dec, "−", is_hover(&DrawHit::WidthDec), p);
    let w_edit = num_edit.filter(|n| n.field == NumField::Width);
    let w_text = match w_edit {
        Some(n) => n.text.clone(),
        None => format!("{}", style.width.round().max(1.0) as i32),
    };
    draw_num_box(
        hdc,
        dl.width_input,
        &w_text,
        w_edit.is_some(),
        is_hover(&DrawHit::WidthInput),
        accent,
        p,
    );
    draw_step_button(hdc, dl.width_inc, "+", is_hover(&DrawHit::WidthInc), p);

    // 样式（文字 / 序号 / 荧光笔不显示线条样式）
    if dl.show_styles {
        for (st, r) in dl.styles.iter() {
            let active = style.style == *st;
            let hov = hov_style(*st);
            if active {
                round_rect(
                    hdc,
                    *r,
                    7,
                    Some(crate::gdi::mix(p.panel, accent, 0.22)),
                    Some((accent, 1)),
                );
            } else if hov {
                round_rect(hdc, *r, 7, Some(p.chip), Some((p.border, 1)));
            }
            draw_style_sample(hdc, *r, *st, color);
        }
    }

    // 透明度（橡皮擦等无此属性的工具不显示）
    if dl.show_opacity {
        let ol = dl.opacity_dec.x - 32;
        text_at(hdc, ol, dl.opacity_dec.y + 7, "透明", 11, p.text_dim, 500);
        draw_step_button(hdc, dl.opacity_dec, "−", is_hover(&DrawHit::OpacityDec), p);
        let o_edit = num_edit.filter(|n| n.field == NumField::Opacity);
        let o_text = match o_edit {
            Some(n) => format!("{}%", n.text),
            None => format!("{}%", style.opacity.min(100)),
        };
        draw_num_box(
            hdc,
            dl.opacity_input,
            &o_text,
            o_edit.is_some(),
            is_hover(&DrawHit::OpacityInput),
            accent,
            p,
        );
        draw_step_button(hdc, dl.opacity_inc, "+", is_hover(&DrawHit::OpacityInc), p);
    }

    // 颜色（橡皮擦等无此属性的工具不显示）
    if dl.show_colors {
        let swatch_border = if p.dark { rgb(0x0F_1420) } else { p.border };
        for (c, r) in dl.colors.iter() {
            let active = (style.color & 0x00ff_ffff) == (*c & 0x00ff_ffff);
            let hov = hov_color(*c);
            if hov {
                round_rect(hdc, r.inflate(2), 6, Some(p.chip_hover), None);
            }
            round_rect(hdc, *r, 5, Some(opaque(*c)), Some((swatch_border, 1)));
            if active {
                stroke_rect(hdc, r.inflate(2), 2, accent);
            }
        }
        // 自定义颜色（2×2 四色块）
        let cr = dl.custom;
        if is_hover(&DrawHit::Custom) {
            round_rect(hdc, cr.inflate(2), 6, Some(p.chip_hover), None);
        }
        round_rect(hdc, cr, 5, Some(p.chip), Some((p.chip_border, 1)));
        let qw = (cr.w - 8) / 2;
        let quad = [
            (cr.x + 3, cr.y + 3, rgb(0xF25C54)),
            (cr.x + 4 + qw, cr.y + 3, rgb(0xF7B955)),
            (cr.x + 3, cr.y + 4 + qw, rgb(0x5B9CF6)),
            (cr.x + 4 + qw, cr.y + 4 + qw, rgb(0x5FD08A)),
        ];
        for (qx, qy, qc) in quad {
            fill_rect(hdc, Rect::new(qx, qy, qw, qw), qc);
        }
    }
}

// ───────────────────────────── 入口 ─────────────────────────────

/// 将当前会话绘制到 `session.back`（与屏幕等大的离屏 DIB）。
pub(crate) fn paint_session(s: &mut Session) {
    // 1) 刷新标注合成缓存（复用已有 DIB，避免拖动/绘制时反复分配位图）
    if let Mode::Editing(edit) = &mut s.mode {
        if edit.long.is_none() && (edit.comp_dirty || edit.comp.is_none()) {
            let reused = match edit.comp.as_mut() {
                Some(dib) if dib.w == edit.base.w && dib.h == edit.base.h => {
                    crate::annot::compose_into(dib, &edit.base, &edit.objects);
                    true
                }
                _ => false,
            };
            if !reused {
                edit.comp = crate::annot::compose(&edit.base, &edit.objects);
            }
            edit.comp_dirty = false;
        }
    }
    // 2) 弹窗：首次进入时缓存暗化后的场景背景，后续仅复用缓存 + 重绘弹窗，避免每次移动全屏混合
    if let Some(dialog) = s.dialog.clone() {
        let bw = s.back.w;
        let bh = s.back.h;
        if s.dialog_bg.is_none() {
            match s.mode {
                Mode::Hover | Mode::Dragging { .. } => paint_selection(s),
                Mode::Editing(_) => paint_edit_scene(s),
            }
            s.back.flush();
            {
                let px = s.back.px_mut();
                blend_rect(px, bw, bh, Rect::new(0, 0, bw, bh), rgb(0x000000), 0.36);
            }
            s.back.flush();
            if let Some(bg) = Dib::new(bw, bh) {
                blit_between(&bg, 0, 0, &s.back, 0, 0, bw, bh);
                s.dialog_bg = Some(bg);
            }
        } else if let Some(bg) = s.dialog_bg.as_ref() {
            blit_between(&s.back, 0, 0, bg, 0, 0, bw, bh);
        }
        let hdc = s.back.hdc;
        let area = s.dialog_area();
        paint_dialog(hdc, area, &dialog, opaque(s.accent), s.cursor);
        return;
    }
    // 3) 绘制场景
    match s.mode {
        Mode::Hover | Mode::Dragging { .. } => paint_selection(s),
        Mode::Editing(_) => paint_edit_scene(s),
    }
}

// ───────────────────────────── 选区阶段 ─────────────────────────────

fn paint_selection(s: &mut Session) {
    paint_selection_scene(s);
    let hdc = s.back.hdc;
    draw_cursor_color_preview(s, hdc);
    paint_magnifier(s, hdc);
}

/// 在鼠标下方实时预览当前像素色值（随颜色模式显示 HEX / RGB / HSL）。
fn draw_cursor_color_preview(s: &Session, hdc: HDC) {
    let sw = s.screen.w;
    let sh = s.screen.h;
    if sw <= 0 || sh <= 0 {
        return;
    }
    let (cx, cy) = s.cursor;
    let color = s.cursor_color();
    let value = s.color_mode.format(color);
    let (tw, th) = measure_text(hdc, &value, 12, 600);
    let w = 14 + 6 + tw + 14;
    let h = 26.max(th + 10);
    let mut x = cx + 18;
    let mut y = cy + 18;
    if x + w > sw - 4 {
        x = cx - 18 - w;
    }
    if y + h > sh - 4 {
        y = cy - 18 - h;
    }
    x = x.clamp(4, (sw - w - 4).max(4));
    y = y.clamp(4, (sh - h - 4).max(4));
    let r = Rect::new(x, y, w, h);
    round_rect(hdc, r.offset(0, 3), 8, Some(rgb(0x05070C)), None);
    round_rect(hdc, r, 8, Some(rgb(0x141A26)), Some((opaque(s.accent), 1)));
    let swatch = Rect::new(r.x + 8, r.y + (h - 14) / 2, 14, 14);
    fill_rect(hdc, swatch.inflate(1), rgb(0x000000));
    fill_rect(hdc, swatch, opaque(color));
    stroke_rect(hdc, swatch, 1, rgb(0xFFFFFF));
    text_at(
        hdc,
        swatch.right() + 6,
        r.y + (h - th) / 2,
        &value,
        12,
        rgb(0xF2F4F8),
        600,
    );
}

fn paint_selection_scene(s: &Session) {
    let sw = s.screen.w;
    let sh = s.screen.h;
    if sw <= 0 || sh <= 0 {
        return;
    }
    blit_between(&s.back, 0, 0, &s.dim_dib, 0, 0, sw, sh);
    let hdc = s.back.hdc;
    let accent = opaque(s.accent);
    let bw = s.settings.border_width.clamp(1, 8) as i32;
    match &s.mode {
        Mode::Hover => {
            if let Some((r, title)) = &s.hovered {
                if r.w > 0 && r.h > 0 {
                    blit_dib(hdc, r.x, r.y, r.w, r.h, &s.shot_dib, r.x, r.y);
                    stroke_rect(hdc, *r, bw, accent);
                    draw_window_tag(s, hdc, *r, title);
                }
            }
        }
        Mode::Dragging { start } => {
            let r = Rect::from_points(start.0, start.1, s.cursor.0, s.cursor.1);
            if r.w > 0 && r.h > 0 {
                blit_dib(hdc, r.x, r.y, r.w, r.h, &s.shot_dib, r.x, r.y);
                stroke_rect(hdc, r, bw, accent);
                draw_corner_marks(hdc, r, accent);
            }
            draw_size_tag(s, hdc, r);
        }
        Mode::Editing(_) => {}
    }
}

fn truncate_title(s: &str, max_chars: usize) -> String {
    let clean = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let n = clean.chars().count();
    if n <= max_chars {
        clean
    } else {
        let mut t: String = clean.chars().take(max_chars.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

fn draw_window_tag(s: &Session, hdc: HDC, r: Rect, title: &str) {
    let sw = s.screen.w;
    let label = if title.trim().is_empty() {
        format!("{} × {}", r.w, r.h)
    } else {
        format!("{}  ·  {} × {}", truncate_title(title, 20), r.w, r.h)
    };
    let (tw, _) = measure_text(hdc, &label, 12, 600);
    let tag_w = tw + 18;
    let tag_h = 24;
    let mut x = r.x;
    let mut y = r.y - tag_h - 4;
    if y < 4 {
        y = r.y + 6;
        if y + tag_h > s.screen.h - 4 {
            y = (r.y - tag_h - 4).max(4);
        }
    }
    if x + tag_w > sw - 4 {
        x = sw - 4 - tag_w;
    }
    if x < 4 {
        x = 4;
    }
    let tag = Rect::new(x, y, tag_w, tag_h);
    round_rect(hdc, tag.offset(0, 3), 6, Some(rgb(0x05070C)), None);
    round_rect(
        hdc,
        tag,
        6,
        Some(rgb(0x0F1626)),
        Some((opaque(s.accent), 1)),
    );
    text_in_rect(hdc, tag, &label, 12, COL_TEXT, 600, 1, 1, false);
}

fn draw_size_tag(s: &Session, hdc: HDC, r: Rect) {
    let sw = s.screen.w;
    let sh = s.screen.h;
    let label = format!("宽 {}px × 高 {}px", r.w.max(0), r.h.max(0));
    let (tw, _) = measure_text(hdc, &label, 12, 600);
    let tag_w = tw + 18;
    let tag_h = 24;
    // 默认在选区左上方；若贴近屏幕上沿则移到选区内；再按右/下边界回退。
    let mut x = r.x;
    let mut y = r.y - tag_h - 4;
    if y < 4 {
        y = r.y + 6;
        if y + tag_h > sh - 4 {
            y = (r.y - tag_h - 4).max(4);
        }
    }
    if x + tag_w > sw - 4 {
        x = sw - 4 - tag_w;
    }
    if x < 4 {
        x = 4;
    }
    if y + tag_h > sh - 4 {
        y = (sh - 4 - tag_h).max(4);
    }
    let tag = Rect::new(x, y, tag_w, tag_h);
    round_rect(hdc, tag.offset(0, 3), 6, Some(rgb(0x05070C)), None);
    round_rect(hdc, tag, 6, Some(opaque(s.accent)), None);
    text_in_rect(hdc, tag, &label, 12, rgb(0x0B0E14), 700, 1, 1, false);
}

fn draw_corner_marks(hdc: HDC, r: Rect, accent: u32) {
    const M: i32 = 6;
    let pts = [
        (r.x, r.y),
        (r.right() - M, r.y),
        (r.x, r.bottom() - M),
        (r.right() - M, r.bottom() - M),
    ];
    for (x, y) in pts {
        let cr = Rect::new(x, y, M, M);
        fill_rect(hdc, cr.inflate(1), rgb(0x0B0F17));
        fill_rect(hdc, cr, accent);
    }
}

fn paint_magnifier(s: &mut Session, hdc: HDC) {
    let sw = s.screen.w;
    let sh = s.screen.h;
    let (cx, cy) = s.cursor;
    let mut mx = cx + 20;
    let mut my = cy + 20;
    if mx + MAG_W > sw - 6 {
        mx = cx - 20 - MAG_W;
    }
    if my + MAG_H > sh - 6 {
        my = cy - 20 - MAG_H;
    }
    mx = mx.clamp(6, (sw - MAG_W - 6).max(6));
    my = my.clamp(6, (sh - MAG_H - 6).max(6));

    // 阴影 + 面板
    round_rect(
        hdc,
        Rect::new(mx + 2, my + 5, MAG_W, MAG_H),
        13,
        Some(rgb(0x05070C)),
        None,
    );
    round_rect(
        hdc,
        Rect::new(mx, my, MAG_W, MAG_H),
        10,
        Some(rgb(0x141A26)),
        Some((opaque(s.accent), 1)),
    );

    let vx = mx + MAG_PAD;
    let vy = my + MAG_PAD;
    let view = Rect::new(vx, vy, MAG_VW, MAG_VH);
    fill_rect(hdc, view, rgb(0x0B0F17));

    if s.shot.w >= MAG_SRC_W && s.shot.h >= MAG_SRC_H {
        let sx0 = (cx - MAG_SRC_W / 2).clamp(0, s.shot.w - MAG_SRC_W);
        let sy0 = (cy - MAG_SRC_H / 2).clamp(0, s.shot.h - MAG_SRC_H);
        // 手动最近邻放大：每个源像素严格对应 8×8 像素块，避免 GDI 缩放取整造成的错位
        if s.mag_dib.is_none() {
            s.mag_dib = Dib::new_uninit(MAG_VW, MAG_VH);
        }
        if let Some(d) = s.mag_dib.as_mut() {
            let shot = &s.shot;
            let px = d.px_mut();
            for gy in 0..MAG_SRC_H {
                for gx in 0..MAG_SRC_W {
                    let c = shot.get(sx0 + gx, sy0 + gy);
                    let bx = (gx * MAG_ZOOM) as usize;
                    let by = (gy * MAG_ZOOM) as usize;
                    for yy in 0..MAG_ZOOM as usize {
                        let row = (by + yy) * MAG_VW as usize + bx;
                        for xx in 0..MAG_ZOOM as usize {
                            px[row + xx] = c;
                        }
                    }
                }
            }
            blit_dib(hdc, vx, vy, MAG_VW, MAG_VH, d, 0, 0);
        }

        let cell_x = vx + (cx - sx0) * MAG_ZOOM;
        let cell_y = vy + (cy - sy0) * MAG_ZOOM;
        let mid_x = cell_x + MAG_ZOOM / 2;
        let mid_y = cell_y + MAG_ZOOM / 2;
        // 十字线：深色底线 + 亮色前景，任意底色下均可辨认
        draw_line(
            hdc,
            vx,
            mid_y - 1,
            vx + MAG_VW - 1,
            mid_y - 1,
            1,
            rgb(0x0B0F17),
        );
        draw_line(hdc, vx, mid_y, vx + MAG_VW - 1, mid_y, 1, rgb(0xF5F7FB));
        draw_line(
            hdc,
            mid_x - 1,
            vy,
            mid_x - 1,
            vy + MAG_VH - 1,
            1,
            rgb(0x0B0F17),
        );
        draw_line(hdc, mid_x, vy, mid_x, vy + MAG_VH - 1, 1, rgb(0xF5F7FB));
        // 当前像素格：深色外框 + 白色 + 主题色内框
        let cell = Rect::new(cell_x, cell_y, MAG_ZOOM, MAG_ZOOM);
        stroke_rect(hdc, cell.inflate(2), 1, rgb(0x000000));
        stroke_rect(hdc, cell.inflate(1), 1, rgb(0xFFFFFF));
        stroke_rect(hdc, cell, 2, opaque(s.accent));
    }
    stroke_rect(hdc, view, 1, rgb(0x3A4863));

    // 像素颜色：小字号色值，与颜色预览块垂直居中对齐
    let row_y = vy + MAG_VH + 8;
    let color = s.cursor_color();
    let swatch = Rect::new(vx, row_y + 1, 22, 22);
    fill_rect(hdc, swatch.inflate(1), rgb(0x000000));
    fill_rect(hdc, swatch, opaque(color));
    stroke_rect(hdc, swatch, 1, rgb(0xFFFFFF));
    let value = s.color_mode.format(color);
    let (_, vh) = measure_text(hdc, &value, 11, 600);
    text_at(
        hdc,
        vx + 30,
        swatch.y + (swatch.h - vh) / 2,
        &value,
        11,
        rgb(0xF2F4F8),
        600,
    );
    let mode_lbl = s.color_mode.label();
    let (mw, mh) = measure_text(hdc, mode_lbl, 10, 600);
    text_at(
        hdc,
        vx + MAG_VW - mw,
        swatch.y + (swatch.h - mh) / 2,
        mode_lbl,
        10,
        COL_TEXT_DIM,
        600,
    );

    // 快捷键提示 / 复制反馈（两侧对齐）
    let hint_y = row_y + 30;
    if now_ms() < s.copy_flash_until {
        let t = format!("已复制 {value}");
        let (tw, _) = measure_text(hdc, &t, 11, 600);
        text_at(
            hdc,
            vx + (MAG_VW - tw) / 2,
            hint_y,
            &t,
            11,
            opaque(s.accent),
            600,
        );
    } else {
        let left = "Shift 切换颜色模式";
        let right = "C 复制色值";
        text_at(hdc, vx, hint_y, left, 11, COL_TEXT_DIM, 400);
        let (rw, _) = measure_text(hdc, right, 11, 400);
        text_at(hdc, vx + MAG_VW - rw, hint_y, right, 11, COL_TEXT_DIM, 400);
    }
}

// ───────────────────────────── 编辑阶段 ─────────────────────────────

fn paint_edit_scene(s: &mut Session) {
    let sw = s.screen.w;
    let sh = s.screen.h;
    if sw <= 0 || sh <= 0 {
        return;
    }
    let accent = opaque(s.accent);
    let cursor = s.cursor;
    let bw = s.settings.border_width.clamp(1, 8) as i32;

    // 当前选区（编辑工具 / 长截图预览 / 工具栏 / 二级菜单）限制在选区中心所在显示器内。
    let area = match &s.mode {
        Mode::Editing(e) => monitor_area(
            s.screen,
            e.origin.0 + e.base.w / 2,
            e.origin.1 + e.base.h / 2,
        ),
        _ => s.screen,
    };

    // 长截图模式：不显示遮罩，也不在选区内重绘旧画面；仅绘制选区外框与无边框预览。
    // 其余区域通过窗口区域裁剪为透明，直接显示并操作下方真实窗口，滚动时不再隐藏/恢复整层。
    if let Mode::Editing(edit) = &s.mode {
        if let Some(long) = &edit.long {
            let ox = edit.origin.0;
            let oy = edit.origin.1;
            let sel = Rect::new(ox, oy, edit.base.w, edit.base.h);
            stroke_rect(s.back.hdc, sel.inflate(bw), bw, accent);
            let (preview, finish, cancel) =
                long_preview_layout(area, sel, long.stitched.w, long.stitched.h);
            s.long_finish = finish;
            s.long_cancel = cancel;
            s.draw_bar = DrawBarLayout::default();
            s.draw_hover = None;
            s.toolbar_hover = None;
            s.toolbar.valid = false;
            draw_long_preview(
                s.back.hdc,
                preview,
                finish,
                cancel,
                &long.stitched,
                accent,
                cursor,
            );
            return;
        }
    }

    // 拖动选区手柄调整大小或整体拖动区域：实时显示新区域截图、边框、八方向手柄与尺寸标签
    let frame_preview = match &s.mode {
        Mode::Editing(e) => e
            .frame_resize
            .map(|fr| fr.rect)
            .or_else(|| e.frame_move.map(|fm| fm.rect)),
        _ => None,
    };
    if let Some(cur) = frame_preview {
        blit_between(&s.back, 0, 0, &s.dim_dib, 0, 0, sw, sh);
        let hdc = s.back.hdc;
        if cur.w > 0 && cur.h > 0 {
            blit_dib(hdc, cur.x, cur.y, cur.w, cur.h, &s.shot_dib, cur.x, cur.y);
            stroke_rect(hdc, cur, bw, accent);
            draw_frame_handles(hdc, cur.x, cur.y, Rect::new(0, 0, cur.w, cur.h), accent);
            draw_size_tag(s, hdc, cur);
        }
        s.toolbar.valid = false;
        s.toolbar_hover = None;
        s.draw_bar = DrawBarLayout::default();
        s.draw_hover = None;
        return;
    }

    blit_between(&s.back, 0, 0, &s.dim_dib, 0, 0, sw, sh);
    let hdc = s.back.hdc;

    let Mode::Editing(edit) = &s.mode else {
        return;
    };
    let ox = edit.origin.0;
    let oy = edit.origin.1;
    let sel = Rect::new(ox, oy, edit.base.w, edit.base.h);

    // 选区图像（合成结果）
    if let Some(comp) = &edit.comp {
        blit_between(&s.back, ox, oy, comp, 0, 0, comp.w, comp.h);
    }
    stroke_rect(hdc, sel, bw, accent);
    // 选区八方向操作手柄始终显示，可随时拖拽调整截图区域大小
    draw_frame_handles(
        hdc,
        ox,
        oy,
        Rect::new(0, 0, edit.base.w, edit.base.h),
        accent,
    );

    // 选中对象与缩放手柄
    if let Some(index) = edit.selected {
        if let Some(obj) = edit.objects.get(index) {
            let b = obj.bounds();
            let sb = Rect::new(ox + b.x, oy + b.y, b.w, b.h);
            stroke_rect(hdc, sb.inflate(1), 1, rgb(0x000000));
            stroke_rect(hdc, sb, 1, accent);
            if obj.supports_resize() {
                for (hx, hy) in handle_points(ox, oy, b) {
                    let hr = Rect::new(hx - 4, hy - 4, 8, 8);
                    fill_rect(hdc, hr.inflate(1), rgb(0x0B0F17));
                    fill_rect(hdc, hr, rgb(0xFFFFFF));
                    stroke_rect(hdc, hr, 1, accent);
                }
            }
        }
    }

    // 文字编辑光标 / 占位提示（多行时光标位于最后一行末尾）
    if let Some(index) = edit.text_edit {
        if let Some(obj) = edit.objects.get(index) {
            if let AnnoKind::Text { pos, text, size } = &obj.kind {
                let (cx_off, cy_off) = crate::annot::text_caret_offset(text, *size);
                let cx = ox + pos.0 + cx_off + 1;
                let cy = oy + pos.1 + cy_off;
                let caret_h = ((*size as f32) * 1.35).round() as i32;
                fill_rect(hdc, Rect::new(cx, cy, 2, caret_h.max(8)), accent);
                if text.is_empty() {
                    text_at(
                        hdc,
                        ox + pos.0,
                        oy + pos.1,
                        "输入文字…",
                        *size,
                        rgb(0x9AA6BB),
                        500,
                    );
                }
            }
        }
    }

    // 工具栏
    let layout = toolbar_layout(area, sel, s.translate);
    let hover = if layout.valid {
        toolbar_indices(s.translate).iter().copied().find(|&i| {
            let r = layout.items[i];
            r.w > 0 && r.contains(cursor.0, cursor.1)
        })
    } else {
        None
    };
    let active_key = edit.tool.key();
    let dl = match active_key {
        Some(_) => draw_bar_layout(area, sel, &layout, true, edit.tool.supports_line_style()),
        None => DrawBarLayout::default(),
    };
    let dh = draw_hit(&dl, cursor.0, cursor.1);
    let style = match active_key {
        Some(k) => s.settings.draw_style(k, s.accent),
        None => DrawStyle::default(),
    };
    s.toolbar = layout;
    s.toolbar_hover = hover;
    draw_toolbar(hdc, &layout, edit, accent, hover, area, s.translate);
    s.draw_bar = dl;
    s.draw_hover = dh.clone();
    if s.draw_bar.valid {
        draw_draw_bar(
            hdc,
            &s.draw_bar,
            &style,
            s.num_edit.as_ref(),
            dh.as_ref(),
            accent,
            &ShotPalette::for_dark(true),
        );
    } else {
        s.draw_hover = None;
    }
    if s.long_menu {
        let geom = long_menu_geom(&s.toolbar, area);
        draw_two_item_menu(hdc, &geom, ["竖向长截图", "横向长截图"], accent, cursor);
    }
    if s.more_menu {
        let geom = more_menu_geom(&s.toolbar, area);
        draw_two_item_menu(hdc, &geom, ["OCR 识别文字", "翻译"], accent, cursor);
    }
}

fn draw_frame_handles(hdc: HDC, ox: i32, oy: i32, bounds: Rect, accent: u32) {
    for (hx, hy) in handle_points(ox, oy, bounds) {
        let hr = Rect::new(hx - 4, hy - 4, 8, 8);
        fill_rect(hdc, hr.inflate(1), rgb(0x0B0F17));
        fill_rect(hdc, hr, rgb(0xFFFFFF));
        stroke_rect(hdc, hr, 1, accent);
    }
}

pub(crate) fn handle_points(ox: i32, oy: i32, bounds: Rect) -> [(i32, i32); 8] {
    let x = bounds.x + ox;
    let y = bounds.y + oy;
    let r = x + bounds.w;
    let b = y + bounds.h;
    let cx = x + bounds.w / 2;
    let cy = y + bounds.h / 2;
    [
        (x, y),
        (cx, y),
        (r, y),
        (r, cy),
        (r, b),
        (cx, b),
        (x, b),
        (x, cy),
    ]
}

/// 覆盖层局部坐标下、指定逻辑点所在显示器的矩形（多显示器时工具栏 / 菜单 / 预览
/// 均必须限制在本显示器内，不能落到虚拟屏中的其他显示器或屏幕缝隙上）。
pub(crate) fn monitor_area(screen: Rect, local_x: i32, local_y: i32) -> Rect {
    let m = crate::gdi::monitor_rect_at(screen.x + local_x, screen.y + local_y);
    Rect::new(m.x - screen.x, m.y - screen.y, m.w.max(1), m.h.max(1))
}

fn toolbar_layout(area: Rect, sel: Rect, translate: bool) -> ToolbarLayout {
    const BTN: i32 = 34;
    const GAP: i32 = 2;
    const PAD: i32 = 8;
    let indices = toolbar_indices(translate);
    let n = indices.len() as i32;
    let bw = n * BTN + (n - 1) * GAP + PAD * 2;
    let bh = BTN + PAD * 2;
    let min_x = area.x + 8;
    let max_x = (area.right() - bw - 8).max(min_x);
    let mut x = sel.x + (sel.w - bw) / 2;
    x = x.clamp(min_x, max_x);
    let min_y = area.y + 8;
    let max_y = (area.bottom() - bh - 8).max(min_y);
    let mut y = sel.bottom() + 10;
    if y > max_y {
        y = sel.y - bh - 10;
    }
    y = y.clamp(min_y, max_y);
    let bar = Rect::new(x, y, bw, bh);
    let mut items = [Rect::default(); 18];
    for (slot_i, &idx) in indices.iter().enumerate() {
        if idx < items.len() {
            items[idx] = Rect::new(x + PAD + slot_i as i32 * (BTN + GAP), y + PAD, BTN, BTN);
        }
    }
    ToolbarLayout {
        bar,
        items,
        valid: true,
    }
}

fn draw_toolbar(
    hdc: HDC,
    layout: &ToolbarLayout,
    edit: &Edit,
    accent: u32,
    hover: Option<usize>,
    area: Rect,
    translate: bool,
) {
    if !layout.valid {
        return;
    }
    round_rect(hdc, layout.bar.offset(0, 4), 12, Some(rgb(0x05070C)), None);
    round_rect(hdc, layout.bar, 10, Some(COL_PANEL), Some((COL_BORDER, 1)));
    for &i in toolbar_indices(translate) {
        let (action, icon, _) = TOOLBAR_ACTIONS[i];
        let icon = &icon;
        let action = &action;
        let r = layout.items[i];
        let active = matches!(action, TbAction::Tool(t) if *t == edit.tool && *t != Tool::Pointer);
        let hov = hover == Some(i);
        let (bg, fg) = if active {
            (Some(accent), COL_DARK)
        } else if hov {
            (
                Some(crate::gdi::mix(COL_PANEL, accent, 0.30)),
                rgb(0xFFFFFF),
            )
        } else {
            (None, rgb(0xD5DBE7))
        };
        if let Some(c) = bg {
            round_rect(hdc, r, 7, Some(c), None);
        }
        draw_icon(hdc, r.x + r.w / 2, r.y + r.h / 2, *icon, fg);
    }
    if let Some(i) = hover {
        let label = toolbar_label(TOOLBAR_ACTIONS[i].0, translate, TOOLBAR_ACTIONS[i].2);
        let (tw, _) = measure_text(hdc, label, 15, 600);
        let w = tw + 22;
        let h = 32;
        let item = layout.items[i];
        let mut x = item.x + item.w / 2 - w / 2;
        let min_x = area.x + 8;
        let max_x = (area.right() - w - 8).max(min_x);
        x = x.clamp(min_x, max_x);
        let mut y = layout.bar.y - h - 8;
        if y < area.y + 6 {
            y = layout.bar.bottom() + 8;
        }
        let max_y = (area.bottom() - h - 6).max(area.y + 6);
        if y > max_y {
            y = max_y;
        }
        let rr = Rect::new(x, y, w, h);
        round_rect(hdc, rr.offset(0, 3), 7, Some(rgb(0x05070C)), None);
        round_rect(hdc, rr, 7, Some(rgb(0x0F1420)), Some((accent, 1)));
        text_in_rect(hdc, rr, label, 15, COL_TEXT, 600, 1, 1, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pin_like_layout(show_styles: bool) -> (Rect, Rect, DrawBarLayout) {
        let bar_w = 482;
        let win_w = bar_w.max(draw_bar_window_width(show_styles));
        let win_h = 50 + DRAW_BAR_EXTRA_H;
        let win = Rect::new(0, 0, win_w, win_h);
        let bar = Rect::new(0, 0, bar_w, 50);
        let tb = ToolbarLayout {
            bar,
            items: [Rect::default(); 18],
            valid: true,
        };
        let dl = draw_bar_layout_at(win, &tb, true, show_styles, false);
        (win, bar, dl)
    }

    /// 贴图/标注工具栏二级设置栏：位于一级工具栏下方，且全部颜色设置项都能完整显示并可命中。
    #[test]
    fn draw_bar_below_primary_and_fits_all_colors() {
        for show_styles in [true, false] {
            let (win, bar, dl) = pin_like_layout(show_styles);
            assert!(dl.valid, "show_styles={show_styles} 布局有效");
            assert!(
                dl.bar.y >= bar.bottom(),
                "设置栏应在主工具栏下方：bar.y={} primary.bottom={}",
                dl.bar.y,
                bar.bottom()
            );
            assert!(dl.bar.bottom() <= win.bottom(), "设置栏不超出窗口高度");
            assert!(
                dl.bar.x >= win.x && dl.bar.right() <= win.right(),
                "设置栏不超出窗口宽度"
            );
            assert_eq!(dl.bar.x, bar.x, "设置栏与一级工具栏左对齐");
            assert_eq!(dl.show_styles, show_styles);
            for (color, r) in dl.colors.iter() {
                assert!(
                    r.x >= dl.bar.x && r.right() <= dl.bar.right(),
                    "颜色项 {color:#x} 越界：{r:?} bar={:?}",
                    dl.bar
                );
                assert!(r.y >= dl.bar.y && r.bottom() <= dl.bar.bottom());
                assert_eq!(
                    draw_hit(&dl, r.x + 2, r.y + 2),
                    Some(DrawHit::Color(*color)),
                    "颜色项 {color:#x} 命中"
                );
            }
            assert!(dl.custom.right() <= dl.bar.right(), "自定义色按钮不越界");
            assert_eq!(
                draw_hit(&dl, dl.custom.x + 2, dl.custom.y + 2),
                Some(DrawHit::Custom)
            );
        }
    }

    #[test]
    fn draw_bar_natural_width_covers_all_controls() {
        assert_eq!(draw_bar_window_width(true), 676);
        assert_eq!(draw_bar_window_width(false), 510);
    }
}

/// 长截图预览边框厚度（像素，绘制在预览图外侧，窗口区域需同步外扩该厚度）。
pub(crate) const LONG_PREVIEW_BORDER: i32 = 2;

/// 长截图预览布局：计算预览图片、边框与「取消 / 完成」按钮位置，
/// 按钮紧贴预览图片上方（空间不足时改放图片下方），全部限制在当前显示器 `area` 内；
/// 预览图宽高随拼接结果尺寸变化，边框随之同步变化。
pub(crate) fn long_preview_layout(
    area: Rect,
    sel: Rect,
    stitched_w: i32,
    stitched_h: i32,
) -> (Rect, Rect, Rect) {
    const GAP: i32 = 16;
    const BTN_H: i32 = 30;
    const BTN_GAP: i32 = 8;
    const PAD: i32 = 8;
    const MAX_W: i32 = 232;
    let vis = sel.intersect(&area);
    let max_img_w = (area.w - PAD * 2).min(MAX_W).max(48);
    let max_img_h = (area.h - PAD * 2 - BTN_H - BTN_GAP).max(48).min(620);
    let (iw, ih) = if stitched_w > 0 && stitched_h > 0 {
        let scale = (max_img_w as f32 / stitched_w as f32)
            .min(max_img_h as f32 / stitched_h as f32)
            .min(1.0);
        (
            ((stitched_w as f32 * scale).round() as i32).max(1),
            ((stitched_h as f32 * scale).round() as i32).max(1),
        )
    } else {
        (max_img_w.max(120), max_img_h.min(240))
    };
    let min_x = area.x + PAD;
    let max_x = (area.right() - PAD - iw).max(min_x);
    let right_space = area.right() - PAD - (vis.right() + GAP);
    let left_space = (vis.x - GAP) - min_x;
    let mut x = if right_space >= iw {
        vis.right() + GAP
    } else if left_space >= iw {
        vis.x - GAP - iw
    } else {
        vis.x + (vis.w - iw) / 2
    };
    x = x.clamp(min_x, max_x);
    let min_y = area.y + PAD;
    let max_y = (area.bottom() - PAD - ih).max(min_y);
    let want_y = (vis.y + (vis.h - ih) / 2).clamp(min_y, max_y);
    // 优先把按钮放在图片上方；上方放不下且下方有空间则改放下方；都不够时下移图片给按钮留位。
    let (y, buttons_above) = if want_y - BTN_GAP - BTN_H >= min_y {
        (want_y, true)
    } else if want_y + ih + BTN_GAP + BTN_H <= area.bottom() - PAD {
        (want_y, false)
    } else if min_y + BTN_H + BTN_GAP <= max_y {
        ((min_y + BTN_H + BTN_GAP).min(max_y), true)
    } else {
        (max_y, false)
    };
    let preview = Rect::new(x, y, iw, ih);
    let row_w = iw.clamp(120, MAX_W).min(area.w - PAD * 2);
    let bw = ((row_w - BTN_GAP) / 2).max(30);
    let total_w = bw * 2 + BTN_GAP;
    let row_x = (x + (iw - total_w) / 2).clamp(min_x, (area.right() - PAD - total_w).max(min_x));
    let by = if buttons_above {
        (y - BTN_GAP - BTN_H).max(area.y)
    } else {
        (y + ih + BTN_GAP).min((area.bottom() - BTN_H).max(area.y))
    };
    let cancel = Rect::new(row_x, by, bw, BTN_H);
    let finish = Rect::new(cancel.right() + BTN_GAP, by, bw, BTN_H);
    (preview, finish, cancel)
}

#[allow(clippy::too_many_arguments)]
fn draw_long_preview(
    hdc: HDC,
    preview: Rect,
    finish: Rect,
    cancel: Rect,
    stitched: &crate::gdi::ImageBuf,
    accent: u32,
    cursor: (i32, i32),
) {
    // 预览图直接绘制拼接结果，外侧绘制随截图长度变化的边框，按钮位于图片上方。
    if stitched.w > 0 && stitched.h > 0 && preview.w > 0 && preview.h > 0 {
        stretch_dib(
            hdc, preview.x, preview.y, preview.w, preview.h, stitched, 0, 0, stitched.w, stitched.h,
        );
    }
    if preview.w > 0 && preview.h > 0 {
        // 描边中心线位于预览图外 1px 处、线宽 2px：边框恰好覆盖预览图外侧 0..2px，
        // 不遮挡图片内容，窗口裁剪区域按 LONG_PREVIEW_BORDER 外扩。
        round_rect(
            hdc,
            preview.inflate(1),
            8,
            None,
            Some((accent, LONG_PREVIEW_BORDER)),
        );
    }
    draw_button(hdc, cancel, "取消", false, accent, hovered(cancel, cursor));
    draw_button(hdc, finish, "完成", true, accent, hovered(finish, cursor));
}

// ───────────────────────────── 通用控件 ─────────────────────────────

fn draw_panel(hdc: HDC, r: Rect, accent: u32, title: &str) {
    round_rect(hdc, r.offset(0, 6), 15, Some(rgb(0x05070C)), None);
    round_rect(hdc, r, 12, Some(COL_PANEL), Some((COL_BORDER, 1)));
    round_rect(
        hdc,
        Rect::new(r.x + 24, r.y + 21, 4, 16),
        2,
        Some(accent),
        None,
    );
    text_at(hdc, r.x + 36, r.y + 18, title, 16, COL_TEXT, 700);
}

fn draw_label(hdc: HDC, x: i32, y: i32, text: &str) {
    text_at(hdc, x, y, text, 12, COL_TEXT_DIM, 500);
}

fn draw_button(hdc: HDC, r: Rect, label: &str, primary: bool, accent: u32, hov: bool) {
    if primary {
        let fill = if hov {
            crate::gdi::mix(accent, rgb(0xFFFFFF), 0.14)
        } else {
            accent
        };
        round_rect(hdc, r, 8, Some(fill), None);
        text_in_rect(hdc, r, label, 13, rgb(0x0B0E14), 700, 1, 1, false);
    } else {
        let fill = if hov { COL_CHIP_HOVER } else { COL_CHIP };
        round_rect(
            hdc,
            r,
            8,
            Some(fill),
            Some((if hov { COL_BORDER } else { COL_CHIP_BORDER }, 1)),
        );
        text_in_rect(hdc, r, label, 13, COL_TEXT, 500, 1, 1, false);
    }
}

fn draw_chip(hdc: HDC, r: Rect, label: &str, active: bool, accent: u32, hov: bool) {
    if active {
        round_rect(hdc, r, 7, Some(accent), None);
        text_in_rect(hdc, r, label, 13, rgb(0x0B0E14), 700, 1, 1, false);
    } else {
        let fill = if hov { COL_CHIP_HOVER } else { COL_CHIP };
        round_rect(
            hdc,
            r,
            7,
            Some(fill),
            Some((if hov { COL_BORDER } else { COL_CHIP_BORDER }, 1)),
        );
        text_in_rect(hdc, r, label, 13, COL_TEXT, 500, 1, 1, false);
    }
}

fn draw_check(hdc: HDC, x: i32, y: i32, on: bool, accent: u32) {
    let r = Rect::new(x, y, 18, 18);
    if on {
        round_rect(hdc, r, 4, Some(accent), None);
        draw_line(hdc, x + 4, y + 9, x + 8, y + 13, 2, rgb(0x0B0E14));
        draw_line(hdc, x + 8, y + 13, x + 14, y + 5, 2, rgb(0x0B0E14));
    } else {
        round_rect(hdc, r, 4, Some(rgb(0x1D2534)), Some((rgb(0x4A5A78), 1)));
    }
}

fn draw_toggle_row(hdc: HDC, r: Rect, label: &str, on: bool, accent: u32, hov: bool) {
    if hov {
        round_rect(hdc, r, 7, Some(rgb(0x1F2839)), None);
    }
    draw_check(hdc, r.x + 2, r.y + (r.h - 18) / 2, on, accent);
    text_at(
        hdc,
        r.x + 30,
        r.y + (r.h - 17) / 2,
        label,
        13,
        COL_TEXT,
        500,
    );
}

fn short_display(text: &str) -> String {
    let max = 160usize;
    let count = text.chars().count();
    if count <= max {
        text.to_string()
    } else {
        let mut t: String = text.chars().take(max).collect();
        t.push('…');
        t
    }
}

// ───────────────────────────── 弹窗布局 ─────────────────────────────

const CHIP_H: i32 = 30;
const BTN_H: i32 = 34;

const GIF_FPS: [u32; 5] = [5, 10, 15, 20, 30];
const VIDEO_FPS: [u32; 4] = [15, 24, 30, 60];

struct GifLayout {
    panel: Rect,
    fps: [(u32, Rect); 5],
    quality: [(Quality, Rect); 3],
    cancel: Rect,
    start: Rect,
}

impl GifLayout {
    fn new(area: Rect) -> Self {
        let pw = 384.min((area.w - 16).max(240));
        let ph = 270;
        let p = Rect::new(
            (area.x + (area.w - pw) / 2).max(area.x + 8),
            (area.y + (area.h - ph) / 2).max(area.y + 8),
            pw,
            ph,
        );
        let x0 = p.x + 24;
        let mut fps = [(0u32, Rect::default()); 5];
        for (i, v) in GIF_FPS.iter().enumerate() {
            fps[i] = (*v, Rect::new(x0 + i as i32 * 64, p.y + 80, 56, CHIP_H));
        }
        let mut quality = [(Quality::Low, Rect::default()); 3];
        for (i, q) in Quality::ALL.iter().enumerate() {
            quality[i] = (*q, Rect::new(x0 + i as i32 * 96, p.y + 148, 88, CHIP_H));
        }
        let by = p.y + ph - 56;
        let start = Rect::new(p.x + pw - 24 - 104, by, 104, BTN_H);
        let cancel = Rect::new(start.x - 10 - 84, by, 84, BTN_H);
        Self {
            panel: p,
            fps,
            quality,
            cancel,
            start,
        }
    }
}

struct VideoLayout {
    panel: Rect,
    fps: [(u32, Rect); 4],
    quality: [(Quality, Rect); 3],
    sys: Rect,
    mic: Rect,
    toolbar: Rect,
    cancel: Rect,
    start: Rect,
}

impl VideoLayout {
    fn new(area: Rect) -> Self {
        let pw = 404.min((area.w - 16).max(240));
        let ph = 392;
        let p = Rect::new(
            (area.x + (area.w - pw) / 2).max(area.x + 8),
            (area.y + (area.h - ph) / 2).max(area.y + 8),
            pw,
            ph,
        );
        let x0 = p.x + 24;
        let inner = pw - 48;
        let mut fps = [(0u32, Rect::default()); 4];
        for (i, v) in VIDEO_FPS.iter().enumerate() {
            fps[i] = (*v, Rect::new(x0 + i as i32 * 82, p.y + 78, 74, CHIP_H));
        }
        let mut quality = [(Quality::Low, Rect::default()); 3];
        for (i, q) in Quality::ALL.iter().enumerate() {
            quality[i] = (*q, Rect::new(x0 + i as i32 * 96, p.y + 144, 88, CHIP_H));
        }
        let sys = Rect::new(x0, p.y + 190, inner, 30);
        let mic = Rect::new(x0, p.y + 224, inner, 30);
        let toolbar = Rect::new(x0, p.y + 258, inner, 30);
        let by = p.y + ph - 56;
        let start = Rect::new(p.x + pw - 24 - 104, by, 104, BTN_H);
        let cancel = Rect::new(start.x - 10 - 84, by, 84, BTN_H);
        Self {
            panel: p,
            fps,
            quality,
            sys,
            mic,
            toolbar,
            cancel,
            start,
        }
    }
}

struct SimpleLayout {
    panel: Rect,
    text: Rect,
    wrap: Rect,
    copy: Option<Rect>,
    ok: Rect,
}

impl SimpleLayout {
    fn new(area: Rect, pw: i32, ph: i32, with_copy: bool) -> Self {
        let pw = pw.min((area.w - 16).max(240));
        let p = Rect::new(
            (area.x + (area.w - pw) / 2).max(area.x + 8),
            (area.y + (area.h - ph) / 2).max(area.y + 8),
            pw,
            ph,
        );
        let text = Rect::new(p.x + 24, p.y + 54, pw - 48, 84);
        let wrap = Rect::new(text.x + 8, text.y + 8, text.w - 16, text.h - 16);
        let by = p.y + ph - 56;
        let ok = Rect::new(p.x + pw - 24 - 84, by, 84, BTN_H);
        let copy = if with_copy {
            Some(Rect::new(ok.x - 10 - 96, by, 96, BTN_H))
        } else {
            None
        };
        Self {
            panel: p,
            text,
            wrap,
            copy,
            ok,
        }
    }
}

// ───────────────────────────── 弹窗命中 ─────────────────────────────

/// 返回覆盖层坐标 `(x, y)` 命中的弹窗控件；未命中返回 `None`（点击穿透无效，不关闭弹窗）。
/// `area` 为弹窗所在显示器在覆盖层内的局部矩形（多显示器时按选区所在屏幕居中）。
pub(crate) fn dialog_hit(area: Rect, dialog: &Dialog, x: i32, y: i32) -> Option<super::DlgHit> {
    use super::DlgHit;
    match dialog {
        Dialog::Gif(_) => {
            let l = GifLayout::new(area);
            for (v, r) in l.fps.iter() {
                if r.contains(x, y) {
                    return Some(DlgHit::GifFps(*v));
                }
            }
            for (q, r) in l.quality.iter() {
                if r.contains(x, y) {
                    return Some(DlgHit::GifQuality(*q));
                }
            }
            if l.start.contains(x, y) {
                return Some(DlgHit::Start);
            }
            if l.cancel.contains(x, y) {
                return Some(DlgHit::Cancel);
            }
            None
        }
        Dialog::Video(_) => {
            let l = VideoLayout::new(area);
            for (v, r) in l.fps.iter() {
                if r.contains(x, y) {
                    return Some(DlgHit::VidFps(*v));
                }
            }
            for (q, r) in l.quality.iter() {
                if r.contains(x, y) {
                    return Some(DlgHit::VidQuality(*q));
                }
            }
            if l.sys.contains(x, y) {
                return Some(DlgHit::VidSys);
            }
            if l.mic.contains(x, y) {
                return Some(DlgHit::VidMic);
            }
            if l.toolbar.contains(x, y) {
                return Some(DlgHit::VidToolbar);
            }
            if l.start.contains(x, y) {
                return Some(DlgHit::Start);
            }
            if l.cancel.contains(x, y) {
                return Some(DlgHit::Cancel);
            }
            None
        }
        Dialog::Qr { text, .. } | Dialog::Ocr { text, .. } => {
            let l = SimpleLayout::new(area, 440, 244, text.is_some());
            if l.ok.contains(x, y) {
                return Some(DlgHit::Ok);
            }
            if let Some(c) = l.copy {
                if c.contains(x, y) {
                    return Some(DlgHit::CopyText);
                }
            }
            None
        }
        Dialog::Message { .. } => {
            let l = SimpleLayout::new(area, 400, 206, false);
            if l.ok.contains(x, y) {
                return Some(DlgHit::Ok);
            }
            None
        }
    }
}

// ───────────────────────────── 弹窗绘制 ─────────────────────────────

pub(crate) fn paint_dialog(hdc: HDC, area: Rect, dialog: &Dialog, accent: u32, cursor: (i32, i32)) {
    match dialog {
        Dialog::Gif(d) => {
            let l = GifLayout::new(area);
            let p = l.panel;
            draw_panel(hdc, p, accent, "录制 GIF");
            draw_label(hdc, p.x + 24, p.y + 58, "帧率");
            for (v, r) in l.fps.iter() {
                draw_chip(
                    hdc,
                    *r,
                    &format!("{v} FPS"),
                    *v == d.fps,
                    accent,
                    hovered(*r, cursor),
                );
            }
            draw_label(hdc, p.x + 24, p.y + 126, "图像质量");
            for (q, r) in l.quality.iter() {
                draw_chip(
                    hdc,
                    *r,
                    q.label(),
                    *q == d.quality,
                    accent,
                    hovered(*r, cursor),
                );
            }
            draw_button(
                hdc,
                l.cancel,
                "取消",
                false,
                accent,
                hovered(l.cancel, cursor),
            );
            draw_button(
                hdc,
                l.start,
                "开始录制",
                true,
                accent,
                hovered(l.start, cursor),
            );
        }
        Dialog::Video(d) => {
            let l = VideoLayout::new(area);
            let p = l.panel;
            draw_panel(hdc, p, accent, "录制视频");
            draw_label(hdc, p.x + 24, p.y + 56, "帧率");
            for (v, r) in l.fps.iter() {
                draw_chip(
                    hdc,
                    *r,
                    &format!("{v} FPS"),
                    *v == d.fps,
                    accent,
                    hovered(*r, cursor),
                );
            }
            draw_label(hdc, p.x + 24, p.y + 122, "视频质量");
            for (q, r) in l.quality.iter() {
                draw_chip(
                    hdc,
                    *r,
                    q.label(),
                    *q == d.quality,
                    accent,
                    hovered(*r, cursor),
                );
            }
            draw_toggle_row(
                hdc,
                l.sys,
                "录制电脑音频（系统声音）",
                d.sys_audio,
                accent,
                hovered(l.sys, cursor),
            );
            draw_toggle_row(
                hdc,
                l.mic,
                "录制麦克风",
                d.mic,
                accent,
                hovered(l.mic, cursor),
            );
            draw_toggle_row(
                hdc,
                l.toolbar,
                "录制时显示工具栏",
                d.show_toolbar,
                accent,
                hovered(l.toolbar, cursor),
            );
            text_at(
                hdc,
                p.x + 24,
                p.y + 296,
                "不显示工具栏时，可按 F9 或单击托盘图标停止录制",
                11,
                COL_TEXT_DIM,
                400,
            );
            draw_button(
                hdc,
                l.cancel,
                "取消",
                false,
                accent,
                hovered(l.cancel, cursor),
            );
            draw_button(
                hdc,
                l.start,
                "开始录制",
                true,
                accent,
                hovered(l.start, cursor),
            );
        }
        Dialog::Qr { text, copied } => {
            let l = SimpleLayout::new(area, 440, 244, text.is_some());
            let p = l.panel;
            draw_panel(hdc, p, accent, "识别二维码");
            match text {
                Some(t) => {
                    round_rect(
                        hdc,
                        l.text,
                        8,
                        Some(rgb(0x0F141F)),
                        Some((COL_CHIP_BORDER, 1)),
                    );
                    text_block(hdc, l.wrap, &short_display(t), 13, COL_TEXT, 500);
                    if *copied {
                        text_at(hdc, p.x + 24, p.y + 158, "已复制到剪贴板", 12, accent, 600);
                    }
                    if let Some(c) = l.copy {
                        draw_button(hdc, c, "复制文本", false, accent, hovered(c, cursor));
                    }
                }
                None => {
                    text_at(
                        hdc,
                        p.x + 24,
                        p.y + 66,
                        "未在当前截图中识别到二维码。",
                        13,
                        COL_TEXT_DIM,
                        500,
                    );
                }
            }
            draw_button(hdc, l.ok, "确定", true, accent, hovered(l.ok, cursor));
        }
        Dialog::Ocr { text, copied } => {
            let l = SimpleLayout::new(area, 480, 300, text.is_some());
            let p = l.panel;
            draw_panel(hdc, p, accent, "OCR 识别文字");
            match text {
                Some(t) if !t.trim().is_empty() => {
                    round_rect(
                        hdc,
                        l.text,
                        8,
                        Some(rgb(0x0F141F)),
                        Some((COL_CHIP_BORDER, 1)),
                    );
                    text_block(hdc, l.wrap, &short_display(t), 13, COL_TEXT, 500);
                    if *copied {
                        text_at(hdc, p.x + 24, p.y + 158, "已复制到剪贴板", 12, accent, 600);
                    }
                    if let Some(c) = l.copy {
                        draw_button(hdc, c, "复制文本", false, accent, hovered(c, cursor));
                    }
                }
                Some(_) => {
                    text_at(
                        hdc,
                        p.x + 24,
                        p.y + 66,
                        "未在当前截图中识别到文字。",
                        13,
                        COL_TEXT_DIM,
                        500,
                    );
                }
                None => {
                    text_at(
                        hdc,
                        p.x + 24,
                        p.y + 66,
                        "正在识别文字…",
                        13,
                        COL_TEXT_DIM,
                        500,
                    );
                }
            }
            draw_button(hdc, l.ok, "确定", true, accent, hovered(l.ok, cursor));
        }
        Dialog::Message { title, text } => {
            let l = SimpleLayout::new(area, 400, 206, false);
            draw_panel(hdc, l.panel, accent, title);
            if l.wrap.w > 0 && l.wrap.h > 0 {
                text_block(hdc, l.wrap, &short_display(text), 13, COL_TEXT, 500);
            }
            draw_button(hdc, l.ok, "确定", true, accent, hovered(l.ok, cursor));
        }
    }
}

// ───────────────────────────── 工具栏二级菜单 ─────────────────────────────

fn popup_column(
    anchor: Rect,
    item_w: i32,
    item_h: i32,
    count: i32,
    area: Rect,
    right_align: bool,
) -> ([Rect; 2], Rect) {
    let pad = 6;
    let w = item_w + pad * 2;
    let h = count * item_h + (count - 1) * 2 + pad * 2;
    let min_x = area.x + 8;
    let mut x = if right_align {
        anchor.right() - w
    } else {
        anchor.x
    };
    x = x.clamp(min_x, (area.right() - w - 8).max(min_x));
    let min_y = area.y + 8;
    let mut y = anchor.bottom() + 8;
    if y + h > area.bottom() - 8 {
        y = anchor.y - h - 8;
    }
    y = y.clamp(min_y, (area.bottom() - h - 8).max(min_y));
    let panel = Rect::new(x, y, w, h);
    let r0 = Rect::new(x + pad, y + pad, item_w, item_h);
    let r1 = Rect::new(x + pad, y + pad + item_h + 2, item_w, item_h);
    ([r0, r1], panel)
}

/// 截图工具栏末尾「更多」菜单几何：基于工具栏所在显示器范围计算两个选项矩形与面板矩形。
pub(crate) fn more_menu_geom(layout: &ToolbarLayout, area: Rect) -> ([Rect; 2], Rect) {
    let anchor = if layout.valid && layout.items[17].w > 0 {
        layout.items[17]
    } else {
        layout.bar
    };
    popup_column(anchor, 128, 32, 2, area, true)
}

/// 长截图按钮下拉菜单几何：竖向长截图 / 横向长截图。
pub(crate) fn long_menu_geom(layout: &ToolbarLayout, area: Rect) -> ([Rect; 2], Rect) {
    let anchor = if layout.valid && layout.items[9].w > 0 {
        layout.items[9]
    } else {
        layout.bar
    };
    popup_column(anchor, 136, 32, 2, area, false)
}

pub(crate) fn draw_two_item_menu(
    hdc: HDC,
    geom: &([Rect; 2], Rect),
    labels: [&str; 2],
    accent: u32,
    cursor: (i32, i32),
) {
    let (items, panel) = geom;
    round_rect(hdc, panel.offset(0, 4), 10, Some(rgb(0x05070C)), None);
    round_rect(
        hdc,
        *panel,
        9,
        Some(rgb(0x141A26)),
        Some((rgb(0x2F3C54), 1)),
    );
    for (i, r) in items.iter().enumerate() {
        let hov = r.contains(cursor.0, cursor.1);
        let bg = if hov {
            Some(crate::gdi::mix(rgb(0x141A26), accent, 0.30))
        } else {
            None
        };
        if let Some(c) = bg {
            round_rect(hdc, *r, 6, Some(c), None);
        }
        let fg = if hov { rgb(0xFFFFFF) } else { rgb(0xD5DBE7) };
        text_in_rect(hdc, *r, labels[i], 13, fg, 600, 1, 1, false);
    }
}
