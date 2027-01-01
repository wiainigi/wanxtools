//! 窗口工具的纯几何计算：排布条与缩略图布局、小区域命中、九宫格缩放、窗口居中。
//! 钩子线程与 UI 线程共用同一套计算，保证绘制、命中与最终放置完全一致。

use crate::settings::{LayoutKind, TRIGGER_STRIP_HEIGHT, Zone};

/// 排布条（展开后）内边距。
pub const BAR_PAD: i32 = 14;
/// 单个布局示意缩略图宽高。
pub const THUMB_W: i32 = 92;
pub const THUMB_H: i32 = 58;
/// 相邻缩略图间距。
pub const THUMB_GAP: i32 = 10;
/// 展开后的布局选择窗口与屏幕顶部的间距。
pub const BAR_TOP_GAP: i32 = 10;
/// 展开后的排布条总高度：上下内边距 + 缩略图（不显示布局名称）。
pub const BAR_HEIGHT: i32 = BAR_PAD * 2 + THUMB_H;
/// 覆盖层元素统一圆角（逻辑像素）。
pub const UI_RADIUS: i32 = 8;
/// 未启用任何布局时排布条的最小内容宽度。
const EMPTY_BAR_W: i32 = 360;
/// 拖动缩放时的窗口最小尺寸。
pub const MIN_WINDOW_W: i32 = 120;
pub const MIN_WINDOW_H: i32 = 80;

/// 物理像素矩形（屏幕坐标）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PhysRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl PhysRect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn right(&self) -> i32 {
        self.x + self.w
    }

    pub const fn bottom(&self) -> i32 {
        self.y + self.h
    }

    pub fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    pub fn center(&self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }
}

/// 逻辑像素按 DPI 缩放比例换算为物理像素（不小于 1）。
pub fn scaled(v: i32, scale: f32) -> i32 {
    (v as f32 * scale).round().max(1.0) as i32
}

/// 当前 DPI 缩放比例（1.0 = 96 DPI）。
pub fn dpi_to_scale(dpi: u32) -> f32 {
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
}

/// 顶部 20px 触发感应条：高度为 20px，宽度与内部全部预览的实际内容宽度一致，
/// 在显示器顶部水平居中（不再从左到右铺满）。
pub fn trigger_strip_rect(monitor: PhysRect, layouts: &[LayoutKind], scale: f32) -> PhysRect {
    let bar = bar_layout(monitor, layouts, scale).bar;
    PhysRect::new(
        bar.x,
        monitor.y,
        bar.w.max(1),
        scaled(TRIGGER_STRIP_HEIGHT, scale).min(monitor.h.max(1)),
    )
}

/// 单个布局缩略图在排布条上的位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Thumb {
    pub kind: LayoutKind,
    pub rect: PhysRect,
}

/// 展开后的排布条布局：整体矩形与各布局缩略图。
#[derive(Debug, Clone)]
pub struct BarLayout {
    pub bar: PhysRect,
    pub thumbs: Vec<Thumb>,
    pub pad: i32,
}

/// 根据显示器矩形与启用的布局计算排布条位置：宽度取全部预览的实际内容宽度，
/// 在显示器顶部水平居中，并与屏幕顶部留出 `BAR_TOP_GAP` 间距。
pub fn bar_layout(monitor: PhysRect, layouts: &[LayoutKind], scale: f32) -> BarLayout {
    let pad = scaled(BAR_PAD, scale);
    let bar_h = scaled(BAR_HEIGHT, scale).min(monitor.h.max(1));
    let max_w = monitor.w.max(1);
    let n = layouts.len() as i32;
    let mut thumb_w = scaled(THUMB_W, scale);
    let mut gap = scaled(THUMB_GAP, scale);
    let mut content_w = if n == 0 {
        scaled(EMPTY_BAR_W, scale)
    } else {
        n * thumb_w + (n - 1) * gap + 2 * pad
    };
    if content_w > max_w {
        // 布局较多或屏幕较窄时等比缩小缩略图与间距，保证全部布局都可展示与命中。
        let avail = (max_w - 2 * pad).max(1);
        let total = n * thumb_w + (n - 1) * gap;
        if total > avail && n > 0 {
            let k = avail as f32 / total as f32;
            thumb_w = ((thumb_w as f32 * k).floor() as i32).max(24);
            gap = ((gap as f32 * k).floor() as i32).max(2);
        }
        content_w = if n == 0 {
            max_w
        } else {
            (n * thumb_w + (n - 1) * gap + 2 * pad).min(max_w)
        };
    }
    let bar_w = content_w.max(1);
    let bar_x = monitor.x + ((monitor.w - bar_w) / 2).max(0);
    let bar_y = monitor.y + scaled(BAR_TOP_GAP, scale);
    let bar = PhysRect::new(bar_x, bar_y, bar_w, bar_h);
    let thumb_h = scaled(THUMB_H, scale).min((bar.bottom() - pad - (bar.y + pad)).max(16));
    let thumbs = if n == 0 {
        Vec::new()
    } else {
        let total = n * thumb_w + (n - 1) * gap;
        let start_x = bar.x + ((bar.w - total) / 2).max(0);
        let thumb_y = bar.y + pad;
        layouts
            .iter()
            .enumerate()
            .map(|(ix, kind)| Thumb {
                kind: *kind,
                rect: PhysRect::new(
                    start_x + ix as i32 * (thumb_w + gap),
                    thumb_y,
                    thumb_w,
                    thumb_h,
                ),
            })
            .collect()
    };
    BarLayout { bar, thumbs, pad }
}

