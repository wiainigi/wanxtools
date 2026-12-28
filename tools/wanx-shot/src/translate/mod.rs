//! 截图翻译：本地离线小模型（Firefox Translations / Bergamot en→zh int8）。
//!
//! - 模型按需后台下载到 `<缓存>/wanx-shot/models/en-zh`，exe 不携带模型；
//! - 推理复用 Windows 11 系统自带的 `onnxruntime.dll`（动态 FFI），不额外打包运行库；
//! - 提供模型状态查询、下载进度与逐行英译中接口。

pub mod download;
pub mod ort;
pub mod spm;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

pub use download::DownloadStatus;

use download::MODEL_FILES;
use ort::Model;
use spm::{SourceTokenizer, TargetDecoder};

/// 模型显示名称（设置页在模型就绪后展示）。
pub const MODEL_NAME: &str = "Firefox Translations en→zh（Bergamot int8）";

/// 模型大致体积（MB，用于未下载时的提示）。
pub const MODEL_SIZE_MB: u64 = 56;

/// 模型当前状态（供设置页与截图引擎共用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelStatus {
    /// 未下载（或文件不完整）。
    Missing,
    /// 正在后台下载。
    Downloading { done: u64, total: u64 },
    /// 已下载且校验通过。
    Ready,
    /// 下载失败。
    Failed(String),
}

impl ModelStatus {
    pub fn percent(&self) -> u32 {
        match self {
            ModelStatus::Downloading { done, total } if *total > 0 => {
                ((*done as u128 * 100 / *total as u128).min(100)) as u32
            }
            ModelStatus::Ready => 100,
            _ => 0,
        }
    }
}

/// 快速判断模型文件是否齐全（仅检查存在与大小，不做哈希）。
pub fn model_files_present(dir: &std::path::Path) -> bool {
    MODEL_FILES.iter().all(|(name, size, _)| {
        std::fs::metadata(dir.join(name))
            .map(|m| m.len() == *size)
            .unwrap_or(false)
    })
}

/// 模型是否已完整下载（快速检查）。
pub fn model_ready() -> bool {
    model_files_present(&download::model_dir())
}

/// 查询模型状态（结合后台下载状态）。
pub fn model_status() -> ModelStatus {
    let st = download::status();
    match st {
        DownloadStatus::Running { done, total } => ModelStatus::Downloading { done, total },
        DownloadStatus::Failed(e) => ModelStatus::Failed(e),
        DownloadStatus::Done => ModelStatus::Ready,
        DownloadStatus::Idle => {
            if model_ready() {
                ModelStatus::Ready
            } else {
                ModelStatus::Missing
            }
        }
    }
}

/// 启动后台模型下载；已在下载或已就绪时返回 false。
pub fn start_download() -> bool {
    if model_ready() {
        return false;
    }
    download::start_download()
}

fn engine_lock() -> &'static Mutex<Option<Translator>> {
    static ENGINE: OnceLock<Mutex<Option<Translator>>> = OnceLock::new();
    ENGINE.get_or_init(|| Mutex::new(None))
}

/// 估算翻译模型加载后的常驻内存（字节）；未加载时为 0。
pub(crate) fn memory_estimate_bytes() -> u64 {
    // 引擎锁被占用说明正在加载或推理，此时模型必然已加载（按已加载估算）。
    let loaded = engine_lock().try_lock().map(|g| g.is_some()).unwrap_or(true);
    if loaded {
        (MODEL_SIZE_MB + 64) * 1024 * 1024
    } else {
        0
    }
}

/// 翻译模型空闲自动释放阈值：长时间不翻译时卸载 ONNX 会话，释放其推理内存。
const MODEL_IDLE_RELEASE: Duration = Duration::from_secs(300);
/// 空闲检查间隔。
const MODEL_REAPER_INTERVAL: Duration = Duration::from_secs(30);

static MODEL_LAST_USED_MS: AtomicU64 = AtomicU64::new(0);
static MODEL_REAPER_RUNNING: AtomicBool = AtomicBool::new(false);
/// 进程内已通过 SHA-256 校验的模型目录，避免模型卸载后重新加载时重复哈希数十 MB 文件。
static MODEL_VALIDATED_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

fn mark_model_used() {
    MODEL_LAST_USED_MS.store(crate::gdi::now_ms(), Ordering::Release);
}

