//! GIF 与视频录制：GIF 使用 gif 编码器逐帧追加；视频帧经管道送入 ffmpeg 编码为 H.264 MP4，
//! 音频（系统回放 / 麦克风）由 WASAPI 采集后与视频合流。

use crate::audio::{AudioRecorder, write_wav};
use crate::gdi::{Dib, capture_region_bgra_reuse, timestamp_name};
use crate::settings::Quality;
use std::borrow::Cow;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

// ───────────────────────────── GIF ─────────────────────────────

/// GIF 透明索引：局部帧中未变化的像素使用该索引（配合 DisposalMethod::Keep 只覆盖变化区域）。
const GIF_TRANSPARENT: u8 = 255;

/// 高画质 GIF 的 NeuQuant 采样速度（1–30，越小越慢、质量越高）。
const GIF_HIGH_SPEED: i32 = 8;

/// 固定色阶调色板（`levels^3` 色），索引 255 保留给透明色。
fn static_palette(levels: u32) -> Vec<u8> {
    let n = levels.max(2);
    let mut palette = vec![0u8; 768];
    let mut idx = 0usize;
    for r in 0..n {
        for g in 0..n {
            for b in 0..n {
                if idx >= GIF_TRANSPARENT as usize {
                    break;
                }
                palette[idx * 3] = ((r * 255) / (n - 1)) as u8;
                palette[idx * 3 + 1] = ((g * 255) / (n - 1)) as u8;
                palette[idx * 3 + 2] = ((b * 255) / (n - 1)) as u8;
                idx += 1;
            }
        }
    }
    palette
}

pub struct GifRecorder {
    encoder: gif::Encoder<Vec<u8>>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    fps: u32,
    /// 固定色阶量化等级（Low=4、Medium=6）；High 为 None（使用 NeuQuant 局部调色板）。
    levels: Option<u32>,
    frames: u32,
    /// 上一帧原始 BGRA 画面，同时对应挂起待写入帧。
    prev: Option<Vec<u8>>,
    /// 延迟写入的当前帧：后续帧与它完全相同时只累加延迟，避免写入重复静态帧。
    pending: Option<gif::Frame<'static>>,
    /// 复用抓屏 DIB（整段录制只创建一次，避免逐帧重建位图）。
    grab: Option<Dib>,
    /// 复用抓帧缓冲（与 `prev` 互换复用，避免逐帧分配整帧内存）。
    scratch: Option<Vec<u8>>,
}

impl GifRecorder {
    pub fn new(x: i32, y: i32, w: i32, h: i32, fps: u32, quality: Quality) -> Result<Self, String> {
        if w <= 0 || h <= 0 || w > 16000 || h > 16000 {
            return Err("录制区域尺寸无效".into());
        }
        // Low/Medium 的调色板固定，直接作为全局调色板写入文件头，帧内不再重复写调色板。
        let (levels, global_palette) = match quality {
            Quality::High => (None, Vec::new()),
            Quality::Medium => (Some(6), static_palette(6)),
            Quality::Low => (Some(4), static_palette(4)),
        };
        let mut encoder = gif::Encoder::new(Vec::<u8>::new(), w as u16, h as u16, &global_palette)
            .map_err(|e| format!("初始化 GIF 编码器失败：{e}"))?;
        encoder
            .set_repeat(gif::Repeat::Infinite)
            .map_err(|e| format!("写入 GIF 循环标记失败：{e}"))?;
        Ok(Self {
            encoder,
            x,
            y,
            w,
            h,
            fps: fps.clamp(5, 30),
            levels,
            frames: 0,
            prev: None,
            pending: None,
            grab: None,
            scratch: None,
        })
    }

    pub fn elapsed_ms(&self) -> u64 {
        (self.frames as u64) * 1000 / (self.fps.max(1) as u64)
    }

    /// 抓取一帧：仅编码与上一帧不同的区域（透明像素复用上一帧），完全静止时合并延迟。
    pub fn capture(&mut self) -> Result<(), String> {
        let mut bgra = self.scratch.take().unwrap_or_default();
        if !capture_region_bgra_reuse(&mut self.grab, self.x, self.y, self.w, self.h, &mut bgra) {
            return Err("抓取屏幕失败".to_string());
        }
        let delay = ((100 + self.fps / 2) / self.fps.max(1)).clamp(2, 100) as u16;
        self.push_frame(bgra, delay)
    }

