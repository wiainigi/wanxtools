//! Direct2D 绘制：把 `scene` 中的视觉状态转换为 GPU 加速的矢量绘制指令。

use super::scene::{
    self, ClickAnim, FIND_DISMISS_DURATION, FIND_FOCUS_DURATION, FindAnim, OSD_DURATION,
    OSD_FADE_IN, OSD_FADE_OUT, OsdAnim, Palette3, Rgba, TrailPoint, click_duration, hash01,
};
use super::{MonitorBox, OsdKind};
use crate::settings::{ClickEffectStyle, TrailStyle};
use std::cell::RefCell;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
    D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_SOLID, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
    D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2, D2D1_LINE_JOIN_ROUND,
    D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES,
    ID2D1Brush, ID2D1Factory, ID2D1Factory1, ID2D1RadialGradientBrush, ID2D1RenderTarget,
    ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_MEASURING_MODE_NATURAL, IDWriteTextFormat,
};
use windows_numerics::Vector2;

const TAU: f32 = std::f32::consts::TAU;

fn d2d_color(c: Rgba) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
}

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

fn ease_out_quad(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t) * (1.0 - t)
}

pub(crate) struct Painter<'a> {
    pub rt: &'a ID2D1RenderTarget,
    pub factory: &'a ID2D1Factory1,
    pub brush: &'a ID2D1SolidColorBrush,
    pub round_stroke: &'a ID2D1StrokeStyle,
    pub text_left: Option<&'a IDWriteTextFormat>,
    pub text_right: Option<&'a IDWriteTextFormat>,
    /// 荧光笔柔光画刷缓存（半径与颜色不变时复用，仅更新圆心）。
    pub hl_cache: &'a RefCell<HighlightBrushCache>,
    /// 光球径向渐变画刷缓存（按量化颜色复用，动态更新圆心 / 半径 / 不透明度）。
    pub orb_cache: &'a RefCell<OrbBrushCache>,
}

/// 光球径向渐变画刷缓存：按量化 RGB 颜色复用渐变画刷，避免每个光球每帧重建资源。
pub(crate) struct OrbBrushCache {
    entries: Vec<(u32, ID2D1RadialGradientBrush)>,
}

impl OrbBrushCache {
    pub(crate) fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

/// 荧光笔柔光径向渐变画刷缓存。
pub(crate) struct HighlightBrushCache {
    key: Option<([u32; 4], u32)>,
    brush: Option<ID2D1RadialGradientBrush>,
}

impl HighlightBrushCache {
    pub(crate) fn new() -> Self {
        Self {
            key: None,
            brush: None,
        }
    }
}

/// 叠加层逐帧绘制复用缓冲：避免每帧为轨迹采样与粒子列表分配堆内存。
#[derive(Default)]
pub(crate) struct DrawScratch {
    trail: Vec<TrailPoint>,
    particles: Vec<TrailParticle>,
}

/// 径向渐变停止点常用的栈上限（各特效最多 5 个）。
const RADIAL_STACK_STOPS: usize = 8;
/// 多边形顶点的栈上限（玻璃碎片 ≤ 4、电路折线 ≤ 7）。
const POLYGON_STACK_POINTS: usize = 16;
/// HUD 文本 UTF-16 的栈缓冲上限（标签 / 数值远小于该长度）。
const TEXT_STACK_UNITS: usize = 64;

impl<'a> Painter<'a> {
    fn set(&self, c: Rgba) {
        unsafe { self.brush.SetColor(&d2d_color(c)) };
    }

    fn fill_ellipse(&self, x: f32, y: f32, rx: f32, ry: f32, color: Rgba) {
        if rx <= 0.0 || ry <= 0.0 || color.a <= 0.002 {
            return;
        }
        self.set(color);
        let e = D2D1_ELLIPSE {
            point: Vector2 { X: x, Y: y },
            radiusX: rx,
            radiusY: ry,
        };
        unsafe { self.rt.FillEllipse(&e, self.brush) };
    }

    fn stroke_ellipse(&self, x: f32, y: f32, r: f32, width: f32, color: Rgba) {
        if r <= 0.0 || width <= 0.0 || color.a <= 0.002 {
            return;
        }
        self.set(color);
        let e = D2D1_ELLIPSE {
            point: Vector2 { X: x, Y: y },
            radiusX: r,
            radiusY: r,
        };
        unsafe {
            self.rt
                .DrawEllipse(&e, self.brush, width, self.round_stroke)
        };
    }

    fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: Rgba) {
        if width <= 0.0 || color.a <= 0.002 {
            return;
        }
        self.set(color);
        unsafe {
            self.rt.DrawLine(
                Vector2 { X: x1, Y: y1 },
                Vector2 { X: x2, Y: y2 },
                self.brush,
                width,
                self.round_stroke,
            )
        };
    }

    fn fill_rect(&self, l: f32, t: f32, r: f32, b: f32, color: Rgba) {
        if color.a <= 0.002 || r <= l || b <= t {
            return;
        }
        self.set(color);
        let rect = D2D_RECT_F {
            left: l,
            top: t,
            right: r,
            bottom: b,
        };
        unsafe { self.rt.FillRectangle(&rect, self.brush) };
    }

