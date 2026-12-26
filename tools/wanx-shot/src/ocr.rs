//! Windows 系统 OCR（`Windows.Media.Ocr`）封装。
//!
//! 识别钉图图像中的文字，返回带原图像素坐标的词/行结果，
//! 供贴图窗口在原位绘制可选择复制的文本层。

use crate::gdi::ImageBuf;

/// 单个识别出的词及在原图中的像素矩形。
#[derive(Clone, Debug)]
pub(crate) struct OcrWord {
    pub text: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// 单行识别结果：按阅读顺序排列的词，及每个词之前是否需要空格。
#[derive(Clone, Debug)]
pub(crate) struct OcrLine {
    pub words: Vec<OcrWord>,
    pub space_before: Vec<bool>,
}

impl OcrLine {
    /// 行包围盒 `(x0, y0, x1, y1)`（原图像素坐标，右/下为开区间）。
    pub(crate) fn bounds(&self) -> (i32, i32, i32, i32) {
        let mut x0 = i32::MAX;
        let mut y0 = i32::MAX;
        let mut x1 = i32::MIN;
        let mut y1 = i32::MIN;
        for w in &self.words {
            x0 = x0.min(w.x);
            y0 = y0.min(w.y);
            x1 = x1.max(w.x + w.w);
            y1 = y1.max(w.y + w.h);
        }
        if x1 <= x0 || y1 <= y0 {
            (0, 0, 0, 0)
        } else {
            (x0, y0, x1, y1)
        }
    }
}

/// 整图的 OCR 结果。
#[derive(Clone, Debug, Default)]
pub(crate) struct OcrDoc {
    pub lines: Vec<OcrLine>,
}

impl OcrDoc {
    pub(crate) fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

#[cfg(target_os = "windows")]
fn w_err(e: windows::core::Error) -> String {
    format!("{e}")
}

/// 选择识别器：优先中文（简体优先，可同时识别英文），其次当前用户配置语言，最后任一可用语言。
#[cfg(target_os = "windows")]
fn create_engine() -> Result<windows::Media::Ocr::OcrEngine, String> {
    use windows::Media::Ocr::OcrEngine;

    let mut best: Option<(u8, OcrEngine)> = None;
    if let Ok(langs) = OcrEngine::AvailableRecognizerLanguages() {
        for lang in &langs {
            let tag = lang
                .LanguageTag()
                .map(|t| t.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let priority = if tag.starts_with("zh") {
                if tag.contains("hans") || matches!(tag.as_str(), "zh-cn" | "zh-sg") {
                    0
                } else {
                    1
                }
            } else if tag.starts_with("en") {
                2
            } else {
                3
            };
            if let Ok(engine) = OcrEngine::TryCreateFromLanguage(&lang) {
                if best.as_ref().is_none_or(|(p, _)| priority < *p) {
                    best = Some((priority, engine));
                }
            }
        }
    }
    if let Some((priority, engine)) = best {
        if priority <= 2 {
            return Ok(engine);
        }
        // 非中英文识别器：仍优先尝试用户配置语言
        if let Ok(user_engine) = OcrEngine::TryCreateFromUserProfileLanguages() {
            return Ok(user_engine);
        }
        return Ok(engine);
    }
    OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|e| format!("系统 OCR 引擎不可用（请确认 Windows 已安装中文 OCR 语言包）：{e}"))
}

/// 用系统 OCR 识别图像。
#[cfg(target_os = "windows")]
pub(crate) fn recognize(img: &ImageBuf) -> Result<OcrDoc, String> {
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;
    use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};

    let (ow, oh) = (img.w, img.h);
    if ow <= 0 || oh <= 0 || img.px.len() < (ow as usize) * (oh as usize) {
        return Err("图像为空".into());
    }
    unsafe {
        // OCR 在独立工作线程执行：按多线程套间初始化 WinRT（已初始化时忽略返回值）
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }

    let engine = create_engine()?;
    let max_dim = OcrEngine::MaxImageDimension()
        .unwrap_or(2600)
        .clamp(64, 8192) as i32;
    let shrink = (max_dim as f32 / ow.max(oh) as f32).min(1.0);
    let (dw, dh) = (
        ((ow as f32 * shrink) as i32).max(1),
        ((oh as f32 * shrink) as i32).max(1),
    );

