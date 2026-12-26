//! 标注对象模型、命中测试、对象绘制与工具栏矢量图标。

use crate::gdi::{
    Dib, ImageBuf, Rect, blend_pixel, draw_line, fill_ellipse, fill_polygon, fill_rect, rgb,
    round_rect, stroke_ellipse, stroke_rect, text_at, text_in_rect,
};
use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Gdi::HDC;

pub const STROKE_WIDTH: f32 = 3.0;
pub const HIGHLIGHT_WIDTH: f32 = 18.0;
pub const MOSAIC_WIDTH: f32 = 26.0;
pub const TEXT_SIZE: i32 = 24;
pub const NUMBER_RADIUS: i32 = 14;
const TEXT_LINE_FACTOR: f32 = 1.35;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Pointer,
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
            _ => STROKE_WIDTH,
        }
    }
}

#[derive(Clone, Debug)]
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

#[derive(Clone, Debug)]
pub struct Anno {
    pub kind: AnnoKind,
    pub color: u32,
    pub width: f32,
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
    pub fn new(kind: AnnoKind, color: u32, width: f32) -> Self {
        Self { kind, color, width }
    }

    pub fn bounds(&self) -> Rect {
        let pad = (self.width * 0.5).ceil() as i32 + 2;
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
                let rad = NUMBER_RADIUS + 3;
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
                let r = NUMBER_RADIUS + tol;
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
            AnnoKind::Rect { p0, p1 } => {
                let r = Rect::from_points(p0.0, p0.1, p1.0, p1.1);
                stroke_rect(dib.hdc, r, self.width.round().max(1.0) as i32, self.color);
            }
            AnnoKind::Ellipse { p0, p1 } => {
                let r = Rect::from_points(p0.0, p0.1, p1.0, p1.1);
                stroke_ellipse(dib.hdc, r, self.width.round().max(1.0) as i32, self.color);
            }
            AnnoKind::Line { p0, p1 } => {
                draw_line(
                    dib.hdc,
                    p0.0,
                    p0.1,
                    p1.0,
                    p1.1,
                    self.width.round().max(1.0) as i32,
                    self.color,
                );
            }
            AnnoKind::Arrow { p0, p1 } => {
                let w = self.width.round().max(1.0) as i32;
                let dx = (p1.0 - p0.0) as f32;
                let dy = (p1.1 - p0.1) as f32;
                let len = (dx * dx + dy * dy).sqrt();
                if len < 1.0 {
                    return;
                }
                let ux = dx / len;
                let uy = dy / len;
                let head_len = (14.0 + self.width * 1.6).min(len * 0.6).max(6.0);
                let head_half = head_len * 0.5;
                let base_x = p1.0 as f32 - ux * head_len;
                let base_y = p1.1 as f32 - uy * head_len;
                draw_line(
                    dib.hdc,
                    p0.0,
                    p0.1,
                    base_x.round() as i32,
                    base_y.round() as i32,
                    w,
                    self.color,
                );
                let left = POINT {
                    x: (base_x - uy * head_half).round() as i32,
                    y: (base_y + ux * head_half).round() as i32,
                };
                let right = POINT {
                    x: (base_x + uy * head_half).round() as i32,
                    y: (base_y - ux * head_half).round() as i32,
                };
                let tip = POINT { x: p1.0, y: p1.1 };
                fill_polygon(dib.hdc, &[tip, left, right], self.color);
            }
            AnnoKind::Highlighter { pts } => {
                render_highlighter(dib, pts, self.color, self.width);
            }
            AnnoKind::Mosaic { pts } => {
                render_mosaic(dib, pts, self.width);
            }
            AnnoKind::Text { pos, text, size } => {
                let size = *size;
                let line_h = ((size as f32) * TEXT_LINE_FACTOR).round() as i32;
                for (i, line) in text.split('\n').enumerate() {
                    let y = pos.1 + line_h * i as i32;
                    // 暗色描边阴影提升在浅色/杂乱背景上的可读性。
                    text_at(dib.hdc, pos.0 + 1, y + 2, line, size, rgb(0x000000), 600);
                    text_at(dib.hdc, pos.0, y, line, size, self.color, 600);
                }
            }
            AnnoKind::Number { pos, n } => {
                let r = Rect::new(
                    pos.0 - NUMBER_RADIUS,
                    pos.1 - NUMBER_RADIUS,
                    NUMBER_RADIUS * 2,
                    NUMBER_RADIUS * 2,
                );
                fill_ellipse(dib.hdc, r, self.color);
                stroke_ellipse(dib.hdc, r, 2, rgb(0xffffff));
                let label = n.to_string();
                text_in_rect(
                    dib.hdc,
                    Rect::new(r.x, r.y - 1, r.w, r.h),
                    &label,
                    (NUMBER_RADIUS as f32 * 1.15) as i32,
                    rgb(0xffffff),
                    700,
                    1,
                    1,
                    false,
                );
            }
        }
    }
}