    fn fill_round_rect(&self, l: f32, t: f32, r: f32, b: f32, radius: f32, color: Rgba) {
        if color.a <= 0.002 || r <= l || b <= t {
            return;
        }
        self.set(color);
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: l,
                top: t,
                right: r,
                bottom: b,
            },
            radiusX: radius.min((r - l) * 0.5).max(0.0),
            radiusY: radius.min((b - t) * 0.5).max(0.0),
        };
        unsafe { self.rt.FillRoundedRectangle(&rr, self.brush) };
    }

    fn stroke_round_rect(
        &self,
        l: f32,
        t: f32,
        r: f32,
        b: f32,
        radius: f32,
        width: f32,
        color: Rgba,
    ) {
        if color.a <= 0.002 || r <= l || b <= t {
            return;
        }
        self.set(color);
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: l,
                top: t,
                right: r,
                bottom: b,
            },
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.rt
                .DrawRoundedRectangle(&rr, self.brush, width, self.round_stroke)
        };
    }

    /// 径向渐变的圆形光晕；`stops` 为 `(位置 0–1, 颜色)`。
    /// 停止点优先写入栈数组，避免每次绘制分配临时 `Vec`。
    fn radial(&self, x: f32, y: f32, radius: f32, stops: &[(f32, Rgba)]) {
        if radius <= 0.0 || stops.len() < 2 {
            return;
        }
        if stops.iter().all(|(_, c)| c.a <= 0.002) {
            return;
        }
        let mut stack = [D2D1_GRADIENT_STOP {
            position: 0.0,
            color: D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            },
        }; RADIAL_STACK_STOPS];
        let heap: Vec<D2D1_GRADIENT_STOP>;
        let d2d_stops: &[D2D1_GRADIENT_STOP] = if stops.len() <= RADIAL_STACK_STOPS {
            for (slot, (pos, c)) in stack.iter_mut().zip(stops.iter()) {
                *slot = D2D1_GRADIENT_STOP {
                    position: pos.clamp(0.0, 1.0),
                    color: d2d_color(*c),
                };
            }
            &stack[..stops.len()]
        } else {
            heap = stops
                .iter()
                .map(|(pos, c)| D2D1_GRADIENT_STOP {
                    position: pos.clamp(0.0, 1.0),
                    color: d2d_color(*c),
                })
                .collect();
            &heap
        };
        unsafe {
            let Ok(collection) = self.rt.CreateGradientStopCollection(
                d2d_stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            ) else {
                return;
            };
            let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                center: Vector2 { X: x, Y: y },
                gradientOriginOffset: Vector2 { X: 0.0, Y: 0.0 },
                radiusX: radius,
                radiusY: radius,
            };
            let Ok(brush) = self.rt.CreateRadialGradientBrush(&props, None, &collection) else {
                return;
            };
            let e = D2D1_ELLIPSE {
                point: Vector2 { X: x, Y: y },
                radiusX: radius,
                radiusY: radius,
            };
            self.rt.FillEllipse(&e, &brush);
        }
    }

    /// 荧光笔柔光：与 `radial` 同形，但半径与颜色不变时复用缓存的 GPU 画刷，仅移动圆心。
    fn highlight_radial(&self, x: f32, y: f32, radius: f32, color: Rgba) {
        if radius <= 0.0 || color.a <= 0.002 {
            return;
        }
        let key = (
            [
                color.r.to_bits(),
                color.g.to_bits(),
                color.b.to_bits(),
                color.a.to_bits(),
            ],
            radius.to_bits(),
        );
        let mut cache = self.hl_cache.borrow_mut();
        if cache.key != Some(key) || cache.brush.is_none() {
            let stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: d2d_color(color),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.86,
                    color: d2d_color(color),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: d2d_color(color.with_alpha(0.0)),
                },
            ];
            unsafe {
                let Ok(collection) = self.rt.CreateGradientStopCollection(
                    &stops,
                    D2D1_GAMMA_2_2,
                    D2D1_EXTEND_MODE_CLAMP,
                ) else {
                    cache.key = None;
                    cache.brush = None;
                    return;
                };
                let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                    center: Vector2 { X: x, Y: y },
                    gradientOriginOffset: Vector2 { X: 0.0, Y: 0.0 },
                    radiusX: radius,
                    radiusY: radius,
                };
                let Ok(brush) = self.rt.CreateRadialGradientBrush(&props, None, &collection) else {
                    cache.key = None;
                    cache.brush = None;
                    return;
                };
                cache.key = Some(key);
                cache.brush = Some(brush);
            }
        } else if let Some(brush) = &cache.brush {
            unsafe {
                brush.SetCenter(Vector2 { X: x, Y: y });
            }
        }
        if let Some(brush) = &cache.brush {
            let e = D2D1_ELLIPSE {
                point: Vector2 { X: x, Y: y },
                radiusX: radius,
                radiusY: radius,
            };
            unsafe { self.rt.FillEllipse(&e, brush) };
        }
    }

    /// 光球：白热核心 + 彩色柔光晕的径向渐变球体；按颜色复用画刷，
    /// 每次仅更新圆心、半径与整体不透明度。
    fn orb_glow(&self, x: f32, y: f32, radius: f32, color: Rgba, opacity: f32) {
        if radius <= 0.0 || opacity <= 0.002 {
            return;
        }
        let q = |v: f32| (v.clamp(0.0, 1.0) * 15.0).round() as u32;
        let (qr, qg, qb) = (q(color.r), q(color.g), q(color.b));
        let key = (qr << 8) | (qg << 4) | qb;
        let base = Rgba::new(qr as f32 / 15.0, qg as f32 / 15.0, qb as f32 / 15.0, 1.0);
        let mut cache = self.orb_cache.borrow_mut();
        let idx = match cache.entries.iter().position(|(k, _)| *k == key) {
            Some(i) => i,
            None => {
                // 调色板插值产生的量化颜色有限；超过上限时整体清空重建，保持常驻有界。
                if cache.entries.len() >= 48 {
                    cache.entries.clear();
                }
                let stops = [
                    D2D1_GRADIENT_STOP {
                        position: 0.0,
                        color: d2d_color(base.lighten(0.78).with_alpha(0.95)),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 0.32,
                        color: d2d_color(base.lighten(0.28).with_alpha(0.72)),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 0.66,
                        color: d2d_color(base.with_alpha(0.24)),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 1.0,
                        color: d2d_color(base.with_alpha(0.0)),
                    },
                ];
                unsafe {
                    let Ok(collection) = self.rt.CreateGradientStopCollection(
                        &stops,
                        D2D1_GAMMA_2_2,
                        D2D1_EXTEND_MODE_CLAMP,
                    ) else {
                        return;
                    };
                    let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                        center: Vector2 { X: x, Y: y },
                        gradientOriginOffset: Vector2 { X: 0.0, Y: 0.0 },
                        radiusX: radius,
                        radiusY: radius,
                    };
                    let Ok(brush) = self.rt.CreateRadialGradientBrush(&props, None, &collection)
                    else {
                        return;
                    };
                    let i = cache.entries.len();
                    cache.entries.push((key, brush));
                    i
                }
            }
        };
        let brush = &cache.entries[idx].1;
        unsafe {
            brush.SetCenter(Vector2 { X: x, Y: y });
            brush.SetRadiusX(radius);
            brush.SetRadiusY(radius);
            brush.SetOpacity(opacity);
            let e = D2D1_ELLIPSE {
                point: Vector2 { X: x, Y: y },
                radiusX: radius,
                radiusY: radius,
            };
            self.rt.FillEllipse(&e, brush);
        }
    }

    fn polygon(&self, pts: &[(f32, f32)], color: Rgba, stroke_width: f32, closed: bool) {
        if pts.len() < 2 || color.a <= 0.002 {
            return;
        }
        let mut stack = [Vector2 { X: 0.0, Y: 0.0 }; POLYGON_STACK_POINTS];
        let heap: Vec<Vector2>;
        let vecs: &[Vector2] = if pts.len() <= POLYGON_STACK_POINTS {
            for (slot, (x, y)) in stack.iter_mut().zip(pts.iter()) {
                *slot = Vector2 { X: *x, Y: *y };
            }
            &stack[..pts.len()]
        } else {
            heap = pts.iter().map(|(x, y)| Vector2 { X: *x, Y: *y }).collect();
            &heap
        };
        unsafe {
            let Ok(geo) = self.factory.CreatePathGeometry() else {
                return;
            };
            let Ok(sink) = geo.Open() else {
                return;
            };
            sink.BeginFigure(vecs[0], D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLines(&vecs[1..]);
            sink.EndFigure(if closed {
                D2D1_FIGURE_END_CLOSED
            } else {
                D2D1_FIGURE_END_OPEN
            });
            let _ = sink.Close();
            self.set(color);
            if stroke_width > 0.0 {
                let _ = self
                    .rt
                    .DrawGeometry(&geo, self.brush, stroke_width, self.round_stroke);
            } else {
                let _ = self.rt.FillGeometry(&geo, self.brush, None::<&ID2D1Brush>);
            }
        }
    }

    fn text(&self, text: &str, rect: D2D_RECT_F, right: bool, color: Rgba) {
        let format = if right {
            self.text_right
        } else {
            self.text_left
        };
        let Some(format) = format else { return };
        if color.a <= 0.002 {
            return;
        }
        let mut stack = [0u16; TEXT_STACK_UNITS];
        let heap: Vec<u16>;
        let wide: &[u16] = {
            let mut len = 0usize;
            let mut overflow = false;
            for unit in text.encode_utf16() {
                if len < TEXT_STACK_UNITS {
                    stack[len] = unit;
                    len += 1;
                } else {
                    overflow = true;
                    break;
                }
            }
            if overflow {
                heap = text.encode_utf16().collect();
                &heap
            } else {
                &stack[..len]
            }
        };
        self.set(color);
        unsafe {
            self.rt.DrawText(
                wide,
                format,
                &rect,
                self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
}

/// 创建圆头描边样式（供直线 / 几何图形复用）。
pub(crate) fn create_round_stroke(factory: &ID2D1Factory1) -> Option<ID2D1StrokeStyle> {
    let props = D2D1_STROKE_STYLE_PROPERTIES {
        startCap: D2D1_CAP_STYLE_ROUND,
        endCap: D2D1_CAP_STYLE_ROUND,
        dashCap: D2D1_CAP_STYLE_ROUND,
        lineJoin: D2D1_LINE_JOIN_ROUND,
        miterLimit: 1.0,
        dashStyle: D2D1_DASH_STYLE_SOLID,
        dashOffset: 0.0,
    };
    let base: &ID2D1Factory = factory;
    unsafe { base.CreateStrokeStyle(&props, None).ok() }
}

/// 创建 HUD 用 DirectWrite 格式（主标签小号半粗、数值更小常规）；失败时静默降级为无文字 HUD。
pub(crate) fn create_text_formats(
    dwrite: &windows::Win32::Graphics::DirectWrite::IDWriteFactory,
    scale: f32,
) -> Option<(
    windows::Win32::Graphics::DirectWrite::IDWriteTextFormat,
    windows::Win32::Graphics::DirectWrite::IDWriteTextFormat,
)> {
    use windows::Win32::Graphics::DirectWrite::{
        DWRITE_FONT_WEIGHT_NORMAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    };
    use windows::core::HSTRING;
    let label_size = 12.5 * scale;
    let value_size = 10.5 * scale;
    let family = HSTRING::from("Microsoft YaHei UI");
    let locale = HSTRING::from("zh-CN");
    unsafe {
        let left = dwrite
            .CreateTextFormat(
                &family,
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                label_size,
                &locale,
            )
            .ok()?;
        let _ = left.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        let _ = left.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let right = dwrite
            .CreateTextFormat(
                &family,
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                value_size,
                &locale,
            )
            .ok()?;
        let _ = right.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
        let _ = right.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        Some((left, right))
    }
}

pub(crate) fn draw_scene(painter: &Painter<'_>, scene: &scene::Scene, scratch: &mut DrawScratch) {
    if scene.paused {
        return;
    }
    let s = scene.scale;
    let settings = &scene.settings;

    // 1. 荧光笔
    if settings.highlighter_enabled {
        if let Some((x, y)) = scene.cursor {
            // 配置项为“透明度”（数值越大越透明），绘制使用的不透明度为其补值。
            let alpha = (100 - settings.highlighter_alpha) as f32 / 100.0;
            let radius = settings.highlighter_radius as f32;
            let color = Rgba::hex(&settings.highlighter_color, alpha);
            if alpha > 0.002 {
                painter.fill_ellipse(x, y, radius, radius, color);
                // 轻微外缘柔光，让圆形区域更自然（缓存画刷，仅随光标移动圆心）。
                painter.highlight_radial(x, y, radius, color);
            }
        }
    }

    // 2. 鼠标轨迹
    if settings.trail_enabled && (!scene.trail.is_empty() || !scene.trail_marks.is_empty()) {
        draw_trail(painter, scene, scratch);
    }

    // 3. 点击特效
    for click in &scene.clicks {
        draw_click(painter, scene, click);
    }

    // 4. 寻找鼠标（遮罩与高亮圈，位于点击 / 轨迹之上）
    if let Some(find) = &scene.find {
        draw_find(painter, scene, find);
    }

    // 5. OSD HUD
    if let Some(osd) = &scene.osd {
        draw_osd(painter, scene, osd);
    }
    let _ = s;
}

// ───────────────────────────── 轨迹 ─────────────────────────────

fn trail_u(trail: &std::collections::VecDeque<TrailPoint>, point: &TrailPoint) -> f32 {
    let (Some(front), Some(back)) = (trail.front(), trail.back()) else {
        return 1.0;
    };
    let span = back.seq.wrapping_sub(front.seq) as f32;
    if span <= 0.0 {
        1.0
    } else {
        (point.seq.wrapping_sub(front.seq) as f32 / span).clamp(0.0, 1.0)
    }
}

fn draw_trail(painter: &Painter<'_>, scene: &scene::Scene, scratch: &mut DrawScratch) {
    let now = scene.now;
    let s = scene.scale;
    let colors = &scene.settings.trail_colors;
    let style = scene.settings.trail_style;
    let lifetime = scene.settings.trail_lifetime_secs().max(0.05);
    // 每帧解析一次调色板并复用采样缓冲，逐段 / 逐粒子取色不再分配内存。
    let palette = Palette3::from_hexes(colors);
    scratch.trail.clear();
    scratch.trail.extend(scene.trail.iter().copied());
    let points = &scratch.trail;
    if points.is_empty() && scene.trail_marks.is_empty() {
        return;
    }
    // 轨迹粒子固定留在出生点，随寿命淡出/原地消失，不做向鼠标位置的聚拢。
    let follow = |p: &TrailPoint, _age: f64| (p.x, p.y);

    match style {
        TrailStyle::Streak => {
            for pair in points.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                let age_a = (now - a.t).max(0.0);
                let age_b = (now - b.t).max(0.0);
                if age_b >= lifetime {
                    continue;
                }
                let kb = (1.0 - age_b / lifetime).clamp(0.0, 1.0) as f32;
                let (ax, ay) = follow(&a, age_a);
                let (bx, by) = follow(&b, age_b);
                let u = trail_u(&scene.trail, &b);
                let col = palette.at(u);
                let mx = (ax + bx) * 0.5;
                let my = (ay + by) * 0.5;
                // 外层柔光 + 中层彩带 + 内层高亮芯。
                painter.line(
                    ax,
                    ay,
                    bx,
                    by,
                    (8.0 + 8.0 * kb) * s,
                    col.with_alpha(0.10 * kb),
                );
                painter.line(
                    ax,
                    ay,
                    bx,
                    by,
                    (3.2 + 4.6 * kb) * s,
                    col.with_alpha(0.46 * kb),
                );
                painter.line(
                    mx,
                    my,
                    bx,
                    by,
                    (1.2 + 2.2 * kb) * s,
                    col.lighten(0.55).with_alpha(0.92 * kb),
                );
            }
            if let Some(last) = points.last() {
                let age = (now - last.t).max(0.0);
                if age < lifetime {
                    let k = (1.0 - age / lifetime) as f32;
                    let (hx, hy) = follow(last, age);
                    let col = palette.at(1.0).lighten(0.4);
                    painter.radial(
                        hx,
                        hy,
                        14.0 * s * k.max(0.25),
                        &[
                            (0.0, col.with_alpha(0.85 * k)),
                            (0.35, col.with_alpha(0.35 * k)),
                            (1.0, col.with_alpha(0.0)),
                        ],
                    );
                }
            }
        }
        TrailStyle::Lightning => {
            let flicker = (now * 32.0) as u32;
            for pair in points.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                let age_b = (now - b.t).max(0.0);
                if age_b >= lifetime {
                    continue;
                }
                let age_a = (now - a.t).max(0.0);
                let k = (1.0 - age_b / lifetime) as f32;
                let (ax, ay) = follow(&a, age_a);
                let (bx, by) = follow(&b, age_b);
                let u = trail_u(&scene.trail, &b);
                let col = palette.at(u);
                let dx = bx - ax;
                let dy = by - ay;
                let dist = (dx * dx + dy * dy).sqrt();
                if dist < 0.5 {
                    continue;
                }
                let nx = -dy / dist;
                let ny = dx / dist;
                let segs = ((dist / (14.0 * s)).ceil() as usize).clamp(2, 4);
                let amp = (9.0 * k + 2.0) * s;
                let mut prev = (ax, ay);
                for seg in 1..=segs {
                    let t = seg as f32 / segs as f32;
                    let jitter = if seg == segs {
                        0.0
                    } else {
                        (hash01(b.seq, seg as u32, flicker & 0x3f) - 0.5) * 2.0 * amp
                    };
                    let px = ax + dx * t + nx * jitter;
                    let py = ay + dy * t + ny * jitter;
                    painter.line(
                        prev.0,
                        prev.1,
                        px,
                        py,
                        (4.5 + 3.0 * k) * s,
                        col.with_alpha(0.16 * k),
                    );
                    painter.line(
                        prev.0,
                        prev.1,
                        px,
                        py,
                        (1.4 + 1.4 * k) * s,
                        col.lighten(0.35).with_alpha(0.92 * k),
                    );
                    prev = (px, py);
                }
            }
        }
        TrailStyle::Bubbles => {
            // 气泡：沿轨迹等距生成的持久标记，随存活时间上浮、轻微摆动并长大，
            // 半透明球膜 + 柔光外晕 + 玻璃环 + 双高光，逐帧仅按年龄计算状态。
            for mark in &scene.trail_marks {
                let age = (now - mark.t).max(0.0);
                if age >= lifetime {
                    continue;
                }
                let grow = (age / lifetime).clamp(0.0, 1.0) as f32;
                let k = 1.0 - grow;
                let fade_in = smoothstep((age / 0.06) as f32);
                let alpha = fade_in * k.powf(1.15);
                if alpha <= 0.01 {
                    continue;
                }
                let col = palette.at(k);
                let phase = hash01(mark.seed, 0x51, 7) * TAU;
                let sway = ((age * 7.5) as f32 + phase).sin() * (1.9 * grow) * s;
                let rise = (age as f32) * 26.0 * s;
                let bx = mark.x + sway;
                let by = mark.y - rise;
                let r = (2.6 + 7.2 * grow.powf(0.8)) * s;
                // 外晕与球膜（低透明度保持通透）。
                painter.fill_ellipse(
                    bx,
                    by,
                    r * 1.22,
                    r * 1.22,
                    col.lighten(0.12).with_alpha(0.06 * alpha),
                );
                painter.fill_ellipse(bx, by, r, r, col.with_alpha(0.08 * alpha));
                // 玻璃环：随气泡变大略微加粗。
                painter.stroke_ellipse(
                    bx,
                    by,
                    r,
                    (0.95 + 0.55 * grow) * s,
                    col.lighten(0.35).with_alpha(0.74 * alpha),
                );
                // 左上主高光与右下反光点。
                let hr = r * (0.17 + 0.05 * grow);
                painter.fill_ellipse(
                    bx - r * 0.36,
                    by - r * 0.36,
                    hr * 1.05,
                    hr * 0.72,
                    Rgba::new(1.0, 1.0, 1.0, 0.68 * alpha),
                );
                painter.fill_ellipse(
                    bx + r * 0.34,
                    by + r * 0.32,
                    hr * 0.44,
                    hr * 0.44,
                    Rgba::new(1.0, 1.0, 1.0, 0.32 * alpha),
                );
            }
        }
        // 电火花粒子（按样式名称选用）。
        TrailStyle::Tesla => draw_trail_particles(
            painter,
            scene,
            &palette,
            points,
            TrailParticleKind::TeslaSpark,
            lifetime,
            &mut scratch.particles,
        ),
        TrailStyle::Orbs => {
            // 光球：每个标记为柔和径向渐变球体（白热核心 → 彩色光晕 → 透明边缘），
            // 新生时紧凑明亮，随年龄缓慢上浮、轻微摆动、扩散并淡出。
            for mark in &scene.trail_marks {
                let age = (now - mark.t).max(0.0);
                if age >= lifetime {
                    continue;
                }
                let grow = (age / lifetime).clamp(0.0, 1.0) as f32;
                let k = 1.0 - grow;
                let fade_in = smoothstep((age / 0.05) as f32);
                let alpha = fade_in * k.powf(1.3) * 0.9;
                if alpha <= 0.01 {
                    continue;
                }
                let col = palette.at(k);
                let phase = hash01(mark.seed, 0x23, 9) * TAU;
                let sway = ((age * 6.0) as f32 + phase).sin() * (1.4 * grow) * s;
                let rise = (age as f32) * 12.0 * s;
                let r = (6.8 + 6.2 * grow.sqrt()) * s;
                painter.orb_glow(mark.x + sway, mark.y - rise, r, col, alpha);
            }
        }
        // 玻璃碎片粒子（按样式名称选用）。
        TrailStyle::Shatter => draw_trail_particles(
            painter,
            scene,
            &palette,
            points,
            TrailParticleKind::GlassShard,
            lifetime,
            &mut scratch.particles,
        ),
    }
}

// ───────────────────────── 轨迹粒子（Tesla / Shatter） ─────────────────────────

/// 轨迹粒子种类：绘制与生成均按此名称分派，样式与粒子一一对应。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrailParticleKind {
    /// 特斯拉电路：电火花粒子（高亮核心 + 闪烁微电弧）。
    TeslaSpark,
    /// 碎裂：玻璃碎片粒子（沿运动方向飞散、坠落并自转）。
    GlassShard,
}

