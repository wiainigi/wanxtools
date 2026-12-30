//! Win32 GDI 基础封装：矩形、图像缓冲、离屏 DIB、文字与控件绘制、屏幕抓取与剪贴板。

#![allow(dead_code)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr;
use std::sync::LazyLock;
use windows_sys::Win32::Foundation::{
    COLORREF, HWND, LPARAM, POINT, RECT, SIZE, SYSTEMTIME, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, COLORONCOLOR, DIB_RGB_COLORS, GetDC,
    MONITOR_DEFAULTTONEAREST, MONITORINFO,
};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CAPTUREBLT, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateCompatibleDC,
    CreateDIBSection, CreateFontW, CreatePen, CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_PITCH,
    DeleteDC, DeleteObject, DrawTextW, Ellipse, FillRect, GdiFlush, GetMonitorInfoW,
    GetStockObject, GetTextExtentPoint32W, LineTo, MonitorFromPoint, MonitorFromWindow, MoveToEx,
    OUT_DEFAULT_PRECIS, PS_SOLID, Polygon, ReleaseDC, RoundRect, SelectObject, SetBkMode,
    SetStretchBltMode, SetTextColor, StretchDIBits, TRANSPARENT, TextOutW,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::Ole::{CF_DIB, CF_UNICODETEXT};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowRect,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE,
    SWP_NOSIZE, SWP_NOZORDER, SetWindowPos, WM_INITDIALOG,
};

// ───────────────────────────── 颜色与几何 ─────────────────────────────

/// 不透明颜色（0xAARRGGBB）。
pub const fn rgb(hex: u32) -> u32 {
    0xFF00_0000 | (hex & 0x00FF_FFFF)
}

/// 取颜色的 R/G/B 分量。
pub fn channels(c: u32) -> (u8, u8, u8) {
    (
        ((c >> 16) & 0xff) as u8,
        ((c >> 8) & 0xff) as u8,
        (c & 0xff) as u8,
    )
}

/// 两色按 `t`（0..=1，t 为 b 的权重）混合，结果不透明。
pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let (ar, ag, ab) = channels(a);
    let (br, bg, bb) = channels(b);
    let f = |x: u8, y: u8| -> u32 {
        let v = x as f32 + (y as f32 - x as f32) * t;
        v.round().clamp(0.0, 255.0) as u32
    };
    rgb((f(ar, br) << 16) | (f(ag, bg) << 8) | f(ab, bb))
}

/// 0xAARRGGBB → GDI COLORREF（0x00BBGGRR）。
pub fn colorref(c: u32) -> COLORREF {
    ((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff)
}

pub fn argb(c: u32, alpha: u8) -> u32 {
    ((alpha as u32) << 24) | (c & 0x00FF_FFFF)
}

/// 整型矩形（覆盖层局部坐标或虚拟屏幕坐标）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub fn from_points(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self {
            x: x0.min(x1),
            y: y0.min(y1),
            w: (x1 - x0).abs(),
            h: (y1 - y0).abs(),
        }
    }

    pub fn from_ltrb(l: i32, t: i32, r: i32, b: i32) -> Self {
        Self {
            x: l,
            y: t,
            w: (r - l).max(0),
            h: (b - t).max(0),
        }
    }

    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }

    pub fn center(&self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    pub fn contains_pt(&self, pt: (i32, i32)) -> bool {
        self.contains(pt.0, pt.1)
    }

    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub fn inflate(&self, d: i32) -> Self {
        Self::new(self.x - d, self.y - d, self.w + d * 2, self.h + d * 2)
    }

    pub fn offset(&self, dx: i32, dy: i32) -> Self {
        Self::new(self.x + dx, self.y + dy, self.w, self.h)
    }

    pub fn intersect(&self, other: &Rect) -> Self {
        let l = self.x.max(other.x);
        let t = self.y.max(other.y);
        let r = self.right().min(other.right());
        let b = self.bottom().min(other.bottom());
        Self::from_ltrb(l, t, r.max(l), b.max(t))
    }

    pub fn to_rect(&self) -> RECT {
        RECT {
            left: self.x,
            top: self.y,
            right: self.right(),
            bottom: self.bottom(),
        }
    }
}

/// 虚拟屏幕矩形（物理像素）：`x,y` 可为负值（主屏左侧/上方的显示器）。
pub fn virtual_screen() -> Rect {
    unsafe {
        Rect::new(
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        )
    }
}

/// 与区域相交的显示器范围（按区域四角与中心所在显示器的并集包围盒）。
pub fn region_monitor_bounds(region: Rect) -> Rect {
    if region.w <= 0 || region.h <= 0 {
        return virtual_screen();
    }
    let x1 = region.right() - 1;
    let y1 = region.bottom() - 1;
    let pts = [
        (region.x, region.y),
        (x1, region.y),
        (region.x, y1),
        (x1, y1),
        (region.x + region.w / 2, region.y + region.h / 2),
    ];
    let mut out: Option<Rect> = None;
    for (px, py) in pts {
        let m = monitor_rect_at(px, py);
        out = Some(match out {
            None => m,
            Some(u) => Rect::from_ltrb(
                u.x.min(m.x),
                u.y.min(m.y),
                u.right().max(m.right()),
                u.bottom().max(m.bottom()),
            ),
        });
    }
    out.unwrap_or_else(virtual_screen)
}

/// 鼠标所在显示器的矩形（屏幕物理像素）。
pub fn monitor_rect_at(x: i32, y: i32) -> Rect {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x, y }, 2); // MONITOR_DEFAULTTONEAREST
        if hmon.is_null() {
            return virtual_screen();
        }
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut mi) == 0 {
            return virtual_screen();
        }
        Rect::from_ltrb(
            mi.rcMonitor.left,
            mi.rcMonitor.top,
            mi.rcMonitor.right,
            mi.rcMonitor.bottom,
        )
    }
}

