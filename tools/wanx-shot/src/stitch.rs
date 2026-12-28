//! 长截图拼接：在上一帧与下一帧截图中搜索滚动位移并追加新露出的行（或列）。

use crate::gdi::ImageBuf;

/// 单次追加的最大高度上限（避免无限增长）。
pub const MAX_STITCH_HEIGHT: i32 = 16000;

/// 横向长截图单次追加的最大宽度上限。
pub const MAX_STITCH_WIDTH: i32 = 16000;

/// 转成灰度平面：亮度差已足够判断位移，且比逐通道比较快近一个数量级。
fn image_luma(buf: &ImageBuf) -> Vec<u8> {
    let mut out = Vec::with_capacity(buf.px.len());
    for &p in &buf.px {
        let r = (p >> 16) & 0xff;
        let g = (p >> 8) & 0xff;
        let b = p & 0xff;
        out.push(((r * 77 + g * 150 + b * 29) >> 8) as u8);
    }
    out
}

/// 转置灰度平面（把横向滚动转换为纵向滚动统一检测）。
fn transpose_luma(src: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; w * h];
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            out[x * h + y] = src[row + x];
        }
    }
    out
}

/// 单行是否含有足够“内容”（文字、图形等沿行方向的明暗变化）：
/// 纯色空白行或只有极少数像素变化（如光标）不算内容行，不参与位移判定。
fn row_has_content(luma: &[u8], row: usize, w: usize, sx: usize) -> bool {
    let mut first = 0i32;
    let mut started = false;
    let mut diff = 0usize;
    let mut total = 0usize;
    let mut x = 0usize;
    while x < w {
        let v = luma[row + x] as i32;
        if !started {
            first = v;
            started = true;
        } else if (v - first).abs() > 20 {
            diff += 1;
        }
        total += 1;
        x += sx;
    }
    // 至少 2 个采样点且内容像素占采样的 2.5% 以上才认为该行有内容。
    diff >= 2 && diff * 40 >= total
}

