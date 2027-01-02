//! 朗读后端：
//! - 英文：Chotu-TTS v0.3 神经语音（权重内嵌、离线、异步、不阻塞 UI）；
//! - 中文：lvdou-tts（89 KB 内嵌权重，G2P 字典转拼音后合成，离线、异步）；
//! - 兜底：Chotu-TTS / lvdou 初始化或合成失败时自动回退到 Windows SAPI5 语音。
//!
//! 实现要点：
//! 1. 三套后端各自在常驻工作线程中运行：SAPI 语音对象在独立 STA 线程中创建并长期持有，
//!    Chotu-TTS 与 lvdou-tts 引擎在各自朗读线程中按需加载并常驻；
//! 2. 英文 / 中文朗读线程生成 24 kHz 16 位单声道 WAV，通过
//!    `PlaySoundW(SND_MEMORY | SND_ASYNC)` 播放，输出跟随系统默认播放设备；
//!    新朗读 / 停止时立即打断上一段；
//! 3. 中文文本先由内嵌 ZG2W 字典模型转成带声调拼音（含数字读法、一/不变调、
//!    上声连读），再交给 lvdou 合成；标点转为停顿 / 问叹语气；
//! 4. 提交朗读只投递消息，立即返回，不阻塞界面。

#[cfg(target_os = "windows")]
use std::sync::OnceLock;
#[cfg(target_os = "windows")]
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
#[cfg(target_os = "windows")]
use std::time::Duration;
#[cfg(target_os = "windows")]
use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender};
#[cfg(target_os = "windows")]
use windows::Win32::Media::Speech::{ISpObjectToken, ISpVoice, SpObjectToken, SpVoice};
#[cfg(target_os = "windows")]
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
#[cfg(target_os = "windows")]
use windows::core::{PCWSTR, PWSTR};
#[cfg(target_os = "windows")]
use windows_sys::Win32::Media::Audio::{
    PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT, SND_PURGE,
};
#[cfg(target_os = "windows")]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
};

/// SVSFAsync(1) | SVSFPurgeBeforeSpeak(2)：异步朗读并打断上一句。
#[cfg(target_os = "windows")]
const SPEAK_FLAGS: u32 = 1 | 2;
#[cfg(target_os = "windows")]
const PURGE_FLAGS: u32 = 2;

#[cfg(target_os = "windows")]
enum VoiceCmd {
    Speak(String),
    Stop,
}

#[cfg(target_os = "windows")]
enum ChotuCmd {
    Speak(String),
    Stop,
}

#[cfg(target_os = "windows")]
enum LvdouCmd {
    Speak(String),
    Stop,
}

/// SAPI 音频输出类别注册表路径。
#[cfg(target_os = "windows")]
const SPCAT_AUDIOOUT: &str = "HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Speech\\AudioOutput";

/// 由系统默认播放设备 ID（`{0.0.0.00000000}.{...}`）拼出 SAPI 音频输出对象 Token 的注册表路径。
#[cfg(target_os = "windows")]
fn audio_output_token_id(device_id: &str) -> String {
    format!("{SPCAT_AUDIOOUT}\\TokenEnums\\MMAudioOut\\{device_id}")
}

/// 读取系统当前默认播放设备（eRender / eConsole）对应的 SAPI 音频输出 Token 路径。
#[cfg(target_os = "windows")]
fn default_render_token_id() -> Option<String> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let id = device.GetId().ok()?;
        let device_id = pwstr_to_string_and_free(id);
        device_id.map(|d| audio_output_token_id(&d))
    }
}

/// 读取语音对象当前输出 Token 的注册表路径。
#[cfg(target_os = "windows")]
fn current_output_token_id(voice: &ISpVoice) -> Option<String> {
    unsafe {
        let token = voice.GetOutputObjectToken().ok()?;
        let id = token.GetId().ok()?;
        pwstr_to_string_and_free(id)
    }
}

/// 将 COM 分配的宽字符串转为 `String` 并释放其内存。
#[cfg(target_os = "windows")]
fn pwstr_to_string_and_free(p: PWSTR) -> Option<String> {
    let s = unsafe { p.to_string().ok() };
    unsafe { CoTaskMemFree(Some(p.0 as *const std::ffi::c_void)) };
    s
}

