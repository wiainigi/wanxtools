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
    let min_overlap = 8.min(h / 2);
    let max_dy = h - min_overlap;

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

    // dy=0 的精确成本作为静止基准。不再用宽松阈值提前判定“未滚动”：
    // 内容稀疏或行重复时画面滚动后的平均像素差也可能很小，提前返回会让拼接彻底停住。
    let base_cost = row_cost(0, step_x, step_y);

    // 粗筛：把 dy=0 纳入候选，静态或近似静态画面（光标闪烁、高亮变化）会自然选中 0。
    let coarse_x = (w / 48).max(step_x);
    let coarse_y = (h / 40).max(1);
    let mut cands: Vec<(f32, i32)> = Vec::with_capacity((max_dy + 1) as usize);
    let mut dy = 0;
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

    let mut best_dy = 0;
    let mut best_cost = base_cost;
    let mut checked = 0;
    for &(_, cdy) in cands.iter() {
        if checked >= 8 {
            break;
        }
        checked += 1;
        for d in [cdy - 1, cdy, cdy + 1] {
            if d <= 0 || d > max_dy {
                continue;
            }
            let cost = row_cost(d, step_x, step_y);
            if cost < best_cost {
                best_cost = cost;
                best_dy = d;
            }
        }
        if best_dy > 0 && best_cost < 0.25 {
            break;
        }
    }
    // 平均每通道误差阈值：过高说明没有真实重叠（滚动动画中或内容变化过大）；
    // 同时要求明显优于未滚动时的误差，避免正文行重复造成误判。
    if best_dy > 0 && best_cost < 2.0 && best_cost * 2.0 < base_cost {
        Some(best_dy)
    } else {
        Some(0)
    }
}


/// 横向长截图单次追加的最大宽度上限。
pub const MAX_STITCH_WIDTH: i32 = 16000;