/// 当前活动显示器：优先取前台窗口所在显示器；前台窗口为桌面 / 任务栏或不可用时退回光标所在显示器。
/// 返回 `(整屏矩形, 工作区矩形)`，均为物理像素坐标。
pub fn active_monitor_rects() -> (Rect, Rect) {
    unsafe {
        let fg = GetForegroundWindow();
        let mut hmon = std::ptr::null_mut();
        if !fg.is_null() {
            let mut buf = [0u16; 64];
            let n = GetClassNameW(fg, buf.as_mut_ptr(), buf.len() as i32);
            let cls = if n > 0 {
                String::from_utf16_lossy(&buf[..n as usize])
            } else {
                String::new()
            };
            let desktop = matches!(
                cls.as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            );
            if !desktop {
                hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
            }
        }
        if hmon.is_null() {
            let mut pt = POINT { x: 0, y: 0 };
            if GetCursorPos(&mut pt) != 0 {
                hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            }
        }
        if !hmon.is_null() {
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut mi) != 0 {
                let mon = Rect::from_ltrb(
                    mi.rcMonitor.left,
                    mi.rcMonitor.top,
                    mi.rcMonitor.right,
                    mi.rcMonitor.bottom,
                );
                let work = Rect::from_ltrb(
                    mi.rcWork.left,
                    mi.rcWork.top,
                    mi.rcWork.right,
                    mi.rcWork.bottom,
                );
                if work.w > 0 && work.h > 0 {
                    return (mon, work);
                }
            }
        }
        let m = cursor_monitor_rect();
        (m, m)
    }
}

/// 当前活动显示器的工作区矩形（多屏场景下用于让浮窗显示在用户正在操作的屏幕）。
pub fn active_work_area() -> Rect {
    active_monitor_rects().1
}

/// 指定屏幕坐标所在显示器的工作区矩形；不可用时退回光标所在显示器。
pub fn monitor_work_area_at(x: i32, y: i32) -> Rect {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        if !hmon.is_null() {
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut mi) != 0 {
                let work = Rect::from_ltrb(
                    mi.rcWork.left,
                    mi.rcWork.top,
                    mi.rcWork.right,
                    mi.rcWork.bottom,
                );
                if work.w > 0 && work.h > 0 {
                    return work;
                }
            }
        }
        cursor_monitor_rect()
    }
}

/// 矩形所在显示器的工作区（按矩形中心判定），用于显示器布局变化后把窗口约束回所在屏幕。
pub fn work_area_for_rect(region: Rect) -> Rect {
    monitor_work_area_at(region.x + region.w / 2, region.y + region.h / 2)
}

/// 光标当前所在的显示器矩形（用于多屏场景仅对当前屏幕生效；光标不可用时退回主屏 / 虚拟屏）。
pub fn cursor_monitor_rect() -> Rect {
    let mut pt = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut pt) } != 0 {
        let m = monitor_rect_at(pt.x, pt.y);
        if m.w > 0 && m.h > 0 {
            return m;
        }
    }
    let vs = virtual_screen();
    let m = monitor_rect_at(vs.x + vs.w / 2, vs.y + vs.h / 2);
    if m.w > 0 && m.h > 0 { m } else { vs }
}

// ───────────────────────────── 图像缓冲 ─────────────────────────────

/// 32 位 BGRA 图像（内存表示为 `0xAARRGGBB`，与 DIB 位布局一致）。
#[derive(Clone, Debug)]
pub struct ImageBuf {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u32>,
}

impl Default for ImageBuf {
    fn default() -> Self {
        Self {
            w: 0,
            h: 0,
            px: Vec::new(),
        }
    }
}

impl ImageBuf {
    pub fn new(w: i32, h: i32) -> Self {
        let w = w.max(0);
        let h = h.max(0);
        Self {
            w,
            h,
            px: vec![rgb(0); (w as usize) * (h as usize)],
        }
    }