fn render_highlighter(dib: &mut Dib, pts: &[(i32, i32)], color: u32, width: f32) {
    if pts.is_empty() {
        return;
    }
    let rad = (width * 0.5).max(2.0);
    let alpha = 0.42f32;
    let w = dib.w;
    let h = dib.h;
    // 覆盖范围：路径包围盒外扩半径。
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
    let x0 = (l - pad).max(0);
    let y0 = (t - pad).max(0);
    let x1 = (r + pad).min(w - 1);
    let y1 = (b + pad).min(h - 1);
    if x1 < x0 || y1 < y0 {
        return;
    }
    dib.flush();
    let px = dib.px_mut();
    let segments: Vec<((f32, f32), (f32, f32))> = if pts.len() == 1 {
        vec![(
            (pts[0].0 as f32, pts[0].1 as f32),
            (pts[0].0 as f32, pts[0].1 as f32),
        )]
    } else {
        pts.windows(2)
            .map(|w| {
                (
                    (w[0].0 as f32, w[0].1 as f32),
                    (w[1].0 as f32, w[1].1 as f32),
                )
            })
            .collect()
    };
    for y in y0..=y1 {
        let row = (y as usize) * (w as usize);
        for x in x0..=x1 {
            let mut dmin = f32::MAX;
            for &((ax, ay), (bx, by)) in &segments {
                let d = point_seg_dist(x as f32 + 0.5, y as f32 + 0.5, ax, ay, bx, by);
                if d < dmin {
                    dmin = d;
                }
            }
            let cov = (rad + 0.5 - dmin).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_pixel(&mut px[row + x as usize], color, alpha * cov);
            }
        }
    }
}

fn render_mosaic(dib: &mut Dib, pts: &[(i32, i32)], width: f32) {
    if pts.is_empty() {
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
        let c = 0xFF00_0000
            | (((sr / count) as u32) << 16)
            | (((sg / count) as u32) << 8)
            | ((sb / count) as u32);
        for y in by..ey {
            let row = (y as usize) * (w as usize);
            for x in bx..ex {
                px[row + x as usize] = c;
            }
        }
    }
}

/// 合成图像：基底图像 + 全部标注对象。
pub fn compose(base: &ImageBuf, objects: &[Anno]) -> Option<Dib> {
    let mut dib = Dib::from_image(base)?;
    dib.opaque_all();
    for obj in objects {
        obj.render(&mut dib);
    }
    dib.flush();
    // GDI 绘制可能清掉 alpha 字节，统一补齐为不透明。
    dib.opaque_all();
    Some(dib)
}

// ───────────────────────────── 工具栏图标 ─────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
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
    Gif,
    Video,
    Qr,
    Download,
    Close,
    Confirm,
}

