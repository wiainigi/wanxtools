//! 长截图拼接：在上一帧与下一帧截图中搜索纵向滚动位移并追加新露出的行。

use crate::gdi::ImageBuf;

/// 单次追加的最大高度上限（避免无限增长）。
pub const MAX_STITCH_HEIGHT: i32 = 16000;

/// 计算 `prev` 与 `next` 之间的滚动位移（像素）：`next` 顶部对应 `prev` 的第 `dy` 行。
/// 返回 `Some(0)` 表示两帧相同（未滚动）；`None` 表示找不到可信匹配（例如滚动动画中）。
pub fn find_scroll_offset(prev: &ImageBuf, next: &ImageBuf) -> Option<i32> {
    if prev.w != next.w || prev.h != next.h || prev.w <= 0 || prev.h <= 0 {
        return None;
    }
    let w = prev.w;
    let h = prev.h;
    if h < 32 {
        return None;
    }
    // 完全相同：未滚动，快速返回（轮询长截图时最常见）。
    if prev.px == next.px {
        return Some(0);
    }
    // 采样步长：宽度方向最多约 160 个采样点，高度方向逐行（滚动位移需按行精确）。
    let step_x = (w / 160).max(1);
    let step_y = (h / 240).max(1);
    let min_overlap = 16.min(h / 2);

    let row_cost = |dy: i32, sx: i32, sy: i32| -> f32 {
        let overlap = h - dy;
        if overlap < min_overlap {
            return f32::MAX;
        }
        let mut sum = 0u64;
        let mut count = 0u64;
        let mut y = 0;
        while y < overlap {
            let py = (dy + y) as usize;
            let ny = y as usize;
            let prow = &prev.px[py * (w as usize)..py * (w as usize) + w as usize];
            let nrow = &next.px[ny * (w as usize)..ny * (w as usize) + w as usize];
            let mut x = 0;
            while x < w {
                let a = prow[x as usize];
                let b = nrow[x as usize];
                let da = ((a >> 16) & 0xff) + ((a >> 8) & 0xff) + (a & 0xff);
                let db = ((b >> 16) & 0xff) + ((b >> 8) & 0xff) + (b & 0xff);
                sum += (da as i64 - db as i64).unsigned_abs();
                count += 1;
                x += sx;
            }
            y += sy;
        }
        if count == 0 {
            f32::MAX
        } else {
            sum as f32 / (count as f32 * 3.0)
        }
    };

    // 先判断是否完全未滚动（画面几乎一致时不做位移搜索，避免重复纹理误判）。
    let base_cost = row_cost(0, step_x, step_y);
    if base_cost < 1.0 {
        return Some(0);
    }
    // 两阶段搜索：先粗采样（少量行 + 少量列）筛出候选位移，再对候选做精确校验。
    let coarse_x = (w / 48).max(step_x);
    let coarse_y = (h / 40).max(1);
    let max_dy = h - min_overlap;
    let mut cands: Vec<(f32, i32)> = Vec::new();
    let mut dy = 1;
    while dy <= max_dy {
        let cost = row_cost(dy, coarse_x, coarse_y);
        if cost.is_finite() {
            cands.push((cost, dy));
        }
        dy += 1;
    }
    if cands.is_empty() {
        return None;
    }
    cands.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut best_dy = -1;
    let mut best_cost = f32::MAX;
    // 取粗筛前 6 个候选做精确成本校验。
    for &(_, cdy) in cands.iter().take(6) {
        let cost = row_cost(cdy, step_x, step_y);
        if cost < best_cost {
            best_cost = cost;
            best_dy = cdy;
        }
        if best_cost < 0.5 {
            break;
        }
    }
    // 逐行精确校验最优候选附近 ±1（粗采样可能落在相邻行上）。
    if best_dy > 0 {
        for d in [best_dy - 1, best_dy + 1] {
            if d > 0 && d <= max_dy {
                let cost = row_cost(d, step_x, step_y);
                if cost < best_cost {
                    best_cost = cost;
                    best_dy = d;
                }
            }
        }
    }
    // 平均每通道误差阈值：过高说明没有真实重叠（滚动动画中或内容变化过大）；
    // 同时要求明显优于未滚动时的误差，避免正文行重复造成误判。
    if best_dy > 0 && best_cost < 4.0 && best_cost * 2.0 < base_cost {
        Some(best_dy)
    } else {
        None
    }
}

/// 把 `next` 中相对上一帧新滚出的底部区域追加到 `stitched`。
/// 返回 `Some(dy)` 表示成功追加（dy 为滚动位移），`None` 表示未追加。
pub fn stitch_append(stitched: &mut ImageBuf, prev: &ImageBuf, next: &ImageBuf) -> Option<i32> {
    let dy = find_scroll_offset(prev, next)?;
    if dy <= 0 {
        return Some(0);
    }
    let add_h = dy.min(MAX_STITCH_HEIGHT - stitched.h);
    if add_h <= 0 {
        return Some(0);
    }
    let mut grown = ImageBuf::new(stitched.w, stitched.h + add_h);
    grown.copy_from(stitched, 0, 0, stitched.w, stitched.h, 0, 0);
    let src_y = next.h - add_h;
    grown.copy_from(next, 0, src_y, next.w, add_h, 0, stitched.h);
    *stitched = grown;
    Some(dy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gdi::rgb;

    fn page(offset: i32, w: i32, h: i32) -> ImageBuf {
        let mut img = ImageBuf::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let v = ((offset + y) * 7 + x * 3) as u32;
                img.set(
                    x,
                    y,
                    rgb((v & 0xff) << 16 | ((v * 3) & 0xff) << 8 | ((v * 7) & 0xff)),
                );
            }
        }
        img
    }

    #[test]
    fn detects_vertical_scroll_offset() {
        let a = page(0, 80, 60);
        let b = page(20, 80, 60);
        assert_eq!(find_scroll_offset(&a, &b), Some(20));
        assert_eq!(find_scroll_offset(&a, &a), Some(0));
    }

    #[test]
    fn stitches_new_rows() {
        let mut stitched = page(0, 80, 60);
        let prev = stitched.clone();
        let next = page(25, 80, 60);
        let dy = stitch_append(&mut stitched, &prev, &next);
        assert_eq!(dy, Some(25));
        assert_eq!(stitched.h, 85);
        assert_eq!(stitched.get(5, 70), page(25, 80, 60).get(5, 60 - 25 + 10));
    }
}