    #[inline]
    pub fn get(&self, x: i32, y: i32) -> u32 {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return 0;
        }
        self.px[(y as usize) * (self.w as usize) + (x as usize)]
    }

    #[inline]
    pub fn set(&mut self, x: i32, y: i32, c: u32) {
        if x >= 0 && y >= 0 && x < self.w && y < self.h {
            self.px[(y as usize) * (self.w as usize) + (x as usize)] = c;
        }
    }

    /// 裁剪子图（超出边界部分以黑色填充）。
    pub fn crop(&self, x: i32, y: i32, w: i32, h: i32) -> Self {
        let w = w.max(1);
        let h = h.max(1);
        // 常见情况：整个裁剪区域都在源图内，直接按行拷贝，避免先整幅清零。
        if x >= 0 && y >= 0 && x + w <= self.w && y + h <= self.h {
            let run = w as usize;
            let mut px = Vec::with_capacity(run * h as usize);
            let sw = self.w as usize;
            for row in y..y + h {
                let start = (row as usize) * sw + x as usize;
                px.extend_from_slice(&self.px[start..start + run]);
            }
            return Self { w, h, px };
        }
        let mut out = Self::new(w, h);
        out.copy_from(self, x, y, w, h, 0, 0);
        out
    }

    /// 从 `src` 的 `(sx,sy)` 起复制 `w×h` 区域到自身 `(dx,dy)`，自动裁剪到两张图范围内。
    pub fn copy_from(
        &mut self,
        src: &ImageBuf,
        sx: i32,
        sy: i32,
        w: i32,
        h: i32,
        dx: i32,
        dy: i32,
    ) {
        let x0 = 0.max(-dx).max(-sx);
        let y0 = 0.max(-dy).max(-sy);
        let x1 = w.min(self.w - dx).min(src.w - sx);
        let y1 = h.min(self.h - dy).min(src.h - sy);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let run = (x1 - x0) as usize;
        for row in y0..y1 {
            let s = ((sy + row) as usize) * (src.w as usize) + (sx + x0) as usize;
            let d = ((dy + row) as usize) * (self.w as usize) + (dx + x0) as usize;
            self.px[d..d + run].copy_from_slice(&src.px[s..s + run]);
        }
    }

    /// 转为 RGBA 字节流（导出 PNG / GIF / 剪贴板预览使用，alpha 恒为 255）。
    pub fn to_rgba(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.px.len() * 4];
        for (dst, &p) in out.chunks_exact_mut(4).zip(self.px.iter()) {
            dst[0] = ((p >> 16) & 0xff) as u8;
            dst[1] = ((p >> 8) & 0xff) as u8;
            dst[2] = (p & 0xff) as u8;
            dst[3] = 0xff;
        }
        out
    }

    /// 转为 RGB 字节流（3 字节/像素，截图内容不含透明通道）。
    pub fn to_rgb(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.px.len() * 3];
        for (dst, &p) in out.chunks_exact_mut(3).zip(self.px.iter()) {
            dst[0] = ((p >> 16) & 0xff) as u8;
            dst[1] = ((p >> 8) & 0xff) as u8;
            dst[2] = (p & 0xff) as u8;
        }
        out
    }

    /// 把 RGB 缓冲以最高压缩保存为 PNG（自适应行过滤 + 最高 DEFLATE 等级）。
    fn encode_png_rgb(path: &std::path::Path, rgb: &[u8], w: u32, h: u32) -> Result<(), String> {
        use image::ImageEncoder;
        let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
        let writer = std::io::BufWriter::new(file);
        let enc = image::codecs::png::PngEncoder::new_with_quality(
            writer,
            image::codecs::png::CompressionType::Best,
            image::codecs::png::FilterType::Adaptive,
        );
        enc.write_image(rgb, w, h, image::ExtendedColorType::Rgb8)
            .map_err(|e| e.to_string())
    }

    pub fn save_png(&self, path: &std::path::Path) -> Result<(), String> {
        let w = self.w.max(1) as u32;
        let h = self.h.max(1) as u32;
        Self::encode_png_rgb(path, &self.to_rgb(), w, h)
    }

    /// 以默认压缩级别快速保存 PNG（用于贴图历史记录，避免高压缩耗时阻塞）。
    pub fn save_png_fast(&self, path: &std::path::Path) -> Result<(), String> {
        use image::ImageEncoder;
        let w = self.w.max(1) as u32;
        let h = self.h.max(1) as u32;
        let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
        let writer = std::io::BufWriter::new(file);
        let enc = image::codecs::png::PngEncoder::new(writer);
        enc.write_image(&self.to_rgb(), w, h, image::ExtendedColorType::Rgb8)
            .map_err(|e| e.to_string())
    }

    /// 从图片文件（PNG / JPG / BMP / GIF / WebP / TIFF / ICO 等）解码为位图缓冲。
    ///
    /// 按文件内容嗅探真实格式，不依赖扩展名：部分图片文件扩展名与实际编码不一致
    /// （例如 PNG 内容被保存为 .jpg），按扩展名选择解码器会直接失败。
    pub fn from_file(path: &std::path::Path) -> Result<Self, String> {
        if !path.is_file() {
            return Err("不是文件".into());
        }
        let reader = image::ImageReader::open(path)
            .map_err(|e| e.to_string())?
            .with_guessed_format()
            .map_err(|e| e.to_string())?;
        let decoded = reader.decode().map_err(|e| e.to_string())?;
        Self::from_dynamic_image(&decoded)
    }

    pub fn from_dynamic_image(decoded: &image::DynamicImage) -> Result<Self, String> {
        let rgba = decoded.to_rgba8();
        let w = rgba.width() as i32;
        let h = rgba.height() as i32;
        if w <= 0 || h <= 0 {
            return Err("图片尺寸无效".into());
        }
        if w > 12000 || h > 12000 {
            return Err("图片尺寸过大".into());
        }
        let mut px = Vec::with_capacity((w as usize) * (h as usize));
        for p in rgba.pixels() {
            let [r, g, b, _a] = p.0;
            px.push(0xFF00_0000 | ((r as u32) << 16) | ((g as u32) << 8) | b as u32);
        }
        Ok(Self { w, h, px })
    }

    /// 按保存质量量化调色板后保存为索引色 PNG（质量 10–100 映射到约 8–220 色）。
    fn encode_png_indexed(
        path: &std::path::Path,
        rgb: &[u8],
        w: u32,
        h: u32,
        quality: u32,
    ) -> Result<(), String> {
        let q = quality.clamp(10, 100);
        // 质量 10–100 映射到约 8–220 色调色板（指数曲线，低质量色数下降更快）。
        let colors = (2f64.powf(2.5 + q as f64 * 0.055).round() as usize).clamp(4, 220);
        let px = w as usize * h as usize;
        // 训练样本上限约 20 万像素，避免大图量化过慢；索引映射仍覆盖全部像素。
        let stride = px.div_ceil(200_000).max(1);
        let mut samples = Vec::with_capacity((px / stride + 1) * 4);
        for i in (0..px).step_by(stride) {
            let p = &rgb[i * 3..i * 3 + 3];
            samples.extend_from_slice(&[p[0], p[1], p[2], 255]);
        }
        let speed = match q {
            0..=30 => 10,
            31..=60 => 6,
            _ => 4,
        };
        let nq = color_quant::NeuQuant::new(speed, colors, &samples);
        let palette = nq.color_map_rgb();
        let mut indices = vec![0u8; px];
        for (i, out) in indices.iter_mut().enumerate() {
            let p = &rgb[i * 3..i * 3 + 3];
            *out = nq.index_of(&[p[0], p[1], p[2], 255]) as u8;
        }
        let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
        let writer = std::io::BufWriter::new(file);
        let mut enc = png::Encoder::new(writer, w, h);
        enc.set_color(png::ColorType::Indexed);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_palette(palette);
        enc.set_compression(png::Compression::High);
        enc.set_filter(png::Filter::NoFilter);
        let mut writer = enc.write_header().map_err(|e| e.to_string())?;
        writer
            .write_image_data(&indices)
            .map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())
    }

    /// 按质量保存 WebP：低于 100 使用有损 VP8，100 使用无损。
    fn encode_webp_rgb(
        path: &std::path::Path,
        rgb: &[u8],
        w: u32,
        h: u32,
        quality: u32,
    ) -> Result<(), String> {
        let q = quality.clamp(10, 100) as u8;
        let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
        let writer = std::io::BufWriter::new(file);
        let mut params = image_webp::EncoderParams::default();
        params.use_lossy = q < 100;
        params.lossy_quality = q;
        let mut enc = image_webp::WebPEncoder::new(writer);
        enc.set_params(params);
        enc.encode(rgb, w, h, image_webp::ColorType::Rgb8)
            .map_err(|e| e.to_string())
    }

    /// 按质量保存 JPG：固定 4:2:0 色度采样 + 优化哈夫曼表 + 渐进式编码以提升压缩率。
    fn encode_jpg_rgb(
        path: &std::path::Path,
        rgb: &[u8],
        w: u32,
        h: u32,
        quality: u32,
    ) -> Result<(), String> {
        if w > u16::MAX as u32 || h > u16::MAX as u32 {
            return Err("图片尺寸超出 JPG 编码上限".into());
        }
        let q = quality.clamp(10, 100) as u8;
        let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
        let writer = std::io::BufWriter::new(file);
        let mut enc = jpeg_encoder::Encoder::new(writer, q);
        enc.set_sampling_factor(jpeg_encoder::SamplingFactor::F_2_2);
        enc.set_optimized_huffman_tables(true);
        enc.set_progressive(true);
        enc.encode(rgb, w as u16, h as u16, jpeg_encoder::ColorType::Rgb)
            .map_err(|e| e.to_string())
    }

    /// 按指定格式与质量（10–100）保存截图。
    pub fn save_image(
        &self,
        path: &std::path::Path,
        format: crate::settings::SaveFormat,
        quality: u32,
    ) -> Result<(), String> {
        use crate::settings::SaveFormat;
        let w = self.w.max(1) as u32;
        let h = self.h.max(1) as u32;
        let q = quality.clamp(10, 100);
        let rgb = self.to_rgb();
        match format {
            SaveFormat::Png => {
                if q >= 100 {
                    Self::encode_png_rgb(path, &rgb, w, h)
                } else {
                    Self::encode_png_indexed(path, &rgb, w, h, q)
                }
            }
            SaveFormat::Jpg => Self::encode_jpg_rgb(path, &rgb, w, h, q),
            SaveFormat::Webp => Self::encode_webp_rgb(path, &rgb, w, h, q),
        }
    }

    /// 复制到系统剪贴板（CF_DIB，自下而上 32 位 BI_RGB）。
    pub fn copy_to_clipboard(&self) -> bool {
        let w = self.w.max(1);
        let h = self.h.max(1);
        let row_bytes = (w as usize) * 4;
        let total = 40 + row_bytes * (h as usize);
        unsafe {
            let hmem = GlobalAlloc(GMEM_MOVEABLE, total);
            if hmem.is_null() {
                return false;
            }
            let ptr = GlobalLock(hmem) as *mut u8;
            if ptr.is_null() {
                return false;
            }
            let header = ptr as *mut BITMAPINFOHEADER;
            (*header) = BITMAPINFOHEADER {
                biSize: 40,
                biWidth: w,
                biHeight: h, // 正值：底行在前
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: (row_bytes * h as usize) as u32,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            };
            let data = ptr.add(40);
            let row_px = w as usize;
            for row in 0..h {
                let src_row = (h - 1 - row) as usize;
                let src = &self.px[src_row * row_px..src_row * row_px + row_px];
                let dst = std::slice::from_raw_parts_mut(
                    data.add(row as usize * row_bytes) as *mut u32,
                    row_px,
                );
                for (d, &p) in dst.iter_mut().zip(src.iter()) {
                    // BGRA 字节序，alpha 固定 255。
                    *d = (p & 0x00FF_FFFF) | 0xFF00_0000;
                }
            }
            GlobalUnlock(hmem);
            if open_clipboard_retry(ptr::null_mut()) {
                empty_clipboard_safe();
                let res = set_clipboard_data_dib(hmem);
                close_clipboard_safe();
                res
            } else {
                false
            }
        }
    }
}