/// 单个轨迹粒子的静态参数；随存活时间变化的位移、旋转、闪烁由绘制阶段推算。
#[derive(Clone, Copy)]
struct TrailParticle {
    kind: TrailParticleKind,
    x: f32,
    y: f32,
    /// 已存活时长（秒）。
    age: f32,
    /// 剩余寿命比例 1 → 0。
    k: f32,
    /// 主方向 / 初始朝向（弧度）。
    angle: f32,
    /// 旋转角速度（弧度/秒）。
    spin: f32,
    /// 基准尺寸（逻辑像素，未乘缩放）。
    size: f32,
    color: Rgba,
    seed: u32,
    variant: u32,
}

/// 按粒子类型名称生成并绘制轨迹粒子（复用 `particles` 缓冲，避免每帧重新分配）。
fn draw_trail_particles(
    painter: &Painter<'_>,
    scene: &scene::Scene,
    palette: &Palette3,
    points: &[TrailPoint],
    kind: TrailParticleKind,
    lifetime: f64,
    particles: &mut Vec<TrailParticle>,
) {
    if points.is_empty() {
        return;
    }
    particles.clear();
    match kind {
        TrailParticleKind::TeslaSpark => {
            emit_tesla_sparks(scene, palette, points, lifetime, particles)
        }
        TrailParticleKind::GlassShard => {
            emit_glass_shards(scene, palette, points, lifetime, particles)
        }
    }
    let now = scene.now;
    let s = scene.scale;
    for particle in particles.iter() {
        match particle.kind {
            TrailParticleKind::TeslaSpark => draw_tesla_spark(painter, particle, now, s),
            TrailParticleKind::GlassShard => draw_glass_shard(painter, particle, s),
        }
    }
}