/// 将语音输出对齐到系统默认播放设备。
///
/// SAPI 的 `SpVoice` 默认使用「语音属性 → 音频输出」中单独配置的设备，可能与 Windows
/// 当前默认播放设备不一致（例如默认播放是耳机、SAPI 输出是扬声器），导致朗读实际发声到
/// 用户听不到的设备上。每次朗读前调用本函数：设备不一致时切换到系统默认播放设备，
/// 用户切换默认设备后也会自动跟随；解析失败时保留 SAPI 原配置。
#[cfg(target_os = "windows")]
fn sync_output_to_default(voice: &ISpVoice) -> Result<(), String> {
    let desired = default_render_token_id().ok_or_else(|| "未找到系统默认播放设备".to_string())?;
    if current_output_token_id(voice).as_deref() == Some(desired.as_str()) {
        return Ok(());
    }
    let category: Vec<u16> = SPCAT_AUDIOOUT
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let token_id: Vec<u16> = desired.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let token: ISpObjectToken = CoCreateInstance(&SpObjectToken, None, CLSCTX_ALL)
            .map_err(|e| format!("创建语音输出 Token 失败：{e}"))?;
        token
            .SetId(PCWSTR(category.as_ptr()), PCWSTR(token_id.as_ptr()), false)
            .map_err(|e| format!("设置语音输出 Token 失败：{e}"))?;
        voice
            .SetOutput(&token, true)
            .map_err(|e| format!("切换语音输出设备失败：{e}"))?;
    }
    Ok(())
}

/// 常驻朗读工作线程：初始化 STA COM 并持有唯一的 `ISpVoice` 实例。
#[cfg(target_os = "windows")]
fn voice_worker(rx: Receiver<VoiceCmd>) {
    let init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if init.is_err() {
        eprintln!("[WanxTools] 语音组件初始化失败：{init:?}");
        return;
    }
    let voice: ISpVoice = match unsafe { CoCreateInstance(&SpVoice, None, CLSCTX_ALL) } {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[WanxTools] 系统语音引擎创建失败：{e}");
            unsafe { CoUninitialize() };
            return;
        }
    };
    // 启动时先把语音输出对齐到系统默认播放设备（失败时保留 SAPI 原配置）。
    if let Err(e) = sync_output_to_default(&voice) {
        eprintln!("[WanxTools] 语音输出设备对齐失败：{e}");
    }
    loop {
        match rx.recv_timeout(Duration::from_millis(30)) {
            Ok(VoiceCmd::Speak(text)) => {
                // 每次朗读前重新对齐系统默认播放设备，跟随用户切换默认输出设备。
                if let Err(e) = sync_output_to_default(&voice) {
                    eprintln!("[WanxTools] 语音输出设备对齐失败：{e}");
                }
                let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
                if let Err(e) = unsafe { voice.Speak(PCWSTR(wide.as_ptr()), SPEAK_FLAGS, None) } {
                    eprintln!("[WanxTools] 朗读失败：{e}");
                }
            }
            Ok(VoiceCmd::Stop) => {
                // 传空指针并置 SVSFPurgeBeforeSpeak 可立即停止当前朗读。
                let _ = unsafe { voice.Speak(PCWSTR(std::ptr::null()), PURGE_FLAGS, None) };
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        // 持续泵线程消息，保证 STA 下 COM 事件与异步朗读正常工作。
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    drop(voice);
    unsafe { CoUninitialize() };
}

/// 获取（首次调用时启动）SAPI 朗读线程的命令通道；不等待语音引擎初始化，避免阻塞界面。
#[cfg(target_os = "windows")]
fn voice_sender() -> Result<&'static Sender<VoiceCmd>, String> {
    static TX: OnceLock<Result<Sender<VoiceCmd>, String>> = OnceLock::new();
    match TX.get_or_init(|| {
        let (tx, rx) = channel();
        std::thread::Builder::new()
            .name("wanx-tts".into())
            .spawn(move || voice_worker(rx))
            .map(|_| tx)
            .map_err(|e| format!("无法启动朗读线程：{e}"))
    }) {
        Ok(tx) => Ok(tx),
        Err(e) => Err(e.clone()),
    }
}

/// 停止 Chotu-TTS 播放并释放当前 WAV 缓冲（调用发生在同一个播放线程内）。
#[cfg(target_os = "windows")]
fn stop_playback(current: &mut Option<Vec<u16>>) {
    let old = current.take();
    unsafe {
        PlaySoundW(std::ptr::null(), std::ptr::null_mut(), SND_PURGE);
    }
    drop(old);
}

/// 常驻英文朗读工作线程：持有 Chotu-TTS 引擎，合成并播放英文语音；失败时回退 SAPI5。
#[cfg(target_os = "windows")]
fn chotu_worker(rx: Receiver<ChotuCmd>) {
    let mut engine: Option<crate::chotu::ChotuTts> = None;
    let mut current_wav: Option<Vec<u16>> = None;
    while let Ok(cmd) = rx.recv() {
        match cmd {
            ChotuCmd::Stop => stop_playback(&mut current_wav),
            ChotuCmd::Speak(text) => {
                stop_playback(&mut current_wav);
                if engine.is_none() {
                    match crate::chotu::ChotuTts::new() {
                        Ok(e) => engine = Some(e),
                        Err(e) => {
                            eprintln!("[WanxTools] Chotu-TTS 初始化失败，回退系统语音：{e}");
                            let _ = sapi_submit(&text);
                            continue;
                        }
                    }
                }
                let result = engine.as_ref().expect("Chotu-TTS 引擎已初始化").synthesize(&text);
                match result {
                    Ok(samples) if !samples.is_empty() => {
                        let wav = pcm16_wav(&samples, crate::chotu::SAMPLE_RATE);
                        let ok = unsafe {
                            PlaySoundW(
                                wav.as_ptr(),
                                std::ptr::null_mut(),
                                SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
                            )
                        };
                        if ok != 0 {
                            current_wav = Some(wav);
                        } else {
                            eprintln!("[WanxTools] Chotu-TTS 音频播放失败，回退系统语音");
                            let _ = sapi_submit(&text);
                        }
                    }
                    Ok(_) => {
                        let _ = sapi_submit(&text);
                    }
                    Err(e) => {
                        eprintln!("[WanxTools] Chotu-TTS 合成失败，回退系统语音：{e}");
                        let _ = sapi_submit(&text);
                    }
                }
            }
        }
    }
}

/// 获取（首次调用时启动）Chotu-TTS 朗读线程的命令通道。
#[cfg(target_os = "windows")]
fn chotu_sender() -> Result<&'static Sender<ChotuCmd>, String> {
    static TX: OnceLock<Result<Sender<ChotuCmd>, String>> = OnceLock::new();
    match TX.get_or_init(|| {
        let (tx, rx) = channel();
        std::thread::Builder::new()
            .name("wanx-tts-chotu".into())
            .spawn(move || chotu_worker(rx))
            .map(|_| tx)
            .map_err(|e| format!("无法启动英文朗读线程：{e}"))
    }) {
        Ok(tx) => Ok(tx),
        Err(e) => Err(e.clone()),
    }
}

