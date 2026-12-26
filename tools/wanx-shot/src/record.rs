//! GIF 与视频录制：GIF 使用 gif 编码器逐帧追加；视频帧经管道送入 ffmpeg 编码为 H.264 MP4，
//! 音频（系统回放 / 麦克风）由 WASAPI 采集后与视频合流。

use crate::audio::{AudioRecorder, encode_wav};
use crate::gdi::{capture_region_bgra, timestamp_name};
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

pub struct GifRecorder {
    encoder: gif::Encoder<Vec<u8>>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    fps: u32,
    quality: Quality,
    frames: u32,
}

impl GifRecorder {
    pub fn new(x: i32, y: i32, w: i32, h: i32, fps: u32, quality: Quality) -> Result<Self, String> {
        if w <= 0 || h <= 0 || w > 16000 || h > 16000 {
            return Err("录制区域尺寸无效".into());
        }
        let mut encoder = gif::Encoder::new(Vec::<u8>::new(), w as u16, h as u16, &[])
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
            quality,
            frames: 0,
        })
    }

    pub fn elapsed_ms(&self) -> u64 {
        (self.frames as u64) * 1000 / (self.fps.max(1) as u64)
    }

    /// 抓取一帧并写入 GIF 流。
    pub fn capture(&mut self) -> Result<(), String> {
        let bgra = capture_region_bgra(self.x, self.y, self.w, self.h)
            .ok_or_else(|| "抓取屏幕失败".to_string())?;
        let delay = ((100 + self.fps / 2) / self.fps.max(1)).clamp(2, 100) as u16;
        let frame = match self.quality {
            Quality::High => {
                let mut rgba = bgra_to_rgba(&bgra);
                let mut frame =
                    gif::Frame::from_rgba_speed(self.w as u16, self.h as u16, &mut rgba, 8);
                frame.delay = delay;
                frame.dispose = gif::DisposalMethod::Keep;
                frame
            }
            Quality::Medium => quantized_frame(&bgra, self.w, self.h, 6, delay),
            Quality::Low => quantized_frame(&bgra, self.w, self.h, 4, delay),
        };
        self.encoder
            .write_frame(&frame)
            .map_err(|e| format!("写入 GIF 帧失败：{e}"))?;
        self.frames += 1;
        Ok(())
    }

    pub fn finish(self) -> Result<Vec<u8>, String> {
        self.encoder
            .into_inner()
            .map_err(|e| format!("完成 GIF 编码失败：{e}"))
    }
}

fn bgra_to_rgba(bgra: &[u8]) -> Vec<u8> {
    let mut rgba = vec![0u8; bgra.len()];
    for (i, px) in bgra.chunks_exact(4).enumerate() {
        let o = i * 4;
        rgba[o] = px[2];
        rgba[o + 1] = px[1];
        rgba[o + 2] = px[0];
        rgba[o + 3] = 255;
    }
    rgba
}

/// 固定色阶调色板量化（4/6 级每通道），速度远快于 NeuQuant，适合实时录制。
fn quantized_frame(bgra: &[u8], w: i32, h: i32, levels: u32, delay: u16) -> gif::Frame<'static> {
    let n = levels.max(2);
    let count = (n * n * n) as usize;
    let mut palette = vec![0u8; 768];
    let mut idx = 0usize;
    for r in 0..n {
        for g in 0..n {
            for b in 0..n {
                if idx >= 256 {
                    break;
                }
                palette[idx * 3] = ((r * 255) / (n - 1)) as u8;
                palette[idx * 3 + 1] = ((g * 255) / (n - 1)) as u8;
                palette[idx * 3 + 2] = ((b * 255) / (n - 1)) as u8;
                idx += 1;
            }
        }
    }
    let _ = count;
    let total = (w as usize) * (h as usize);
    let mut buffer = vec![0u8; total];
    for (i, px) in bgra.chunks_exact(4).enumerate() {
        let ri = ((px[2] as u32 * (n - 1) + 127) / 255).min(n - 1);
        let gi = ((px[1] as u32 * (n - 1) + 127) / 255).min(n - 1);
        let bi = ((px[0] as u32 * (n - 1) + 127) / 255).min(n - 1);
        buffer[i] = (ri * n * n + gi * n + bi) as u8;
    }
    gif::Frame {
        delay,
        dispose: gif::DisposalMethod::Keep,
        transparent: None,
        needs_user_input: false,
        top: 0,
        left: 0,
        width: w as u16,
        height: h as u16,
        interlaced: false,
        palette: Some(palette),
        buffer: Cow::Owned(buffer),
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
        let wav = encode_wav(&pcm);
        std::fs::write(&self.temp_wav, &wav).map_err(|e| format!("写入临时音频失败：{e}"))?;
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
        if let Some(buf) = capture_region_bgra(x, y, w, h) {
            if let Err(e) = stdin.write_all(&buf) {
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

    #[test]
    fn quantized_frame_builds_palette_and_indices() {
        let bgra = vec![255u8, 0, 0, 255, 0, 255, 0, 255];
        let frame = quantized_frame(&bgra, 2, 1, 4, 10);
        assert_eq!(frame.buffer.len(), 2);
        assert_eq!(frame.palette.as_ref().unwrap().len(), 768);
        assert!(frame.buffer[0] != frame.buffer[1]);
    }
}