fn particle_color(scene: &scene::Scene, palette: &Palette3, p: &TrailPoint) -> Rgba {
    let u = trail_u(&scene.trail, p);
    palette.at(u)
}

/// 特斯拉电路：每个采样点迸发 2 个电火花粒子（主电弧 + 余烬），沿主方向轻微逸散并高频闪烁。
fn emit_tesla_sparks(
    scene: &scene::Scene,
    palette: &Palette3,
    points: &[TrailPoint],
    lifetime: f64,
    out: &mut Vec<TrailParticle>,
) {
    let now = scene.now;
    for p in points {
        let age = now - p.t;
        if !(0.0..lifetime).contains(&age) {
            continue;
        }
        let grow = (age / lifetime) as f32;
        let k = 1.0 - grow;
        let base = particle_color(scene, palette, p);
        for variant in 0..2u32 {
            let angle = hash01(p.seq, variant, 31) * TAU;
            let h = hash01(p.seq, variant, 37);
            let color = if variant == 0 {
                base
            } else {
                base.lighten(0.25)
            };
            out.push(TrailParticle {
                kind: TrailParticleKind::TeslaSpark,
                x: p.x,
                y: p.y,
                age: age as f32,
                k,
                angle,
                spin: 0.0,
                size: 0.9 + 1.2 * h,
                color,
                seed: p.seq,
                variant,
            });
        }
    }
}