/// 横向滚动位移（像素）：`next` 左缘对应 `prev` 的第 `dx` 列。
/// `Some(0)` 表示未滚动，`None` 表示无可信匹配。
pub fn find_scroll_offset_x(prev: &ImageBuf, next: &ImageBuf) -> Option<i32> {
    if prev.w != next.w || prev.h != next.h || prev.w <= 0 || prev.h <= 0 {
        return None;
    }
    let w = prev.w;
    let h = prev.h;
    if w < 32 {
        return None;
    }
    if prev.px == next.px {
        return Some(0);
    }
    let step_y = (h / 160).max(1);
    let step_x = (w / 240).max(1);
    let min_overlap = 8.min(w / 2);
    let max_dx = w - min_overlap;
    let wu = w as usize;

    let col_cost = |dx: i32, sx: i32, sy: i32| -> f32 {
        let overlap = w - dx;
        if overlap < min_overlap {
            return f32::MAX;
        }
        let mut sum = 0u64;
        let mut count = 0u64;
        let mut y = 0;
        while y < h {
            let row = (y as usize) * wu;
            let mut x = 0;
            while x < overlap {
                let a = prev.px[row + (dx + x) as usize];
                let b = next.px[row + x as usize];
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

    let base_cost = col_cost(0, step_x, step_y);
    let coarse_x = (w / 40).max(step_x);
    let coarse_y = (h / 48).max(step_y);
    let mut cands: Vec<(f32, i32)> = Vec::with_capacity((max_dx + 1) as usize);
    let mut dx = 0;
    while dx <= max_dx {
        let cost = col_cost(dx, coarse_x, coarse_y);
        if cost.is_finite() {
            cands.push((cost, dx));
        }
        dx += 1;
    }
    if cands.is_empty() {
        return None;
    }
    cands.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut best_dx = 0;
    let mut best_cost = base_cost;
    let mut checked = 0;
    for &(_, cdx) in cands.iter() {
        if checked >= 8 {
            break;
        }
        checked += 1;
        for d in [cdx - 1, cdx, cdx + 1] {
            if d <= 0 || d > max_dx {
                continue;
            }
            let cost = col_cost(d, step_x, step_y);
            if cost < best_cost {
                best_cost = cost;
                best_dx = d;
            }
        }
        if best_dx > 0 && best_cost < 0.25 {
            break;
        }
    }
    if best_dx > 0 && best_cost < 2.0 && best_cost * 2.0 < base_cost {
        Some(best_dx)
    } else {
        Some(0)
    }
}

/// 把 `next` 中相对上一帧新露出的右侧列追加到 `stitched`（横向长截图）。
pub fn stitch_append_h(stitched: &mut ImageBuf, prev: &ImageBuf, next: &ImageBuf) -> Option<i32> {
    let dx = find_scroll_offset_x(prev, next)?;
    if dx <= 0 {
        return Some(0);
    }
    let add_w = dx.min(MAX_STITCH_WIDTH - stitched.w);
    if add_w <= 0 {
        return Some(0);
    }
    let old_w = stitched.w as usize;
    let h = stitched.h as usize;
    let nw = next.w as usize;
    let add = add_w as usize;
    let new_w = old_w + add;
    let mut out = vec![0u32; new_w * h];
    let src_x0 = nw - add;
    for y in 0..h {
        let dst_row = y * new_w;
        let old_row = y * old_w;
        out[dst_row..dst_row + old_w].copy_from_slice(&stitched.px[old_row..old_row + old_w]);
        let next_row = y * nw;
        out[dst_row + old_w..dst_row + new_w]
            .copy_from_slice(&next.px[next_row + src_x0..next_row + nw]);
    }
    stitched.px = out;
    stitched.w += add_w;
    Some(dx)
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
    // 原地追加新行：仅拷贝新增的底部区域，保留已有像素缓冲并按需扩容，
    // 避免每追加一次都重新分配并整幅复制整张长图。
    let w = stitched.w as usize;
    let add = add_h as usize;
    stitched.px.reserve(add * w);
    let src_y = (next.h - add_h) as usize;
    let nw = next.w as usize;
    for row in 0..add {
        let start = (src_y + row) * nw;
        stitched.px.extend_from_slice(&next.px[start..start + w]);
    }
    stitched.h += add_h;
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

    /// 生成模拟编辑器页面：每 25px 一行，正文纹理完全重复，仅行号区域随行号变化。
    fn repeated_lines(top_line: i32, w: i32, h: i32) -> ImageBuf {
        let mut img = ImageBuf::new(w, h);
        for y in 0..h {
            let line = top_line + y / 25;
            let row = y % 25;
            for x in 0..w {
                let mut v = 0u32;
                // 正文：每行完全相同的稀疏文字纹理
                if (8..=16).contains(&row) && x > 40 && x < w - 20 && ((x / 3) + (row / 3)) % 2 == 0
                {
                    v = 205;
                }
                // 行号区域：随行号变化
                if (6..=17).contains(&row) && x >= 12 && x < 28 {
                    let bit = (line as u32)
                        .wrapping_mul(2_654_435_761)
                        .wrapping_shr(((x - 12) / 4) as u32)
                        & 1;
                    v = 70 + bit * 150;
                }
                img.set(x, y, rgb((v << 16) | (v << 8) | v));
            }
        }
        img
    }

    #[test]
    fn detects_scroll_on_repetitive_lines() {
        let prev = repeated_lines(1, 400, 320);
        let next = repeated_lines(4, 400, 320);
        assert_eq!(find_scroll_offset(&prev, &next), Some(75));
        assert_eq!(find_scroll_offset(&prev, &prev), Some(0));
    }

    #[test]
    fn ignores_small_static_change() {
        let prev = repeated_lines(1, 400, 320);
        let mut next = prev.clone();
        // 仅一行区域发生变化（类似光标/高亮），不应被误判为滚动
        for x in 50..350 {
            let p = next.get(x, 200);
            let r = ((p >> 16) & 0xff).saturating_add(12).min(255);
            let g = ((p >> 8) & 0xff).saturating_add(12).min(255);
            let b = (p & 0xff).saturating_add(12).min(255);
            next.set(x, 200, rgb((r << 16) | (g << 8) | b));
        }
        assert_eq!(find_scroll_offset(&prev, &next), Some(0));
    }
}