unsafe fn empty_clipboard_safe() {
    unsafe { windows_sys::Win32::System::DataExchange::EmptyClipboard() };
}

unsafe fn set_clipboard_data_dib(hmem: *mut c_void) -> bool {
    unsafe {
        !windows_sys::Win32::System::DataExchange::SetClipboardData(CF_DIB as u32, hmem).is_null()
    }
}

unsafe fn close_clipboard_safe() {
    unsafe { windows_sys::Win32::System::DataExchange::CloseClipboard() };
}

pub fn open_clipboard_retry(owner: HWND) -> bool {
    for _ in 0..8 {
        let ok = unsafe { windows_sys::Win32::System::DataExchange::OpenClipboard(owner) };
        if ok != 0 {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(12));
    }
    false
}

/// 颜色对话框初始化时将其移动到光标所在显示器的工作区中央，避免出现在屏幕/窗口左上角。
unsafe extern "system" fn center_color_dialog(
    hwnd: HWND,
    msg: u32,
    _wp: WPARAM,
    _lp: LPARAM,
) -> usize {
    if msg == WM_INITDIALOG {
        unsafe {
            let mut pt = POINT { x: 0, y: 0 };
            let _ = GetCursorPos(&mut pt);
            let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            let mut wr: RECT = std::mem::zeroed();
            if GetWindowRect(hwnd, &mut wr) != 0 && GetMonitorInfoW(mon, &mut mi) != 0 {
                let w = wr.right - wr.left;
                let h = wr.bottom - wr.top;
                let work = mi.rcWork;
                let x = work.left + ((work.right - work.left - w) / 2).max(0);
                let y = work.top + ((work.bottom - work.top - h) / 2).max(0);
                SetWindowPos(
                    hwnd,
                    ptr::null_mut(),
                    x,
                    y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
    }
    0
}

/// 打开系统颜色选择对话框，返回 0xRRGGBB；取消返回 None。
pub fn choose_color(owner: HWND, initial: u32) -> Option<u32> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        CC_ANYCOLOR, CC_ENABLEHOOK, CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW,
    };
    let mut custom = [0u32; 16];
    let mut cc = CHOOSECOLORW {
        lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: owner,
        hInstance: ptr::null_mut(),
        rgbResult: colorref(initial),
        lpCustColors: custom.as_mut_ptr(),
        Flags: CC_RGBINIT | CC_FULLOPEN | CC_ANYCOLOR | CC_ENABLEHOOK,
        lCustData: 0,
        lpfnHook: Some(center_color_dialog),
        lpTemplateName: ptr::null(),
    };
    let ok = unsafe { ChooseColorW(&mut cc) };
    if ok == 0 {
        return None;
    }
    let r = cc.rgbResult;
    Some(((r & 0xff) << 16) | (r & 0xff00) | ((r >> 16) & 0xff))
}

/// 复制纯文本到剪贴板。
pub fn copy_text_to_clipboard(text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let bytes = wide.len() * 2;
    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if hmem.is_null() {
            return false;
        }
        let dst = GlobalLock(hmem) as *mut u16;
        if dst.is_null() {
            return false;
        }
        ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        GlobalUnlock(hmem);
        if open_clipboard_retry(ptr::null_mut()) {
            empty_clipboard_safe();
            let res = !windows_sys::Win32::System::DataExchange::SetClipboardData(
                CF_UNICODETEXT as u32,
                hmem,
            )
            .is_null();
            close_clipboard_safe();
            res
        } else {
            false
        }
    }
}

// ───────────────────────────── 离屏 DIB ─────────────────────────────

/// 与窗口无关的 32 位顶向下 DIB 内存 DC（可直接用 GDI 绘制，也可读写像素）。
pub struct Dib {
    pub w: i32,
    pub h: i32,
    pub hdc: *mut c_void,
    hbmp: *mut c_void,
    old: *mut c_void,
    bits: *mut u32,
}

impl Dib {
    pub fn new(w: i32, h: i32) -> Option<Self> {
        let mut dib = Self::new_uninit(w, h)?;
        dib.px_mut().fill(rgb(0));
        Some(dib)
    }

