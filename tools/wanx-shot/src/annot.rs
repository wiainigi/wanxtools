//! 标注对象模型、命中测试、对象绘制与工具栏矢量图标。

use crate::gdi::{
    Dib, ImageBuf, Rect, blend_pixel, draw_line, fill_ellipse, fill_polygon, fill_rect, rgb,
    round_rect, stroke_ellipse, stroke_rect, text_at, text_in_rect,
};
use crate::settings::{DrawStyle, LineStyle};
use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Gdi::HDC;

pub const STROKE_WIDTH: f32 = 3.0;
pub const HIGHLIGHT_WIDTH: f32 = 18.0;
pub const MOSAIC_WIDTH: f32 = 26.0;
/// 橡皮擦默认擦除直径（像素）。
pub const ERASER_WIDTH: f32 = 24.0;
const TEXT_LINE_FACTOR: f32 = 1.35;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Pointer,
    Brush,
    Rect,
    Ellipse,
    Line,
    Highlighter,
    Mosaic,
    Arrow,
    Text,
    Number,
    Eraser,
}

impl Tool {
    pub fn default_width(self) -> f32 {
        match self {
            Tool::Highlighter => HIGHLIGHT_WIDTH,
            Tool::Mosaic => MOSAIC_WIDTH,
            Tool::Eraser => ERASER_WIDTH,
            _ => STROKE_WIDTH,
        }
    }

    /// 是否需要在绘制设置栏中显示线条样式选择（文字 / 序号 / 荧光笔 / 画笔不需要）。
    pub fn supports_line_style(self) -> bool {
        matches!(self, Tool::Rect | Tool::Ellipse | Tool::Line | Tool::Arrow)
    }