/// 纵向滚动位移检测核心：`lp` / `ln` 为两张同尺寸图像的亮度平面（行优先）。
///
/// 只在“同一行在两帧间发生变化且该行含有内容”的行上比较：
/// - 空白行（上下留白、行间距）不参与，避免两块空白偶然匹配出大位移；
/// - 固定不动的页头 / 页脚 / 滚动条行不参与，避免它们干扰匹配；
/// - 单行原地变化（光标闪烁、悬停高亮）不满足“至少若干内容行整体对齐”，不会误判为滚动。
/// 这样就不会把已拼接过的内容重复追加（位移被高估会导致重复元素）。
fn detect_shift(lp: &[u8], ln: &[u8], w: usize, h: usize, prior: i32) -> Option<i32> {
    if w == 0 || h == 0 || lp.len() != w * h || ln.len() != w * h {
        return None;
    }
    if h < 16 {
        return None;
    }
    // 滚动后至少保留 1/4 画面（且不少于 16 行）作为重叠区，避免极小重叠的偶然匹配。
    let min_overlap = (h / 4).max(16).min(h - 1);
    if min_overlap == 0 {
        return None;
    }
    let max_dy = h - min_overlap;
    if max_dy == 0 {
        return None;
    }
    let sx = (w / 160).max(1);
    let cols = w.div_ceil(sx);

    // 信号行：两帧同一行存在差异（滚动会改变行内容，空白行与固定页头页脚不变），
    // 且下一帧该行含有实际内容。
    let mut signal_rows: Vec<usize> = Vec::with_capacity(h / 4);
    for y in 0..h {
        let row = y * w;
        let mut sum = 0u64;
        let mut x = 0usize;
        while x < w {
            let d = lp[row + x] as i32 - ln[row + x] as i32;
            sum += d.unsigned_abs() as u64;
            x += sx;
        }
        if sum as f32 / cols as f32 > 0.75 && row_has_content(ln, row, w, sx) {
            signal_rows.push(y);
        }
    }
    if signal_rows.is_empty() {
        return Some(0);
    }

    // 候选位移 dy 的平均亮度误差（仅在重叠区内、按 skip 采样信号行）。
    // `limit` 用于提前剪枝：累计平均误差已超过上限的候选直接放弃。
    let cost = |dy: usize, skip: usize, min_rows: usize, limit: f32| -> Option<f32> {
        if dy >= h || h - dy < min_overlap {
            return None;
        }
        let overlap = h - dy;
        let mut sum = 0u64;
        let mut cnt = 0u64;
        let mut used = 0usize;
        for (i, &y) in signal_rows.iter().enumerate() {
            if y >= overlap {
                break;
            }
            if skip > 1 && i % skip != 0 {
                continue;
            }
            used += 1;
            let po = (dy + y) * w;
            let no = y * w;
            let mut x = 0usize;
            while x < w {
                let d = lp[po + x] as i32 - ln[no + x] as i32;
                sum += d.unsigned_abs() as u64;
                cnt += 1;
                x += sx;
            }
            if cnt >= cols as u64 && (sum as f32 / cnt as f32) > limit {
                return None;
            }
        }
        if used < min_rows || cnt == 0 {
            None
        } else {
            Some(sum as f32 / cnt as f32)
        }
    };

    // 静止基准：dy=0 时在信号行上的平均误差。
    let base_cost = cost(0, 1, 1, f32::INFINITY)?;

    // 粗筛：跨步采样信号行评估全部候选位移，保留误差最小的若干个进入精检。
    let mut coarse: Vec<(f32, usize)> = Vec::with_capacity(max_dy);
    for dy in 1..=max_dy {
        if let Some(c) = cost(dy, 4, 1, 8.0) {
            coarse.push((c, dy));
        }
    }
    if coarse.is_empty() {
        return Some(0);
    }
    coarse.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));

    // 精检：对粗筛前 10 个候选（及其相邻位移）用全部信号行核对。
    let mut refined: Vec<(f32, usize)> = Vec::new();
    let mut best_cost = f32::INFINITY;
    let mut seen = 0usize;
    for &(_, cdy) in coarse.iter() {
        if seen >= 10 {
            break;
        }
        seen += 1;
        let lo = cdy.saturating_sub(2).max(1);
        let hi = (cdy + 2).min(max_dy);
        for d in lo..=hi {
            if refined.iter().any(|&(_, x)| x == d) {
                continue;
            }
            let overlap = h - d;
            // 内容行数量随重叠区变小而适当放宽，但至少需要 2 行真正对齐。
            let min_rows = (overlap / 80).clamp(2, 6);
            let limit = if best_cost.is_finite() {
                (best_cost * 1.5 + 1.0).min(8.0)
            } else {
                8.0
            };
            if let Some(c) = cost(d, 1, min_rows, limit) {
                if c < best_cost {
                    best_cost = c;
                }
                refined.push((c, d));
            }
        }
    }
    if refined.is_empty() {
        return Some(0);
    }
    refined.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let (min_cost, min_dy) = refined[0];

    // 周期 / 重复内容可能出现多个位移误差几乎相同：有历史步长时优先选最接近的，
    // 否则取最小位移（宁可少追加，也不把已拼内容重复追加）。
    let tie_limit = min_cost * 1.05 + 0.05;
    let chosen = if prior > 0
        && refined.iter().any(|&(c, d)| {
            c <= tie_limit && (d as i32 - min_dy as i32).abs() > 2
        })
    {
        let prior = prior as usize;
        refined
            .iter()
            .filter(|&&(c, _)| c <= tie_limit)
            .min_by_key(|&&(_, d)| (d.abs_diff(prior), d))
            .map(|&(_, d)| d)
            .unwrap_or(min_dy)
    } else {
        min_dy
    };
    let chosen_cost = refined
        .iter()
        .find(|&&(_, d)| d == chosen)
        .map(|&(c, _)| c)
        .unwrap_or(min_cost);

    // 真实滚动时两帧重叠区几乎逐像素一致（误差接近 0），且必须明显优于静止误差；
    // 阈值过宽会把滚动动画的中间帧 / 页面内容变化误判为滚动，从而产生重复元素。
    if chosen > 0 && chosen_cost <= 1.5 && chosen_cost <= base_cost * 0.55 {
        Some(chosen as i32)
    } else {
        Some(0)
    }
}