/// 碎裂：沿轨迹每点按鼠标运动方向抛出一片玻璃碎片（部分点两片），
/// 碎片继承运动动量、受空气阻尼减速，并在重力下坠落、自转。
fn emit_glass_shards(
    scene: &scene::Scene,
    palette: &Palette3,
    points: &[TrailPoint],
    lifetime: f64,
    out: &mut Vec<TrailParticle>,
) {
    let now = scene.now;
    for (idx, p) in points.iter().enumerate() {
        let age = now - p.t;
        if !(0.0..lifetime).contains(&age) {
            continue;
        }
        let grow = (age / lifetime) as f32;
        let k = 1.0 - grow;
        let base = particle_color(scene, palette, p);
        // 轨迹切线方向（鼠标运动方向）：相邻采样点差分，端点退回相邻点。
        let prev = if idx > 0 { &points[idx - 1] } else { p };
        let next = points.get(idx + 1).unwrap_or(p);
        let (mut dx, mut dy) = (next.x - prev.x, next.y - prev.y);
        let dist = (dx * dx + dy * dy).sqrt();
        if dist > 0.001 {
            dx /= dist;
            dy /= dist;
        } else {
            dx = 1.0;
            dy = 0.0;
        }
        let heading = dy.atan2(dx);
        // 稀疏节奏：约 20% 点不出片，约 20% 点出两片，其余一片。
        let roll = hash01(p.seq, 0, 53);
        let count = if roll < 0.2 {
            0
        } else if roll > 0.8 {
            2
        } else {
            1
        };
        for variant in 0..count {
            // 主速度沿轨迹切线，左右随机偏转 ±43°，形成自然散落。
            let spread = (hash01(p.seq, variant, 61) - 0.5) * 1.5;
            let angle = heading + spread;
            let spin = (2.0 + 3.5 * hash01(p.seq, variant, 67))
                * if variant % 2 == 0 { 1.0 } else { -1.0 };
            let color = base.lighten(0.06 + 0.3 * hash01(p.seq, variant, 71));
            out.push(TrailParticle {
                kind: TrailParticleKind::GlassShard,
                x: p.x,
                y: p.y,
                age: age as f32,
                k,
                angle,
                spin,
                size: 2.6 + 3.6 * hash01(p.seq, variant, 73),
                color,
                seed: p.seq,
                variant,
            });
        }
    }
}

/// 电火花粒子：柔光电辉 + 高亮核心；主粒子附带两段式闪烁微电弧。
fn draw_tesla_spark(painter: &Painter<'_>, p: &TrailParticle, now: f64, s: f32) {
    let flicker = (now * 24.0) as u32;
    let f = 0.55 + 0.45 * hash01(p.seed, p.variant, flicker & 0xff);
    let k = p.k * f;
    if k <= 0.01 {
        return;
    }
    // 沿主方向的轻微逸散（1 - e^-t 缓动，不追踪鼠标。
    let drift = (1.0 - (-p.age * 6.0).exp()) * (5.0 + 7.0 * hash01(p.seed, p.variant, 47)) * s;
    let x = p.x + p.angle.cos() * drift;
    let y = p.y + p.angle.sin() * drift;
    let r = p.size * s * (0.55 + 0.45 * p.k);
    let col = p.color;
    painter.fill_ellipse(x, y, r * 2.4, r * 2.4, col.with_alpha(0.15 * k));
    painter.fill_ellipse(x, y, r, r, col.lighten(0.72).with_alpha(0.92 * k));
    if p.variant == 0 {
        // 两段式微电弧：方向与折点随闪烁相位变化。
        let arc = hash01(p.seed, 1, flicker & 0x3f) * TAU;
        let len = (7.0 + 8.0 * hash01(p.seed, 3, 59)) * s * (0.35 + 0.65 * p.k);
        let nx = -arc.sin();
        let ny = arc.cos();
        let jag = (hash01(p.seed, 5, flicker & 0x3f) - 0.5) * 2.0 * 4.0 * s;
        let mx = x + arc.cos() * len * 0.5 + nx * jag;
        let my = y + arc.sin() * len * 0.5 + ny * jag;
        let ex = x + arc.cos() * len;
        let ey = y + arc.sin() * len;
        let w = (0.9 + 0.7 * p.k) * s;
        let arc_col = col.lighten(0.6);
        painter.line(x, y, mx, my, w, arc_col.with_alpha(0.82 * k));
        painter.line(mx, my, ex, ey, w, arc_col.with_alpha(0.62 * k));
    }
}

/// 玻璃碎片粒子：沿轨迹切线方向抛出，指数阻尼减速后受重力下坠并自转；
/// 碎片保持形状直到末段才淡出，避免忽大忽小。
fn draw_glass_shard(painter: &Painter<'_>, p: &TrailParticle, s: f32) {
    if p.k <= 0.01 {
        return;
    }
    // 初速度 60–150 px/s（按缩放），阻尼系数 4.5/s。
    let speed = (60.0 + 90.0 * hash01(p.seed, p.variant, 83)) * s;
    let drag = 4.5;
    let travel = speed * (1.0 - (-p.age * drag).exp()) / drag;
    let fall = 0.5 * 260.0 * p.age * p.age * s;
    let x = p.x + p.angle.cos() * travel;
    let y = p.y + p.angle.sin() * travel + fall;
    // 尺寸：首尾略收，中段保持；透明末段才快速淡出。
    let size = p.size * s * (0.72 + 0.28 * p.k.min(0.75) / 0.75);
    let fade = (p.k * 1.35).clamp(0.0, 1.0);
    let rot = hash01(p.seed, p.variant, 89) * TAU + p.spin * p.age;
    let (sin_r, cos_r) = (rot.sin(), rot.cos());
    // 三种不规则玻璃片轮廓（三角 / 斜四边形 / 楔形），按哈希选取。
    let shapes: [&[(f32, f32)]; 3] = [
        &[(1.0, 0.0), (-0.85, 0.45), (-0.5, -0.5)],
        &[(0.95, 0.05), (0.15, 0.58), (-0.82, 0.22), (-0.34, -0.62)],
        &[(0.9, 0.3), (0.05, 0.75), (-0.95, 0.05), (-0.2, -0.7)],
    ];
    let shape = shapes[(hash01(p.seed, p.variant, 97) * 3.0) as usize % 3];
    let mut pts = [(0.0f32, 0.0f32); 4];
    for (i, (lx, ly)) in shape.iter().enumerate() {
        pts[i] = (
            x + (lx * cos_r - ly * sin_r) * size,
            y + (lx * sin_r + ly * cos_r) * size,
        );
    }
    let col = p.color;
    painter.polygon(&pts[..shape.len()], col.with_alpha(0.86 * fade), 0.0, true);
    // 高光棱边：一条较亮的边缘线，朝光一侧随旋转变化，增强玻璃质感。
    painter.line(
        pts[0].0,
        pts[0].1,
        pts[1].0,
        pts[1].1,
        (0.7 + 0.4 * p.k) * s,
        col.lighten(0.7).with_alpha(0.72 * fade),
    );
}