    // SoftwareBitmap 使用 BGRA8 字节序；ImageBuf 的 u32 按小端展开即 B,G,R,A。
    let px_count = (dw as usize) * (dh as usize);
    let byte_len = px_count * 4;
    let mut bytes = vec![0u8; byte_len];
    if dw == ow && dh == oh {
        // 与源图同尺寸：整块拷贝 BGRA 像素后统一写 alpha 通道，避免逐像素逐字节拼接。
        let src = &img.px[..px_count];
        unsafe {
            std::ptr::copy_nonoverlapping(
                src.as_ptr() as *const u8,
                bytes.as_mut_ptr(),
                byte_len,
            );
        }
        for c in bytes.chunks_exact_mut(4) {
            c[3] = 0xff;
        }
    } else {
        // 缩小到 OCR 最大边以内：逐目标像素采样并直接写入预分配缓冲区。
        let mut dst_off = 0usize;
        for dy in 0..dh {
            let sy = (((dy as f32 + 0.5) * oh as f32 / dh as f32) as i32).min(oh - 1);
            let row = (sy as usize) * (ow as usize);
            for dx in 0..dw {
                let sx = (((dx as f32 + 0.5) * ow as f32 / dw as f32) as i32).min(ow - 1);
                let p = img.px[row + sx as usize];
                bytes[dst_off] = (p & 0xff) as u8;
                bytes[dst_off + 1] = ((p >> 8) & 0xff) as u8;
                bytes[dst_off + 2] = ((p >> 16) & 0xff) as u8;
                bytes[dst_off + 3] = 0xff;
                dst_off += 4;
            }
        }
    }

    let writer = DataWriter::new().map_err(w_err)?;
    writer.WriteBytes(&bytes).map_err(w_err)?;
    let buffer = writer.DetachBuffer().map_err(w_err)?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, dw, dh)
        .map_err(w_err)?;
    let result = engine
        .RecognizeAsync(&bitmap)
        .map_err(w_err)?
        .get()
        .map_err(w_err)?;

    let sx = ow as f32 / dw as f32;
    let sy = oh as f32 / dh as f32;
    let mut doc = OcrDoc::default();
    let wlines = result.Lines().map_err(w_err)?;
    for wline in &wlines {
        let wwords = wline.Words().map_err(w_err)?;
        let mut words: Vec<OcrWord> = Vec::new();
        for ww in &wwords {
            let text = ww.Text().map_err(w_err)?.to_string_lossy();
            let text = text.trim().to_string();
            if text.is_empty() {
                continue;
            }
            let r = ww.BoundingRect().map_err(w_err)?;
            let x0 = ((r.X * sx).floor() as i32).clamp(0, ow - 1);
            let y0 = ((r.Y * sy).floor() as i32).clamp(0, oh - 1);
            let x1 = ((r.X + r.Width) * sx).ceil() as i32;
            let y1 = ((r.Y + r.Height) * sy).ceil() as i32;
            let x1 = x1.clamp(x0 + 1, ow);
            let y1 = y1.clamp(y0 + 1, oh);
            words.push(OcrWord {
                text,
                x: x0,
                y: y0,
                w: x1 - x0,
                h: y1 - y0,
            });
        }
        if words.is_empty() {
            continue;
        }
        let mut space_before = vec![false; words.len()];
        for i in 1..words.len() {
            let gap = words[i].x - (words[i - 1].x + words[i - 1].w);
            let h = words[i].h.min(words[i - 1].h).max(1);
            space_before[i] = gap as f32 > h as f32 * 0.22;
        }
        doc.lines.push(OcrLine {
            words,
            space_before,
        });
    }
    Ok(doc)
}

/// 非 Windows 平台占位：直接返回不支持。
#[cfg(not(target_os = "windows"))]
pub(crate) fn recognize(_img: &ImageBuf) -> Result<OcrDoc, String> {
    Err("系统 OCR 仅支持 Windows".into())
}
