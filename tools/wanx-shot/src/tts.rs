//! 英文朗读后端：零体积系统 SAPI5 语音（离线、异步、不阻塞 UI）。
//!
//! 使用 Windows 自带 `ISpVoice`，不引入 Python、模型或运行库；
//! 神经语音（chotu-tts）作为可选增强，失败时自动回退到此后端。
//!
//! 实现要点：
//! 1. 语音对象在独立的 STA 工作线程中创建并长期持有，不再每次点击都同步创建 COM / 语音对象，
//!    避免点击朗读按钮时界面卡顿；
//! 2. 工作线程常驻并持续泵消息，语音对象不会在异步朗读开始后被立即释放，保证能够实际发声；
//! 3. 连续点击时使用 SVSFPurgeBeforeSpeak 打断上一句，只朗读最新内容。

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

/// 获取（首次调用时启动）常驻朗读线程的命令通道；不等待语音引擎初始化，避免阻塞界面。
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

/// 文本中是否包含可朗读字符（英文字母或中日韩汉字）。
fn has_speakable_char(c: char) -> bool {
    c.is_ascii_alphabetic() || matches!(c, '\u{3400}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}')
}

/// 异步朗读英文文本；立即返回，不阻塞调用线程。
#[cfg(target_os = "windows")]
pub fn speak_english(text: &str) -> Result<(), String> {
    let text = text.trim();
    if text.is_empty() || !text.chars().any(|c| c.is_ascii_alphabetic()) {
        return Err("没有可朗读的英文内容".into());
    }
    let tx = voice_sender()?;
    tx.send(VoiceCmd::Speak(text.to_string()))
        .map_err(|_| "朗读线程不可用".to_string())
}

/// 异步朗读英文或中文文本（各译文项独立朗读）；立即返回，不阻塞调用线程。
#[cfg(target_os = "windows")]
pub fn speak_text(text: &str) -> Result<(), String> {
    let text = text.trim();
    if text.is_empty() || !text.chars().any(has_speakable_char) {
        return Err("没有可朗读的内容".into());
    }
    let tx = voice_sender()?;
    tx.send(VoiceCmd::Speak(text.to_string()))
        .map_err(|_| "朗读线程不可用".to_string())
}

/// 立即停止当前朗读（不释放常驻语音对象）。
#[cfg(target_os = "windows")]
pub fn stop_speaking() {
    if let Ok(tx) = voice_sender() {
        let _ = tx.send(VoiceCmd::Stop);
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

    /// 逐译文朗读：英文与中文译文均可提交朗读（中文使用系统语音引擎）。
    #[test]
    fn speak_text_accepts_chinese_and_english() {
        assert!(speak_text("你好").is_ok(), "中文译文应可提交朗读");
        assert!(speak_text("hello").is_ok(), "英文译文应可提交朗读");
        stop_speaking();
    }

    /// 提交朗读应立即返回（语音引擎初始化与朗读在后台线程完成），不得阻塞界面。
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
}
