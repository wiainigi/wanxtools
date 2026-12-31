//! 快速启动器磁盘缓存，统一位于 `<缓存根目录>/wanx-launcher`：
//! 缓存根目录默认是程序运行目录下的 `cache` 文件夹，可在系统设置中修改。
//!
//! - `icons/<hash>.png`：应用图标（由 `wanx_ui::win32::app_icon_png` 提取并写入）
//! - `index/start_menu.json`：开始菜单应用索引
//! - `index/files.json`：搜索目录文件索引
//!
//! 缓存均为可重建数据：文件缺失、版本不符或内容损坏时自动回退到重新扫描。

use crate::index::StartMenuApp;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use wanx_core::Config;

/// 缓存结构版本；不兼容变更时递增，旧缓存自动失效。
/// 3：文件索引新增全拼检索键 `full_pinyin`。
/// 4：文件索引新增 NTFS USN 增量游标 `mft_cursors`。
/// 5：文件索引记录构建时的「排除开发库」开关 `exclude_dev_libs`。
pub const CACHE_VERSION: u32 = 5;
/// 开始菜单索引版本：枚举范围变化（如加入固定到开始菜单的快捷方式）时递增。
pub const START_MENU_VERSION: u32 = 3;

/// 开始菜单索引有效期（秒）：过期后在后台重建，期间继续使用旧索引。
pub const START_MENU_TTL_SECS: u64 = 6 * 60 * 60;
/// 搜索目录文件索引有效期（秒）。
pub const FILE_INDEX_TTL_SECS: u64 = 10 * 60;
/// 文件索引最大条目数（总上限；按搜索根目录公平分配配额，避免靠前目录独占）。
pub const MAX_INDEX_ENTRIES: usize = 20_000;
/// 文件索引最大目录深度。
pub const MAX_INDEX_DEPTH: usize = 5;
/// 图标文件保留时长（秒）：超过且未被再次使用的图标在预热时清理。
pub const ICON_MAX_AGE_SECS: u64 = 30 * 24 * 60 * 60;

/// 缓存根目录：`<缓存根目录>/wanx-launcher`，其中缓存根目录默认是 `<运行目录>/cache`。
pub fn cache_root() -> PathBuf {
    Config::tool_cache_dir(crate::TOOL_ID)
}

/// 图标缓存目录：`<缓存根目录>/wanx-launcher/icons`。
pub fn icons_dir() -> PathBuf {
    cache_root().join("icons")
}

/// 搜索索引目录：`<缓存根目录>/wanx-launcher/index`。
pub fn index_dir() -> PathBuf {
    cache_root().join("index")
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 开始菜单应用索引：`apps` 保存显示名与启动目标（快捷方式路径、可执行文件、
/// `shell:AppsFolder\...` 或 URL）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartMenuIndex {
    pub version: u32,
    pub built_at: u64,
    pub apps: Vec<StartMenuApp>,
}

impl StartMenuIndex {
    pub fn is_fresh(&self) -> bool {
        self.version == START_MENU_VERSION
            && now_secs().saturating_sub(self.built_at) < START_MENU_TTL_SECS
    }
}

/// 文件索引条目：仅保存搜索所需元数据，文件内容在命中时按需读取。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileEntry {
    pub path: String,
    pub name: String,
    pub size: u64,
    /// 是否可按文本内容搜索（文本扩展名且不超过 1 MiB）。
    pub is_text: bool,
    /// 索引阶段预生成的中文拼音首字母检索键（查询阶段直接比对，不即时计算）。
    #[serde(default)]
    pub initials: String,
    /// 索引阶段预生成的中文全拼检索键（含多音字变体；查询阶段直接比对）。
    #[serde(default)]
    pub full_pinyin: Vec<String>,
}

/// NTFS USN 增量游标：记录某卷上次索引完成时的更改日志 ID 与下一个待检查 USN。
/// 仅由 MFT/USN 索引生成；目录扫描生成的索引 `mft_cursors` 为空。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MftCursor {
    /// 盘符，如 `C:`。
    pub volume: String,
    /// USN 更改日志 ID：日志被重置 / 删除重建后会变化。
    pub journal_id: u64,
    /// 下一次增量检查的起始 USN。
    pub next_usn: u64,
}