/// 常驻中文朗读工作线程：持有 lvdou-tts 与 G2P 字典模型，拼音合成并播放中文语音；
/// 失败时回退 SAPI5。
#[cfg(target_os = "windows")]
fn lvdou_worker(rx: Receiver<LvdouCmd>) {
    let mut engine: Option<(crate::lvdou::LvdouTts, crate::g2p::G2p)> = None;
    let mut current_wav: Option<Vec<u16>> = None;
    while let Ok(cmd) = rx.recv() {
        match cmd {
            LvdouCmd::Stop => stop_playback(&mut current_wav),
            LvdouCmd::Speak(text) => {
                stop_playback(&mut current_wav);
                if engine.is_none() {
                    match (crate::lvdou::LvdouTts::new(), crate::g2p::G2p::new()) {
                        (Ok(t), Ok(g)) => engine = Some((t, g)),
                        (t, g) => {
                            let e = t.err().or(g.err()).unwrap_or_default();
                            eprintln!("[WanxTools] lvdou 语音引擎初始化失败，回退系统语音：{e}");
                            let _ = sapi_submit(&text);
                            continue;
                        }
                    }
                }
                let (tts, g2p) = engine.as_ref().expect("lvdou 引擎已初始化");
                let pinyin = g2p.convert(&text);
                let result = if pinyin.is_empty() {
                    Err("拼音转换结果为空".to_string())
                } else {
                    tts.synthesize(&pinyin, 1.0)
                };
                match result {
                    Ok(samples) if !samples.is_empty() => {
                        let wav = pcm16_wav(&samples, crate::lvdou::SAMPLE_RATE);
                        let ok = unsafe {
                            PlaySoundW(
                                wav.as_ptr(),
                                std::ptr::null_mut(),
                                SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
                            )
                        };
                        if ok != 0 {
                            current_wav = Some(wav);
                        } else {
                            eprintln!("[WanxTools] lvdou 音频播放失败，回退系统语音");
                            let _ = sapi_submit(&text);
                        }
                    }
                    Ok(_) => {
                        let _ = sapi_submit(&text);
                    }
                    Err(e) => {
                        eprintln!("[WanxTools] lvdou 合成失败，回退系统语音：{e}");
                        let _ = sapi_submit(&text);
                    }
                }
            }
        }
    }
}

