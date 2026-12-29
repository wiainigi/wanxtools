//! 英文朗读后端：零体积系统 SAPI5 语音（离线、异步、不阻塞 UI）。
//!
//! 使用 Windows 自带 `ISpVoice`，不引入 Python、模型或运行库；
//! 神经语音（chotu-tts）作为可选增强，失败时自动回退到此后端。

#[cfg(target_os = "windows")]
use windows::Win32::Media::Speech::{ISpVoice, SpVoice};
#[cfg(target_os = "windows")]
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
#[cfg(target_os = "windows")]
use windows::core::PCWSTR;

/// SVSFDefault(0) | SVSFAsync(1)：异步朗读，避免阻塞引擎消息循环。
const SVSF_ASYNC: u32 = 1;

/// 异步朗读英文文本；返回是否成功提交给系统语音引擎。
#[cfg(target_os = "windows")]
pub fn speak_english(text: &str) -> Result<(), String> {
    let text = text.trim();
    if text.is_empty() || !text.chars().any(|c| c.is_ascii_alphabetic()) {
        return Err("没有可朗读的英文内容".into());
    }
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        // 已在 STA 线程初始化 COM 时返回 RPC_E_CHANGED_MODE，忽略即可。
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let voice: ISpVoice = CoCreateInstance(&SpVoice, None, CLSCTX_ALL)
            .map_err(|e| format!("无法启动系统语音引擎：{e}"))?;
        voice
            .Speak(PCWSTR(wide.as_ptr()), SVSF_ASYNC, None)
            .map_err(|e| format!("朗读失败：{e}"))?;
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn speak_english(_text: &str) -> Result<(), String> {
    Err("当前系统不支持语音朗读".into())
}