/// 将缩略图矩形按布局比例切成各小区域（与缩略图一一对应）。
pub fn zone_rects(thumb: PhysRect, kind: LayoutKind) -> Vec<PhysRect> {
    kind.zones()
        .iter()
        .map(|z| {
            let x0 = thumb.x + (thumb.w as f32 * z.x).round() as i32;
            let y0 = thumb.y + (thumb.h as f32 * z.y).round() as i32;
            let x1 = thumb.x + (thumb.w as f32 * (z.x + z.w)).round() as i32;
            let y1 = thumb.y + (thumb.h as f32 * (z.y + z.h)).round() as i32;
            PhysRect::new(x0, y0, (x1 - x0).max(1), (y1 - y0).max(1))
        })
        .collect()
}

/// 将排布条内的屏幕坐标矩形换算为排布条窗口内的局部坐标（绘制用）。
/// 排布条窗口的原点位于 `bar.x / bar.y`（不是显示器原点），绘制、
/// 命中与最终放置必须共用同一套坐标基准。
pub fn bar_local(bar: PhysRect, r: PhysRect) -> PhysRect {
    PhysRect::new(r.x - bar.x, r.y - bar.y, r.w, r.h)
}

/// 命中顶部排布条中的某个布局小区域：返回（布局，小区域下标）。
pub fn hit_bar(
    monitor: PhysRect,
    layouts: &[LayoutKind],
    scale: f32,
    px: i32,
    py: i32,
) -> Option<(LayoutKind, usize)> {
    let layout = bar_layout(monitor, layouts, scale);
    if !layout.bar.contains(px, py) {
        return None;
    }
    for thumb in &layout.thumbs {
        if thumb.rect.contains(px, py) {
            for (ix, rect) in zone_rects(thumb.rect, thumb.kind).iter().enumerate() {
                if rect.contains(px, py) {
                    return Some((thumb.kind, ix));
                }
            }
        }
    }
    None
}

/// 按比例将某个布局小区域换算为显示器（工作区）上的目标窗口矩形。
pub fn placed_rect(area: PhysRect, kind: LayoutKind, zone_ix: usize) -> Option<PhysRect> {
    let zone: &Zone = kind.zones().get(zone_ix)?;
    Some(ratio_rect(area, *zone))
}

fn ratio_rect(area: PhysRect, z: Zone) -> PhysRect {
    let x0 = area.x + (area.w as f32 * z.x).round() as i32;
    let y0 = area.y + (area.h as f32 * z.y).round() as i32;
    let x1 = area.x + (area.w as f32 * (z.x + z.w)).round() as i32;
    let y1 = area.y + (area.h as f32 * (z.y + z.h)).round() as i32;
    PhysRect::new(x0, y0, (x1 - x0).max(1), (y1 - y0).max(1))
}

/// 窗口九宫格拖拽缩放时被拖动的边：为 true 表示该边跟随光标移动（对边固定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ResizeEdges {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

impl ResizeEdges {
    pub fn any(&self) -> bool {
        self.left || self.right || self.top || self.bottom
    }
}

/// 依据光标在窗口内的归一化坐标（0..1）判定拖动的是哪几条边：
/// 左 1/3 → 拖动左边（固定右边），右 1/3 → 拖动右边（固定左边）；上下同理；
/// 中间区域对应的维度不变（即九宫格的中心格不改变窗口大小）。
pub fn resize_edges(nx: f32, ny: f32) -> ResizeEdges {
    let nx = nx.clamp(0.0, 1.0);
    let ny = ny.clamp(0.0, 1.0);
    const THIRD: f32 = 1.0 / 3.0;
    ResizeEdges {
        left: nx < THIRD,
        right: nx > 1.0 - THIRD,
        top: ny < THIRD,
        bottom: ny > 1.0 - THIRD,
    }
}