    /// 创建未初始化的 DIB（调用方必须完整覆盖全部像素；用于抓屏/整屏绘制以省去清零开销）。
    pub fn new_uninit(w: i32, h: i32) -> Option<Self> {
        if w <= 0 || h <= 0 {
            return None;
        }
        unsafe {
            let screen = GetDC(ptr::null_mut());
            let hdc = CreateCompatibleDC(screen);
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // 顶向下
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            };
            let mut bits: *mut c_void = ptr::null_mut();
            let hbmp = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
            if hbmp.is_null() || bits.is_null() {
                if !hbmp.is_null() {
                    DeleteObject(hbmp);
                }
                DeleteDC(hdc);
                ReleaseDC(ptr::null_mut(), screen);
                return None;
            }
            let old = SelectObject(hdc, hbmp);
            ReleaseDC(ptr::null_mut(), screen);
            Some(Self {
                w,
                h,
                hdc,
                hbmp,
                old,
                bits: bits as *mut u32,
            })
        }
    }

    /// 由已有图像创建 DIB 并拷贝像素。
    pub fn from_image(img: &ImageBuf) -> Option<Self> {
        let mut dib = Self::new_uninit(img.w, img.h)?;
        dib.px_mut().copy_from_slice(&img.px);
        Some(dib)
    }

    #[inline]
    pub fn px(&self) -> &[u32] {
        unsafe { std::slice::from_raw_parts(self.bits, (self.w as usize) * (self.h as usize)) }
    }

    #[inline]
    pub fn px_mut(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w as usize) * (self.h as usize)) }
    }

    /// 等待 GDI 绘制写入内存后再读写像素。
    pub fn flush(&self) {
        unsafe {
            GdiFlush();
        }
    }

    /// 从 `src` 的 `(sx,sy)` 起拷贝 `w×h` 到自身 `(dx,dy)`（纯内存拷贝，保留 alpha）。
    pub fn blit_image(
        &mut self,
        src: &ImageBuf,
        sx: i32,
        sy: i32,
        w: i32,
        h: i32,
        dx: i32,
        dy: i32,
    ) {
        let x0 = 0.max(-dx).max(-sx);
        let y0 = 0.max(-dy).max(-sy);
        let x1 = w.min(self.w - dx).min(src.w - sx);
        let y1 = h.min(self.h - dy).min(src.h - sy);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.flush();
        let run = (x1 - x0) as usize;
        let self_w = self.w;
        let dst = self.px_mut();
        for row in y0..y1 {
            let s = ((sy + row) as usize) * (src.w as usize) + (sx + x0) as usize;
            let d = ((dy + row) as usize) * (self_w as usize) + (dx + x0) as usize;
            dst[d..d + run].copy_from_slice(&src.px[s..s + run]);
        }
    }

    /// 拷贝到独立图像缓冲，并强制 alpha 不透明。
    pub fn to_image(&self) -> ImageBuf {
        self.flush();
        let src = self.px();
        let mut px = Vec::with_capacity(src.len());
        for &p in src {
            px.push(p | 0xFF00_0000);
        }
        ImageBuf {
            w: self.w,
            h: self.h,
            px,
        }
    }

    /// 将 DIB 像素复制到已有 ImageBuf（尺寸不同时重建），alpha 强制不透明。
    pub fn copy_to_image(&self, out: &mut ImageBuf) {
        self.flush();
        let n = (self.w as usize) * (self.h as usize);
        out.w = self.w;
        out.h = self.h;
        if out.px.len() != n {
            out.px.resize(n, 0);
        }
        for (d, &p) in out.px.iter_mut().zip(self.px().iter()) {
            *d = p | 0xFF00_0000;
        }
    }

    /// 把指定像素强制 alpha 为不透明（用于准备 GDI 绘制前）。
    pub fn opaque_all(&mut self) {
        for p in self.px_mut() {
            *p |= 0xFF00_0000;
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old);
            DeleteObject(self.hbmp);
            DeleteDC(self.hdc);
        }
    }
}

unsafe impl Send for Dib {}

// ───────────────────────────── 屏幕抓取 ─────────────────────────────

/// 抓取整个虚拟屏幕。
pub fn capture_virtual_screen() -> Option<ImageBuf> {
    let vs = virtual_screen();
    capture_region(vs.x, vs.y, vs.w, vs.h)
}

/// 抓取屏幕矩形区域（虚拟屏幕坐标），返回不透明 BGRA 图像。
pub fn capture_region(x: i32, y: i32, w: i32, h: i32) -> Option<ImageBuf> {
    let dib = capture_region_dib(x, y, w, h)?;
    Some(dib.to_image())
}

/// 抓取屏幕矩形区域到 DIB。
pub fn capture_region_dib(x: i32, y: i32, w: i32, h: i32) -> Option<Dib> {
    if w <= 0 || h <= 0 {
        return None;
    }
    let dib = Dib::new_uninit(w, h)?;
    if !capture_region_dib_into(&dib, x, y, w, h) {
        return None;
    }
    Some(dib)
}

/// 将屏幕矩形重新抓取到已分配的 DIB（尺寸须与 DIB 一致），避免每帧重建位图。
pub fn capture_region_dib_into(dib: &Dib, x: i32, y: i32, w: i32, h: i32) -> bool {
    if w <= 0 || h <= 0 || dib.w != w || dib.h != h {
        return false;
    }
    unsafe {
        let screen = GetDC(ptr::null_mut());
        let ok = BitBlt(
            dib.hdc,
            0,
            0,
            w,
            h,
            screen,
            x,
            y,
            windows_sys::Win32::Graphics::Gdi::SRCCOPY | CAPTUREBLT,
        );
        ReleaseDC(ptr::null_mut(), screen);
        if ok == 0 {
            return false;
        }
    }
    dib.flush();
    true
}

/// 把 DIB 像素以 BGRA 字节流写入复用缓冲（顶向下，alpha 填充 255）。
pub fn dib_to_bgra_into(dib: &Dib, out: &mut Vec<u8>) {
    let px = dib.px();
    let bytes = px.len() * 4;
    out.clear();
    out.reserve(bytes);
    // u32 小端内存布局即 B、G、R、A，整块拷贝后仅补齐 alpha。
    out.resize(bytes, 0);
    unsafe {
        ptr::copy_nonoverlapping(px.as_ptr() as *const u8, out.as_mut_ptr(), bytes);
    }
    for c in out.chunks_exact_mut(4) {
        c[3] = 0xff;
    }
}

/// 抓取屏幕区域为 BGRA 原始字节（顶向下，供 ffmpeg / GIF 编码使用）。
pub fn capture_region_bgra(x: i32, y: i32, w: i32, h: i32) -> Option<Vec<u8>> {
    let dib = capture_region_dib(x, y, w, h)?;
    let mut out = Vec::new();
    dib_to_bgra_into(&dib, &mut out);
    Some(out)
}