    /// 追加一帧原始 BGRA 画面（抽离抓屏便于单测合并与差分编码）。
    fn push_frame(&mut self, bgra: Vec<u8>, delay: u16) -> Result<(), String> {
        self.frames += 1;
        if let (Some(pending), Some(prev)) = (self.pending.as_mut(), self.prev.as_deref()) {
            if prev == bgra.as_slice() {
                pending.delay = pending.delay.saturating_add(delay);
                self.scratch = Some(bgra);
                return Ok(());
            }
        }
        if let Some(frame) = self.pending.take() {
            self.encoder
                .write_frame(&frame)
                .map_err(|e| format!("写入 GIF 帧失败：{e}"))?;
        }
        let frame = build_gif_frame(
            &bgra,
            self.prev.as_deref(),
            self.w,
            self.h,
            self.levels,
            delay,
        );
        // 上一帧缓冲回收为下次抓帧的复用缓冲。
        self.scratch = self.prev.replace(bgra);
        self.pending = Some(frame);
        Ok(())
    }

    /// 估算录制缓冲占用字节（编码输出缓冲、前后帧缓冲与抓屏 DIB）。
    pub(crate) fn memory_estimate_bytes(&self) -> usize {
        let frame = (self.w.max(0) as usize)
            .saturating_mul(self.h.max(0) as usize)
            .saturating_mul(4);
        let mut bytes = self.encoder.get_ref().capacity();
        bytes += self.prev.as_ref().map_or(0, |v| v.capacity());
        bytes += self.scratch.as_ref().map_or(0, |v| v.capacity());
        bytes += self.grab.as_ref().map_or(0, |d| {
            (d.w.max(0) as usize)
                .saturating_mul(d.h.max(0) as usize)
                .saturating_mul(4)
        });
        if self.pending.is_some() {
            bytes += frame;
        }
        bytes
    }

    pub fn finish(mut self) -> Result<Vec<u8>, String> {
        if let Some(frame) = self.pending.take() {
            self.encoder
                .write_frame(&frame)
                .map_err(|e| format!("写入 GIF 帧失败：{e}"))?;
        }
        self.encoder
            .into_inner()
            .map_err(|e| format!("完成 GIF 编码失败：{e}"))
    }
}

/// 计算当前帧相对上一帧的变化包围盒（x, y, w, h）；首帧覆盖全画面。
fn diff_bounds(bgra: &[u8], prev: Option<&[u8]>, wu: usize, hu: usize) -> (i32, i32, i32, i32) {
    let Some(p) = prev else {
        return (0, 0, wu as i32, hu as i32);
    };
    let row_bytes = wu * 4;
    let mut min_x = wu;
    let mut min_y = hu;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    let mut any = false;
    for y in 0..hu {
        let row = y * row_bytes;
        if p[row..row + row_bytes] == bgra[row..row + row_bytes] {
            continue;
        }
        for x in 0..wu {
            let i = row + x * 4;
            if p[i..i + 4] != bgra[i..i + 4] {
                any = true;
                if x < min_x {
                    min_x = x;
                }
                if x > max_x {
                    max_x = x;
                }
                if y < min_y {
                    min_y = y;
                }
                if y > max_y {
                    max_y = y;
                }
            }
        }
    }
    if !any {
        (0, 0, 0, 0)
    } else {
        (
            min_x as i32,
            min_y as i32,
            (max_x - min_x + 1) as i32,
            (max_y - min_y + 1) as i32,
        )
    }
}