// ───────────────────────────── 点击特效 ─────────────────────────────

fn draw_click(painter: &Painter<'_>, scene: &scene::Scene, c: &ClickAnim) {
    let now = scene.now;
    let age = now - c.start;
    let duration = click_duration(c.style);
    if age < 0.0 || age >= duration + 0.05 {
        return;
    }
    let t = (age / duration).clamp(0.0, 1.0) as f32;
    let s = scene.scale;
    let base = Rgba::from_u32(c.color, 1.0);
    let light = base.lighten(0.5);
    let white = Rgba::new(1.0, 1.0, 1.0, 1.0);
    // 扩散半径比例与粒子数量（由设置页配置）。
    let r = scene.settings.click_radius_scale();
    let particles = scene.settings.click_particle_count();

    match c.style {
        ClickEffectStyle::Ripple => {
            for i in 0..3u32 {
                let delay = i as f64 * 0.075;
                let local = (age - delay) / (duration - delay);
                if !(0.0..=1.0).contains(&local) {
                    continue;
                }
                let p = local as f32;
                let e = ease_out_cubic(p);
                let alpha = (1.0 - p).powf(1.6);
                let radius = (10.0 + 92.0 * e) * s * r;
                let width = (1.2 + 4.2 * (1.0 - p)) * s;
                let col = if i == 1 { light } else { base };
                painter.stroke_ellipse(c.x, c.y, radius, width, col.with_alpha(0.9 * alpha));
                if i == 0 {
                    painter.stroke_ellipse(
                        c.x,
                        c.y,
                        radius * 0.94,
                        width * 2.2,
                        base.with_alpha(0.16 * alpha),
                    );
                }
            }
            let flash = (1.0 - t).powf(2.0);
            painter.radial(
                c.x,
                c.y,
                (20.0 + 18.0 * t) * s * r,
                &[
                    (0.0, white.with_alpha(0.62 * flash)),
                    (0.45, base.with_alpha(0.35 * flash)),
                    (1.0, base.with_alpha(0.0)),
                ],
            );
        }
        ClickEffectStyle::Firework => {
            let p = ease_out_cubic(t);
            let fade = 1.0 - t.powf(1.5);
            // 发射点闪光。
            let flash = (1.0 - (t * 3.0).min(1.0)).powf(2.0);
            if flash > 0.01 {
                painter.radial(
                    c.x,
                    c.y,
                    (26.0 + 18.0 * t) * s * r,
                    &[
                        (0.0, white.with_alpha(0.8 * flash)),
                        (0.4, base.with_alpha(0.45 * flash)),
                        (1.0, base.with_alpha(0.0)),
                    ],
                );
            }
            let count = particles;
            for i in 0..count {
                let ang = (i as f32 / count as f32) * TAU + (hash01(c.seed, i, 1) - 0.5) * 0.35;
                let speed = (72.0 + 70.0 * hash01(c.seed, i, 2)) * s * r;
                let gravity = 38.0 * s;
                let tt = (age as f32) * (duration as f32 / duration as f32);
                let x_prev = c.x + ang.cos() * speed * ease_out_cubic((t - 0.04).max(0.0));
                let y_prev = c.y
                    + ang.sin() * speed * ease_out_cubic((t - 0.04).max(0.0))
                    + gravity * (age as f32).powi(2);
                let x = c.x + ang.cos() * speed * p;
                let y = c.y + ang.sin() * speed * p + gravity * (age as f32).powi(2);
                let _ = (tt, x_prev, y_prev);
                let col = if i % 3 == 0 { light } else { base };
                let alpha = fade * (0.55 + 0.45 * hash01(c.seed, i, 3));
                painter.line(
                    x_prev,
                    y_prev,
                    x,
                    y,
                    (1.4 + 1.6 * fade) * s,
                    col.with_alpha(0.85 * alpha),
                );
                painter.fill_ellipse(
                    x,
                    y,
                    (1.6 + 1.4 * fade) * s,
                    (1.6 + 1.4 * fade) * s,
                    col.lighten(0.4).with_alpha(0.95 * alpha),
                );
            }
        }
        ClickEffectStyle::Lightning => {
            let fade = (1.0 - t).powf(1.2);
            let reach = ease_out_quad((t * 1.7).min(1.0));
            let crackle = (now * 45.0) as u32;
            let bolts = ((particles + 3) / 4).clamp(3, 20);
            for i in 0..bolts {
                let ang = (i as f32 / bolts as f32) * TAU + (hash01(c.seed, i, 31) - 0.5) * 0.5;
                let len = (90.0 + 90.0 * hash01(c.seed, i, 32)) * s * r * reach;
                let segs = 6u32;
                let nx = -ang.sin();
                let ny = ang.cos();
                let mut prev = (c.x, c.y);
                for seg in 1..=segs {
                    let tt = seg as f32 / segs as f32;
                    let jitter = (hash01(c.seed, i * 17 + seg, crackle + i) - 0.5)
                        * 30.0
                        * s
                        * r
                        * tt
                        * (1.0 - tt * 0.4);
                    let px = c.x + ang.cos() * len * tt + nx * jitter;
                    let py = c.y + ang.sin() * len * tt + ny * jitter;
                    painter.line(
                        prev.0,
                        prev.1,
                        px,
                        py,
                        (6.0 * fade + 2.0) * s,
                        base.with_alpha(0.22 * fade),
                    );
                    painter.line(
                        prev.0,
                        prev.1,
                        px,
                        py,
                        (1.8 * fade + 0.6) * s,
                        white.mix(base, 0.35).with_alpha(0.96 * fade),
                    );
                    if seg == segs || seg == 3 {
                        painter.stroke_ellipse(
                            px,
                            py,
                            (2.4 + 1.8 * fade) * s,
                            1.1 * s,
                            base.with_alpha(0.75 * fade),
                        );
                    }
                    prev = (px, py);
                }
            }
            let flash = (1.0 - (t * 2.2).min(1.0)).powf(2.0);
            painter.radial(
                c.x,
                c.y,
                (34.0 + 16.0 * t) * s * r,
                &[
                    (0.0, white.with_alpha(0.9 * flash)),
                    (0.35, base.with_alpha(0.5 * flash)),
                    (1.0, base.with_alpha(0.0)),
                ],
            );
        }
        ClickEffectStyle::Circuit => {
            let fade = (1.0 - t).powf(0.9);
            let trace_len = ease_out_cubic((t * 1.2).min(1.0));
            let traces = (particles / 5).clamp(2, 12);
            let cell = 20.0 * s * r;
            for i in 0..traces {
                let dir = i as f32 / traces as f32 * TAU + (hash01(c.seed, i, 41) - 0.5) * 0.6;
                // 电路走线最多 1 + 6 个节点：使用栈数组，避免逐条走线分配 Vec。
                let mut pts = [(0.0f32, 0.0f32); 8];
                pts[0] = (c.x, c.y);
                let mut pt_len = 1usize;
                let mut x = c.x;
                let mut y = c.y;
                let steps = 4 + (hash01(c.seed, i, 42) * 3.0) as u32;
                let mut ang = dir;
                for step in 0..steps {
                    let ang_jitter = if step == 0 {
                        0.0
                    } else {
                        if hash01(c.seed, i * 13 + step, 43) > 0.5 {
                            std::f32::consts::FRAC_PI_2
                        } else {
                            0.0
                        }
                    };
                    ang += ang_jitter * if step % 2 == 0 { 1.0 } else { -1.0 };
                    let len = cell * (1.0 + hash01(c.seed, i * 7 + step, 44) * 1.4);
                    let dx = ang.round_to_axis();
                    x += dx.cos() * len;
                    y += dx.sin() * len;
                    pts[pt_len] = (x, y);
                    pt_len += 1;
                }
                let pts = &pts[..pt_len];
                // 逐段显示：按总长度截断。
                let total: f32 = pts
                    .windows(2)
                    .map(|w| ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt())
                    .sum();
                let want = total * trace_len;
                let mut walked = 0.0;
                let mut draw_pts = [(0.0f32, 0.0f32); 8];
                draw_pts[0] = pts[0];
                let mut draw_len = 1usize;
                for w in pts.windows(2) {
                    let seg = ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt();
                    if walked + seg <= want {
                        draw_pts[draw_len] = w[1];
                        draw_len += 1;
                        walked += seg;
                    } else if want > walked {
                        let r = (want - walked) / seg.max(0.001);
                        draw_pts[draw_len] = (
                            w[0].0 + (w[1].0 - w[0].0) * r,
                            w[0].1 + (w[1].1 - w[0].1) * r,
                        );
                        draw_len += 1;
                        break;
                    }
                }
                let draw_pts = &draw_pts[..draw_len];
                if draw_pts.len() >= 2 {
                    let col = if i % 2 == 0 { base } else { light };
                    painter.polygon(draw_pts, base.with_alpha(0.18 * fade), 5.0 * s, false);
                    painter.polygon(draw_pts, col.with_alpha(0.92 * fade), 2.0 * s, false);
                    // 沿路节点。
                    for (k, node) in draw_pts.iter().enumerate().skip(1) {
                        let r = if k == draw_pts.len() - 1 {
                            3.0 * s
                        } else {
                            1.8 * s
                        };
                        painter.fill_ellipse(node.0, node.1, r, r, light.with_alpha(0.85 * fade));
                    }
                }
                if let Some(end) = draw_pts.last() {
                    if trace_len > 0.92 {
                        painter.stroke_ellipse(
                            end.0,
                            end.1,
                            (4.5 + 3.0 * (1.0 - t)) * s,
                            1.5 * s,
                            base.with_alpha(0.8 * fade),
                        );
                    }
                }
            }
            let flash = (1.0 - (t * 2.4).min(1.0)).powf(2.0);
            painter.radial(
                c.x,
                c.y,
                (22.0 + 14.0 * t) * s * r,
                &[
                    (0.0, white.with_alpha(0.72 * flash)),
                    (0.5, base.with_alpha(0.3 * flash)),
                    (1.0, base.with_alpha(0.0)),
                ],
            );
        }
        ClickEffectStyle::Shockwave => {
            let e = ease_out_cubic(t);
            let fade = (1.0 - t).powf(1.5);
            let radius = (14.0 + 104.0 * e) * s * r;
            painter.radial(
                c.x,
                c.y,
                radius,
                &[
                    (0.0, base.with_alpha(0.0)),
                    (0.55, base.with_alpha(0.06 * fade)),
                    (0.76, base.with_alpha(0.55 * fade)),
                    (0.9, light.with_alpha(0.28 * fade)),
                    (1.0, base.with_alpha(0.0)),
                ],
            );
            painter.stroke_ellipse(
                c.x,
                c.y,
                radius * 0.82,
                (1.6 + 4.5 * fade) * s,
                base.with_alpha(0.85 * fade),
            );
            painter.stroke_ellipse(
                c.x,
                c.y,
                radius * 0.7,
                1.2 * s,
                light.with_alpha(0.4 * fade),
            );
        }
        ClickEffectStyle::Starburst => {
            let e = ease_out_cubic(t);
            let fade = (1.0 - t).powf(1.3);
            let count = (particles / 2).clamp(4, 40);
            for i in 0..count {
                let ang = (i as f32 / count as f32) * TAU + (hash01(c.seed, i, 61) - 0.5) * 0.25;
                let long = i % 2 == 0;
                let base_len = if long { 120.0 } else { 66.0 } * s * r;
                let len = base_len * e * (0.65 + 0.35 * hash01(c.seed, i, 62));
                let inner = 6.0 * s;
                let x1 = c.x + ang.cos() * inner;
                let y1 = c.y + ang.sin() * inner;
                let x2 = c.x + ang.cos() * len;
                let y2 = c.y + ang.sin() * len;
                painter.line(
                    x1,
                    y1,
                    x2,
                    y2,
                    if long { 2.4 } else { 1.5 } * s,
                    light.with_alpha(0.85 * fade),
                );
                painter.line(
                    x1,
                    y1,
                    x2,
                    y2,
                    if long { 6.0 } else { 4.0 } * s,
                    base.with_alpha(0.16 * fade),
                );
                painter.fill_ellipse(
                    x2,
                    y2,
                    (1.8 + (1.0 - t) * 1.6) * s,
                    (1.8 + (1.0 - t) * 1.6) * s,
                    if long { white } else { light }.with_alpha(0.9 * fade),
                );
            }
            let flash = (1.0 - (t * 2.0).min(1.0)).powf(2.0);
            painter.radial(
                c.x,
                c.y,
                (28.0 + 22.0 * t) * s * r,
                &[
                    (0.0, white.with_alpha(0.85 * flash)),
                    (0.4, base.with_alpha(0.45 * flash)),
                    (1.0, base.with_alpha(0.0)),
                ],
            );
        }
    }
}