/// 搜索目录文件索引。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileIndex {
    pub version: u32,
    pub built_at: u64,
    /// 建立索引时的搜索目录列表，用于判断缓存是否仍适用。
    pub dirs: Vec<String>,
    pub entries: Vec<FileEntry>,
    /// NTFS USN 增量游标（目录扫描生成的索引为空）。
    #[serde(default)]
    pub mft_cursors: Vec<MftCursor>,
    /// 建立索引时是否开启了「排除开发库」；与当前配置不一致时缓存需要重建。
    #[serde(default = "default_exclude_dev_libs")]
    pub exclude_dev_libs: bool,
}

fn default_exclude_dev_libs() -> bool {
    true
}

impl FileIndex {
    pub fn is_fresh(&self) -> bool {
        self.version == CACHE_VERSION
            && now_secs().saturating_sub(self.built_at) < FILE_INDEX_TTL_SECS
    }
}

fn start_menu_path() -> PathBuf {
    index_dir().join("start_menu.json")
}

fn file_index_path() -> PathBuf {
    index_dir().join("files.json")
}

/// 原子写入：同目录唯一临时文件写完后改名覆盖，避免并发读到半成品。
fn write_atomic(path: &Path, bytes: &[u8]) -> bool {
    let Some(dir) = path.parent() else {
        return false;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let tmp = dir.join(format!("{name}.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, bytes).is_err() {
        return false;
    }
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    true
}

pub fn load_start_menu() -> Option<StartMenuIndex> {
    let text = std::fs::read_to_string(start_menu_path()).ok()?;
    let idx: StartMenuIndex = serde_json::from_str(&text).ok()?;
    if idx.version != START_MENU_VERSION {
        return None;
    }
    Some(idx)
}

pub fn save_start_menu(apps: &[StartMenuApp]) -> bool {
    let idx = StartMenuIndex {
        version: START_MENU_VERSION,
        built_at: now_secs(),
        apps: apps.to_vec(),
    };
    let Ok(bytes) = serde_json::to_vec(&idx) else {
        return false;
    };
    write_atomic(&start_menu_path(), &bytes)
}

pub fn load_file_index(dirs: &[String]) -> Option<FileIndex> {
    let text = std::fs::read_to_string(file_index_path()).ok()?;
    let idx: FileIndex = serde_json::from_str(&text).ok()?;
    if idx.version != CACHE_VERSION || idx.dirs != dirs {
        return None;
    }
    Some(idx)
}

pub fn save_file_index(
    dirs: &[String],
    entries: Vec<FileEntry>,
    mft_cursors: Vec<MftCursor>,
    exclude_dev_libs: bool,
) -> bool {
    let idx = FileIndex {
        version: CACHE_VERSION,
        built_at: now_secs(),
        dirs: dirs.to_vec(),
        entries,
        mft_cursors,
        exclude_dev_libs,
    };
    let Ok(bytes) = serde_json::to_vec(&idx) else {
        return false;
    };
    write_atomic(&file_index_path(), &bytes)
}

/// 删除文件索引缓存（重建索引时调用，下次搜索会重新扫描）。
pub fn remove_file_index() {
    let _ = std::fs::remove_file(file_index_path());
}

/// 清理长期未更新的图标文件，避免缓存目录无限增长。
pub fn prune_old_icons(max_age_secs: u64) -> usize {
    let Ok(entries) = std::fs::read_dir(icons_dir()) else {
        return 0;
    };
    let now = now_secs();
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("png") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let Ok(elapsed) = modified.duration_since(UNIX_EPOCH) else {
            continue;
        };
        if now.saturating_sub(elapsed.as_secs()) > max_age_secs
            && std::fs::remove_file(&path).is_ok()
        {
            removed += 1;
        }
    }
    removed
}