/// 构建一帧 GIF：只保留变化包围盒，未变化像素写入透明索引；High 画质使用 NeuQuant 255 色。
fn build_gif_frame(
    bgra: &[u8],
    prev: Option<&[u8]>,
    w: i32,
    h: i32,
    levels: Option<u32>,
    delay: u16,
) -> gif::Frame<'static> {
    let wu = w.max(1) as usize;
    let hu = h.max(1) as usize;
    let (bx, by, bw, bh) = diff_bounds(bgra, prev, wu, hu);
    let rw = bw.max(0) as usize;
    let rh = bh.max(0) as usize;
    let mut indices = vec![GIF_TRANSPARENT; rw * rh];
    let row_bytes = wu * 4;
    let mut palette: Option<Vec<u8>> = None;

    match levels {
        Some(n) => {
            let n1 = n - 1;
            for yy in 0..rh {
                let sy = by as usize + yy;
                let row = sy * row_bytes;
                for xx in 0..rw {
                    let sx = bx as usize + xx;
                    let i = row + sx * 4;
                    if let Some(p) = prev {
                        if p[i..i + 4] == bgra[i..i + 4] {
                            continue;
                        }
                    }
                    let r = bgra[i + 2] as u32;
                    let g = bgra[i + 1] as u32;
                    let b = bgra[i] as u32;
                    let ri = ((r * n1 + 127) / 255).min(n1);
                    let gi = ((g * n1 + 127) / 255).min(n1);
                    let bi = ((b * n1 + 127) / 255).min(n1);
                    indices[yy * rw + xx] = (ri * n * n + gi * n + bi) as u8;
                }
            }
        }
        None => {
            // 最坏情况为整块变化区域全部写入样本，预留容量避免反复扩容拷贝。
            let mut samples: Vec<u8> = Vec::with_capacity(rw.saturating_mul(rh).saturating_mul(4));
            for yy in 0..rh {
                let sy = by as usize + yy;
                let row = sy * row_bytes;
                for xx in 0..rw {
                    let i = row + (bx as usize + xx) * 4;
                    if let Some(p) = prev {
                        if p[i..i + 4] == bgra[i..i + 4] {
                            continue;
                        }
                    }
                    samples.push(bgra[i + 2]);
                    samples.push(bgra[i + 1]);
                    samples.push(bgra[i]);
                    samples.push(255);
                }
            }
            let mut pal = vec![0u8; 768];
            if !samples.is_empty() {
                let nq = color_quant::NeuQuant::new(GIF_HIGH_SPEED, 255, &samples);
                let mapped = nq.color_map_rgb();
                pal[..mapped.len().min(768)].copy_from_slice(&mapped[..mapped.len().min(768)]);
                for yy in 0..rh {
                    let sy = by as usize + yy;
                    let row = sy * row_bytes;
                    for xx in 0..rw {
                        let i = row + (bx as usize + xx) * 4;
                        if let Some(p) = prev {
                            if p[i..i + 4] == bgra[i..i + 4] {
                                continue;
                            }
                        }
                        let px = [bgra[i + 2], bgra[i + 1], bgra[i], 255u8];
                        indices[yy * rw + xx] = (nq.index_of(&px) as u8).min(254);
                    }
                }
            }
            palette = Some(pal);
        }
    }

    let first = prev.is_none();
    gif::Frame {
        delay,
        dispose: gif::DisposalMethod::Keep,
        transparent: if first { None } else { Some(GIF_TRANSPARENT) },
        needs_user_input: false,
        top: by as u16,
        left: bx as u16,
        width: bw as u16,
        height: bh as u16,
        interlaced: false,
        palette,
        buffer: Cow::Owned(indices),
    }
}

// ───────────────────────────── 视频 ─────────────────────────────

pub struct VideoRecorder {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    error: Arc<Mutex<Option<String>>>,
    audio: Option<AudioRecorder>,
    temp_video: PathBuf,
    temp_wav: PathBuf,
    output: PathBuf,
}

fn no_window(cmd: &mut Command) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
}

impl VideoRecorder {
    /// 启动视频录制（后台线程抓帧并送入 ffmpeg）。
    pub fn start(
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        fps: u32,
        quality: Quality,
        system_audio: bool,
        mic: bool,
        temp_dir: &Path,
    ) -> Result<Self, String> {
        if w <= 0 || h <= 0 {
            return Err("录制区域尺寸无效".into());
        }
        std::fs::create_dir_all(temp_dir).map_err(|e| format!("创建临时目录失败：{e}"))?;
        let ts = timestamp_name();
        let temp_video = temp_dir.join(format!("rec_{ts}_v.mp4"));
        let temp_wav = temp_dir.join(format!("rec_{ts}_a.wav"));
        let output = temp_dir.join(format!("rec_{ts}_out.mp4"));
        let fps = fps.clamp(5, 60);
        let stop = Arc::new(AtomicBool::new(false));
        let error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let stop_thread = stop.clone();
        let error_thread = error.clone();
        let tv = temp_video.clone();
        let join = std::thread::Builder::new()
            .name("wanx-shot-video".into())
            .spawn(move || {
                if let Err(e) = video_worker(x, y, w, h, fps, quality, &tv, stop_thread) {
                    if let Ok(mut g) = error_thread.lock() {
                        *g = Some(e);
                    }
                }
            })
            .map_err(|e| format!("启动录制线程失败：{e}"))?;
        let audio = if system_audio || mic {
            Some(AudioRecorder::start(system_audio, mic))
        } else {
            None
        };
        Ok(Self {
            stop,
            join: Some(join),
            error,
            audio,
            temp_video,
            temp_wav,
            output,
        })
    }

    /// 取消录制：停止抓帧线程、丢弃音频与全部临时文件，不产出最终文件。
    pub fn cancel(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        if let Some(audio) = self.audio.take() {
            let _ = audio.stop();
        }
        let _ = std::fs::remove_file(&self.temp_video);
        let _ = std::fs::remove_file(&self.temp_wav);
        let _ = std::fs::remove_file(&self.output);
    }