/// 让角度落到最近的 45° 倍数，形成电路板式的横竖 / 斜向走线。
trait AxisRound {
    fn round_to_axis(self) -> Self;
}
impl AxisRound for f32 {
    fn round_to_axis(self) -> f32 {
        let step = std::f32::consts::FRAC_PI_4;
        (self / step).round() * step
    }
}

// ───────────────────────────── 寻找鼠标 ─────────────────────────────

fn draw_find(painter: &Painter<'_>, scene: &scene::Scene, find: &FindAnim) {
    let now = scene.now;
    let s = scene.scale;
    let settings = &scene.settings;
    let Some((fx, fy)) = scene.find_center() else {
        return;
    };
    let ring_color = Rgba::hex(&settings.find_ring_color, 1.0);
    let mask_alpha = settings.find_mask_alpha as f32 / 100.0;
    let ring_alpha = settings.find_ring_alpha as f32 / 100.0;
    let focus_radius = settings.find_focus_radius_px();
    let expand_radius = settings.find_expand_radius_px().max(focus_radius);

    let (mask_mult, radius, ring_mult) = match find.dismiss_start {
        None => {
            // 出现：从扩散半径聚焦收敛到聚焦半径。
            let p = ((now - find.start) / FIND_FOCUS_DURATION).clamp(0.0, 1.0) as f32;
            let e = 1.0 - (1.0 - p).powi(3);
            let pulse = 1.0 + 0.03 * ((now - find.start) * 5.0).sin() as f32;
            let radius = expand_radius + (focus_radius - expand_radius) * e;
            (e, radius * pulse, e)
        }
        Some(start) => {
            // 消失：从聚焦半径扩散到扩散半径并淡出。
            let p = ((now - start) / FIND_DISMISS_DURATION).clamp(0.0, 1.0) as f32;
            let e = ease_out_cubic(p);
            let fade = (1.0 - p).powf(1.25);
            (
                (1.0 - smoothstep(p)) * (1.0 - p),
                focus_radius + (expand_radius - focus_radius) * e,
                fade,
            )
        }
    };

    // 全屏遮罩。
    let mask = Rgba::new(0.0, 0.0, 0.0, mask_alpha * mask_mult);
    painter.fill_rect(0.0, 0.0, scene.width, scene.height, mask);

    // 外圈柔光 + 高亮环。
    let glow_alpha = ring_alpha * ring_mult;
    if glow_alpha > 0.002 {
        painter.radial(
            fx,
            fy,
            radius * 2.25,
            &[
                (0.0, ring_color.with_alpha(0.0)),
                (0.45, ring_color.with_alpha(0.05 * glow_alpha)),
                (0.63, ring_color.with_alpha(0.42 * glow_alpha)),
                (0.78, ring_color.with_alpha(0.16 * glow_alpha)),
                (1.0, ring_color.with_alpha(0.0)),
            ],
        );
        painter.stroke_ellipse(
            fx,
            fy,
            radius,
            2.8 * s,
            ring_color.with_alpha(0.95 * glow_alpha),
        );
        painter.stroke_ellipse(
            fx,
            fy,
            radius * 0.8,
            1.1 * s,
            ring_color.lighten(0.45).with_alpha(0.5 * glow_alpha),
        );
        painter.radial(
            fx,
            fy,
            7.0 * s,
            &[
                (0.0, Rgba::new(1.0, 1.0, 1.0, 0.95 * glow_alpha)),
                (0.5, ring_color.with_alpha(0.7 * glow_alpha)),
                (1.0, ring_color.with_alpha(0.0)),
            ],
        );
    }
}