/// 复用已有 DIB 抓取屏幕区域并输出 BGRA 字节流（缺 DIB 或尺寸变化时自动重建）。
pub fn capture_region_bgra_reuse(
    dib: &mut Option<Dib>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    out: &mut Vec<u8>,
) -> bool {
    if w <= 0 || h <= 0 {
        return false;
    }
    let need_new = !matches!(dib.as_ref(), Some(d) if d.w == w && d.h == h);
    if need_new {
        let Some(d) = Dib::new_uninit(w, h) else {
            return false;
        };
        *dib = Some(d);
    }
    let Some(d) = dib.as_ref() else {
        return false;
    };
    if !capture_region_dib_into(d, x, y, w, h) {
        return false;
    }
    dib_to_bgra_into(d, out);
    true
}

// ───────────────────────────── GDI 绘制辅助 ─────────────────────────────

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// 创建 GDI 字体（像素高度，含中文字体回退）。
pub fn make_font(size_px: i32, weight: i32) -> *mut c_void {
    static FACE: LazyLock<Vec<u16>> = LazyLock::new(|| wide("Microsoft YaHei UI"));
    unsafe {
        CreateFontW(
            -size_px.max(1),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32,
            FACE.as_ptr(),
        )
    }
}

/// GDI 对象缓存上限：覆盖层绘制每帧会反复使用相同颜色 / 线宽 / 字号的画笔、画刷与字体，
/// 复用 GDI 句柄可显著减少 Create*/DeleteObject 系统调用。
const MAX_GDI_CACHE: usize = 64;

struct GdiCache {
    fonts: Vec<((i32, i32), *mut c_void)>,
    brushes: Vec<(u32, *mut c_void)>,
    pens: Vec<((i32, u32), *mut c_void)>,
}

impl Drop for GdiCache {
    fn drop(&mut self) {
        unsafe {
            for (_, h) in self.fonts.drain(..) {
                DeleteObject(h);
            }
            for (_, h) in self.brushes.drain(..) {
                DeleteObject(h);
            }
            for (_, h) in self.pens.drain(..) {
                DeleteObject(h);
            }
        }
    }
}

thread_local! {
    static GDI_CACHE: RefCell<GdiCache> = const {
        RefCell::new(GdiCache {
            fonts: Vec::new(),
            brushes: Vec::new(),
            pens: Vec::new(),
        })
    };
}

fn cached_font(size_px: i32, weight: i32) -> *mut c_void {
    GDI_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some((_, h)) = cache
            .fonts
            .iter()
            .find(|((s, w), _)| *s == size_px && *w == weight)
        {
            return *h;
        }
        let h = make_font(size_px, weight);
        if cache.fonts.len() >= MAX_GDI_CACHE {
            let (_, old) = cache.fonts.remove(0);
            unsafe {
                DeleteObject(old);
            }
        }
        cache.fonts.push(((size_px, weight), h));
        h
    })
}

fn cached_brush(color: u32) -> *mut c_void {
    let key = colorref(color);
    GDI_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some((_, h)) = cache.brushes.iter().find(|(c, _)| *c == key) {
            return *h;
        }
        let h = unsafe { CreateSolidBrush(key) };
        if cache.brushes.len() >= MAX_GDI_CACHE {
            let (_, old) = cache.brushes.remove(0);
            unsafe {
                DeleteObject(old);
            }
        }
        cache.brushes.push((key, h));
        h
    })
}

fn cached_pen(width: i32, color: u32) -> *mut c_void {
    let w = width.max(1);
    let key = colorref(color);
    GDI_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some((_, h)) = cache
            .pens
            .iter()
            .find(|((pw, pc), _)| *pw == w && *pc == key)
        {
            return *h;
        }
        let h = unsafe { CreatePen(PS_SOLID, w, key) };
        if cache.pens.len() >= MAX_GDI_CACHE {
            let (_, old) = cache.pens.remove(0);
            unsafe {
                DeleteObject(old);
            }
        }
        cache.pens.push(((w, key), h));
        h
    })
}

pub fn fill_rect(hdc: *mut c_void, r: Rect, color: u32) {
    if r.w <= 0 || r.h <= 0 {
        return;
    }
    let br = cached_brush(color);
    let rc = r.to_rect();
    unsafe {
        FillRect(hdc, &rc, br);
    }
}

pub fn stroke_rect(hdc: *mut c_void, r: Rect, thickness: i32, color: u32) {
    if r.w <= 0 || r.h <= 0 {
        return;
    }
    let t = thickness.max(1);
    fill_rect(hdc, Rect::new(r.x, r.y, r.w, t), color);
    fill_rect(hdc, Rect::new(r.x, r.bottom() - t, r.w, t), color);
    fill_rect(hdc, Rect::new(r.x, r.y, t, r.h), color);
    fill_rect(hdc, Rect::new(r.right() - t, r.y, t, r.h), color);
}

/// 圆角矩形（填充 + 可选描边）。
pub fn round_rect(
    hdc: *mut c_void,
    r: Rect,
    radius: i32,
    fill: Option<u32>,
    stroke: Option<(u32, i32)>,
) {
    if r.w <= 0 || r.h <= 0 {
        return;
    }
    unsafe {
        let br = fill.map(cached_brush).unwrap_or_else(|| GetStockObject(5)); // NULL_BRUSH
        let pen = match stroke {
            Some((c, t)) => cached_pen(t, c),
            None => GetStockObject(8) as *mut c_void, // NULL_PEN
        };
        let old_br = SelectObject(hdc, br);
        let old_pen = SelectObject(hdc, pen);
        RoundRect(hdc, r.x, r.y, r.right(), r.bottom(), radius * 2, radius * 2);
        SelectObject(hdc, old_br);
        SelectObject(hdc, old_pen);
    }
}

pub fn draw_line(hdc: *mut c_void, x0: i32, y0: i32, x1: i32, y1: i32, width: i32, color: u32) {
    let pen = cached_pen(width, color);
    unsafe {
        let old = SelectObject(hdc, pen);
        MoveToEx(hdc, x0, y0, ptr::null_mut());
        LineTo(hdc, x1, y1);
        SelectObject(hdc, old);
    }
}

pub fn stroke_ellipse(hdc: *mut c_void, r: Rect, width: i32, color: u32) {
    let pen = cached_pen(width, color);
    unsafe {
        let old_pen = SelectObject(hdc, pen);
        let old_br = SelectObject(hdc, GetStockObject(5));
        Ellipse(hdc, r.x, r.y, r.right(), r.bottom());
        SelectObject(hdc, old_br);
        SelectObject(hdc, old_pen);
    }
}