    /// 停止录制并完成封装（含可选音频混流），返回最终文件路径。
    pub fn stop(mut self) -> Result<PathBuf, String> {
        self.stop.store(true, Ordering::Release);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        if let Some(err) = self.error.lock().ok().and_then(|g| g.clone()) {
            let _ = std::fs::remove_file(&self.temp_video);
            return Err(err);
        }
        if !self.temp_video.is_file() {
            return Err("视频编码未生成输出文件（请确认系统已安装可用的 ffmpeg）".into());
        }
        let pcm = self.audio.take().map(|a| a.stop()).unwrap_or_default();
        if pcm.is_empty() {
            std::fs::rename(&self.temp_video, &self.output)
                .map_err(|e| format!("保存视频失败：{e}"))?;
            return Ok(self.output);
        }
        write_wav(&self.temp_wav, &pcm).map_err(|e| format!("写入临时音频失败：{e}"))?;
        let mut cmd = Command::new("ffmpeg");
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-i",
            &self.temp_video.to_string_lossy(),
            "-i",
            &self.temp_wav.to_string_lossy(),
            "-c:v",
            "copy",
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            "-shortest",
            &self.output.to_string_lossy(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
        no_window(&mut cmd);
        let result = cmd.output();
        let _ = std::fs::remove_file(&self.temp_wav);
        let _ = std::fs::remove_file(&self.temp_video);
        match result {
            Ok(out) if out.status.success() && self.output.is_file() => Ok(self.output),
            Ok(out) => Err(format!(
                "音频混流失败：{}",
                String::from_utf8_lossy(&out.stderr).trim()
            )),
            Err(e) => Err(format!("调用 ffmpeg 混流失败：{e}")),
        }
    }
}

fn video_worker(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    fps: u32,
    quality: Quality,
    temp_video: &Path,
    stop: Arc<AtomicBool>,
) -> Result<(), String> {
    let crf = match quality {
        Quality::Low => "30",
        Quality::Medium => "24",
        Quality::High => "18",
    };
    let size = format!("{w}x{h}");
    let rate = fps.to_string();
    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "bgra",
        "-s",
        &size,
        "-r",
        &rate,
        "-i",
        "-",
        "-an",
        "-c:v",
        "libx264",
        "-preset",
        "veryfast",
        "-crf",
        crf,
        "-pix_fmt",
        "yuv420p",
        "-vf",
        "pad=ceil(iw/2)*2:ceil(ih/2)*2",
        "-movflags",
        "+faststart",
        &temp_video.to_string_lossy(),
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    no_window(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("无法启动 ffmpeg（视频录制需要 ffmpeg）：{e}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "无法打开 ffmpeg 输入管道".to_string())?;
    let start = Instant::now();
    let mut idx: u64 = 0u64;
    let mut write_err: Option<String> = None;
    let interval_ns = 1_000_000_000u64 / fps.max(1) as u64;
    let mut grab: Option<Dib> = None;
    let mut frame_buf: Vec<u8> = Vec::new();
    while !stop.load(Ordering::Acquire) {
        // 下一帧的目标时间。
        let next_due = start + Duration::from_nanos(idx * interval_ns);
        let now = Instant::now();
        if next_due > now {
            std::thread::sleep(next_due - now);
        }
        if stop.load(Ordering::Acquire) {
            break;
        }
        if capture_region_bgra_reuse(&mut grab, x, y, w, h, &mut frame_buf) {
            if let Err(e) = stdin.write_all(&frame_buf) {
                write_err = Some(format!("写入视频帧失败：{e}"));
                break;
            }
        }
        idx += 1;
        // 落后过多时丢弃积压，避免无限追赶。
        let behind = idx * interval_ns;
        if start.elapsed().as_nanos() as u64 > behind + interval_ns * 4 {
            idx = (start.elapsed().as_nanos() as u64 / interval_ns).max(idx);
        }
    }
    drop(stdin);
    let out = child
        .wait_with_output()
        .map_err(|e| format!("等待 ffmpeg 结束失败：{e}"))?;
    if !out.status.success() {
        return Err(format!(
            "视频编码失败：{}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    if let Some(e) = write_err {
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_frame(w: usize, h: usize, b: u8, g: u8, r: u8) -> Vec<u8> {
        let mut v = Vec::with_capacity(w * h * 4);
        for _ in 0..w * h {
            v.extend_from_slice(&[b, g, r, 255]);
        }
        v
    }

    #[test]
    fn static_palette_has_reserved_transparent_slot() {
        let pal = static_palette(4);
        assert_eq!(pal.len(), 768);
        assert_eq!(&pal[255 * 3..], &[0, 0, 0]);
        assert_ne!(&pal[0..3], &pal[3..6]);
        let pal6 = static_palette(6);
        assert_eq!(pal6.len(), 768);
        // 6 级每通道共 216 色，不会占用透明索引 255
        assert_eq!(&pal6[255 * 3..], &[0, 0, 0]);
    }

    #[test]
    fn diff_frame_crops_to_changed_region_with_transparency() {
        let (w, h) = (8usize, 6usize);
        let base = solid_frame(w, h, 10, 20, 30);
        let mut next = base.clone();
        // 改变 (3,2) 与 (5,4) 两点
        next[(2 * w + 3) * 4..(2 * w + 3) * 4 + 3].copy_from_slice(&[200, 100, 50]);
        next[(4 * w + 5) * 4..(4 * w + 5) * 4 + 3].copy_from_slice(&[200, 100, 50]);

        let first = build_gif_frame(&base, None, w as i32, h as i32, Some(6), 10);
        assert_eq!(
            (first.left, first.top, first.width, first.height),
            (0, 0, 8, 6)
        );
        assert!(first.transparent.is_none());
        assert!(first.buffer.iter().all(|&i| i < 216));

        let diff = build_gif_frame(&next, Some(&base), w as i32, h as i32, Some(6), 10);
        // 包围盒覆盖 (3,2)..(5,4)
        assert_eq!((diff.left, diff.top, diff.width, diff.height), (3, 2, 3, 3));
        assert_eq!(diff.transparent, Some(GIF_TRANSPARENT));
        assert_eq!(diff.buffer.len(), 9);
        // 包围盒内变化像素为调色板索引，未变化像素为透明
        assert_ne!(diff.buffer[0], GIF_TRANSPARENT); // 左上角 (3,2) 变化
        assert_ne!(diff.buffer[8], GIF_TRANSPARENT); // 右下角 (5,4) 变化
        assert_eq!(diff.buffer[4], GIF_TRANSPARENT); // 中心 (4,3) 未变化
    }

    #[test]
    fn identical_frames_merge_delay() {
        let mut rec = GifRecorder::new(0, 0, 4, 4, 10, Quality::Medium).unwrap();
        let base = solid_frame(4, 4, 30, 40, 50);
        for _ in 0..3 {
            rec.push_frame(base.clone(), 10).unwrap();
        }
        let mut changed = base.clone();
        changed[0..3].copy_from_slice(&[200, 10, 20]);
        rec.push_frame(changed, 10).unwrap();
        let bytes = rec.finish().unwrap();
        let mut opts = gif::DecodeOptions::new();
        opts.set_color_output(gif::ColorOutput::Indexed);
        let mut reader = opts.read_info(std::io::Cursor::new(bytes)).unwrap();
        let (d1, t1, w1, h1) = {
            let f = reader.read_next_frame().unwrap().unwrap();
            (f.delay, f.transparent, f.width, f.height)
        };
        assert_eq!(d1, 30); // 前 3 帧完全相同，合并为 300ms
        assert!(t1.is_none());
        assert_eq!((w1, h1), (4, 4));
        let (d2, t2, w2, h2, first_idx) = {
            let f = reader.read_next_frame().unwrap().unwrap();
            (f.delay, f.transparent, f.width, f.height, f.buffer[0])
        };
        assert_eq!(d2, 10);
        assert_eq!(t2, Some(GIF_TRANSPARENT));
        assert_eq!((w2, h2), (1, 1)); // 只编码变化的 (0,0) 像素
        assert_ne!(first_idx, GIF_TRANSPARENT);
        assert!(reader.read_next_frame().unwrap().is_none());
    }

    #[test]
    fn high_quality_diff_frame_uses_local_palette() {
        let (w, h) = (16usize, 12usize);
        let base = solid_frame(w, h, 40, 80, 120);
        let mut next = base.clone();
        next[(5 * w + 7) * 4..(5 * w + 7) * 4 + 3].copy_from_slice(&[220, 30, 60]);
        let diff = build_gif_frame(&next, Some(&base), w as i32, h as i32, None, 10);
        assert_eq!((diff.left, diff.top, diff.width, diff.height), (7, 5, 1, 1));
        assert_eq!(diff.transparent, Some(GIF_TRANSPARENT));
        let pal = diff.palette.as_ref().unwrap();
        assert_eq!(pal.len(), 768);
        assert_ne!(diff.buffer[0], GIF_TRANSPARENT);
        assert!(diff.buffer[0] < 255);
    }
}
