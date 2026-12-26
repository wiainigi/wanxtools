//! WASAPI 音频采集：系统回放（loopback）与麦克风，混合输出 48kHz 立体声 16 位 PCM。

use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
    IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX,
    eCapture, eConsole, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};

const TARGET_RATE: u32 = 48_000;

struct Source {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    raw: Arc<Mutex<Vec<f32>>>,
    channels: usize,
    rate: u32,
}

/// 一次录音会话：可同时采集系统回放与麦克风两路。
pub struct AudioRecorder {
    sources: Vec<Source>,
}

impl AudioRecorder {
    pub fn start(system: bool, mic: bool) -> Self {
        let mut sources = Vec::new();
        if system {
            sources.push(spawn_capture(true));
        }
        if mic {
            sources.push(spawn_capture(false));
        }
        Self { sources }
    }

    /// 停止采集并混音为 48kHz 立体声 16 位 PCM。
    pub fn stop(mut self) -> Vec<i16> {
        for s in &self.sources {
            s.stop.store(true, Ordering::Release);
        }
        for s in &mut self.sources {
            if let Some(h) = s.handle.take() {
                let _ = h.join();
            }
        }
        // 直接从各声源取走原始采样并累加到混音缓冲，避免整段克隆与中间 PCM 副本。
        let mut mixed: Vec<i16> = Vec::new();
        for s in &self.sources {
            let raw = s
                .raw
                .lock()
                .map(|mut g| std::mem::take(&mut *g))
                .unwrap_or_default();
            if raw.is_empty() {
                continue;
            }
            mix_resampled_into(&raw, s.channels, s.rate, &mut mixed);
        }
        mixed.shrink_to_fit();
        mixed
    }
}

fn spawn_capture(loopback: bool) -> Source {
    let stop = Arc::new(AtomicBool::new(false));
    let raw: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let raw_thread = raw.clone();
    let stop_thread = stop.clone();
    let meta = Arc::new(Mutex::new((2usize, 48_000u32)));
    let meta_thread = meta.clone();
    let handle = std::thread::Builder::new()
        .name(if loopback {
            "wanx-shot-audio-sys".into()
        } else {
            "wanx-shot-audio-mic".into()
        })
        .spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            if let Err(e) = capture_loop(loopback, stop_thread, raw_thread, meta_thread) {
                eprintln!(
                    "[WanxTools] 截图工具：{}采集失败：{e}",
                    if loopback {
                        "系统音频"
                    } else {
                        "麦克风"
                    }
                );
            }
        })
        .ok();
    let (channels, rate) = meta.lock().map(|g| *g).unwrap_or((2, 48_000));
    Source {
        stop,
        handle,
        raw,
        channels,
        rate,
    }
}