/// 计算 `prev` 与 `next` 之间的滚动位移（像素）：`next` 顶部对应 `prev` 的第 `dy` 行。
/// 返回 `Some(0)` 表示两帧相同（未滚动）；`None` 表示找不到可信匹配（例如滚动动画中）。
#[allow(dead_code)]
pub fn find_scroll_offset(prev: &ImageBuf, next: &ImageBuf) -> Option<i32> {
    find_scroll_offset_prior(prev, next, 0)
}

/// 带历史步长提示的纵向位移检测：`prior` 为上一次成功追加的位移（无则传 0），
/// 仅在多个候选误差几乎相同时用于消除周期内容的歧义。
pub fn find_scroll_offset_prior(prev: &ImageBuf, next: &ImageBuf, prior: i32) -> Option<i32> {
    if prev.w != next.w || prev.h != next.h || prev.w <= 0 || prev.h <= 0 {
        return None;
    }
    if prev.px == next.px {
        return Some(0);
    }
    if prev.h < 32 {
        return None;
    }
    let w = prev.w as usize;
    let h = prev.h as usize;
    let lp = image_luma(prev);
    let ln = image_luma(next);
    detect_shift(&lp, &ln, w, h, prior)
}

/// 横向滚动位移（像素）：`next` 左缘对应 `prev` 的第 `dx` 列。
/// `Some(0)` 表示未滚动，`None` 表示无可信匹配。
#[allow(dead_code)]
pub fn find_scroll_offset_x(prev: &ImageBuf, next: &ImageBuf) -> Option<i32> {
    find_scroll_offset_x_prior(prev, next, 0)
}

/// 带历史步长提示的横向位移检测（转置后复用纵向检测逻辑）。
pub fn find_scroll_offset_x_prior(prev: &ImageBuf, next: &ImageBuf, prior: i32) -> Option<i32> {
    if prev.w != next.w || prev.h != next.h || prev.w <= 0 || prev.h <= 0 {
        return None;
    }
    if prev.px == next.px {
        return Some(0);
    }
    if prev.w < 32 {
        return None;
    }
    let w = prev.w as usize;
    let h = prev.h as usize;
    let lp = transpose_luma(&image_luma(prev), w, h);
    let ln = transpose_luma(&image_luma(next), w, h);
    detect_shift(&lp, &ln, h, w, prior)
}