    /// 拥有独立绘制设置栏的工具键名（矩形 / 圆形 / 直线 / 荧光笔 / 箭头 / 文字 / 序号 / 画笔）。
    pub fn key(self) -> Option<&'static str> {
        match self {
            Tool::Brush => Some("brush"),
            Tool::Rect => Some("rect"),
            Tool::Ellipse => Some("ellipse"),
            Tool::Line => Some("line"),
            Tool::Highlighter => Some("highlighter"),
            Tool::Arrow => Some("arrow"),
            Tool::Text => Some("text"),
            Tool::Number => Some("number"),
            _ => None,
        }
    }

    /// 屏幕标注工具栏使用的样式键：在 `key()` 基础上额外包含橡皮擦（擦除大小可调），
    /// 截图 / 贴图工具栏的橡皮擦是对象删除，不显示绘制设置栏。
    pub fn annot_key(self) -> Option<&'static str> {
        match self {
            Tool::Eraser => Some("eraser"),
            _ => self.key(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum AnnoKind {
    Rect {
        p0: (i32, i32),
        p1: (i32, i32),
    },
    Ellipse {
        p0: (i32, i32),
        p1: (i32, i32),
    },
    Line {
        p0: (i32, i32),
        p1: (i32, i32),
    },
    Arrow {
        p0: (i32, i32),
        p1: (i32, i32),
    },
    Highlighter {
        pts: Vec<(i32, i32)>,
    },
    Mosaic {
        pts: Vec<(i32, i32)>,
    },
    Text {
        pos: (i32, i32),
        text: String,
        size: i32,
    },
    Number {
        pos: (i32, i32),
        n: u32,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Anno {
    pub kind: AnnoKind,
    pub color: u32,
    pub width: f32,
    pub style: LineStyle,
    /// 0..=1 不透明度。
    pub opacity: f32,
}

/// 估算文本排版尺寸（与 GDI 微软雅黑渲染尺寸接近，用于包围盒与命中测试）。
pub fn text_layout(text: &str, size: i32) -> (i32, i32) {
    let sz = size.max(6) as f32;
    let mut max_w = 0.0f32;
    let mut lines = 1;
    let mut cur = 0.0f32;
    for ch in text.chars() {
        if ch == '\n' {
            lines += 1;
            max_w = max_w.max(cur);
            cur = 0.0;
        } else if ch == '\r' {
            continue;
        } else if ch.is_ascii() {
            cur += if ch == ' ' { 0.32 } else { 0.58 } * sz;
        } else {
            cur += sz;
        }
    }
    max_w = max_w.max(cur);
    let w = max_w.ceil().max(sz * 0.5) as i32;
    let h = (lines as f32 * sz * TEXT_LINE_FACTOR).ceil() as i32;
    (w, h)
}

/// 根据“粗细”值推导文字像素字号（默认粗细 3 → 24px）。
pub fn text_size_for_width(width: f32) -> i32 {
    ((12.0 + width.clamp(1.0, 60.0) * 4.0).round() as i32).clamp(14, 160)
}

/// 根据“粗细”值推导序号圆圈半径（默认粗细 3 → 14px）。
pub fn number_radius_for_width(width: f32) -> i32 {
    ((8.0 + width.clamp(1.0, 60.0) * 2.0).round() as i32).clamp(8, 64)
}

/// 多行文字光标相对文本左上角的偏移（位于最后一行末尾）。
pub fn text_caret_offset(text: &str, size: i32) -> (i32, i32) {
    let lines = text.split('\n').count().max(1) as i32;
    let last = text.rsplit('\n').next().unwrap_or("");
    let (lw, _) = text_layout(last, size);
    let line_h = ((size.max(6) as f32) * TEXT_LINE_FACTOR).round() as i32;
    (lw, (lines - 1) * line_h)
}

fn point_seg_dist(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let dx = bx - ax;
    let dy = by - ay;
    let len2 = dx * dx + dy * dy;
    if len2 <= 1e-6 {
        return ((px - ax).powi(2) + (py - ay).powi(2)).sqrt();
    }
    let t = (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0);
    let cx = ax + dx * t;
    let cy = ay + dy * t;
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

fn dist_to_path(pts: &[(i32, i32)], x: f32, y: f32) -> f32 {
    if pts.is_empty() {
        return f32::MAX;
    }
    if pts.len() == 1 {
        return ((x - pts[0].0 as f32).powi(2) + (y - pts[0].1 as f32).powi(2)).sqrt();
    }
    let mut best = f32::MAX;
    for w in pts.windows(2) {
        let d = point_seg_dist(
            x,
            y,
            w[0].0 as f32,
            w[0].1 as f32,
            w[1].0 as f32,
            w[1].1 as f32,
        );
        if d < best {
            best = d;
        }
    }
    best
}

impl Anno {
    #[allow(dead_code)]
    pub fn new(kind: AnnoKind, color: u32, width: f32) -> Self {
        Self {
            kind,
            color,
            width,
            style: LineStyle::Solid,
            opacity: 1.0,
        }
    }

    pub fn with_style(kind: AnnoKind, st: &DrawStyle, accent: u32) -> Self {
        let color = if st.color == 0 {
            accent & 0x00ff_ffff
        } else {
            st.color & 0x00ff_ffff
        };
        Self {
            kind,
            color,
            width: st.width.clamp(1.0, 60.0),
            style: st.style,
            opacity: st.alpha(),
        }
    }

    pub fn bounds(&self) -> Rect {
        let pad = (self.width * 1.25).ceil() as i32 + 4;
        match &self.kind {
            AnnoKind::Rect { p0, p1 }
            | AnnoKind::Ellipse { p0, p1 }
            | AnnoKind::Line { p0, p1 } => {
                let r = Rect::from_points(p0.0, p0.1, p1.0, p1.1);
                let extra = if matches!(self.kind, AnnoKind::Line { .. }) {
                    pad + 12
                } else {
                    pad
                };
                if r.w == 0 && r.h == 0 {
                    Rect::new(r.x - pad, r.y - pad, pad * 2, pad * 2)
                } else {
                    r.inflate(extra)
                }
            }
            AnnoKind::Arrow { p0, p1 } => {
                let r = Rect::from_points(p0.0, p0.1, p1.0, p1.1);
                r.inflate(pad + 16)
            }
            AnnoKind::Highlighter { pts } | AnnoKind::Mosaic { pts } => {
                if pts.is_empty() {
                    return Rect::default();
                }
                let mut l = i32::MAX;
                let mut t = i32::MAX;
                let mut r = i32::MIN;
                let mut b = i32::MIN;
                for &(x, y) in pts {
                    l = l.min(x);
                    t = t.min(y);
                    r = r.max(x);
                    b = b.max(y);
                }
                Rect::new(
                    l - pad,
                    t - pad,
                    (r - l).max(1) + pad * 2,
                    (b - t).max(1) + pad * 2,
                )
            }
            AnnoKind::Text { pos, text, size } => {
                let (w, h) = text_layout(text, *size);
                Rect::new(pos.0 - 3, pos.1 - 3, w + 6, h + 6)
            }
            AnnoKind::Number { pos, .. } => {
                let rad = number_radius_for_width(self.width) + 3;
                Rect::new(pos.0 - rad, pos.1 - rad, rad * 2, rad * 2)
            }
        }
    }

    pub fn hit(&self, x: i32, y: i32, tol: i32) -> bool {
        let fx = x as f32;
        let fy = y as f32;
        let t = tol as f32;
        match &self.kind {
            AnnoKind::Rect { p0, p1 } => {
                let r = Rect::from_points(p0.0, p0.1, p1.0, p1.1);
                let outer = r.inflate((self.width * 0.5) as i32 + tol);
                let inner = r.inflate(-((self.width * 0.5) as i32 + 2));
                outer.contains(x, y) && !(inner.w > 4 && inner.h > 4 && inner.contains(x, y))
            }
            AnnoKind::Ellipse { p0, p1 } => {
                let r = Rect::from_points(p0.0, p0.1, p1.0, p1.1);
                if r.w < 4 || r.h < 4 {
                    return r.inflate(tol + 4).contains(x, y);
                }
                let cx = (p0.0 + p1.0) as f32 / 2.0;
                let cy = (p0.1 + p1.1) as f32 / 2.0;
                let rx = ((p1.0 - p0.0).abs() as f32 / 2.0).max(0.5);
                let ry = ((p1.1 - p0.1).abs() as f32 / 2.0).max(0.5);
                let norm = (((fx - cx) / rx).powi(2) + ((fy - cy) / ry).powi(2)).sqrt();
                let stroke = (self.width + 2.0 * t) / rx.min(ry);
                (norm - 1.0).abs() <= stroke.max(0.12) || norm < 1.0 && t > 6.0
            }
            AnnoKind::Line { p0, p1 } | AnnoKind::Arrow { p0, p1 } => {
                let d = point_seg_dist(fx, fy, p0.0 as f32, p0.1 as f32, p1.0 as f32, p1.1 as f32);
                d <= self.width * 0.5
                    + t
                    + if matches!(self.kind, AnnoKind::Arrow { .. }) {
                        6.0
                    } else {
                        0.0
                    }
            }
            AnnoKind::Highlighter { pts } | AnnoKind::Mosaic { pts } => {
                dist_to_path(pts, fx, fy) <= self.width * 0.5 + t
            }
            AnnoKind::Text { pos, text, size } => {
                let (w, h) = text_layout(text, *size);
                Rect::new(pos.0, pos.1, w, h)
                    .inflate(tol.max(4))
                    .contains(x, y)
            }
            AnnoKind::Number { pos, .. } => {
                let dx = x - pos.0;
                let dy = y - pos.1;
                let r = number_radius_for_width(self.width) + tol;
                dx * dx + dy * dy <= r * r
            }
        }
    }

    pub fn supports_resize(&self) -> bool {
        !matches!(self.kind, AnnoKind::Text { .. } | AnnoKind::Number { .. })
    }

    pub fn translate(&mut self, dx: i32, dy: i32) {
        match &mut self.kind {
            AnnoKind::Rect { p0, p1 }
            | AnnoKind::Ellipse { p0, p1 }
            | AnnoKind::Line { p0, p1 }
            | AnnoKind::Arrow { p0, p1 } => {
                p0.0 += dx;
                p0.1 += dy;
                p1.0 += dx;
                p1.1 += dy;
            }
            AnnoKind::Highlighter { pts } | AnnoKind::Mosaic { pts } => {
                for p in pts.iter_mut() {
                    p.0 += dx;
                    p.1 += dy;
                }
            }
            AnnoKind::Text { pos, .. } | AnnoKind::Number { pos, .. } => {
                pos.0 += dx;
                pos.1 += dy;
            }
        }
    }

    /// 把对象从旧包围盒 `old` 缩放到新包围盒 `new`（文本 / 序号仅平移保持尺寸）。
    pub fn remap(&mut self, old: Rect, new: Rect) {
        let map_x = |x: i32| -> i32 {
            if old.w <= 1 {
                return new.x;
            }
            new.x + (((x - old.x) as f64) * (new.w as f64) / (old.w as f64)).round() as i32
        };
        let map_y = |y: i32| -> i32 {
            if old.h <= 1 {
                return new.y;
            }
            new.y + (((y - old.y) as f64) * (new.h as f64) / (old.h as f64)).round() as i32
        };
        match &mut self.kind {
            AnnoKind::Rect { p0, p1 }
            | AnnoKind::Ellipse { p0, p1 }
            | AnnoKind::Line { p0, p1 }
            | AnnoKind::Arrow { p0, p1 } => {
                *p0 = (map_x(p0.0), map_y(p0.1));
                *p1 = (map_x(p1.0), map_y(p1.1));
            }
            AnnoKind::Highlighter { pts } | AnnoKind::Mosaic { pts } => {
                for p in pts.iter_mut() {
                    *p = (map_x(p.0), map_y(p.1));
                }
            }
            AnnoKind::Text { pos, .. } | AnnoKind::Number { pos, .. } => {
                pos.0 += new.x - old.x;
                pos.1 += new.y - old.y;
            }
        }
    }

    /// 直接绘制到已合成的图像 DIB 上（坐标即对象坐标）。
    pub fn render(&self, dib: &mut Dib) {
        match &self.kind {
            AnnoKind::Highlighter { pts } => {
                render_highlighter(dib, pts, self.color, self.width, self.opacity);
            }
            AnnoKind::Mosaic { pts } => {
                render_mosaic(dib, pts, self.width, self.opacity);
            }
            _ => {
                if self.opacity < 0.995 {
                    self.render_translucent(dib);
                } else {
                    self.render_direct(dib, 0, 0, self.color & 0x00ff_ffff);
                }
            }
        }
    }

    /// 半透明对象：先在临时 DIB 上以不透明色绘制，再按不透明度混合到目标图像。
    fn render_translucent(&self, dib: &mut Dib) {
        let b = self.bounds();
        let clip = b.intersect(&Rect::new(0, 0, dib.w, dib.h));
        if clip.w <= 0 || clip.h <= 0 {
            return;
        }
        let key = 0x00ff00ffu32;
        // 随后会整幅填充色键，使用未初始化位图省去一次清零写内存。
        let Some(mut tmp) = Dib::new_uninit(clip.w, clip.h) else {
            return;
        };
        fill_rect(tmp.hdc, Rect::new(0, 0, clip.w, clip.h), key);
        self.render_direct(&mut tmp, -clip.x, -clip.y, self.color & 0x00ff_ffff);
        tmp.flush();
        dib.flush();
        let tw = clip.w as usize;
        let dw = dib.w as usize;
        let dst = dib.px_mut();
        let src = tmp.px();
        for y in 0..clip.h as usize {
            let drow = (clip.y as usize + y) * dw + clip.x as usize;
            let srow = y * tw;
            for x in 0..tw {
                let p = src[srow + x];
                if (p & 0x00ff_ffff) != key {
                    blend_pixel(&mut dst[drow + x], self.color, self.opacity);
                }
            }
        }
    }

    fn render_direct(&self, dib: &mut Dib, ox: i32, oy: i32, color: u32) {
        let hdc = dib.hdc;
        match &self.kind {
            AnnoKind::Rect { p0, p1 } => {
                let x0 = p0.0.min(p1.0) + ox;
                let y0 = p0.1.min(p1.1) + oy;
                let x1 = p0.0.max(p1.0) + ox;
                let y1 = p0.1.max(p1.1) + oy;
                let pts = [
                    (x0 as f32, y0 as f32),
                    (x1 as f32, y0 as f32),
                    (x1 as f32, y1 as f32),
                    (x0 as f32, y1 as f32),
                ];
                draw_styled_path(hdc, &pts, true, self.width, self.style, color, 0, 0);
            }
            AnnoKind::Ellipse { p0, p1 } => {
                let x0 = p0.0.min(p1.0) + ox;
                let y0 = p0.1.min(p1.1) + oy;
                let x1 = p0.0.max(p1.0) + ox;
                let y1 = p0.1.max(p1.1) + oy;
                let pts = ellipse_points(x0, y0, x1, y1);
                draw_styled_path(hdc, &pts, true, self.width, self.style, color, 0, 0);
            }
            AnnoKind::Line { p0, p1 } => {
                let pts = [
                    (p0.0 as f32 + ox as f32, p0.1 as f32 + oy as f32),
                    (p1.0 as f32 + ox as f32, p1.1 as f32 + oy as f32),
                ];
                draw_styled_path(hdc, &pts, false, self.width, self.style, color, 0, 0);
            }
            AnnoKind::Arrow { p0, p1 } => {
                let dx = (p1.0 - p0.0) as f32;
                let dy = (p1.1 - p0.1) as f32;
                let len = (dx * dx + dy * dy).sqrt();
                if len < 1.0 {
                    return;
                }
                let ux = dx / len;
                let uy = dy / len;
                let head_len = (14.0 + self.width * 1.6).min(len * 0.6).max(6.0);
                let head_half = head_len * 0.55;
                let base_x = p1.0 as f32 + ox as f32 - ux * head_len;
                let base_y = p1.1 as f32 + oy as f32 - uy * head_len;
                let shaft = [
                    (p0.0 as f32 + ox as f32, p0.1 as f32 + oy as f32),
                    (base_x, base_y),
                ];
                draw_styled_path(hdc, &shaft, false, self.width, self.style, color, 0, 0);
                let left = POINT {
                    x: (base_x - uy * head_half).round() as i32,
                    y: (base_y + ux * head_half).round() as i32,
                };
                let right = POINT {
                    x: (base_x + uy * head_half).round() as i32,
                    y: (base_y - ux * head_half).round() as i32,
                };
                let tip = POINT {
                    x: p1.0 + ox,
                    y: p1.1 + oy,
                };
                fill_polygon(hdc, &[tip, left, right], color);
            }
            AnnoKind::Text { pos, text, size } => {
                let size = *size;
                let weight = if self.width >= 4.0 { 700 } else { 500 };
                let line_h = ((size as f32) * TEXT_LINE_FACTOR).round() as i32;
                for (i, line) in text.split('\n').enumerate() {
                    let y = pos.1 + oy + line_h * i as i32;
                    // 暗色描边阴影提升在浅色/杂乱背景上的可读性。
                    text_at(
                        hdc,
                        pos.0 + ox + 1,
                        y + 2,
                        line,
                        size,
                        rgb(0x000000),
                        weight,
                    );
                    text_at(hdc, pos.0 + ox, y, line, size, color, weight);
                }
            }
            AnnoKind::Number { pos, n } => {
                let cx = pos.0 + ox;
                let cy = pos.1 + oy;
                let rad = number_radius_for_width(self.width);
                let r = Rect::new(cx - rad, cy - rad, rad * 2, rad * 2);
                fill_ellipse(hdc, r, color);
                let ring = ((self.width * 0.6).round() as i32).clamp(2, 8);
                stroke_ellipse(hdc, r, ring, rgb(0xffffff));
                let label = n.to_string();
                text_in_rect(
                    hdc,
                    Rect::new(r.x, r.y - 1, r.w, r.h),
                    &label,
                    (rad as f32 * 1.15) as i32,
                    rgb(0xffffff),
                    700,
                    1,
                    1,
                    false,
                );
            }
            AnnoKind::Highlighter { .. } | AnnoKind::Mosaic { .. } => {}
        }
    }
}

fn ellipse_points(x0: i32, y0: i32, x1: i32, y1: i32) -> Vec<(f32, f32)> {
    let cx = (x0 + x1) as f32 * 0.5;
    let cy = (y0 + y1) as f32 * 0.5;
    let rx = ((x1 - x0).abs() as f32) * 0.5;
    let ry = ((y1 - y0).abs() as f32) * 0.5;
    let n = 72;
    let mut pts = Vec::with_capacity(n);
    for i in 0..n {
        let a = std::f32::consts::TAU * (i as f32) / (n as f32);
        pts.push((cx + rx * a.cos(), cy + ry * a.sin()));
    }
    pts
}

fn polyline_offset(pts: &[(f32, f32)], closed: bool, off: f32) -> Vec<(f32, f32)> {
    let n = pts.len();
    if n < 2 {
        return pts.to_vec();
    }
    let seg_normal = |i: usize| -> (f32, f32) {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let dx = b.0 - a.0;
        let dy = b.1 - a.1;
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1e-4 {
            (0.0, 0.0)
        } else {
            (-dy / len, dx / len)
        }
    };
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let mut nx = 0.0;
        let mut ny = 0.0;
        if closed || i > 0 {
            let nprev = seg_normal((i + n - 1) % n);
            nx += nprev.0;
            ny += nprev.1;
        }
        if closed || i + 1 < n {
            let nnext = seg_normal(i);
            nx += nnext.0;
            ny += nnext.1;
        }
        let len = (nx * nx + ny * ny).sqrt();
        let (nx, ny) = if len < 1e-4 {
            (0.0, 0.0)
        } else {
            (nx / len, ny / len)
        };
        out.push((pts[i].0 + nx * off, pts[i].1 + ny * off));
    }
    out
}

fn draw_solid_path(
    hdc: HDC,
    pts: &[(f32, f32)],
    closed: bool,
    width: f32,
    color: u32,
    ox: i32,
    oy: i32,
) {
    let w = width.round().max(1.0) as i32;
    let n = pts.len();
    if n < 2 {
        return;
    }
    let edges = if closed { n } else { n - 1 };
    for i in 0..edges {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        draw_line(
            hdc,
            a.0.round() as i32 + ox,
            a.1.round() as i32 + oy,
            b.0.round() as i32 + ox,
            b.1.round() as i32 + oy,
            w,
            color,
        );
    }
}

fn draw_dashed_path(
    hdc: HDC,
    pts: &[(f32, f32)],
    closed: bool,
    width: f32,
    dash: f32,
    gap: f32,
    color: u32,
    ox: i32,
    oy: i32,
) {
    let w = width.round().max(1.0) as i32;
    let n = pts.len();
    if n < 2 {
        return;
    }
    let edges = if closed { n } else { n - 1 };
    let period = dash + gap;
    let mut phase = 0.0f32;
    for i in 0..edges {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let dx = b.0 - a.0;
        let dy = b.1 - a.1;
        let len = (dx * dx + dy * dy).sqrt();
        if len < 0.5 {
            continue;
        }
        let ux = dx / len;
        let uy = dy / len;
        let mut d = 0.0f32;
        while d < len {
            let m = phase % period;
            let on = m < dash;
            let remain = if on { dash - m } else { period - m };
            let step = remain.min(len - d).max(0.5);
            if on {
                let x0 = a.0 + ux * d;
                let y0 = a.1 + uy * d;
                let x1 = a.0 + ux * (d + step);
                let y1 = a.1 + uy * (d + step);
                draw_line(
                    hdc,
                    x0.round() as i32 + ox,
                    y0.round() as i32 + oy,
                    x1.round() as i32 + ox,
                    y1.round() as i32 + oy,
                    w,
                    color,
                );
            }
            d += step;
            phase += step;
        }
    }
}

fn draw_wavy_path(
    hdc: HDC,
    pts: &[(f32, f32)],
    closed: bool,
    width: f32,
    color: u32,
    ox: i32,
    oy: i32,
) {
    let thickness = (width * 0.5).max(1.0).round() as i32;
    let amp = width.max(2.0) * 0.85;
    let wavelength = (width * 3.0).max(12.0);
    let n = pts.len();
    if n < 2 {
        return;
    }
    let edges = if closed { n } else { n - 1 };
    let mut dist = 0.0f32;
    let mut prev: Option<(f32, f32)> = None;
    for i in 0..edges {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let dx = b.0 - a.0;
        let dy = b.1 - a.1;
        let len = (dx * dx + dy * dy).sqrt();
        if len < 0.5 {
            continue;
        }
        let ux = dx / len;
        let uy = dy / len;
        let nx = -uy;
        let ny = ux;
        let mut d = 0.0f32;
        while d <= len {
            let ph = dist + d;
            let off = amp * (std::f32::consts::TAU * ph / wavelength).sin();
            let p = (a.0 + ux * d + nx * off, a.1 + uy * d + ny * off);
            if let Some(q) = prev {
                draw_line(
                    hdc,
                    q.0.round() as i32 + ox,
                    q.1.round() as i32 + oy,
                    p.0.round() as i32 + ox,
                    p.1.round() as i32 + oy,
                    thickness,
                    color,
                );
            }
            prev = Some(p);
            d += 2.0;
        }
        dist += len;
    }
}

fn draw_styled_path(
    hdc: HDC,
    pts: &[(f32, f32)],
    closed: bool,
    width: f32,
    style: LineStyle,
    color: u32,
    ox: i32,
    oy: i32,
) {
    let w = width.max(1.0);
    match style {
        LineStyle::Solid => draw_solid_path(hdc, pts, closed, w, color, ox, oy),
        LineStyle::Double => {
            let off = w * 0.5 + 2.0;
            for side in [-off, off] {
                let p = polyline_offset(pts, closed, side);
                draw_solid_path(hdc, &p, closed, (w * 0.45).max(1.0), color, ox, oy);
            }
        }
        LineStyle::Dashed => {
            let dash = (w * 2.5).max(8.0);
            let gap = (w * 1.8).max(6.0);
            draw_dashed_path(hdc, pts, closed, w, dash, gap, color, ox, oy);
        }
        LineStyle::DoubleDashed => {
            let off = w * 0.5 + 2.0;
            let sw = (w * 0.45).max(1.0);
            let dash = (sw * 2.5).max(6.0);
            let gap = (sw * 1.8).max(4.0);
            for side in [-off, off] {
                let p = polyline_offset(pts, closed, side);
                draw_dashed_path(hdc, &p, closed, sw, dash, gap, color, ox, oy);
            }
        }
        LineStyle::Wavy => draw_wavy_path(hdc, pts, closed, w, color, ox, oy),
    }
}

/// 在工具栏按钮中绘制线条样式示例。
pub fn draw_style_sample(hdc: HDC, r: Rect, style: LineStyle, color: u32) {
    let y = (r.y + r.h / 2) as f32;
    let pts = [(r.x as f32 + 4.0, y), ((r.x + r.w - 4) as f32, y)];
    draw_styled_path(hdc, &pts, false, 2.0, style, color, 0, 0);
}

fn render_highlighter(dib: &mut Dib, pts: &[(i32, i32)], color: u32, width: f32, opacity: f32) {
    if pts.is_empty() || opacity <= 0.004 {
        return;
    }
    let rad = (width * 0.5).max(2.0);
    let w = dib.w;
    let h = dib.h;
    let mut l = i32::MAX;
    let mut t = i32::MAX;
    let mut r = i32::MIN;
    let mut b = i32::MIN;
    for &(x, y) in pts {
        l = l.min(x);
        t = t.min(y);
        r = r.max(x);
        b = b.max(y);
    }
    let pad = rad.ceil() as i32 + 1;
    let x0 = (l - pad).clamp(0, w - 1);
    let y0 = (t - pad).clamp(0, h - 1);
    let x1 = (r + pad).clamp(0, w - 1);
    let y1 = (b + pad).clamp(0, h - 1);
    if x1 < x0 || y1 < y0 {
        return;
    }
    let cw = (x1 - x0 + 1) as usize;
    let ch = (y1 - y0 + 1) as usize;
    let mut cov = vec![0u8; cw * ch];
    let ir = rad.ceil() as i32;
    let stamp = |cov: &mut [u8], cx: f32, cy: f32| {
        let bx = cx.round() as i32;
        let by = cy.round() as i32;
        for dy in -ir..=ir {
            let py = by + dy;
            if py < y0 || py > y1 {
                continue;
            }
            let row = (py - y0) as usize * cw;
            for dx in -ir..=ir {
                let px = bx + dx;
                if px < x0 || px > x1 {
                    continue;
                }
                let ddx = px as f32 + 0.5 - cx;
                let ddy = py as f32 + 0.5 - cy;
                let d = (ddx * ddx + ddy * ddy).sqrt();
                let c = (rad + 0.5 - d).clamp(0.0, 1.0);
                if c > 0.0 {
                    let v = (c * 255.0) as u8;
                    let idx = row + (px - x0) as usize;
                    if v > cov[idx] {
                        cov[idx] = v;
                    }
                }
            }
        }
    };
    if pts.len() == 1 {
        stamp(&mut cov, pts[0].0 as f32, pts[0].1 as f32);
    } else {
        let step = (rad * 0.35).max(1.0);
        for seg in pts.windows(2) {
            let ax = seg[0].0 as f32;
            let ay = seg[0].1 as f32;
            let bx = seg[1].0 as f32;
            let by = seg[1].1 as f32;
            let dx = bx - ax;
            let dy = by - ay;
            let len = (dx * dx + dy * dy).sqrt();
            if len < 0.01 {
                stamp(&mut cov, ax, ay);
                continue;
            }
            let n = (len / step).ceil() as i32;
            for k in 0..=n {
                let f = (k as f32 / n.max(1) as f32).clamp(0.0, 1.0);
                stamp(&mut cov, ax + dx * f, ay + dy * f);
            }
        }
    }
    dib.flush();
    let dw = w as usize;
    let dst = dib.px_mut();
    for y in 0..ch {
        let row = (y0 as usize + y) * dw + x0 as usize;
        let crow = y * cw;
        for x in 0..cw {
            let c = cov[crow + x];
            if c != 0 {
                let a = opacity * (c as f32 / 255.0);
                blend_pixel(&mut dst[row + x], color, a);
            }
        }
    }
}

fn render_mosaic(dib: &mut Dib, pts: &[(i32, i32)], width: f32, opacity: f32) {
    if pts.is_empty() || opacity <= 0.004 {
        return;
    }
    const BLOCK: i32 = 12;
    let rad = (width * 0.5).max(4.0);
    let mut l = i32::MAX;
    let mut t = i32::MAX;
    let mut r = i32::MIN;
    let mut b = i32::MIN;
    for &(x, y) in pts {
        l = l.min(x);
        t = t.min(y);
        r = r.max(x);
        b = b.max(y);
    }
    let pad = rad.ceil() as i32 + BLOCK;
    let x0 = (l - pad).max(0) / BLOCK * BLOCK;
    let y0 = (t - pad).max(0) / BLOCK * BLOCK;
    let x1 = ((r + pad).min(dib.w - 1)).max(0);
    let y1 = ((b + pad).min(dib.h - 1)).max(0);
    if x1 < x0 || y1 < y0 {
        return;
    }
    dib.flush();
    let w = dib.w;
    let h = dib.h;
    // 先确定覆盖的块，避免边算边改造成平均色污染邻块（块互不重叠，但先收集更清晰）。
    let mut blocks: Vec<(i32, i32)> = Vec::new();
    let mut by = y0;
    while by <= y1 {
        let mut bx = x0;
        while bx <= x1 {
            let cx = (bx + BLOCK / 2) as f32;
            let cy = (by + BLOCK / 2) as f32;
            if dist_to_path(pts, cx, cy) <= rad + (BLOCK as f32) * 0.35 {
                blocks.push((bx, by));
            }
            bx += BLOCK;
        }
        by += BLOCK;
    }
    let px = dib.px_mut();
    for (bx, by) in blocks {
        let ex = (bx + BLOCK).min(w);
        let ey = (by + BLOCK).min(h);
        if ex <= bx || ey <= by {
            continue;
        }
        let mut sr = 0u64;
        let mut sg = 0u64;
        let mut sb = 0u64;
        let mut count = 0u64;
        for y in by..ey {
            let row = (y as usize) * (w as usize);
            for x in bx..ex {
                let p = px[row + x as usize];
                sr += ((p >> 16) & 0xff) as u64;
                sg += ((p >> 8) & 0xff) as u64;
                sb += (p & 0xff) as u64;
                count += 1;
            }
        }
        if count == 0 {
            continue;
        }
        let avg = 0xFF00_0000
            | (((sr / count) as u32) << 16)
            | (((sg / count) as u32) << 8)
            | ((sb / count) as u32);
        if opacity >= 0.995 {
            for y in by..ey {
                let row = (y as usize) * (w as usize);
                for x in bx..ex {
                    px[row + x as usize] = avg;
                }
            }
        } else {
            let ar = ((sr / count) as f32 * opacity) as u32;
            let ag = ((sg / count) as f32 * opacity) as u32;
            let ab = ((sb / count) as f32 * opacity) as u32;
            let inv = 1.0 - opacity;
            for y in by..ey {
                let row = (y as usize) * (w as usize);
                for x in bx..ex {
                    let p = px[row + x as usize];
                    let r = ar + (((p >> 16) & 0xff) as f32 * inv) as u32;
                    let g = ag + (((p >> 8) & 0xff) as f32 * inv) as u32;
                    let b = ab + ((p & 0xff) as f32 * inv) as u32;
                    px[row + x as usize] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
                }
            }
        }
    }
}

/// 合成图像：基底图像 + 全部标注对象。
pub fn compose(base: &ImageBuf, objects: &[Anno]) -> Option<Dib> {
    // 合成会先整幅覆盖底图，使用未初始化位图避免额外清零。
    let mut dib = Dib::new_uninit(base.w, base.h)?;
    compose_into(&mut dib, base, objects);
    Some(dib)
}

/// 复用已有 DIB 重新合成图像（避免每帧重建位图与临时分配）。
pub fn compose_into(dib: &mut Dib, base: &ImageBuf, objects: &[Anno]) {
    if dib.w != base.w || dib.h != base.h {
        return;
    }
    dib.blit_image(base, 0, 0, base.w, base.h, 0, 0);
    for obj in objects {
        obj.render(dib);
    }
    dib.flush();
}

// ───────────────────────────── 工具栏图标 ─────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Cursor,
    Brush,
    Rect,
    Ellipse,
    Line,
    Highlighter,
    Mosaic,
    Arrow,
    Text,
    Number,
    Eraser,
    LongShot,
    Pin,
    Whiteboard,
    Blackboard,
    Gif,
    Video,
    Qr,
    Download,
    Close,
    Confirm,
    More,
    Clear,
}

/// 在 `(cx, cy)` 附近绘制 18×18 的矢量图标（所有图标视觉重心统一对齐画布中心）。
pub fn draw_icon(hdc: HDC, cx: i32, cy: i32, icon: Icon, color: u32) {
    let lw = 2;
    let x0 = cx - 9;
    let y0 = cy - 9;
    let rect = |x: i32, y: i32, w: i32, h: i32| Rect::new(x0 + x, y0 + y, w, h);
    match icon {
        Icon::Cursor => {
            // 标准鼠标箭头指针：实心经典斜向箭头（尖角在左上，尾柄朝右下）
            let pts = [
                POINT {
                    x: x0 + 4,
                    y: y0 + 1,
                },
                POINT {
                    x: x0 + 4,
                    y: y0 + 15,
                },
                POINT {
                    x: x0 + 7,
                    y: y0 + 12,
                },
                POINT {
                    x: x0 + 9,
                    y: y0 + 16,
                },
                POINT {
                    x: x0 + 11,
                    y: y0 + 15,
                },
                POINT {
                    x: x0 + 9,
                    y: y0 + 11,
                },
                POINT {
                    x: x0 + 13,
                    y: y0 + 11,
                },
            ];
            fill_polygon(hdc, &pts, color);
        }
        Icon::Brush => {
            // 斜向画笔（笔杆 + 笔尖）：指向左下的铅笔造型
            let pts = [
                POINT {
                    x: x0 + 12,
                    y: y0 + 2,
                },
                POINT {
                    x: x0 + 15,
                    y: y0 + 5,
                },
                POINT {
                    x: x0 + 8,
                    y: y0 + 12,
                },
                POINT {
                    x: x0 + 3,
                    y: y0 + 15,
                },
                POINT {
                    x: x0 + 5,
                    y: y0 + 9,
                },
            ];
            fill_polygon(hdc, &pts, color);
        }
        Icon::Rect => stroke_rect(hdc, rect(2, 3, 14, 12), lw, color),
        Icon::Ellipse => stroke_ellipse(hdc, rect(2, 3, 14, 12), lw, color),
        Icon::Line => draw_line(hdc, x0 + 3, y0 + 14, x0 + 15, y0 + 4, lw, color),
        Icon::Highlighter => {
            // 斜向荧光笔：粗笔身 + 扁平笔尖 + 下方高亮线
            let body = [
                POINT {
                    x: x0 + 16,
                    y: y0 + 3,
                },
                POINT {
                    x: x0 + 13,
                    y: y0 + 2,
                },
                POINT {
                    x: x0 + 5,
                    y: y0 + 10,
                },
                POINT {
                    x: x0 + 8,
                    y: y0 + 13,
                },
            ];
            fill_polygon(hdc, &body, color);
            let tip = [
                POINT {
                    x: x0 + 5,
                    y: y0 + 10,
                },
                POINT {
                    x: x0 + 3,
                    y: y0 + 14,
                },
                POINT {
                    x: x0 + 8,
                    y: y0 + 13,
                },
            ];
            fill_polygon(hdc, &tip, color);
            draw_line(hdc, x0 + 3, y0 + 15, x0 + 15, y0 + 15, lw, color);
        }
        Icon::Mosaic => {
            for gy in 0..3 {
                for gx in 0..3 {
                    let r = rect(2 + gx * 5, 2 + gy * 5, 4, 4);
                    if (gx + gy) % 2 == 0 {
                        fill_rect(hdc, r, color);
                    } else {
                        stroke_rect(hdc, r, 1, color);
                    }
                }
            }
        }
        Icon::Arrow => {
            draw_line(hdc, x0 + 4, y0 + 14, x0 + 14, y0 + 4, lw, color);
            draw_line(hdc, x0 + 8, y0 + 4, x0 + 14, y0 + 4, lw, color);
            draw_line(hdc, x0 + 14, y0 + 4, x0 + 14, y0 + 10, lw, color);
        }
        Icon::Text => {
            draw_line(hdc, x0 + 4, y0 + 4, x0 + 14, y0 + 4, lw, color);
            draw_line(hdc, x0 + 9, y0 + 4, x0 + 9, y0 + 14, lw, color);
            draw_line(hdc, x0 + 6, y0 + 14, x0 + 12, y0 + 14, lw, color);
        }
        Icon::Number => {
            // 镂空圆圈 + 几何数字 1
            stroke_ellipse(hdc, rect(1, 1, 16, 16), 2, color);
            draw_line(hdc, x0 + 9, y0 + 5, x0 + 9, y0 + 13, 2, color);
            draw_line(hdc, x0 + 6, y0 + 7, x0 + 9, y0 + 5, 2, color);
            draw_line(hdc, x0 + 6, y0 + 13, x0 + 12, y0 + 13, 2, color);
        }
        Icon::Eraser => {
            // 斜放橡皮：主体线框 + 中部分隔线 + 底部擦除线
            draw_line(hdc, x0 + 5, y0 + 9, x0 + 11, y0 + 2, lw, color);
            draw_line(hdc, x0 + 11, y0 + 2, x0 + 16, y0 + 6, lw, color);
            draw_line(hdc, x0 + 16, y0 + 6, x0 + 10, y0 + 13, lw, color);
            draw_line(hdc, x0 + 10, y0 + 13, x0 + 5, y0 + 9, lw, color);
            draw_line(hdc, x0 + 8, y0 + 7, x0 + 13, y0 + 11, 1, color);
            draw_line(hdc, x0 + 3, y0 + 15, x0 + 15, y0 + 15, lw, color);
        }
        Icon::LongShot => {
            // 上下两条边界线 + 中间上下双向箭头，表示纵向延展的长截图
            draw_line(hdc, x0 + 2, y0 + 2, x0 + 16, y0 + 2, lw, color);
            draw_line(hdc, x0 + 2, y0 + 16, x0 + 16, y0 + 16, lw, color);
            draw_line(hdc, x0 + 9, y0 + 5, x0 + 9, y0 + 13, lw, color);
            fill_polygon(
                hdc,
                &[
                    POINT {
                        x: x0 + 9,
                        y: y0 + 4,
                    },
                    POINT {
                        x: x0 + 6,
                        y: y0 + 7,
                    },
                    POINT {
                        x: x0 + 12,
                        y: y0 + 7,
                    },
                ],
                color,
            );
            fill_polygon(
                hdc,
                &[
                    POINT {
                        x: x0 + 9,
                        y: y0 + 14,
                    },
                    POINT {
                        x: x0 + 6,
                        y: y0 + 11,
                    },
                    POINT {
                        x: x0 + 12,
                        y: y0 + 11,
                    },
                ],
                color,
            );
        }
        Icon::Pin => {
            // 图钉：宽圆角钉帽 + 窄钉柱 + 加宽钉盘 + 收尖针
            round_rect(hdc, rect(3, 1, 12, 4), 2, Some(color), None);
            fill_rect(hdc, rect(6, 4, 6, 4), color);
            fill_polygon(
                hdc,
                &[
                    POINT {
                        x: x0 + 6,
                        y: y0 + 7,
                    },
                    POINT {
                        x: x0 + 12,
                        y: y0 + 7,
                    },
                    POINT {
                        x: x0 + 14,
                        y: y0 + 10,
                    },
                    POINT {
                        x: x0 + 4,
                        y: y0 + 10,
                    },
                ],
                color,
            );
            fill_rect(hdc, rect(5, 9, 8, 1), color);
            fill_polygon(
                hdc,
                &[
                    POINT {
                        x: x0 + 8,
                        y: y0 + 10,
                    },
                    POINT {
                        x: x0 + 10,
                        y: y0 + 10,
                    },
                    POINT {
                        x: x0 + 9,
                        y: y0 + 17,
                    },
                ],
                color,
            );
        }
        Icon::Whiteboard => {
            // 白板：带边框的板面 + 板面内容线 + 底部支架
            stroke_rect(hdc, rect(1, 2, 16, 11), lw, color);
            draw_line(hdc, x0 + 4, y0 + 6, x0 + 12, y0 + 6, 2, color);
            draw_line(hdc, x0 + 4, y0 + 9, x0 + 9, y0 + 9, 2, color);
            draw_line(hdc, x0 + 9, y0 + 13, x0 + 9, y0 + 15, 2, color);
            draw_line(hdc, x0 + 5, y0 + 17, x0 + 13, y0 + 17, lw, color);
        }
        Icon::Blackboard => {
            // 黑板：实心深色板面（与空心线框白板区分）+ 底部支架
            round_rect(hdc, rect(1, 2, 16, 11), 1, Some(color), None);
            draw_line(hdc, x0 + 9, y0 + 13, x0 + 9, y0 + 15, 2, color);
            draw_line(hdc, x0 + 5, y0 + 17, x0 + 13, y0 + 17, lw, color);
        }
        Icon::Clear => {
            // 清屏（清空）：垃圾桶造型——桶盖 + 提手 + 桶身 + 内部竖线
            draw_line(hdc, x0 + 2, y0 + 5, x0 + 16, y0 + 5, lw, color);
            draw_line(hdc, x0 + 6, y0 + 2, x0 + 12, y0 + 2, lw, color);
            draw_line(hdc, x0 + 4, y0 + 5, x0 + 5, y0 + 16, lw, color);
            draw_line(hdc, x0 + 14, y0 + 5, x0 + 13, y0 + 16, lw, color);
            draw_line(hdc, x0 + 5, y0 + 16, x0 + 13, y0 + 16, lw, color);
            draw_line(hdc, x0 + 8, y0 + 8, x0 + 8, y0 + 13, 1, color);
            draw_line(hdc, x0 + 11, y0 + 8, x0 + 11, y0 + 13, 1, color);
        }
        Icon::Gif => {
            // 用加粗几何笔画直接绘制 GIF 三个字母，避免小字号在 18px 画布上糊成一团
            // G
            draw_line(hdc, x0 + 2, y0 + 6, x0 + 2, y0 + 4, lw, color);
            draw_line(hdc, x0 + 2, y0 + 4, x0 + 5, y0 + 4, lw, color);
            draw_line(hdc, x0 + 5, y0 + 4, x0 + 5, y0 + 6, lw, color);
            draw_line(hdc, x0 + 2, y0 + 4, x0 + 2, y0 + 14, lw, color);
            draw_line(hdc, x0 + 2, y0 + 14, x0 + 5, y0 + 14, lw, color);
            draw_line(hdc, x0 + 5, y0 + 14, x0 + 5, y0 + 9, lw, color);
            draw_line(hdc, x0 + 5, y0 + 9, x0 + 3, y0 + 9, lw, color);
            // I
            draw_line(hdc, x0 + 8, y0 + 4, x0 + 8, y0 + 14, lw, color);
            // F
            draw_line(hdc, x0 + 11, y0 + 4, x0 + 15, y0 + 4, lw, color);
            draw_line(hdc, x0 + 11, y0 + 4, x0 + 11, y0 + 14, lw, color);
            draw_line(hdc, x0 + 11, y0 + 9, x0 + 14, y0 + 9, lw, color);
        }
        Icon::Video => {
            round_rect(hdc, rect(1, 4, 11, 10), 2, Some(color), None);
            let pts = [
                POINT {
                    x: x0 + 13,
                    y: y0 + 7,
                },
                POINT {
                    x: x0 + 17,
                    y: y0 + 4,
                },
                POINT {
                    x: x0 + 17,
                    y: y0 + 14,
                },
                POINT {
                    x: x0 + 13,
                    y: y0 + 11,
                },
            ];
            fill_polygon(hdc, &pts, color);
        }
        Icon::Qr => {
            for (qx, qy) in [(1, 1), (10, 1), (1, 10)] {
                stroke_rect(hdc, rect(qx, qy, 7, 7), 2, color);
                fill_rect(hdc, rect(qx + 2, qy + 2, 3, 3), color);
            }
            fill_rect(hdc, rect(10, 10, 2, 2), color);
            fill_rect(hdc, rect(14, 10, 2, 2), color);
            fill_rect(hdc, rect(10, 14, 2, 2), color);
            fill_rect(hdc, rect(14, 14, 3, 3), color);
            fill_rect(hdc, rect(12, 12, 2, 2), color);
        }
        Icon::Download => {
            draw_line(hdc, x0 + 9, y0 + 1, x0 + 9, y0 + 12, lw, color);
            let pts = [
                POINT {
                    x: x0 + 5,
                    y: y0 + 9,
                },
                POINT {
                    x: x0 + 13,
                    y: y0 + 9,
                },
                POINT {
                    x: x0 + 9,
                    y: y0 + 13,
                },
            ];
            fill_polygon(hdc, &pts, color);
            draw_line(hdc, x0 + 3, y0 + 14, x0 + 3, y0 + 16, lw, color);
            draw_line(hdc, x0 + 3, y0 + 16, x0 + 15, y0 + 16, lw, color);
            draw_line(hdc, x0 + 15, y0 + 16, x0 + 15, y0 + 14, lw, color);
        }
        Icon::Close => {
            draw_line(hdc, x0 + 4, y0 + 4, x0 + 14, y0 + 14, lw, color);
            draw_line(hdc, x0 + 14, y0 + 4, x0 + 4, y0 + 14, lw, color);
        }
        Icon::Confirm => {
            draw_line(hdc, x0 + 3, y0 + 9, x0 + 8, y0 + 14, 3, color);
            draw_line(hdc, x0 + 8, y0 + 14, x0 + 16, y0 + 3, 3, color);
        }
        Icon::More => {
            for dx in [-5, 0, 5] {
                fill_rect(hdc, Rect::new(cx + dx - 1, cy - 1, 3, 3), color);
            }
        }
    }
}
