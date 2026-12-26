//! 二维码识别：对选区合成图做灰度化后使用 rqrr 解码。

use crate::gdi::{ImageBuf, channels};

/// 识别图像中的二维码，返回第一个成功解码的文本。
pub fn decode(image: &ImageBuf) -> Option<String> {
    if image.w <= 0 || image.h <= 0 {
        return None;
    }
    let w = image.w as usize;
    let h = image.h as usize;
    let mut prep = rqrr::PreparedImage::prepare_from_greyscale(w, h, |x, y| {
        let p = image.px[y * w + x];
        let (r, g, b) = channels(p);
        ((r as u32 * 299 + g as u32 * 587 + b as u32 * 114) / 1000) as u8
    });
    for grid in prep.detect_grids() {
        if let Ok((_meta, text)) = grid.decode() {
            if !text.trim().is_empty() {
                return Some(text);
            }
        }
    }
    None
}