pub fn fill_ellipse(hdc: *mut c_void, r: Rect, color: u32) {
    let br = cached_brush(color);
    unsafe {
        let old_pen = SelectObject(hdc, GetStockObject(8));
        let old_br = SelectObject(hdc, br);
        Ellipse(hdc, r.x, r.y, r.right(), r.bottom());
        SelectObject(hdc, old_br);
        SelectObject(hdc, old_pen);
    }
}

pub fn stroke_round_rect(hdc: *mut c_void, r: Rect, radius: i32, width: i32, color: u32) {
    round_rect(hdc, r, radius, None, Some((color, width)));
}

pub fn fill_polygon(hdc: *mut c_void, pts: &[POINT], color: u32) {
    if pts.len() < 3 {
        return;
    }
    let br = cached_brush(color);
    let pen = cached_pen(1, color);
    unsafe {
        let old_br = SelectObject(hdc, br);
        let old_pen = SelectObject(hdc, pen);
        Polygon(hdc, pts.as_ptr(), pts.len() as i32);
        SelectObject(hdc, old_br);
        SelectObject(hdc, old_pen);
    }
}

/// 单行文本；`x,y` 为左上角。返回绘制宽度（像素）。
pub fn text_at(
    hdc: *mut c_void,
    x: i32,
    y: i32,
    text: &str,
    size: i32,
    color: u32,
    weight: i32,
) -> i32 {
    let w = wide(text);
    unsafe {
        let font = cached_font(size, weight);
        let old_font = SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, colorref(color));
        let mut sz: SIZE = std::mem::zeroed();
        GetTextExtentPoint32W(hdc, w.as_ptr(), (w.len() - 1) as i32, &mut sz);
        TextOutW(hdc, x, y, w.as_ptr(), (w.len() - 1) as i32);
        SelectObject(hdc, old_font);
        sz.cx
    }
}

/// 测量单行文本宽高。
pub fn measure_text(hdc: *mut c_void, text: &str, size: i32, weight: i32) -> (i32, i32) {
    let w = wide(text);
    unsafe {
        let font = cached_font(size, weight);
        let old_font = SelectObject(hdc, font);
        let mut sz: SIZE = std::mem::zeroed();
        GetTextExtentPoint32W(hdc, w.as_ptr(), (w.len() - 1) as i32, &mut sz);
        SelectObject(hdc, old_font);
        (sz.cx, sz.cy)
    }
}

/// 在矩形内绘制单行文本，支持水平/垂直对齐（0 左 1 中 2 右 / 垂直 0 上 1 中 2 下）。
#[allow(clippy::too_many_arguments)]
pub fn text_in_rect(
    hdc: *mut c_void,
    r: Rect,
    text: &str,
    size: i32,
    color: u32,
    weight: i32,
    halign: i32,
    valign: i32,
    ellipsis: bool,
) {
    let w = wide(text);
    let (tw, th) = measure_text(hdc, text, size, weight);
    let x = match halign {
        1 => r.x + (r.w - tw) / 2,
        2 => r.right() - tw - 6,
        _ => r.x + 6,
    };
    let y = match valign {
        1 => r.y + (r.h - th) / 2,
        2 => r.bottom() - th - 4,
        _ => r.y + 3,
    };
    unsafe {
        let font = cached_font(size, weight);
        let old_font = SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, colorref(color));
        if ellipsis && tw > r.w {
            // 自行截断并追加省略号，避免多行。
            let mut cut = text.to_string();
            while cut.chars().count() > 1 {
                cut.pop();
                let probe = format!("{cut}…");
                let (pw, _) = measure_text(hdc, &probe, size, weight);
                if pw <= r.w {
                    let pw_wide = wide(&probe);
                    TextOutW(hdc, x, y, pw_wide.as_ptr(), (pw_wide.len() - 1) as i32);
                    SelectObject(hdc, old_font);
                    return;
                }
            }
        }
        TextOutW(hdc, x, y, w.as_ptr(), (w.len() - 1) as i32);
        SelectObject(hdc, old_font);
    }
}

/// 在矩形内自动换行绘制多行文本，返回占用高度。
pub fn text_block(
    hdc: *mut c_void,
    r: Rect,
    text: &str,
    size: i32,
    color: u32,
    weight: i32,
) -> i32 {
    let w = wide(text);
    let mut rc = r.to_rect();
    unsafe {
        let font = cached_font(size, weight);
        let old_font = SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, colorref(color));
        DrawTextW(
            hdc,
            w.as_ptr(),
            (w.len() - 1) as i32,
            &mut rc,
            0x4000 | 0x0010, // DT_EDITCONTROL? 使用 DT_WORDBREAK(0x10) | DT_NOPREFIX(0x800)
        );
        SelectObject(hdc, old_font);
        rc.bottom - r.y
    }
}

/// 把 32 位图像缩放绘制到目标 DC（最近邻，用于放大镜 / 预览 / 钉图）。
#[allow(clippy::too_many_arguments)]
pub fn stretch_dib(
    hdc: *mut c_void,
    x: i32,
    y: i32,
    dw: i32,
    dh: i32,
    buf: &ImageBuf,
    sx: i32,
    sy: i32,
    sw: i32,
    sh: i32,
) {
    stretch_dib_pixels(
        hdc,
        x,
        y,
        dw,
        dh,
        buf.px.as_ptr() as *const c_void,
        buf.w,
        buf.h,
        sx,
        sy,
        sw,
        sh,
    );
}

/// 从原始 32 位 BGRA 像素指针（例如离屏 DIB 像素）拉伸绘制到目标 DC。
#[allow(clippy::too_many_arguments)]
pub fn stretch_dib_pixels(
    hdc: *mut c_void,
    x: i32,
    y: i32,
    dw: i32,
    dh: i32,
    pixels: *const c_void,
    src_w: i32,
    src_h: i32,
    sx: i32,
    sy: i32,
    sw: i32,
    sh: i32,
) {
    if sw <= 0 || sh <= 0 || dw <= 0 || dh <= 0 || src_w <= 0 || src_h <= 0 {
        return;
    }
    let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: src_w,
        biHeight: -src_h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    unsafe {
        SetStretchBltMode(hdc, COLORONCOLOR as i32);
        StretchDIBits(
            hdc,
            x,
            y,
            dw,
            dh,
            sx,
            sy,
            sw,
            sh,
            pixels,
            &bmi,
            DIB_RGB_COLORS,
            windows_sys::Win32::Graphics::Gdi::SRCCOPY,
        );
    }
}

/// 将源 DIB 的指定矩形拷贝到目标 DC（仅屏幕可见区域，由 GDI 自动裁剪）。
pub fn blit_dib(hdc: *mut c_void, x: i32, y: i32, w: i32, h: i32, src: &Dib, sx: i32, sy: i32) {
    if w <= 0 || h <= 0 {
        return;
    }
    unsafe {
        BitBlt(
            hdc,
            x,
            y,
            w,
            h,
            src.hdc,
            sx,
            sy,
            windows_sys::Win32::Graphics::Gdi::SRCCOPY,
        );
    }
}