unsafe fn capture_loop(
    loopback: bool,
    stop: Arc<AtomicBool>,
    raw: Arc<Mutex<Vec<f32>>>,
    meta: Arc<Mutex<(usize, u32)>>,
) -> Result<(), String> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(|e| format!("创建设备枚举器失败：{e}"))?;
        let device = enumerator
            .GetDefaultAudioEndpoint(if loopback { eRender } else { eCapture }, eConsole)
            .map_err(|e| format!("获取默认音频设备失败：{e}"))?;
        let client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("激活音频客户端失败：{e}"))?;
        let fmt_ptr = client
            .GetMixFormat()
            .map_err(|e| format!("获取音频格式失败：{e}"))?;
        if fmt_ptr.is_null() {
            return Err("音频格式为空".into());
        }
        let fmt: WAVEFORMATEX = *fmt_ptr;
        let channels = fmt.nChannels.max(1) as usize;
        let rate = fmt.nSamplesPerSec.max(1);
        let bits = fmt.wBitsPerSample;
        let tag = fmt.wFormatTag;
        let is_float = tag == 3 || (tag == 0xFFFE && bits == 32);
        let _ = meta.lock().map(|mut g| *g = (channels, rate));
        let flags = if loopback {
            AUDCLNT_STREAMFLAGS_LOOPBACK
        } else {
            0
        };
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                10_000_000,
                0,
                fmt_ptr,
                None,
            )
            .map_err(|e| format!("初始化音频采集失败：{e}"))?;
        let capture: IAudioCaptureClient = client
            .GetService()
            .map_err(|e| format!("获取采集接口失败：{e}"))?;
        client
            .Start()
            .map_err(|e| format!("启动音频采集失败：{e}"))?;

        while !stop.load(Ordering::Acquire) {
            let mut packets = 0;
            loop {
                let next = capture.GetNextPacketSize().unwrap_or(0);
                if next == 0 {
                    break;
                }
                let mut data: *mut u8 = ptr::null_mut();
                let mut frames: u32 = 0;
                let mut pflags: u32 = 0;
                if capture
                    .GetBuffer(&mut data, &mut frames, &mut pflags, None, None)
                    .is_err()
                {
                    break;
                }
                if frames > 0 {
                    let silent = pflags as i32 & (AUDCLNT_BUFFERFLAGS_SILENT.0) != 0;
                    let count = frames as usize * channels;
                    if let Ok(mut g) = raw.lock() {
                        let start = g.len();
                        if silent || data.is_null() {
                            g.resize(start + count, 0.0);
                        } else {
                            match (is_float, bits) {
                                (true, 32) => {
                                    let s = std::slice::from_raw_parts(data as *const f32, count);
                                    g.extend_from_slice(s);
                                }
                                (false, 16) => {
                                    let s = std::slice::from_raw_parts(data as *const i16, count);
                                    g.extend(s.iter().map(|&v| v as f32 / 32768.0));
                                }
                                (false, 32) => {
                                    let s = std::slice::from_raw_parts(data as *const i32, count);
                                    g.extend(s.iter().map(|&v| v as f32 / 2147483648.0));
                                }
                                (false, 24) => {
                                    let bytes = std::slice::from_raw_parts(data, count * 3);
                                    g.reserve(count);
                                    for c in bytes.chunks_exact(3) {
                                        let v = ((c[0] as i32) << 8)
                                            | ((c[1] as i32) << 16)
                                            | ((c[2] as i32) << 24);
                                        g.push(v as f32 / 2147483648.0);
                                    }
                                }
                                _ => {
                                    g.resize(start + count, 0.0);
                                }
                            }
                        }
                    }
                    let _ = capture.ReleaseBuffer(frames);
                    packets += 1;
                    if packets > 64 {
                        break;
                    }
                } else {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let _ = client.Stop();
    }
    Ok(())
}

/// 任意采样率 / 声道数的 f32 交错采样 → 48kHz 立体声 i16。
#[cfg(test)]
fn resample_to_stereo_48k(raw: &[f32], channels: usize, rate: u32) -> Vec<i16> {
    let ch = channels.max(1);
    let frames = raw.len() / ch;
    if frames == 0 || rate == 0 {
        return Vec::new();
    }
    let out_frames = ((frames as u64 * TARGET_RATE as u64) / rate as u64) as usize;
    let mut out = Vec::with_capacity(out_frames * 2);
    let frame_at = |i: usize| -> (f32, f32) {
        let base = i * ch;
        if ch == 1 {
            let v = raw[base];
            (v, v)
        } else {
            (raw[base], raw[base + 1])
        }
    };
    for i in 0..out_frames {
        let pos = i as f64 * rate as f64 / TARGET_RATE as f64;
        let idx = pos.floor() as usize;
        let frac = (pos - idx as f64) as f32;
        let a = frame_at(idx.min(frames - 1));
        let b = frame_at((idx + 1).min(frames - 1));
        let l = a.0 + (b.0 - a.0) * frac;
        let r = a.1 + (b.1 - a.1) * frac;
        out.push((l.clamp(-1.0, 1.0) * 32767.0) as i16);
        out.push((r.clamp(-1.0, 1.0) * 32767.0) as i16);
    }
    out
}

/// 将任意采样率 / 声道数的 f32 采样重采样后直接累加进 48kHz 立体声 i16 混音缓冲，
/// 避免生成整段中间 PCM 再混合的额外内存与拷贝。
fn mix_resampled_into(raw: &[f32], channels: usize, rate: u32, mixed: &mut Vec<i16>) {
    let ch = channels.max(1);
    let frames = raw.len() / ch;
    if frames == 0 || rate == 0 {
        return;
    }
    let out_frames = ((frames as u64 * TARGET_RATE as u64) / rate as u64) as usize;
    let need = out_frames * 2;
    if mixed.len() < need {
        mixed.resize(need, 0);
    }
    let frame_at = |i: usize| -> (f32, f32) {
        let base = i * ch;
        if ch == 1 {
            let v = raw[base];
            (v, v)
        } else {
            (raw[base], raw[base + 1])
        }
    };
    let step = rate as f64 / TARGET_RATE as f64;
    for i in 0..out_frames {
        let pos = i as f64 * step;
        let idx = pos.floor() as usize;
        let frac = (pos - idx as f64) as f32;
        let a = frame_at(idx.min(frames - 1));
        let b = frame_at((idx + 1).min(frames - 1));
        let l = ((a.0 + (b.0 - a.0) * frac).clamp(-1.0, 1.0) * 32767.0) as i32;
        let r = ((a.1 + (b.1 - a.1) * frac).clamp(-1.0, 1.0) * 32767.0) as i32;
        let dl = mixed[i * 2] as i32 + l;
        let dr = mixed[i * 2 + 1] as i32 + r;
        mixed[i * 2] = dl.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        mixed[i * 2 + 1] = dr.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
    }
}

/// 将 48kHz 立体声 i16 采样编码为 WAV 文件字节。
#[cfg(test)]
pub fn encode_wav(samples: &[i16]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&2u16.to_le_bytes()); // 声道
    out.extend_from_slice(&TARGET_RATE.to_le_bytes());
    out.extend_from_slice(&(TARGET_RATE * 4).to_le_bytes()); // byte rate
    out.extend_from_slice(&4u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// 将 48kHz 立体声 i16 采样直接写入 WAV 文件（分块写出，避免整段 WAV 内存副本）。
pub fn write_wav(path: &std::path::Path, samples: &[i16]) -> Result<(), String> {
    use std::io::Write;
    let data_len = (samples.len() * 2) as u32;
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut header = [0u8; 44];
    header[0..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&(36 + data_len).to_le_bytes());
    header[8..12].copy_from_slice(b"WAVEfmt ");
    header[12..16].copy_from_slice(&16u32.to_le_bytes());
    header[16..18].copy_from_slice(&1u16.to_le_bytes());
    header[18..20].copy_from_slice(&2u16.to_le_bytes());
    header[20..24].copy_from_slice(&TARGET_RATE.to_le_bytes());
    header[24..28].copy_from_slice(&(TARGET_RATE * 4).to_le_bytes());
    header[28..30].copy_from_slice(&4u16.to_le_bytes());
    header[30..32].copy_from_slice(&16u16.to_le_bytes());
    header[32..36].copy_from_slice(b"data");
    header[36..40].copy_from_slice(&data_len.to_le_bytes());
    let mut writer = std::io::BufWriter::new(file);
    writer.write_all(&header).map_err(|e| e.to_string())?;
    // i16 小端字节序：按平台字节序批量写出，大端平台回退逐个转换。
    #[cfg(target_endian = "little")]
    {
        let bytes =
            unsafe { std::slice::from_raw_parts(samples.as_ptr() as *const u8, samples.len() * 2) };
        writer.write_all(bytes).map_err(|e| e.to_string())?;
    }
    #[cfg(not(target_endian = "little"))]
    {
        for s in samples {
            writer
                .write_all(&s.to_le_bytes())
                .map_err(|e| e.to_string())?;
        }
    }
    writer.flush().map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_mono_doubles_channels() {
        let raw = vec![0.0f32; 8000];
        let out = resample_to_stereo_48k(&raw, 1, 8000);
        assert_eq!(out.len(), 48_000 * 2);
    }

    #[test]
    fn wav_header_is_valid() {
        let wav = encode_wav(&[0i16; 480]);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes([wav[4], wav[5], wav[6], wav[7]]),
            36 + 960
        );
    }
}