/// 获取（首次调用时启动）中文 lvdou 朗读线程的命令通道。
#[cfg(target_os = "windows")]
fn lvdou_sender() -> Result<&'static Sender<LvdouCmd>, String> {
    static TX: OnceLock<Result<Sender<LvdouCmd>, String>> = OnceLock::new();
    match TX.get_or_init(|| {
        let (tx, rx) = channel();
        std::thread::Builder::new()
            .name("wanx-tts-lvdou".into())
            .spawn(move || lvdou_worker(rx))
            .map(|_| tx)
            .map_err(|e| format!("无法启动中文朗读线程：{e}"))
    }) {
        Ok(tx) => Ok(tx),
        Err(e) => Err(e.clone()),
    }
}

/// 把 24 kHz 单声道 float32 波形打包成 16 位 PCM WAV（以小端 u16 序列返回，便于直接交给 PlaySoundW）。
#[cfg(target_os = "windows")]
fn pcm16_wav(samples: &[f32], sample_rate: u32) -> Vec<u16> {
    let data_len = samples.len() * 2;
    let mut bytes = Vec::with_capacity(44 + data_len);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(data_len as u32).to_le_bytes());
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect()
}

#[cfg(target_os = "windows")]
fn sapi_submit(text: &str) -> Result<(), String> {
    let tx = voice_sender()?;
    tx.send(VoiceCmd::Speak(text.to_string()))
        .map_err(|_| "朗读线程不可用".to_string())
}

#[cfg(target_os = "windows")]
fn chotu_submit(text: &str) -> Result<(), String> {
    let tx = chotu_sender()?;
    tx.send(ChotuCmd::Speak(text.to_string()))
        .map_err(|_| "英文朗读线程不可用".to_string())
}

#[cfg(target_os = "windows")]
fn lvdou_submit(text: &str) -> Result<(), String> {
    let tx = lvdou_sender()?;
    tx.send(LvdouCmd::Speak(text.to_string()))
        .map_err(|_| "中文朗读线程不可用".to_string())
}

/// 文本中是否包含可朗读字符（英文字母或中日韩汉字）。
fn has_speakable_char(c: char) -> bool {
    c.is_ascii_alphabetic() || is_cjk_char(c)
}

fn is_cjk_char(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}')
}

/// 异步朗读纯英文文本（Chotu-TTS）；立即返回，不阻塞调用线程。
#[cfg(target_os = "windows")]
pub fn speak_english(text: &str) -> Result<(), String> {
    let text = text.trim();
    if text.is_empty() || !text.chars().any(|c| c.is_ascii_alphabetic()) {
        return Err("没有可朗读的英文内容".into());
    }
    // 打断可能正在播放的中文语音（lvdou 或 SAPI 兜底），保证只朗读最新内容。
    if let Ok(tx) = voice_sender() {
        let _ = tx.send(VoiceCmd::Stop);
    }
    if let Ok(tx) = lvdou_sender() {
        let _ = tx.send(LvdouCmd::Stop);
    }
    chotu_submit(text)
}

/// 异步朗读英文或中文文本（英文走 Chotu-TTS，中文走 lvdou-tts，失败回退 SAPI5）；立即返回，不阻塞调用线程。
#[cfg(target_os = "windows")]
pub fn speak_text(text: &str) -> Result<(), String> {
    let text = text.trim();
    if text.is_empty() || !text.chars().any(has_speakable_char) {
        return Err("没有可朗读的内容".into());
    }
    if text.chars().any(is_cjk_char) {
        if let Ok(tx) = chotu_sender() {
            let _ = tx.send(ChotuCmd::Stop);
        }
        if let Ok(tx) = voice_sender() {
            let _ = tx.send(VoiceCmd::Stop);
        }
        lvdou_submit(text)
    } else if text.chars().any(|c| c.is_ascii_alphabetic()) {
        if let Ok(tx) = voice_sender() {
            let _ = tx.send(VoiceCmd::Stop);
        }
        if let Ok(tx) = lvdou_sender() {
            let _ = tx.send(LvdouCmd::Stop);
        }
        chotu_submit(text)
    } else {
        Err("没有可朗读的内容".into())
    }
}