/// DIB 级别 BitBlt 区域拷贝（同尺寸 DIB 之间）。
pub fn blit_between(dst: &Dib, dx: i32, dy: i32, src: &Dib, sx: i32, sy: i32, w: i32, h: i32) {
    if w <= 0 || h <= 0 {
        return;
    }
    unsafe {
        BitBlt(
            dst.hdc,
            dx,
            dy,
            w,
            h,
            src.hdc,
            sx,
            sy,
            windows_sys::Win32::Graphics::Gdi::SRCCOPY,
        );
    }
}

// ───────────────────────────── 像素级混合 ─────────────────────────────

/// 在像素上叠加颜色（`alpha` 0..=1）。
#[inline]
pub fn blend_pixel(dst: &mut u32, color: u32, alpha: f32) {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let (dr, dg, db) = channels(*dst);
    let (sr, sg, sb) = channels(color);
    let r = (dr as f32 + (sr as f32 - dr as f32) * a)
        .round()
        .clamp(0.0, 255.0) as u32;
    let g = (dg as f32 + (sg as f32 - dg as f32) * a)
        .round()
        .clamp(0.0, 255.0) as u32;
    let b = (db as f32 + (sb as f32 - db as f32) * a)
        .round()
        .clamp(0.0, 255.0) as u32;
    *dst = 0xFF00_0000 | (r << 16) | (g << 8) | b;
}

/// 在图像区域上叠加纯色（用于阴影 / 半透明遮罩）。
pub fn blend_rect(buf: &mut [u32], w: i32, h: i32, r: Rect, color: u32, alpha: f32) {
    let x0 = r.x.max(0);
    let y0 = r.y.max(0);
    let x1 = r.right().min(w);
    let y1 = r.bottom().min(h);
    for y in y0..y1 {
        let row = (y as usize) * (w as usize);
        for x in x0..x1 {
            blend_pixel(&mut buf[row + x as usize], color, alpha);
        }
    }
}

// ───────────────────────────── 时间格式化 ─────────────────────────────

/// 本地时间戳（`yyyyMMdd_HHmmss`），用于文件名。
pub fn timestamp_name() -> String {
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe {
        GetLocalTime(&mut st);
    }
    format!(
        "{:04}{:02}{:02}_{:02}{:02}{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

/// 本地时间戳（`yyyy-MM-dd HH:mm:ss`），用于界面提示。
pub fn timestamp_readable() -> String {
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe {
        GetLocalTime(&mut st);
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

/// 当前毫秒时间（单调递增，供动画使用）。
pub fn now_ms() -> u64 {
    use std::sync::OnceLock;
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::SaveFormat;

    #[test]
    fn save_image_formats_write_valid_files() {
        let mut img = ImageBuf::new(32, 24);
        for y in 0..24 {
            for x in 0..32 {
                let r = (x * 7 % 256) as u32;
                let g = (y * 9 % 256) as u32;
                img.set(x, y, 0xFF00_0000 | (r << 16) | (g << 8) | 0x40);
            }
        }
        let dir = std::env::temp_dir().join(format!("wanx-shot-fmt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (fmt, q) in [
            (SaveFormat::Png, 80),
            (SaveFormat::Jpg, 80),
            (SaveFormat::Webp, 80),
        ] {
            let p = dir.join(format!("t.{}", fmt.ext()));
            img.save_image(&p, fmt, q).unwrap();
            let bytes = std::fs::read(&p).unwrap();
            assert!(bytes.len() > 32, "{:?} output too small", fmt);
            let decoded = image::open(&p).unwrap();
            assert_eq!(decoded.width(), 32);
            assert_eq!(decoded.height(), 24);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 噪声 + 渐变的测试图，确保有损/无损与质量差异明显。
    fn noise_image(w: i32, h: i32) -> ImageBuf {
        let mut img = ImageBuf::new(w, h);
        let mut seed: u32 = 0x1234_5678;
        for y in 0..h {
            for x in 0..w {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let n = (seed >> 24) & 0x3f;
                let r = ((x * 255 / w.max(1)) as u32 + n) & 0xff;
                let g = ((y * 255 / h.max(1)) as u32 + n) & 0xff;
                let b = (((x + y) * 255 / (w + h).max(1)) as u32 + n) & 0xff;
                img.set(x, y, 0xFF00_0000 | (r << 16) | (g << 8) | b);
            }
        }
        img
    }

    #[test]
    fn quality_controls_output_size_for_every_format() {
        let img = noise_image(96, 64);
        let dir = std::env::temp_dir().join(format!("wanx-shot-q-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let size_at = |fmt: SaveFormat, q: u32| {
            let p = dir.join(format!("{}_{}.{}", fmt.ext(), q, fmt.ext()));
            img.save_image(&p, fmt, q).unwrap();
            let bytes = std::fs::read(&p).unwrap();
            let decoded = image::open(&p).unwrap();
            assert_eq!((decoded.width(), decoded.height()), (96, 64));
            bytes.len()
        };
        for fmt in [SaveFormat::Jpg, SaveFormat::Webp] {
            let low = size_at(fmt, 20);
            let high = size_at(fmt, 90);
            assert!(low < high, "{:?}: q20={} q90={}", fmt, low, high);
        }
        // WebP 100 为无损，噪声图上应大于有损 90。
        assert!(size_at(SaveFormat::Webp, 100) > size_at(SaveFormat::Webp, 90));
        // PNG 低于 100 按质量量化调色板，体积随质量下降；100 为无损且像素完全还原。
        let mut png_sizes = Vec::new();
        for q in [10u32, 20, 30, 40, 50, 60, 70, 80, 90] {
            png_sizes.push((q, size_at(SaveFormat::Png, q)));
        }
        for pair in png_sizes.windows(2) {
            assert!(
                pair[0].1 < pair[1].1,
                "PNG q{}={} should be smaller than q{}={}",
                pair[0].0,
                pair[0].1,
                pair[1].0,
                pair[1].1
            );
        }
        let png_lossless = size_at(SaveFormat::Png, 100);
        assert!(png_sizes.last().unwrap().1 < png_lossless);
        let p = dir.join("lossless.png");
        img.save_image(&p, SaveFormat::Png, 100).unwrap();
        let decoded = image::open(&p).unwrap().to_rgb8();
        let expected = img.to_rgb();
        assert_eq!(decoded.as_raw(), &expected);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
