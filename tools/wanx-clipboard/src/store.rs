//! 剪贴板数据存储：
//!
//! - 分组列表：`data/clipboard/groups.json`
//! - 分组内容：`data/clipboard/<分组ID>/items.json`
//! - 图片文件：`data/clipboard/<分组ID>/images/<id>.bmp`
//!
//! 所有写操作均在进程内互斥锁下执行，并以临时文件 + 重命名原子写盘。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::{DEFAULT_GROUP_ID, DEFAULT_GROUP_NAME, FEATURE_DIR, LEGACY_DEFAULT_GROUP_NAME};

static STORE_LOCK: Mutex<()> = Mutex::new(());

/// 剪贴板条目类型。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipKind {
    #[default]
    Text,
    Image,
    Video,
    Dir,
    File,
}

impl ClipKind {
    /// 界面展示用分类名称。
    pub fn label(self) -> &'static str {
        match self {
            Self::Text => "文本",
            Self::Image => "图片",
            Self::Video => "视频",
            Self::Dir => "目录",
            Self::File => "文件",
        }
    }
}

/// 图片 / 视频的展示元数据（名称、像素尺寸、视频时长）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipMediaMeta {
    /// 文件名（截图为生成的 BMP 文件名；图片/视频文件为原始文件名）。
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    /// 视频时长（秒）；图片为 0。
    #[serde(default)]
    pub duration_secs: u32,
}

/// 单条剪贴板记录。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipItem {
    pub id: String,
    pub kind: ClipKind,
    /// 文本内容 / 文件地址 / 图片尺寸说明。
    #[serde(default)]
    pub text: String,
    /// 快捷短语名称（普通剪贴板记录为空；旧数据缺失时为空）。
    #[serde(default)]
    pub name: String,
    /// 图片相对路径（相对 `data/clipboard`，如 `default/images/img_xxx.bmp`）。
    #[serde(default)]
    pub image_path: String,
    /// 是否为自定义短语（置顶且不会被「清除剪贴板」删除）。
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub created_at: u64,
    /// 通过 CF_HDROP 复制的全部路径（首项与 `text` 一致；旧数据为空）。
    #[serde(default)]
    pub paths: Vec<String>,
    /// 图片 / 视频元数据（旧数据为空，展示时按 `text` 回退解析）。
    #[serde(default)]
    pub media: Option<ClipMediaMeta>,
}