/// 把 `next` 中相对上一帧新露出的右侧列追加到 `stitched`（横向长截图）。
pub fn stitch_append_h(
    stitched: &mut ImageBuf,
    prev: &ImageBuf,
    next: &ImageBuf,
    prior: i32,
) -> Option<i32> {
    let dx = find_scroll_offset_x_prior(prev, next, prior)?;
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
/// `prior` 为上一次成功追加的位移（无则传 0）。
/// 返回 `Some(dy)` 表示成功追加（dy 为滚动位移），`None` 表示未追加。
pub fn stitch_append(
    stitched: &mut ImageBuf,
    prev: &ImageBuf,
    next: &ImageBuf,
    prior: i32,
) -> Option<i32> {
    let dy = find_scroll_offset_prior(prev, next, prior)?;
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
        let dy = stitch_append(&mut stitched, &prev, &next, 0);
        assert_eq!(dy, Some(25));
        assert_eq!(stitched.h, 85);
        assert_eq!(stitched.get(5, 70), page(25, 80, 60).get(5, 60 - 25 + 10));
    }

    #[test]
    fn detects_horizontal_scroll_offset() {
        let w = 80;
        let h = 60;
        let make = |offset: i32| -> ImageBuf {
            let mut img = ImageBuf::new(w, h);
            for y in 0..h {
                for x in 0..w {
                    let v = ((offset + x) * 7 + y * 3) as u32;
                    img.set(
                        x,
                        y,
                        rgb((v & 0xff) << 16 | ((v * 3) & 0xff) << 8 | ((v * 7) & 0xff)),
                    );
                }
            }
            img
        };
        let a = make(0);
        let b = make(20);
        assert_eq!(find_scroll_offset_x_prior(&a, &b, 0), Some(20));
        let mut stitched = a.clone();
        let dx = stitch_append_h(&mut stitched, &a, &b, 0);
        assert_eq!(dx, Some(20));
        assert_eq!(stitched.w, 100);
        assert_eq!(stitched.get(90, 5), b.get(70, 5));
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

    /// 白底页面，只有中间一段有“文字”，上下大面积为空白。
    /// 旧算法会把上下两块空白偶然匹配成大位移，从而重复追加整屏内容。
    fn sparse_band_page(offset: i32, w: i32, h: i32) -> ImageBuf {
        let mut img = ImageBuf::new(w, h);
        for y in 0..h {
            let vy = y + offset;
            for x in 0..w {
                let mut v = 250u32;
                if (60..150).contains(&vy) && x >= 12 && x < w - 12 {
                    let line = vy / 18;
                    let row = vy % 18;
                    if (3..=14).contains(&row) && x % 7 != 0 {
                        let k = (line as u32).wrapping_mul(2_654_435_761);
                        let bit = k.wrapping_shr((x as u32 / 5) % 31) & 1;
                        v = if bit == 1 { 30 } else { 210 };
                    }
                }
                img.set(x, y, rgb((v << 16) | (v << 8) | v));
            }
        }
        img
    }

    #[test]
    fn blank_margins_do_not_duplicate_content() {
        let prev = sparse_band_page(0, 200, 320);
        let next = sparse_band_page(14, 200, 320);
        assert_eq!(find_scroll_offset(&prev, &next), Some(14));
        let mut stitched = prev.clone();
        let dy = stitch_append(&mut stitched, &prev, &next, 0);
        assert_eq!(dy, Some(14));
        assert_eq!(stitched.h, 320 + 14);
    }

    #[test]
    fn ignores_blinking_cursor_on_blank_page() {
        let prev = sparse_band_page(0, 200, 320);
        let mut next = prev.clone();
        // 空白区域出现一个 2x18 的“光标”：不应被当作滚动
        for y in 200..218 {
            next.set(100, y, rgb(0));
            next.set(101, y, rgb(0));
        }
        assert_eq!(find_scroll_offset(&prev, &next), Some(0));
    }

    #[test]
    fn fixed_header_does_not_block_scroll_detection() {
        // 顶部 50px 为固定页头（不随滚动变化），下方为滚动正文
        let make = |offset: i32| -> ImageBuf {
            let mut img = ImageBuf::new(240, 300);
            for y in 0..300 {
                for x in 0..240 {
                    let mut v = 245u32;
                    if y < 50 {
                        // 固定页头纹理
                        if y > 8 && y < 42 && x > 10 && x < 230 && ((x / 6) + (y / 4)) % 2 == 0
                        {
                            v = 60;
                        }
                    } else {
                        let vy = y - 50 + offset;
                        let line = vy / 22;
                        let row = vy % 22;
                        if (4..=16).contains(&row) && x > 14 && x < 226 && x % 9 != 0 {
                            let k = (line as u32).wrapping_mul(2_654_435_761);
                            let bit = k.wrapping_shr((x as u32 / 4) % 31) & 1;
                            v = if bit == 1 { 40 } else { 200 };
                        }
                    }
                    img.set(x, y, rgb((v << 16) | (v << 8) | v));
                }
            }
            img
        };
        let prev = make(0);
        let next = make(33);
        assert_eq!(find_scroll_offset(&prev, &next), Some(33));
    }

    #[test]
    fn does_not_overestimate_shift_on_periodic_rows() {
        let prev = repeated_lines(1, 400, 320);
        // 一次滚动 3 行（75px），周期为 25px；只能是 75，不能被误判为 150 等更大位移
        let next = repeated_lines(4, 400, 320);
        let dy = find_scroll_offset_prior(&prev, &next, 75).unwrap_or(0);
        assert_eq!(dy, 75);
        let mut stitched = prev.clone();
        let _ = stitch_append(&mut stitched, &prev, &next, 75);
        assert_eq!(stitched.h, 320 + 75);
    }
}