// ───────────────────────────── OSD HUD ─────────────────────────────

/// 将 0–100 的整数百分比写入栈缓冲（如 `42%`），避免逐帧格式化分配 `String`。
fn percent_text(value: i32, buf: &mut [u8; 8]) -> &str {
    let v = value.clamp(0, 100) as usize;
    let digits_end = if v >= 100 {
        buf[0] = b'1';
        buf[1] = b'0';
        buf[2] = b'0';
        3
    } else if v >= 10 {
        buf[0] = b'0' + (v / 10) as u8;
        buf[1] = b'0' + (v % 10) as u8;
        2
    } else {
        buf[0] = b'0' + v as u8;
        1
    };
    buf[digits_end] = b'%';
    std::str::from_utf8(&buf[..digits_end + 1]).unwrap_or("")
}

fn draw_osd(painter: &Painter<'_>, scene: &scene::Scene, osd: &OsdAnim) {
    let now = scene.now;
    let s = scene.scale;
    let age = (now - osd.start).max(0.0);
    // 持续调节时 start 不变（淡入不重播），显示时长从最近一次更新起算。
    let shown = (now - osd.updated_at).max(0.0);
    if shown >= OSD_DURATION {
        return;
    }
    let alpha = if age < OSD_FADE_IN {
        (age / OSD_FADE_IN) as f32
    } else if shown > OSD_DURATION - OSD_FADE_OUT {
        ((OSD_DURATION - shown) / OSD_FADE_OUT).clamp(0.0, 1.0) as f32
    } else {
        1.0
    };
    if alpha <= 0.002 {
        return;
    }
    // 迷你 HUD 面板：随主题适配黑白文字与明暗底色，进度条统一使用主题强调色。
    let w = 196.0 * s;
    let h = 46.0 * s;
    let radius = 12.0 * s;
    let (center_x, top) = osd_panel_origin(osd, scene, s, w, h);
    let x = center_x - w * 0.5;
    let dark = scene.settings.theme_dark;
    let accent = Rgba::hex(&scene.settings.theme_accent, 0.95 * alpha);
    let (panel_bg, panel_border, text_color, dim_color) = if dark {
        (
            Rgba::new(0.07, 0.085, 0.12, 0.86 * alpha),
            Rgba::new(1.0, 1.0, 1.0, 0.14 * alpha),
            Rgba::new(0.93, 0.94, 0.96, 0.95 * alpha),
            Rgba::new(1.0, 1.0, 1.0, 0.24 * alpha),
        )
    } else {
        (
            Rgba::new(1.0, 1.0, 1.0, 0.94 * alpha),
            Rgba::new(0.0, 0.0, 0.0, 0.12 * alpha),
            Rgba::new(0.07, 0.09, 0.13, 0.95 * alpha),
            Rgba::new(0.0, 0.0, 0.0, 0.12 * alpha),
        )
    };
    painter.fill_round_rect(x, top, x + w, top + h, radius, panel_bg);
    painter.stroke_round_rect(x, top, x + w, top + h, radius, 1.0 * s, panel_border);

    let label = match osd.kind {
        OsdKind::Brightness => "亮度",
        OsdKind::Volume => "音量",
    };
    let muted = osd.muted && osd.kind == OsdKind::Volume;
    // 左侧小色点 + 标签
    painter.fill_ellipse(x + 13.0 * s, top + 15.0 * s, 3.0 * s, 3.0 * s, accent);
    painter.text(
        label,
        D2D_RECT_F {
            left: x + 20.0 * s,
            top: top + 4.0 * s,
            right: x + 120.0 * s,
            bottom: top + 26.0 * s,
        },
        false,
        text_color,
    );
    let mut value_buf = [0u8; 8];
    let value_text: &str = if muted {
        "已静音"
    } else {
        percent_text(osd.value, &mut value_buf)
    };
    painter.text(
        value_text,
        D2D_RECT_F {
            left: x + w - 92.0 * s,
            top: top + 4.0 * s,
            right: x + w - 12.0 * s,
            bottom: top + 26.0 * s,
        },
        true,
        text_color,
    );

    // 进度条（主题强调色）
    let track_l = x + 12.0 * s;
    let track_r = x + w - 12.0 * s;
    let track_t = top + 31.0 * s;
    let track_b = track_t + 5.0 * s;
    painter.fill_round_rect(track_l, track_t, track_r, track_b, 2.5 * s, dim_color);
    if !muted {
        let frac = (osd.value.clamp(0, 100) as f32) / 100.0;
        let fill_r = track_l + (track_r - track_l) * frac;
        if fill_r > track_l + 0.5 {
            painter.fill_round_rect(
                track_l,
                track_t,
                fill_r.max(track_l + 2.0 * s),
                track_b,
                2.5 * s,
                accent,
            );
        }
    }
}

fn osd_panel_origin(osd: &OsdAnim, scene: &scene::Scene, s: f32, _w: f32, h: f32) -> (f32, f32) {
    let edge = 22.0 * s;
    let m: MonitorBox = osd.monitor;
    match osd.kind {
        OsdKind::Brightness => {
            // 屏幕顶部下方中间
            let cx = ((m.left + m.right) as f32 * 0.5) - scene.origin_x as f32;
            let top = (m.top as f32 - scene.origin_y as f32) + edge + 12.0 * s;
            (cx, top.min(scene.height - h - edge))
        }
        OsdKind::Volume => {
            // 任务栏上方中间（工作区底边）
            let cx = ((m.work_left + m.work_right) as f32 * 0.5) - scene.origin_x as f32;
            let bottom = (m.work_bottom as f32 - scene.origin_y as f32) - edge;
            let top = (bottom - h).max(edge);
            (cx, top)
        }
    }
}