/// 在 `(cx, cy)` 附近绘制 22×22 的矢量图标。
pub fn draw_icon(hdc: HDC, cx: i32, cy: i32, icon: Icon, color: u32) {
    let lw = 2;
    let x0 = cx - 9;
    let y0 = cy - 9;
    let rect = |x: i32, y: i32, w: i32, h: i32| Rect::new(x0 + x, y0 + y, w, h);
    match icon {
        Icon::Rect => stroke_rect(hdc, rect(2, 4, 14, 11), lw, color),
        Icon::Ellipse => stroke_ellipse(hdc, rect(2, 4, 14, 11), lw, color),
        Icon::Line => draw_line(hdc, x0 + 3, y0 + 15, x0 + 15, y0 + 3, lw, color),
        Icon::Highlighter => {
            // 斜向荧光笔：粗笔身 + 笔尖
            draw_line(hdc, x0 + 5, y0 + 13, x0 + 13, y0 + 5, 6, color);
            draw_line(hdc, x0 + 3, y0 + 16, x0 + 6, y0 + 13, 2, color);
            draw_line(hdc, x0 + 3, y0 + 17, x0 + 11, y0 + 17, 2, color);
        }
        Icon::Mosaic => {
            for gy in 0..3 {
                for gx in 0..3 {
                    let r = rect(2 + gx * 5, 3 + gy * 5, 4, 4);
                    if (gx + gy) % 2 == 0 {
                        fill_rect(hdc, r, color);
                    } else {
                        stroke_rect(hdc, r, 1, color);
                    }
                }
            }
        }
        Icon::Arrow => {
            draw_line(hdc, x0 + 3, y0 + 15, x0 + 14, y0 + 4, lw, color);
            let pts = [
                POINT {
                    x: x0 + 16,
                    y: y0 + 2,
                },
                POINT {
                    x: x0 + 15,
                    y: y0 + 11,
                },
                POINT {
                    x: x0 + 7,
                    y: y0 + 3,
                },
            ];
            fill_polygon(hdc, &pts, color);
        }
        Icon::Text => {
            text_at(hdc, x0 + 3, y0 + 0, "T", 20, color, 700);
        }
        Icon::Number => {
            fill_ellipse(hdc, rect(2, 2, 15, 15), color);
            text_in_rect(
                hdc,
                rect(2, 1, 15, 15),
                "1",
                12,
                rgb(0xffffff),
                700,
                1,
                1,
                false,
            );
        }
        Icon::Eraser => {
            // 倾斜橡皮：平行四边形线框 + 擦底线
            draw_line(hdc, x0 + 4, y0 + 13, x0 + 10, y0 + 5, 2, color);
            draw_line(hdc, x0 + 10, y0 + 5, x0 + 16, y0 + 9, 2, color);
            draw_line(hdc, x0 + 16, y0 + 9, x0 + 10, y0 + 17, 2, color);
            draw_line(hdc, x0 + 10, y0 + 17, x0 + 4, y0 + 13, 2, color);
            draw_line(hdc, x0 + 3, y0 + 17, x0 + 17, y0 + 17, 1, color);
            draw_line(hdc, x0 + 8, y0 + 9, x0 + 13, y0 + 13, 1, color);
        }
        Icon::LongShot => {
            // 叠放的两张页面 + 向下箭头
            stroke_rect(hdc, rect(4, 1, 11, 7), 1, color);
            stroke_rect(hdc, rect(2, 4, 11, 8), lw, color);
            draw_line(hdc, x0 + 8, y0 + 12, x0 + 8, y0 + 19, lw, color);
            let pts = [
                POINT {
                    x: x0 + 8,
                    y: y0 + 20,
                },
                POINT {
                    x: x0 + 4,
                    y: y0 + 16,
                },
                POINT {
                    x: x0 + 12,
                    y: y0 + 16,
                },
            ];
            fill_polygon(hdc, &pts, color);
        }
        Icon::Pin => {
            // 图钉：圆头 + 针身
            fill_ellipse(hdc, rect(4, 1, 13, 11), color);
            draw_line(hdc, x0 + 10, y0 + 11, x0 + 8, y0 + 19, 2, color);
            draw_line(hdc, x0 + 4, y0 + 12, x0 + 15, y0 + 12, 2, color);
        }
        Icon::Gif => {
            round_rect(hdc, rect(1, 3, 17, 13), 3, None, Some((color, 2)));
            let pts = [
                POINT {
                    x: x0 + 8,
                    y: y0 + 6,
                },
                POINT {
                    x: x0 + 8,
                    y: y0 + 13,
                },
                POINT {
                    x: x0 + 14,
                    y: y0 + 9,
                },
            ];
            fill_polygon(hdc, &pts, color);
        }
        Icon::Video => {
            round_rect(hdc, rect(1, 4, 12, 12), 2, Some(color), None);
            let pts = [
                POINT {
                    x: x0 + 14,
                    y: y0 + 8,
                },
                POINT {
                    x: x0 + 19,
                    y: y0 + 5,
                },
                POINT {
                    x: x0 + 19,
                    y: y0 + 15,
                },
                POINT {
                    x: x0 + 14,
                    y: y0 + 12,
                },
            ];
            fill_polygon(hdc, &pts, color);
        }
        Icon::Qr => {
            for (qx, qy) in [(1, 1), (12, 1), (1, 12)] {
                stroke_rect(hdc, rect(qx, qy, 7, 7), 2, color);
                fill_rect(hdc, rect(qx + 2, qy + 2, 3, 3), color);
            }
            fill_rect(hdc, rect(12, 12, 3, 3), color);
            fill_rect(hdc, rect(16, 12, 2, 2), color);
            fill_rect(hdc, rect(12, 16, 2, 2), color);
            fill_rect(hdc, rect(16, 16, 3, 3), color);
        }
        Icon::Download => {
            draw_line(hdc, x0 + 10, y0 + 2, x0 + 10, y0 + 13, lw, color);
            let pts = [
                POINT {
                    x: x0 + 10,
                    y: y0 + 15,
                },
                POINT {
                    x: x0 + 5,
                    y: y0 + 10,
                },
                POINT {
                    x: x0 + 15,
                    y: y0 + 10,
                },
            ];
            fill_polygon(hdc, &pts, color);
            draw_line(hdc, x0 + 3, y0 + 18, x0 + 3, y0 + 16, lw, color);
            draw_line(hdc, x0 + 3, y0 + 18, x0 + 17, y0 + 18, lw, color);
            draw_line(hdc, x0 + 17, y0 + 18, x0 + 17, y0 + 16, lw, color);
        }
        Icon::Close => {
            draw_line(hdc, x0 + 4, y0 + 4, x0 + 16, y0 + 16, lw, color);
            draw_line(hdc, x0 + 16, y0 + 4, x0 + 4, y0 + 16, lw, color);
        }
        Icon::Confirm => {
            draw_line(hdc, x0 + 3, y0 + 10, x0 + 8, y0 + 15, 3, color);
            draw_line(hdc, x0 + 8, y0 + 15, x0 + 18, y0 + 4, 3, color);
        }
    }
}