/// 依据光标位移计算缩放后的窗口矩形；被拖动的边不越过对边减去最小尺寸。
pub fn apply_resize(
    start: PhysRect,
    edges: ResizeEdges,
    dx: i32,
    dy: i32,
    min_w: i32,
    min_h: i32,
) -> PhysRect {
    let min_w = min_w.max(1);
    let min_h = min_h.max(1);
    let mut left = start.x;
    let mut top = start.y;
    let mut right = start.x + start.w;
    let mut bottom = start.y + start.h;
    if edges.left {
        left = (start.x + dx).min(right - min_w);
    } else if edges.right {
        right = (start.x + start.w + dx).max(left + min_w);
    }
    if edges.top {
        top = (start.y + dy).min(bottom - min_h);
    } else if edges.bottom {
        bottom = (start.y + start.h + dy).max(top + min_h);
    }
    PhysRect::new(left, top, (right - left).max(1), (bottom - top).max(1))
}

/// 不改变大小，把宽 `w` 高 `h` 的窗口居中到给定显示器/工作区。
pub fn centered_rect(area: PhysRect, w: i32, h: i32) -> PhysRect {
    PhysRect::new(
        area.x + (area.w - w) / 2,
        area.y + (area.h - h) / 2,
        w.max(1),
        h.max(1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor() -> PhysRect {
        PhysRect::new(0, 0, 1920, 1080)
    }

    #[test]
    fn trigger_strip_is_top_20px_and_matches_content_width() {
        let kinds = LayoutKind::ALL.to_vec();
        let strip = trigger_strip_rect(monitor(), &kinds, 1.0);
        let bar = bar_layout(monitor(), &kinds, 1.0).bar;
        // 高度固定 20px、贴顶；宽度等于内部全部预览的内容宽度（9*92 + 8*10 + 2*14）。
        assert_eq!(strip.y, 0);
        assert_eq!(strip.h, 20);
        assert_eq!(strip.w, 9 * THUMB_W + 8 * THUMB_GAP + 2 * BAR_PAD);
        assert_eq!(strip.w, bar.w);
        assert_eq!(strip.x, bar.x);
        assert!(strip.w < 1920, "感应条不再铺满屏幕宽度");
        // 居中。
        assert_eq!(strip.x, (1920 - strip.w) / 2);
        // 125% DPI 下等比放大，且仍与内容宽度一致。
        let m2 = PhysRect::new(-1920, 0, 1920, 1080);
        let s2 = trigger_strip_rect(m2, &kinds, 1.25);
        let b2 = bar_layout(m2, &kinds, 1.25).bar;
        assert_eq!(s2.y, 0);
        assert_eq!(s2.h, 25);
        assert_eq!(s2.w, b2.w);
        assert_eq!(s2.x, b2.x);
    }

    #[test]
    fn bar_layout_centers_all_layouts_and_fits_monitor() {
        let kinds = LayoutKind::ALL.to_vec();
        let layout = bar_layout(monitor(), &kinds, 1.0);
        assert_eq!(layout.thumbs.len(), 9);
        assert_eq!(layout.bar.y, BAR_TOP_GAP, "布局选择窗口与顶部留有间距");
        assert_eq!(layout.bar.h, BAR_HEIGHT);
        // 宽度为内容实际宽度：9*92 + 8*10 + 2*14 = 936，并水平居中。
        assert_eq!(layout.bar.w, 936);
        assert_eq!(layout.bar.x, (1920 - 936) / 2);
        // 所有缩略图均在排布条内且互不重叠，垂直居中（上下内边距相等）。
        for (i, t) in layout.thumbs.iter().enumerate() {
            assert!(t.rect.x >= layout.bar.x);
            assert!(t.rect.right() <= layout.bar.right());
            assert!(t.rect.y >= layout.bar.y && t.rect.bottom() <= layout.bar.bottom());
            assert_eq!(t.rect.y - layout.bar.y, BAR_PAD);
            assert_eq!(layout.bar.bottom() - t.rect.bottom(), BAR_PAD);
            for other in &layout.thumbs[i + 1..] {
                assert!(t.rect.right() <= other.rect.x, "缩略图不应重叠");
            }
        }
        // 居中：左右留白相等（允许 1px 取整误差）。
        let left_margin = layout.thumbs.first().unwrap().rect.x - layout.bar.x;
        let right_margin = layout.bar.right() - layout.thumbs.last().unwrap().rect.right();
        assert!((left_margin - right_margin).abs() <= 1);
        assert_eq!(left_margin, BAR_PAD);
        assert_eq!(right_margin, BAR_PAD);
    }

    #[test]
    fn bar_layout_shrinks_when_narrow() {
        let kinds = LayoutKind::ALL.to_vec();
        let narrow = PhysRect::new(0, 0, 800, 600);
        let layout = bar_layout(narrow, &kinds, 1.0);
        assert!(layout.bar.w <= 800);
        for t in &layout.thumbs {
            assert!(t.rect.x >= 0 && t.rect.right() <= 800);
            assert!(t.rect.w >= 24);
        }
    }

    #[test]
    fn bar_local_coords_are_relative_to_bar_window_origin() {
        let kinds = LayoutKind::ALL.to_vec();
        // 主屏与副屏（负坐标）下都应落在排布条窗口内部。
        for mon in [monitor(), PhysRect::new(-1920, -200, 1920, 1080)] {
            let bl = bar_layout(mon, &kinds, 1.0);
            for thumb in &bl.thumbs {
                let tr = bar_local(bl.bar, thumb.rect);
                assert!(tr.x >= 0 && tr.y >= 0, "缩略图不应偏移出窗口：{tr:?}");
                assert!(tr.right() <= bl.bar.w && tr.bottom() <= bl.bar.h);
                for zr in zone_rects(thumb.rect, thumb.kind) {
                    let local = bar_local(bl.bar, zr);
                    assert!(local.x >= 0 && local.y >= 0);
                    assert!(local.x + (local.w - 4).max(1) <= bl.bar.w);
                    assert!(local.y + (local.h - 4).max(1) <= bl.bar.h);
                }
            }
        }
    }

    #[test]
    fn hit_bar_resolves_layout_and_zone() {
        let kinds = LayoutKind::ALL.to_vec();
        let layout = bar_layout(monitor(), &kinds, 1.0);
        let first = layout.thumbs[0];
        assert_eq!(first.kind, LayoutKind::LeftRightEqual);
        let rects = zone_rects(first.rect, first.kind);
        assert_eq!(rects.len(), 2);
        let (cx, cy) = rects[0].center();
        assert_eq!(
            hit_bar(monitor(), &kinds, 1.0, cx, cy),
            Some((LayoutKind::LeftRightEqual, 0))
        );
        let (cx, cy) = rects[1].center();
        assert_eq!(
            hit_bar(monitor(), &kinds, 1.0, cx, cy),
            Some((LayoutKind::LeftRightEqual, 1))
        );
        // 空白处（缩略图外）不命中。
        assert_eq!(hit_bar(monitor(), &kinds, 1.0, 2, 2), None);
        // 四角布局四个区域均可命中对应下标。
        let corners = layout
            .thumbs
            .iter()
            .find(|t| t.kind == LayoutKind::Corners)
            .unwrap();
        let rects = zone_rects(corners.rect, LayoutKind::Corners);
        for (ix, r) in rects.iter().enumerate() {
            let (cx, cy) = r.center();
            assert_eq!(
                hit_bar(monitor(), &kinds, 1.0, cx, cy),
                Some((LayoutKind::Corners, ix))
            );
        }
    }

    #[test]
    fn hit_bar_skips_disabled_layouts() {
        let kinds = vec![LayoutKind::TopBottomEqual];
        let layout = bar_layout(monitor(), &kinds, 1.0);
        let thumb = layout.thumbs[0];
        let rects = zone_rects(thumb.rect, LayoutKind::TopBottomEqual);
        let (cx, cy) = rects[1].center();
        assert_eq!(
            hit_bar(monitor(), &kinds, 1.0, cx, cy),
            Some((LayoutKind::TopBottomEqual, 1))
        );
        assert_eq!(hit_bar(monitor(), &[], 1.0, cx, cy), None);
    }

    #[test]
    fn placed_rect_matches_expected_pixels() {
        let work = PhysRect::new(0, 0, 1920, 1040);
        // 左右均分。
        assert_eq!(
            placed_rect(work, LayoutKind::LeftRightEqual, 0),
            Some(PhysRect::new(0, 0, 960, 1040))
        );
        assert_eq!(
            placed_rect(work, LayoutKind::LeftRightEqual, 1),
            Some(PhysRect::new(960, 0, 960, 1040))
        );
        // 左 2/3、右 1/3。
        assert_eq!(
            placed_rect(work, LayoutKind::LeftTwoThirdsRight, 0),
            Some(PhysRect::new(0, 0, 1280, 1040))
        );
        assert_eq!(
            placed_rect(work, LayoutKind::LeftTwoThirdsRight, 1),
            Some(PhysRect::new(1280, 0, 640, 1040))
        );
        // 左中右三分。
        let thirds: Vec<_> = (0..3)
            .map(|ix| placed_rect(work, LayoutKind::LeftCenterRightThird, ix).unwrap())
            .collect();
        assert_eq!(thirds[0], PhysRect::new(0, 0, 640, 1040));
        assert_eq!(thirds[1], PhysRect::new(640, 0, 640, 1040));
        assert_eq!(thirds[2], PhysRect::new(1280, 0, 640, 1040));
        // 四角布局的右下角。
        assert_eq!(
            placed_rect(work, LayoutKind::Corners, 3),
            Some(PhysRect::new(960, 520, 960, 520))
        );
        // 越界下标。
        assert_eq!(placed_rect(work, LayoutKind::LeftRightEqual, 2), None);
        // 左上或左下区域，固定右下：只有左上角随光标变化。
        let z = LayoutKind::LeftSplitRight.zones();
        assert_eq!((z[0].x, z[0].w), (0.0, 0.5));
        assert_eq!((z[1].y, z[1].h), (0.5, 0.5));
    }

    #[test]
    fn resize_edges_follow_nine_grid_rule() {
        // 左上：固定右下，拖动左边与上边。
        let e = resize_edges(0.1, 0.1);
        assert_eq!(
            e,
            ResizeEdges {
                left: true,
                right: false,
                top: true,
                bottom: false
            }
        );
        // 左中：固定右边，仅拖动左边。
        let e = resize_edges(0.1, 0.5);
        assert_eq!(
            e,
            ResizeEdges {
                left: true,
                right: false,
                top: false,
                bottom: false
            }
        );
        // 右下：固定左上，拖动右边与下边。
        let e = resize_edges(0.9, 0.9);
        assert_eq!(
            e,
            ResizeEdges {
                left: false,
                right: true,
                top: false,
                bottom: true
            }
        );
        // 中心：不改变任何边。
        assert!(!resize_edges(0.5, 0.5).any());
    }

    #[test]
    fn apply_resize_anchors_opposite_corner_and_respects_min_size() {
        let start = PhysRect::new(100, 100, 400, 300);
        // 左上拖动：右下角固定（x=500,y=400），向左上移动使窗口变大。
        let e = resize_edges(0.1, 0.1);
        let r = apply_resize(start, e, -50, -30, MIN_WINDOW_W, MIN_WINDOW_H);
        assert_eq!(r, PhysRect::new(50, 70, 450, 330));
        assert_eq!((r.right(), r.bottom()), (500, 400));
        // 左上向右下拖动超过最小尺寸时被限制。
        let r = apply_resize(start, e, 5000, 5000, MIN_WINDOW_W, MIN_WINDOW_H);
        assert_eq!(r.w, MIN_WINDOW_W);
        assert_eq!(r.h, MIN_WINDOW_H);
        assert_eq!((r.right(), r.bottom()), (500, 400));
        // 左中：只改变左边与宽度，高度不变。
        let e = resize_edges(0.1, 0.5);
        let r = apply_resize(start, e, -40, 999, MIN_WINDOW_W, MIN_WINDOW_H);
        assert_eq!(r, PhysRect::new(60, 100, 440, 300));
        // 右下：左上固定。
        let e = resize_edges(0.9, 0.9);
        let r = apply_resize(start, e, 60, 40, MIN_WINDOW_W, MIN_WINDOW_H);
        assert_eq!(r, PhysRect::new(100, 100, 460, 340));
        // 中心：任意拖动均不改变窗口。
        let r = apply_resize(start, resize_edges(0.5, 0.5), 80, -60, 120, 80);
        assert_eq!(r, start);
    }

    #[test]
    fn centered_rect_keeps_size_and_centers_in_work_area() {
        let work = PhysRect::new(0, 0, 1920, 1040);
        let r = centered_rect(work, 800, 600);
        assert_eq!(r, PhysRect::new(560, 220, 800, 600));
        assert_eq!((r.w, r.h), (800, 600));
        // 副屏（负坐标）同样正确居中。
        let left_mon = PhysRect::new(-1920, 0, 1920, 1040);
        assert_eq!(centered_rect(left_mon, 800, 600).x, -1920 + 560);
    }
}
