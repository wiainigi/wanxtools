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
use windows::Win32::Media::Speech::{ISpVoice, SpVoice};
#[cfg(target_os = "windows")]
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
#[cfg(target_os = "windows")]
use windows::core::PCWSTR;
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
    loop {
        match rx.recv_timeout(Duration::from_millis(30)) {
            Ok(VoiceCmd::Speak(text)) => {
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
}