/// 立即停止当前朗读（不释放常驻语音对象）。
#[cfg(target_os = "windows")]
pub fn stop_speaking() {
    if let Ok(tx) = voice_sender() {
        let _ = tx.send(VoiceCmd::Stop);
    }
    if let Ok(tx) = chotu_sender() {
        let _ = tx.send(ChotuCmd::Stop);
    }
    if let Ok(tx) = lvdou_sender() {
        let _ = tx.send(LvdouCmd::Stop);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn speak_english(_text: &str) -> Result<(), String> {
    Err("当前系统不支持语音朗读".into())
}

#[cfg(not(target_os = "windows"))]
pub fn speak_text(_text: &str) -> Result<(), String> {
    Err("当前系统不支持语音朗读".into())
}

#[cfg(not(target_os = "windows"))]
pub fn stop_speaking() {}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;

    #[test]
    fn speak_rejects_empty_or_non_english() {
        assert!(speak_english("").is_err());
        assert!(speak_english("你好").is_err());
        assert!(speak_text("").is_err());
        assert!(speak_text("  ").is_err());
        assert!(has_speakable_char('你'));
        assert!(has_speakable_char('好'));
        assert!(has_speakable_char('a'));
        assert!(!has_speakable_char(' '));
        assert!(!has_speakable_char('.'));
    }

    /// 英文走 Chotu-TTS，中文走 lvdou-tts；两者都只是投递任务。
    #[test]
    fn speak_text_accepts_chinese_and_english() {
        assert!(speak_text("你好").is_ok(), "中文译文应可提交朗读");
        assert!(speak_text("hello").is_ok(), "英文译文应可提交朗读");
        stop_speaking();
    }

    /// 中文朗读管线：G2P 拼音 + lvdou 合成应产出 24 kHz 有效波形。
    #[test]
    fn chinese_tts_pipeline_produces_audio() {
        let g = crate::g2p::G2p::new().expect("G2P 模型加载");
        let t = crate::lvdou::LvdouTts::new().expect("lvdou 模型加载");
        let py = g.convert("你好，世界。");
        assert!(!py.is_empty());
        let wav = t.synthesize(&py, 1.0).expect("合成中文语音");
        assert!(wav.len() > crate::lvdou::SAMPLE_RATE as usize / 4, "样本数 {}", wav.len());
        let peak = wav.iter().fold(0f32, |a, &b| a.max(b.abs()));
        assert!(peak > 0.05 && peak <= 1.0, "峰值 {peak}");
    }

    /// 提交朗读应立即返回（模型加载 / 合成 / 播放在后台线程完成），不得阻塞界面。
    #[test]
    fn speak_is_non_blocking() {
        let t0 = std::time::Instant::now();
        assert!(speak_english("hello").is_ok(), "应成功提交朗读任务");
        let elapsed = t0.elapsed();
        assert!(
            elapsed < Duration::from_millis(200),
            "朗读提交不应阻塞调用线程，实际耗时 {elapsed:?}"
        );
        stop_speaking();
    }

    /// SAPI 音频输出 Token 路径格式：`...\AudioOutput\TokenEnums\MMAudioOut\<设备 ID>`。
    #[test]
    fn audio_output_token_matches_sapi_layout() {
        assert_eq!(
            audio_output_token_id("{0.0.0.00000000}.{7e58e051-362a-401a-9dcb-c7fd8c314407}"),
            "HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Speech\\AudioOutput\\TokenEnums\\MMAudioOut\\{0.0.0.00000000}.{7e58e051-362a-401a-9dcb-c7fd8c314407}"
        );
    }

    /// 语音输出应对齐系统默认播放设备（而非「语音属性」里单独配置的设备），
    /// 避免默认播放为耳机、SAPI 输出为扬声器时朗读无声。
    #[test]
    fn voice_output_follows_system_default_endpoint() {
        unsafe {
            let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let Some(default_id) = default_render_token_id() else {
                eprintln!("跳过：当前系统没有默认播放设备");
                if init.is_ok() {
                    CoUninitialize();
                }
                return;
            };
            let voice: ISpVoice =
                CoCreateInstance(&SpVoice, None, CLSCTX_ALL).expect("创建系统语音对象");
            sync_output_to_default(&voice).expect("语音输出对齐默认播放设备");
            assert_eq!(
                current_output_token_id(&voice).as_deref(),
                Some(default_id.as_str()),
                "语音输出 Token 应等于系统默认播放设备"
            );
            if init.is_ok() {
                CoUninitialize();
            }
        }
    }

    #[test]
    fn pcm16_wav_header_is_valid() {
        let wav = pcm16_wav(&[0.0, 0.5, -0.5], 24_000);
        let bytes: Vec<u8> = wav.iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[36..40], b"data");
        assert_eq!(u16::from_le_bytes([bytes[20..22][0], bytes[20..22][1]]), 1);
        assert_eq!(u16::from_le_bytes([bytes[22..24][0], bytes[22..24][1]]), 1);
        assert_eq!(
            u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
            24_000
        );
        assert_eq!(
            u32::from_le_bytes(bytes[40..44].try_into().unwrap()),
            6
        );
    }
}