impl ClipItem {
    /// 解析图片 / 视频展示信息：优先使用采集时写入的元数据，旧数据从 `text` 回退。
    pub fn media_info(&self) -> ClipMediaMeta {
        if let Some(m) = &self.media {
            return m.clone();
        }
        let mut meta = ClipMediaMeta::default();
        if self.kind == ClipKind::Image || self.kind == ClipKind::Video {
            if let Some(name) = Path::new(&self.text).file_name().and_then(|s| s.to_str()) {
                if self.text.contains(std::path::MAIN_SEPARATOR) || self.text.contains('/') {
                    meta.file_name = name.to_string();
                }
            }
        }
        if self.kind == ClipKind::Image {
            // 旧版图片记录的 text 形如「图片 1920×1080」。
            let digits: Vec<&str> = self
                .text
                .split(|c: char| !c.is_ascii_digit())
                .filter(|s| !s.is_empty())
                .collect();
            if digits.len() >= 2 {
                meta.width = digits[0].parse().unwrap_or(0);
                meta.height = digits[1].parse().unwrap_or(0);
            }
            if meta.file_name.is_empty() {
                meta.file_name = Path::new(&self.image_path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("图片")
                    .to_string();
            }
        }
        meta
    }

    /// 缩略图 / 大图预览对应的文件路径（图片截图取本地 BMP，图片/视频文件取原路径）。
    pub fn thumb_path(&self, root: &Path) -> Option<PathBuf> {
        match self.kind {
            ClipKind::Image => {
                if let Some(p) = image_full_path(root, self) {
                    if p.exists() {
                        return Some(p);
                    }
                }
                let p = PathBuf::from(&self.text);
                p.exists().then_some(p)
            }
            ClipKind::Video => {
                let p = PathBuf::from(&self.text);
                p.exists().then_some(p)
            }
            _ => None,
        }
    }

    /// 面板与设置页展示的一行文本（已折叠换行）。
    pub fn display_text(&self) -> String {
        let flat = self.text.replace(['\r', '\n'], " ");
        let flat = flat.trim();
        match self.kind {
            ClipKind::Text => flat.to_string(),
            ClipKind::Image => {
                if flat.is_empty() {
                    "图片".into()
                } else {
                    flat.to_string()
                }
            }
            ClipKind::Video => {
                if flat.starts_with("视频") {
                    flat.to_string()
                } else {
                    format!("视频：{flat}")
                }
            }
            ClipKind::Dir => {
                if flat.starts_with("目录") {
                    flat.to_string()
                } else {
                    format!("目录：{flat}")
                }
            }
            ClipKind::File => {
                if flat.starts_with("文件") {
                    flat.to_string()
                } else {
                    format!("文件：{flat}")
                }
            }
        }
    }

    /// 将检索用原文写入复用的缓冲（调用方负责小写化或匹配）。
    pub fn search_text_into(&self, s: &mut String) {
        s.clear();
        s.push_str(self.kind.label());
        if self.pinned {
            s.push_str(" 短语");
        }
        s.push(' ');
        s.push_str(&self.name);
        s.push(' ');
        s.push_str(&self.text);
        s.push(' ');
        s.push_str(&self.image_path);
        if let Some(m) = &self.media {
            s.push(' ');
            s.push_str(&m.file_name);
        }
        for p in &self.paths {
            s.push(' ');
            s.push_str(p);
        }
    }

    /// 搜索匹配文本（小写）。
    pub fn search_text(&self) -> String {
        let mut s = String::new();
        self.search_text_into(&mut s);
        s.to_lowercase()
    }

    /// 短语名称：名称非空时返回名称，否则回退为内容展示文本。
    pub fn phrase_title(&self) -> String {
        let name = self.name.trim();
        if name.is_empty() {
            self.display_text()
        } else {
            name.to_string()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipGroup {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct GroupsFile {
    #[serde(default)]
    groups: Vec<ClipGroup>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn sanitize_id(id: &str) -> String {
    let cleaned: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if cleaned.is_empty() {
        DEFAULT_GROUP_ID.to_string()
    } else {
        cleaned
    }
}

fn lock() -> std::sync::MutexGuard<'static, ()> {
    STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// 程序运行目录下的剪贴板数据根目录：`<运行目录>/data/clipboard`。
pub fn data_root() -> PathBuf {
    wanx_core::Config::runtime_dir()
        .join("data")
        .join(FEATURE_DIR)
}

pub fn groups_file(root: &Path) -> PathBuf {
    root.join("groups.json")
}

pub fn group_dir(root: &Path, group_id: &str) -> PathBuf {
    root.join(sanitize_id(group_id))
}

pub fn items_file(root: &Path, group_id: &str) -> PathBuf {
    group_dir(root, group_id).join("items.json")
}

pub fn images_dir(root: &Path, group_id: &str) -> PathBuf {
    group_dir(root, group_id).join("images")
}

/// 图片相对路径对应的完整路径；`image_path` 为空时返回 `None`。
pub fn image_full_path(root: &Path, item: &ClipItem) -> Option<PathBuf> {
    if item.image_path.trim().is_empty() {
        None
    } else {
        Some(root.join(&item.image_path))
    }
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(())
}

fn read_groups_unlocked(root: &Path) -> Vec<ClipGroup> {
    let mut groups: Vec<ClipGroup> = match std::fs::read_to_string(groups_file(root)) {
        Ok(text) => serde_json::from_str::<GroupsFile>(&text)
            .map(|f| f.groups)
            .unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    let mut seen: Vec<String> = Vec::new();
    groups.retain(|g| {
        if g.id.is_empty() || seen.contains(&g.id) {
            false
        } else {
            seen.push(g.id.clone());
            true
        }
    });
    if !groups.iter().any(|g| g.id == DEFAULT_GROUP_ID) {
        groups.insert(
            0,
            ClipGroup {
                id: DEFAULT_GROUP_ID.to_string(),
                name: DEFAULT_GROUP_NAME.to_string(),
            },
        );
    }
    // 旧版本默认分组名为「默认」，统一迁移显示为「剪切板」。
    for g in groups.iter_mut() {
        if g.id == DEFAULT_GROUP_ID && g.name.trim() == LEGACY_DEFAULT_GROUP_NAME {
            g.name = DEFAULT_GROUP_NAME.to_string();
        }
    }
    // 默认分组始终排在第一位。
    if let Some(pos) = groups.iter().position(|g| g.id == DEFAULT_GROUP_ID) {
        if pos != 0 {
            let g = groups.remove(pos);
            groups.insert(0, g);
        }
    }
    groups
}

fn save_groups_unlocked(root: &Path, groups: &[ClipGroup]) -> Result<(), String> {
    write_json(
        &groups_file(root),
        &GroupsFile {
            groups: groups.to_vec(),
        },
    )
}

/// 读取全部分组（保证默认分组存在且位于首位）。
pub fn load_groups(root: &Path) -> Vec<ClipGroup> {
    let _guard = lock();
    read_groups_unlocked(root)
}

/// 初始化目录结构并返回分组列表。
pub fn ensure_layout(root: &Path) -> Result<Vec<ClipGroup>, String> {
    let _guard = lock();
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let groups = read_groups_unlocked(root);
    for g in &groups {
        std::fs::create_dir_all(group_dir(root, &g.id)).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(images_dir(root, &g.id)).map_err(|e| e.to_string())?;
    }
    save_groups_unlocked(root, &groups)?;
    Ok(groups)
}

fn read_items_unlocked(root: &Path, group_id: &str) -> Vec<ClipItem> {
    match std::fs::read_to_string(items_file(root, group_id)) {
        Ok(text) => serde_json::from_str::<Vec<ClipItem>>(&text).unwrap_or_else(|e| {
            eprintln!("[WanxTools] 剪贴板分组数据解析失败（{group_id}）：{e}");
            Vec::new()
        }),
        Err(_) => Vec::new(),
    }
}

fn write_items_unlocked(root: &Path, group_id: &str, items: &[ClipItem]) -> Result<(), String> {
    write_json(&items_file(root, group_id), &items)
}

/// 读取指定分组的全部条目。
pub fn load_items(root: &Path, group_id: &str) -> Vec<ClipItem> {
    let _guard = lock();
    read_items_unlocked(root, group_id)
}

/// 删除条目关联的图片文件（相对路径为空或文件不存在时忽略）。
fn remove_image_unlocked(root: &Path, item: &ClipItem) {
    if let Some(path) = image_full_path(root, item) {
        let _ = std::fs::remove_file(path);
    }
}

fn next_item_id(prefix: &str, existing: &[ClipItem]) -> String {
    let mut ms = now_ms();
    loop {
        let id = format!("{prefix}_{ms}");
        if !existing.iter().any(|i| i.id == id) {
            return id;
        }
        ms = ms.saturating_add(1);
    }
}

/// 采集到的新条目写入默认分组：仅与上一条记录比对，内容一致则不重复记录；
/// 否则插入到最前。存储不再按「最大显示数量」裁剪（该上限仅作用于剪贴板面板列表），
/// 所有历史记录都会保留，可在分组配置中查看与管理。
/// 返回是否实际写入（重复跳过时返回 `Ok(false)`，并清理新生成的图片文件）。
pub fn push_capture(root: &Path, item: ClipItem) -> Result<bool, String> {
    let _guard = lock();
    std::fs::create_dir_all(images_dir(root, DEFAULT_GROUP_ID)).map_err(|e| e.to_string())?;
    let mut items = read_items_unlocked(root, DEFAULT_GROUP_ID);
    // 与上一条自动采集记录完全一致时跳过，不重复记录、不刷新时间。
    if let Some(last) = items.first() {
        if !last.pinned && same_content_unlocked(root, last, &item) {
            remove_image_unlocked(root, &item);
            return Ok(false);
        }
    }
    items.insert(0, item);
    write_items_unlocked(root, DEFAULT_GROUP_ID, &items)?;
    Ok(true)
}

fn same_content_unlocked(root: &Path, a: &ClipItem, b: &ClipItem) -> bool {
    if a.kind != b.kind {
        return false;
    }
    if a.kind == ClipKind::Image {
        if a.text != b.text {
            return false;
        }
        let (Some(pa), Some(pb)) = (image_full_path(root, a), image_full_path(root, b)) else {
            return false;
        };
        return match (std::fs::read(&pa), std::fs::read(&pb)) {
            (Ok(x), Ok(y)) => x == y,
            _ => false,
        };
    }
    a.text == b.text
}

/// 新建分组。
pub fn add_group(root: &Path, name: &str) -> Result<ClipGroup, String> {
    let _guard = lock();
    let mut groups = read_groups_unlocked(root);
    let name = name.trim();
    let name = if name.is_empty() {
        format!("分组 {}", groups.len() + 1)
    } else {
        name.to_string()
    };
    let mut ms = now_ms();
    let id = loop {
        let id = format!("group_{ms}");
        if !groups.iter().any(|g| g.id == id) {
            break id;
        }
        ms = ms.saturating_add(1);
    };
    let group = ClipGroup {
        id: id.clone(),
        name,
    };
    groups.push(group.clone());
    save_groups_unlocked(root, &groups)?;
    std::fs::create_dir_all(group_dir(root, &id)).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(images_dir(root, &id)).map_err(|e| e.to_string())?;
    Ok(group)
}

/// 删除指定分组及其目录（默认分组与最后一个分组不可删除）。
pub fn delete_group(root: &Path, group_id: &str) -> Result<(), String> {
    if group_id == DEFAULT_GROUP_ID {
        return Err("默认分组不可删除".into());
    }
    let _guard = lock();
    let mut groups = read_groups_unlocked(root);
    if groups.len() <= 1 {
        return Err("至少保留一个分组".into());
    }
    let before = groups.len();
    groups.retain(|g| g.id != group_id);
    if groups.len() == before {
        return Err("分组不存在".into());
    }
    save_groups_unlocked(root, &groups)?;
    let dir = group_dir(root, group_id);
    if dir.exists() {
        let _ = std::fs::remove_dir_all(dir);
    }
    Ok(())
}

/// 重命名指定分组（名称不能为空，且不能与其他分组重名）。
pub fn rename_group(root: &Path, group_id: &str, name: &str) -> Result<ClipGroup, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("分组名称不能为空".into());
    }
    let _guard = lock();
    let mut groups = read_groups_unlocked(root);
    if !groups.iter().any(|g| g.id == group_id) {
        return Err("分组不存在".into());
    }
    if groups
        .iter()
        .any(|g| g.id != group_id && g.name.eq_ignore_ascii_case(name))
    {
        return Err("已存在同名分组".into());
    }
    let mut updated = None;
    for g in groups.iter_mut() {
        if g.id == group_id {
            g.name = name.to_string();
            updated = Some(g.clone());
            break;
        }
    }
    save_groups_unlocked(root, &groups)?;
    updated.ok_or_else(|| "分组不存在".to_string())
}

/// 本地时间时间戳：`YYYYMMDD-HHMMSS`。
pub fn timestamp_now() -> String {
    #[cfg(target_os = "windows")]
    let (y, mo, d, h, mi, s) = {
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;
        let mut st: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { GetLocalTime(&mut st) };
        (
            st.wYear as i32,
            st.wMonth as u32,
            st.wDay as u32,
            st.wHour as u32,
            st.wMinute as u32,
            st.wSecond as u32,
        )
    };
    #[cfg(not(target_os = "windows"))]
    let (y, mo, d, h, mi, s) = {
        let ms = now_ms();
        let secs = (ms / 1000) as i64;
        let days = secs.div_euclid(86_400);
        let rem = secs.rem_euclid(86_400) as u32;
        let z = days + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = (z - era * 146_097) as u32;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe as i32 + era as i32 * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = if m <= 2 { y + 1 } else { y };
        (y, m, d, rem / 3600, (rem % 3600) / 60, rem % 60)
    };
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

/// 把任意文本清理为可用作文件名的片段（去掉 Windows 非法字符与首尾空白）。
fn sanitize_file_part(s: &str, fallback: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.chars().take(60).collect()
    }
}

/// 生成不覆盖已有文件的路径：`dir/<stem>.txt`，重复时追加 `-2`、`-3`。
fn unique_txt_path(dir: &Path, stem: &str) -> PathBuf {
    let mut path = dir.join(format!("{stem}.txt"));
    if !path.exists() {
        return path;
    }
    for n in 2..1000 {
        path = dir.join(format!("{stem}-{n}.txt"));
        if !path.exists() {
            return path;
        }
    }
    path
}

fn item_export_text(item: &ClipItem) -> String {
    let name = item.name.trim();
    let text = item.text.trim();
    match item.kind {
        ClipKind::Text => {
            if name.is_empty() {
                text.to_string()
            } else {
                format!("{name}\t{text}")
            }
        }
        _ => {
            let display = item.display_text();
            if name.is_empty() {
                display
            } else {
                format!("{name}\t{display}")
            }
        }
    }
}

/// 把指定分组导出为 txt：文件名为 `分组名-时间戳.txt`，保存到 `dir` 目录。
pub fn export_group_txt(root: &Path, group_id: &str, dir: &Path) -> Result<PathBuf, String> {
    let _guard = lock();
    let groups = read_groups_unlocked(root);
    let group = groups
        .iter()
        .find(|g| g.id == group_id)
        .ok_or_else(|| "分组不存在".to_string())?;
    let items = read_items_unlocked(root, group_id);
    std::fs::create_dir_all(dir).map_err(|e| format!("无法创建导出目录：{e}"))?;
    let stem = format!(
        "{}-{}",
        sanitize_file_part(&group.name, "分组"),
        timestamp_now()
    );
    let path = unique_txt_path(dir, &stem);
    let mut content = String::new();
    for item in &items {
        content.push_str(&item_export_text(item));
        content.push_str("\r\n");
    }
    std::fs::write(&path, content).map_err(|e| format!("写入导出文件失败：{e}"))?;
    Ok(path)
}

/// 把单条记录导出为 txt：文件名为 `名称(或标题)-时间戳.txt`，保存到 `dir` 目录。
pub fn export_item_txt(
    root: &Path,
    group_id: &str,
    item_id: &str,
    dir: &Path,
) -> Result<PathBuf, String> {
    let _guard = lock();
    let items = read_items_unlocked(root, group_id);
    let item = items
        .iter()
        .find(|i| i.id == item_id)
        .ok_or_else(|| "条目不存在".to_string())?;
    std::fs::create_dir_all(dir).map_err(|e| format!("无法创建导出目录：{e}"))?;
    let title = if item.name.trim().is_empty() {
        item.display_text()
    } else {
        item.name.clone()
    };
    let stem = format!(
        "{}-{}",
        sanitize_file_part(&title, "快捷短语"),
        timestamp_now()
    );
    let path = unique_txt_path(dir, &stem);
    let mut content = String::new();
    if !item.name.trim().is_empty() {
        content.push_str(item.name.trim());
        content.push_str("\r\n");
    }
    content.push_str(item.text.trim());
    content.push_str("\r\n");
    std::fs::write(&path, content).map_err(|e| format!("写入导出文件失败：{e}"))?;
    Ok(path)
}

/// 向指定分组添加自定义短语（文本条目，置顶保存，不参与「清除剪贴板」）。
pub fn add_phrase(root: &Path, group_id: &str, text: &str) -> Result<ClipItem, String> {
    add_named_phrase(root, group_id, "", text)
}

/// 添加带名称的快捷短语：`name` 为短语名称，`content` 为短语内容。
pub fn add_named_phrase(
    root: &Path,
    group_id: &str,
    name: &str,
    content: &str,
) -> Result<ClipItem, String> {
    let text = content.trim();
    if text.is_empty() {
        return Err("短语内容不能为空".into());
    }
    let _guard = lock();
    let groups = read_groups_unlocked(root);
    if !groups.iter().any(|g| g.id == group_id) {
        return Err("分组不存在".into());
    }
    let mut items = read_items_unlocked(root, group_id);
    let id = next_item_id("phrase", &items);
    let item = ClipItem {
        id,
        kind: ClipKind::Text,
        text: text.to_string(),
        name: name.trim().to_string(),
        image_path: String::new(),
        pinned: true,
        created_at: now_ms(),
        ..Default::default()
    };
    items.insert(0, item.clone());
    write_items_unlocked(root, group_id, &items)?;
    Ok(item)
}

/// 修改快捷短语的名称与内容（名称可为空；内容不能为空）。
pub fn update_phrase(
    root: &Path,
    group_id: &str,
    item_id: &str,
    name: &str,
    content: &str,
) -> Result<ClipItem, String> {
    let text = content.trim();
    if text.is_empty() {
        return Err("短语内容不能为空".into());
    }
    let _guard = lock();
    let mut items = read_items_unlocked(root, group_id);
    let Some(item) = items.iter_mut().find(|i| i.id == item_id) else {
        return Err("条目不存在".into());
    };
    item.name = name.trim().to_string();
    item.text = text.to_string();
    item.pinned = true;
    let updated = item.clone();
    write_items_unlocked(root, group_id, &items)?;
    Ok(updated)
}

/// 删除指定分组中的某一条目（同时删除其图片文件）。
pub fn remove_item(root: &Path, group_id: &str, item_id: &str) -> Result<(), String> {
    let _guard = lock();
    let mut items = read_items_unlocked(root, group_id);
    let Some(pos) = items.iter().position(|i| i.id == item_id) else {
        return Err("条目不存在".into());
    };
    let removed = items.remove(pos);
    remove_image_unlocked(root, &removed);
    write_items_unlocked(root, group_id, &items)
}

/// 批量删除指定分组中的若干条目（同时删除对应图片文件），返回实际删除数量。
pub fn remove_items(root: &Path, group_id: &str, item_ids: &[String]) -> Result<usize, String> {
    if item_ids.is_empty() {
        return Ok(0);
    }
    let _guard = lock();
    let mut items = read_items_unlocked(root, group_id);
    let before = items.len();
    let mut removed = Vec::new();
    items.retain(|item| {
        if item_ids.iter().any(|id| id == &item.id) {
            removed.push(item.clone());
            false
        } else {
            true
        }
    });
    let count = before - items.len();
    if count == 0 {
        return Ok(0);
    }
    for item in &removed {
        remove_image_unlocked(root, item);
    }
    write_items_unlocked(root, group_id, &items)?;
    Ok(count)
}

/// 把条目复制到另一个分组（值复制而非引用：图片文件独立复制，删除互不影响）。
pub fn add_item_copy(
    root: &Path,
    from_group: &str,
    item_id: &str,
    to_group: &str,
) -> Result<ClipItem, String> {
    let _guard = lock();
    let groups = read_groups_unlocked(root);
    if !groups.iter().any(|g| g.id == to_group) {
        return Err("目标分组不存在".into());
    }
    let from_items = read_items_unlocked(root, from_group);
    let Some(src) = from_items.iter().find(|i| i.id == item_id).cloned() else {
        return Err("源条目不存在".into());
    };
    let mut target_items = read_items_unlocked(root, to_group);
    let new_id = next_item_id("copy", &target_items);
    let mut copied = src.clone();
    copied.id = new_id.clone();
    copied.created_at = now_ms();
    // 添加到分组后作为快捷短语展示：名称固定取内容前 10 个字符。
    copied.name = src
        .display_text()
        .chars()
        .take(10)
        .collect::<String>()
        .trim()
        .to_string();
    if !src.image_path.trim().is_empty() {
        let Some(src_path) = image_full_path(root, &src) else {
            return Err("源图片路径无效".into());
        };
        let bytes = std::fs::read(&src_path).map_err(|e| format!("读取源图片失败：{e}"))?;
        let dir = images_dir(root, to_group);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let file_name = format!("{new_id}.bmp");
        let dst_path = dir.join(&file_name);
        std::fs::write(&dst_path, &bytes).map_err(|e| format!("写入图片副本失败：{e}"))?;
        copied.image_path = format!("{}/images/{file_name}", sanitize_id(to_group));
    }
    target_items.insert(0, copied.clone());
    write_items_unlocked(root, to_group, &target_items)?;
    Ok(copied)
}

/// 清除剪贴板自动记录的历史：仅移除默认分组中未置顶的条目，
/// 不修改分组结构、其他分组内容与所有自定义短语。
pub fn clear_history(root: &Path) -> Result<usize, String> {
    let _guard = lock();
    let items = read_items_unlocked(root, DEFAULT_GROUP_ID);
    let mut kept = Vec::new();
    let mut removed = 0usize;
    for item in items {
        if item.pinned {
            kept.push(item);
        } else {
            remove_image_unlocked(root, &item);
            removed += 1;
        }
    }
    if removed > 0 || !kept.is_empty() {
        write_items_unlocked(root, DEFAULT_GROUP_ID, &kept)?;
    }
    Ok(removed)
}

/// 清空默认分组的剪贴板历史文件并返回统计数据（供界面提示使用）。
/// 历史条数缓存：按数据文件的修改时间与长度校验，设置页每帧渲染时无需重复解析 JSON。
static HISTORY_COUNT_CACHE: Mutex<Option<(PathBuf, std::time::SystemTime, u64, usize)>> =
    Mutex::new(None);

pub fn history_count(root: &Path) -> usize {
    let _guard = lock();
    let path = items_file(root, DEFAULT_GROUP_ID);
    let meta = match std::fs::metadata(&path) {
        Ok(m) => m,
        Err(_) => return 0,
    };
    let (mtime, len) = match (meta.modified(), meta.len()) {
        (Ok(t), len) => (t, len),
        (Err(_), _) => {
            return read_items_unlocked(root, DEFAULT_GROUP_ID)
                .iter()
                .filter(|i| !i.pinned)
                .count();
        }
    };
    if let Ok(cache) = HISTORY_COUNT_CACHE.lock() {
        if let Some((cpath, cmtime, clen, count)) = cache.as_ref() {
            if cpath == &path && *cmtime == mtime && *clen == len {
                return *count;
            }
        }
    }
    let count = read_items_unlocked(root, DEFAULT_GROUP_ID)
        .iter()
        .filter(|i| !i.pinned)
        .count();
    if let Ok(mut cache) = HISTORY_COUNT_CACHE.lock() {
        *cache = Some((path, mtime, len, count));
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "wanx-clip-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ))
    }

    #[test]
    fn capture_dedupes_against_previous_and_keeps_all_history() {
        let root = temp_root("capture");
        ensure_layout(&root).unwrap();
        for i in 0..5 {
            push_capture(
                &root,
                ClipItem {
                    id: format!("cap_{i}"),
                    kind: ClipKind::Text,
                    text: format!("text-{i}"),
                    name: String::new(),
                    image_path: String::new(),
                    pinned: false,
                    created_at: i as u64,
                    ..Default::default()
                },
            )
            .unwrap();
        }
        // 存储不再按最大显示数量裁剪：5 条全部保留。
        let items = load_items(&root, DEFAULT_GROUP_ID);
        assert_eq!(items.len(), 5);
        assert_eq!(items[0].text, "text-4");
        assert_eq!(items[4].text, "text-0");
        // 与上一条一致：不重复记录，列表不变。
        let wrote = push_capture(
            &root,
            ClipItem {
                id: "cap_dup_last".into(),
                kind: ClipKind::Text,
                text: "text-4".into(),
                name: String::new(),
                image_path: String::new(),
                pinned: false,
                created_at: 99,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!wrote);
        let items = load_items(&root, DEFAULT_GROUP_ID);
        assert_eq!(items.len(), 5);
        assert_eq!(items[0].id, "cap_4");
        // 与上一条不一致（即便是更早出现过的内容）：正常写入并排到最前。
        let wrote = push_capture(
            &root,
            ClipItem {
                id: "cap_dup".into(),
                kind: ClipKind::Text,
                text: "text-3".into(),
                name: String::new(),
                image_path: String::new(),
                pinned: false,
                created_at: 100,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(wrote);
        let items = load_items(&root, DEFAULT_GROUP_ID);
        assert_eq!(items.len(), 6);
        assert_eq!(items[0].id, "cap_dup");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn groups_phrases_copy_and_clear_history() {
        let root = temp_root("groups");
        let groups = ensure_layout(&root).unwrap();
        assert_eq!(groups[0].id, DEFAULT_GROUP_ID);
        assert_eq!(groups[0].name, DEFAULT_GROUP_NAME);
        let g = add_group(&root, "工作").unwrap();
        assert_eq!(g.name, "工作");

        add_phrase(&root, DEFAULT_GROUP_ID, "我的常用邮箱").unwrap();
        add_named_phrase(&root, &g.id, "签名", "—— 张三").unwrap();
        let renamed = rename_group(&root, &g.id, "办公").unwrap();
        assert_eq!(renamed.name, "办公");
        assert!(rename_group(&root, &g.id, "  ").is_err());
        assert!(rename_group(&root, &g.id, DEFAULT_GROUP_NAME).is_err());
        let gid = g.id.clone();
        let updated = update_phrase(
            &root,
            &gid,
            &load_items(&root, &gid)[0].id,
            "签名2",
            "新的内容",
        )
        .unwrap();
        assert_eq!(updated.name, "签名2");
        assert_eq!(updated.text, "新的内容");

        push_capture(
            &root,
            ClipItem {
                id: "cap_1".into(),
                kind: ClipKind::Text,
                text: "hello".into(),
                name: String::new(),
                image_path: String::new(),
                pinned: false,
                created_at: 1,
                ..Default::default()
            },
        )
        .unwrap();

        // 导出分组与单条记录为 txt。
        let out_dir = temp_root("export");
        let group_file = export_group_txt(&root, &gid, &out_dir).unwrap();
        assert!(group_file.exists());
        let text = std::fs::read_to_string(&group_file).unwrap();
        assert!(text.contains("签名2\t新的内容"));
        assert!(
            group_file
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("办公-")
        );
        let item_file = export_item_txt(&root, &gid, &updated.id, &out_dir).unwrap();
        assert!(item_file.exists());
        let item_text = std::fs::read_to_string(&item_file).unwrap();
        assert!(item_text.contains("新的内容"));
        let _ = std::fs::remove_dir_all(&out_dir);

        // 复制到其他分组：值复制。
        add_item_copy(&root, DEFAULT_GROUP_ID, "cap_1", &gid).unwrap();
        let copied = load_items(&root, &gid);
        assert_eq!(copied.len(), 2);
        assert_eq!(copied[0].text, "hello");
        assert_ne!(copied[0].id, "cap_1");

        // 清除剪贴板：仅默认分组未置顶条目被删，短语与其它分组保留。
        let removed = clear_history(&root).unwrap();
        assert_eq!(removed, 1);
        let default_items = load_items(&root, DEFAULT_GROUP_ID);
        assert_eq!(default_items.len(), 1);
        assert!(default_items[0].pinned);
        assert_eq!(load_items(&root, &gid).len(), 2);

        // 删除分组：目录一并清理，默认分组不可删除。
        assert!(delete_group(&root, DEFAULT_GROUP_ID).is_err());
        delete_group(&root, &gid).unwrap();
        assert!(!group_dir(&root, &gid).exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_item_without_media_fields_deserializes_and_infers_info() {
        let json = r#"{
            "id": "cap_old",
            "kind": "image",
            "text": "图片 1920×1080",
            "name": "",
            "image_path": "default/images/img_001.bmp",
            "pinned": false,
            "created_at": 1
        }"#;
        let item: ClipItem = serde_json::from_str(json).unwrap();
        assert!(item.paths.is_empty());
        assert!(item.media.is_none());
        let meta = item.media_info();
        assert_eq!(meta.width, 1920);
        assert_eq!(meta.height, 1080);
        assert_eq!(meta.file_name, "img_001.bmp");
        assert_eq!(item.thumb_path(Path::new("/unused")).map(|_| ()), None);
    }

    #[test]
    fn media_and_paths_roundtrip_in_items_json() {
        let root = temp_root("media-json");
        ensure_layout(&root).unwrap();
        let item = ClipItem {
            id: "cap_video".into(),
            kind: ClipKind::Video,
            text: "D:\\videos\\demo.mp4".into(),
            paths: vec!["D:\\videos\\demo.mp4".into(), "D:\\videos\\b.mp4".into()],
            media: Some(ClipMediaMeta {
                file_name: "demo.mp4".into(),
                width: 3840,
                height: 2160,
                duration_secs: 75,
            }),
            created_at: 1,
            ..Default::default()
        };
        push_capture(&root, item.clone()).unwrap();
        let loaded = load_items(&root, DEFAULT_GROUP_ID);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0], item);
        assert_eq!(loaded[0].media_info().duration_secs, 75);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_default_group_name_is_migrated() {
        let root = temp_root("legacy");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            groups_file(&root),
            r#"{"groups":[{"id":"default","name":"默认"}]}"#,
        )
        .unwrap();
        let groups = ensure_layout(&root).unwrap();
        assert_eq!(groups[0].name, DEFAULT_GROUP_NAME);
        let saved = std::fs::read_to_string(groups_file(&root)).unwrap();
        assert!(saved.contains(DEFAULT_GROUP_NAME));
    }

    #[test]
    fn copied_image_is_independent() {
        let root = temp_root("image");
        ensure_layout(&root).unwrap();
        let g = add_group(&root, "图片").unwrap();
        let src_img = images_dir(&root, DEFAULT_GROUP_ID).join("cap_img.bmp");
        std::fs::create_dir_all(src_img.parent().unwrap()).unwrap();
        std::fs::write(&src_img, b"BMfake-image-bytes").unwrap();
        push_capture(
            &root,
            ClipItem {
                id: "cap_img".into(),
                kind: ClipKind::Image,
                text: "图片 10×10".into(),
                name: String::new(),
                image_path: format!("{DEFAULT_GROUP_ID}/images/cap_img.bmp"),
                pinned: false,
                created_at: 1,
                ..Default::default()
            },
        )
        .unwrap();
        let copied = add_item_copy(&root, DEFAULT_GROUP_ID, "cap_img", &g.id).unwrap();
        let copied_path = root.join(&copied.image_path);
        assert!(copied_path.exists());
        assert_ne!(copied_path, src_img);
        // 删除原条目后副本仍存在。
        remove_item(&root, DEFAULT_GROUP_ID, "cap_img").unwrap();
        assert!(!src_img.exists());
        assert!(copied_path.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn copied_item_name_takes_first_ten_chars_and_batch_remove_works() {
        let root = temp_root("copy-name");
        ensure_layout(&root).unwrap();
        let g = add_group(&root, "收藏").unwrap();
        let long_text = "一二三四五六七八九十十一";
        push_capture(
            &root,
            ClipItem {
                id: "cap_long".into(),
                kind: ClipKind::Text,
                text: long_text.into(),
                name: String::new(),
                image_path: String::new(),
                pinned: false,
                created_at: 1,
                ..Default::default()
            },
        )
        .unwrap();
        let copied = add_item_copy(&root, DEFAULT_GROUP_ID, "cap_long", &g.id).unwrap();
        assert_eq!(copied.name, "一二三四五六七八九十");

        // 批量删除：只删除指定条目，其余保留。
        let moved = add_item_copy(&root, DEFAULT_GROUP_ID, "cap_long", &g.id).unwrap();
        let removed =
            remove_items(&root, &g.id, &[copied.id.clone(), "not-exist".to_string()]).unwrap();
        assert_eq!(removed, 1);
        let left = load_items(&root, &g.id);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].id, moved.id);
        let _ = std::fs::remove_dir_all(&root);
    }
}