/// 确认存在空闲回收线程（调用方须持有引擎锁，保证与回收线程的停止顺序一致）。
fn ensure_model_reaper() {
    if MODEL_REAPER_RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("wanx-translate-reaper".into())
        .spawn(|| loop {
            std::thread::sleep(MODEL_REAPER_INTERVAL);
            let idle_ms = crate::gdi::now_ms()
                .saturating_sub(MODEL_LAST_USED_MS.load(Ordering::Acquire));
            if idle_ms < MODEL_IDLE_RELEASE.as_millis() as u64 {
                continue;
            }
            let mut guard = engine_lock().lock().unwrap_or_else(|e| e.into_inner());
            // 取锁期间可能刚完成一次翻译，二次确认后再卸载。
            let idle_ms = crate::gdi::now_ms()
                .saturating_sub(MODEL_LAST_USED_MS.load(Ordering::Acquire));
            if idle_ms < MODEL_IDLE_RELEASE.as_millis() as u64 {
                continue;
            }
            if guard.take().is_some() {
                crate::engine_log("translate model released after idle".to_string());
            }
            // 仍在持有引擎锁时复位标记，防止新加载线程漏建回收线程。
            MODEL_REAPER_RUNNING.store(false, Ordering::Release);
            drop(guard);
            return;
        });
    if spawned.is_err() {
        MODEL_REAPER_RUNNING.store(false, Ordering::Release);
    }
}

struct Translator {
    model: Model,
    src: SourceTokenizer,
    tgt: TargetDecoder,
}

impl Translator {
    fn load() -> Result<Self, String> {
        let dir = download::model_dir();
        let need_verify = MODEL_VALIDATED_DIR
            .lock()
            .map(|g| g.as_ref() != Some(&dir))
            .unwrap_or(true);
        if need_verify {
            for (name, size, sha) in MODEL_FILES {
                if !download::file_valid(&dir, name, size, sha) {
                    return Err(format!("翻译模型文件缺失或校验失败：{name}"));
                }
            }
            if let Ok(mut g) = MODEL_VALIDATED_DIR.lock() {
                *g = Some(dir.clone());
            }
        }
        let model = Model::load(&dir)?;
        let src = SourceTokenizer::load(&dir)?;
        let tgt = TargetDecoder::load(&dir)?;
        crate::engine_log(format!(
            "translate model loaded (onnxruntime {})",
            model.ort_version()
        ));
        Ok(Self { model, src, tgt })
    }

    fn translate_line(&mut self, text: &str) -> Result<String, String> {
        let ids = self.src.encode(text);
        if ids.len() <= 1 {
            return Ok(String::new());
        }
        let out_ids = self.model.translate_ids(&ids)?;
        Ok(self.tgt.decode(&out_ids))
    }
}

/// 翻译一组文本行（每行独立送入模型，保持与 OCR 行一一对应）。
/// 纯中文/无英文的行原样返回。
pub fn translate_lines(lines: &[String]) -> Result<Vec<String>, String> {
    let mut guard = engine_lock().lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Some(Translator::load()?);
    }
    mark_model_used();
    ensure_model_reaper();
    let tr = guard.as_mut().unwrap();
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || !trimmed.chars().any(|c| c.is_ascii_alphabetic()) {
            out.push(line.clone());
            continue;
        }
        match tr.translate_line(trimmed) {
            Ok(text) if !text.trim().is_empty() => out.push(text),
            Ok(_) => out.push(line.clone()),
            Err(e) => {
                crate::engine_log(format!("translate line failed: {e}"));
                out.push(line.clone());
            }
        }
    }
    // 空闲计时从整批翻译结束时开始。
    mark_model_used();
    Ok(out)
}

/// 模型是否已加载到内存（预热用）。
pub fn preload() -> Result<(), String> {
    let mut guard = engine_lock().lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Some(Translator::load()?);
    }
    mark_model_used();
    ensure_model_reaper();
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore]
    fn real_translation_smoke() {
        let lines = vec![
            "Hello, how are you today?".to_string(),
            "Settings".to_string(),
            "Save your changes before closing the window.".to_string(),
            "Click OK to continue.".to_string(),
        ];
        let out = super::translate_lines(&lines).unwrap();
        for (a, b) in lines.iter().zip(out.iter()) {
            println!("{a} => {b}");
        }
        assert_eq!(out[0], "你好,你今天怎么样?");
        assert_eq!(out[1], "设置");
    }

    #[test]
    #[ignore]
    fn real_download_smoke() {
        assert!(super::start_download());
        let t0 = std::time::Instant::now();
        loop {
            let st = super::model_status();
            println!("status {:?} in {:?}", st, t0.elapsed());
            match st {
                super::ModelStatus::Ready => break,
                super::ModelStatus::Failed(e) => panic!("download failed: {e}"),
                _ => {}
            }
            assert!(t0.elapsed().as_secs() < 180, "download timeout");
            std::thread::sleep(std::time::Duration::from_millis(800));
        }
        assert!(super::model_ready());
        let out = super::translate_lines(&["Settings".to_string()]).unwrap();
        assert_eq!(out[0], "设置");
    }
}
