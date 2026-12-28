//! 快速启动器条目索引、开始菜单枚举与文件搜索。
//!
//! 开始菜单与搜索目录索引持久化在 `<缓存根目录>/wanx-launcher/index`
//! （缓存根目录默认位于程序运行目录的 `cache`），
//! 启动时优先复用磁盘缓存，过期或缺失时再扫描并在后台刷新。

use crate::cache::{self, FileEntry, FileIndex};
use crate::pinyin;
use crate::settings::LauncherSettings;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuiltinCommand {
    OpenSettings,
    QuitApp,
    OpenConfigFile,
    OpenConfigDir,
    RefreshIndex,
    HideLauncher,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LauncherAction {
    Builtin(BuiltinCommand),
    Open(String),
    /// 复制纯文本结果（算式计算结果）。
    CopyText(String),
    /// 执行命令行（`>` 前缀触发，交给系统命令行解释器）。
    RunCommand(String),
}

#[derive(Debug, Clone)]
pub struct LauncherItem {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub keywords: String,
    /// 所属选项卡 id：quick / apps / commands / files / content。
    pub tab: String,
    /// 结果右侧标签。
    pub tag: String,
    /// 索引阶段预生成的中文拼音首字母检索键；查询时直接匹配，不即时计算。
    pub initials: String,
    /// 索引阶段预生成的中文全拼检索键（含多音字变体）；查询时直接匹配。
    pub full_pinyin: Vec<String>,
    pub action: LauncherAction,
}

/// 开始菜单应用条目：`name` 为本地化显示名，`path` 为启动目标
/// （快捷方式 / 可执行文件路径、`shell:AppsFolder\...` 或 URL）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartMenuApp {
    pub name: String,
    pub path: String,
}

/// 开始菜单应用内存缓存（携带建立时间，用于判断是否需要后台刷新）。
#[derive(Clone)]
struct StartMenuSnapshot {
    apps: Arc<Vec<StartMenuApp>>,
    built_at: u64,
}

static START_MENU_CACHE: OnceLock<RwLock<StartMenuSnapshot>> = OnceLock::new();
static START_MENU_REFRESHING: AtomicBool = AtomicBool::new(false);

/// 后台线程结束时复位防重入标记（即使线程创建失败或发生 panic 也不会卡住）。
struct FlagReset(&'static AtomicBool);
impl Drop for FlagReset {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn scan_start_menu_snapshot() -> StartMenuSnapshot {
    let apps = scan_start_menu_apps();
    cache::save_start_menu(&apps);
    StartMenuSnapshot {
        apps: Arc::new(apps),
        built_at: cache::now_secs(),
    }
}

fn load_or_scan_start_menu() -> StartMenuSnapshot {
    if let Some(idx) = cache::load_start_menu() {
        // 统一文件路径分隔符：旧缓存可能含混合分隔符（`Microsoft/Windows/...`），
        // 这类路径可被文件 API 接受，但 Shell 图标提取与部分外壳接口要求反斜杠。
        let apps = idx
            .apps
            .into_iter()
            .map(|mut app| {
                app.path = normalize_target(&app.path);
                app
            })
            .collect();
        return StartMenuSnapshot {
            apps: Arc::new(apps),
            built_at: idx.built_at,
        };
    }
    scan_start_menu_snapshot()
}

/// 后台重建过期的开始菜单索引；期间继续使用旧索引，避免阻塞 UI。
fn refresh_start_menu_in_background() {
    if START_MENU_REFRESHING.swap(true, Ordering::AcqRel) {
        return;
    }
    let guard = FlagReset(&START_MENU_REFRESHING);
    let _ = std::thread::Builder::new()
        .name("wanx-start-menu-refresh".into())
        .spawn(move || {
            let _guard = guard;
            let fresh = scan_start_menu_snapshot();
            if let Some(lock) = START_MENU_CACHE.get() {
                if let Ok(mut g) = lock.write() {
                    *g = fresh;
                }
            }
        });
}

fn cached_start_menu_apps() -> Arc<Vec<StartMenuApp>> {
    let lock = START_MENU_CACHE.get_or_init(|| RwLock::new(load_or_scan_start_menu()));
    let snapshot = lock.read().ok().map(|g| g.clone());
    let Some(snapshot) = snapshot else {
        return Arc::new(Vec::new());
    };
    if cache::now_secs().saturating_sub(snapshot.built_at) >= cache::START_MENU_TTL_SECS {
        refresh_start_menu_in_background();
    }
    snapshot.apps.clone()
}

/// 显式刷新开始菜单缓存（设置页「重建应用索引」、启动器「刷新索引」调用）。
/// 同时清空文件索引与图标路径记忆，让后续查询使用最新数据。
pub fn refresh_start_menu_cache() {
    let fresh = scan_start_menu_snapshot();
    if let Some(lock) = START_MENU_CACHE.get() {
        if let Ok(mut g) = lock.write() {
            *g = fresh;
        }
    } else {
        let _ = START_MENU_CACHE.set(RwLock::new(fresh));
    }
    reset_file_index();
    wanx_ui::win32::clear_app_icon_memo();
}

/// 图标后台提取队列：未缓存的目标入队后由单个工作线程按序提取并写入 PNG 缓存。
/// 分为「当前界面可见」优先队列与后台预热队列：优先队列的元素仅提升一次，
/// 避免渲染路径每帧重复调整队列造成 O(n²) 开销。
struct IconQueue {
    /// 高优先级（当前可见结果）元素：(小写键, 原始目标)。
    priority: VecDeque<(String, String)>,
    /// 后台预热元素：(小写键, 原始目标)。
    warm: VecDeque<(String, String)>,
    /// 两个队列全部已入队目标的键。
    queued: HashSet<String>,
    /// 已位于 priority 队列的键，用于避免重复提升。
    prioritized: HashSet<String>,
}

static ICON_QUEUE: OnceLock<Mutex<IconQueue>> = OnceLock::new();
static ICON_WORKER_RUNNING: AtomicBool = AtomicBool::new(false);
/// 有新图标 PNG 生成，供主循环触发重绘以显示图标。
static ICONS_DIRTY: AtomicBool = AtomicBool::new(false);

fn icon_queue() -> &'static Mutex<IconQueue> {
    ICON_QUEUE.get_or_init(|| {
        Mutex::new(IconQueue {
            priority: VecDeque::new(),
            warm: VecDeque::new(),
            queued: HashSet::new(),
            prioritized: HashSet::new(),
        })
    })
}

fn icon_queue_key(target: &str) -> String {
    target.trim().trim_matches('"').to_ascii_lowercase()
}

/// 主循环轮询：自上次调用以来是否有新图标生成（读取后清除标记）。
pub fn take_icons_dirty() -> bool {
    ICONS_DIRTY.swap(false, Ordering::AcqRel)
}

/// 仅查看是否存在未消费的图标更新标记（不改变状态），供主循环空闲时跳过调度。
pub fn icons_dirty_pending() -> bool {
    ICONS_DIRTY.load(Ordering::Acquire)
}

/// 标记图标状态已变更（如缓存目录迁移后清空了路径记忆），通知主循环触发重绘。
pub fn mark_icons_dirty() {
    ICONS_DIRTY.store(true, Ordering::Release);
}

/// 为界面渲染获取图标路径：仅使用已缓存结果，未命中时转入后台提取队列并返回 None。
/// 该路径绝不执行 Shell 提取，保证输入与重绘不被图标提取阻塞。
pub fn icon_for_render(target: &str) -> Option<String> {
    if let Some(path) = wanx_ui::win32::app_icon_cached_png(target) {
        return Some(path);
    }
    if !wanx_ui::win32::app_icon_cached(target) {
        // 当前渲染可见的结果优先提取，避免排在数百个预热条目之后。
        enqueue_icon(target, true);
    }
    None
}

/// 目标入队：`priority` 为 true 时优先提取（当前界面可见的结果），否则排入预热队列末尾。
fn enqueue_icon(target: &str, priority: bool) {
    let key = icon_queue_key(target);
    if key.is_empty() {
        return;
    }
    let mut start_worker = false;
    if let Ok(mut q) = icon_queue().lock() {
        if q.queued.contains(&key) {
            // 已在队列：若属于后台预热且当前界面可见，则提升到优先队列（每个目标最多一次）。
            if priority && !q.prioritized.contains(&key) {
                if let Some(pos) = q.warm.iter().position(|(k, _)| k == &key) {
                    if let Some(entry) = q.warm.remove(pos) {
                        q.prioritized.insert(key.clone());
                        q.priority.push_back(entry);
                    }
                }
            }
        } else {
            q.queued.insert(key.clone());
            let entry = (key.clone(), target.to_string());
            if priority {
                q.prioritized.insert(key);
                q.priority.push_back(entry);
            } else {
                q.warm.push_back(entry);
            }
            start_worker = true;
        }
    }
    if start_worker {
        ensure_icon_worker();
    }
}

fn dequeue_icon() -> Option<String> {
    let Ok(mut q) = icon_queue().lock() else {
        return None;
    };
    let entry = if let Some(entry) = q.priority.pop_front() {
        entry
    } else {
        q.warm.pop_front()?
    };
    q.queued.remove(&entry.0);
    q.prioritized.remove(&entry.0);
    Some(entry.1)
}

/// 后台预热应用图标缓存：把未处理的目标加入队列并启动工作线程在后台逐个提取，
/// 已处理过的目标命中进程内记忆会立即跳过，可安全重复调用。
/// 接受字符串切片或迭代器，调用方无需为预热额外收集/克隆目标列表。
pub fn warm_icons_in_background<I, S>(targets: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut added = false;
    for target in targets {
        let target = target.as_ref();
        let key = icon_queue_key(target);
        if key.is_empty() || wanx_ui::win32::app_icon_cached(target) {
            continue;
        }
        let Ok(mut q) = icon_queue().lock() else {
            continue;
        };
        if !q.queued.contains(&key) {
            q.queued.insert(key.clone());
            q.warm.push_back((key, target.to_string()));
            added = true;
        }
    }
    if added {
        ensure_icon_worker();
    }
}

/// 启动图标提取工作线程（若尚未运行）：单线程按队列顺序提取，全部完成后清理过期图标。
fn ensure_icon_worker() {
    if ICON_WORKER_RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("wanx-icon-warm".into())
        .spawn(|| {
            loop {
                let Some(target) = dequeue_icon() else {
                    break;
                };
                if wanx_ui::win32::app_icon_cached(&target) {
                    continue;
                }
                if wanx_ui::win32::app_icon_png(&target).is_some() {
                    ICONS_DIRTY.store(true, Ordering::Release);
                }
            }
            ICON_WORKER_RUNNING.store(false, Ordering::Release);
            // 与入队竞态兜底：退出前若又有新目标入队，则重新拉起工作线程。
            let pending = icon_queue()
                .lock()
                .map(|q| !q.priority.is_empty() || !q.warm.is_empty())
                .unwrap_or(false);
            if pending {
                ensure_icon_worker();
            }
            let _ = cache::prune_old_icons(cache::ICON_MAX_AGE_SECS);
        });
    if spawned.is_err() {
        ICON_WORKER_RUNNING.store(false, Ordering::Release);
    }
}

/// 供设置界面「从开始菜单添加」使用的应用清单（直接复用缓存）。
pub fn start_menu_apps() -> Vec<StartMenuApp> {
    (*cached_start_menu_apps()).clone()
}

/// 规范化启动目标：文件路径统一为反斜杠；`shell:` / URL 形式保持原样。
fn normalize_target(target: &str) -> String {
    let t = target.trim();
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("shell:") || lower.starts_with("http://") || lower.starts_with("https://")
    {
        t.to_string()
    } else {
        t.replace('/', "\\")
    }
}

fn is_absolute_path(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
        || s.starts_with("\\\\")
        || s.starts_with("//")
}

/// 将 AppsFolder 解析名转为可启动目标：
/// - URL（开始菜单中的网页链接）直接使用；
/// - 绝对路径（未打包 Win32 应用）直接使用可执行文件路径；
/// - 其余（UWP/MSIX AUMID、Chrome 应用、系统工具等）使用 `shell:AppsFolder\<解析名>`。
fn apps_folder_target(parse: &str) -> String {
    let lower = parse.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return parse.to_string();
    }
    if is_absolute_path(parse) {
        return parse.replace('/', "\\");
    }
    format!("shell:AppsFolder\\{parse}")
}

/// 扫描开始菜单全部应用：优先枚举 `shell:AppsFolder`（覆盖 Win32、UWP/MSIX 与系统工具，
/// 并带本地化显示名）；枚举失败时回退到直接扫描开始菜单目录快捷方式。
fn scan_start_menu_apps() -> Vec<StartMenuApp> {
    let mut apps: Vec<StartMenuApp> = Vec::new();
    let mut seen_targets: HashSet<String> = HashSet::new();
    let mut seen_names: HashSet<String> = HashSet::new();

    for (name, parse) in wanx_ui::win32::apps_folder_entries() {
        let name = name.trim().to_string();
        let parse = parse.trim();
        if name.is_empty() || parse.is_empty() {
            continue;
        }
        let target = apps_folder_target(parse);
        let target_key = target.to_ascii_lowercase();
        let name_key = name.to_ascii_lowercase();
        if target_key.is_empty() || !seen_targets.insert(target_key) || !seen_names.insert(name_key)
        {
            continue;
        }
        apps.push(StartMenuApp { name, path: target });
    }

    if apps.is_empty() {
        for path in scan_start_menu_paths() {
            let name = file_stem(&path);
            if name.is_empty() {
                continue;
            }
            let target = normalize_target(&path.to_string_lossy());
            let target_key = target.to_ascii_lowercase();
            let name_key = name.to_ascii_lowercase();
            if !seen_targets.insert(target_key) || !seen_names.insert(name_key) {
                continue;
            }
            apps.push(StartMenuApp { name, path: target });
        }
    }

    apps.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.path.cmp(&b.path))
    });
    apps
}

pub fn build_index(settings: &LauncherSettings) -> Vec<LauncherItem> {
    let mut items = Vec::new();

    // 第一项「快速启动」固定项：开始菜单项目或自选应用程序。
    for (i, quick) in settings.quick_items.iter().enumerate() {
        if quick.name.trim().is_empty() || quick.target.trim().is_empty() {
            continue;
        }
        items.push(LauncherItem {
            id: format!("quick-{i}"),
            title: quick.name.clone(),
            subtitle: quick.target.clone(),
            keywords: "快速启动 固定".into(),
            initials: pinyin::initials(&quick.name),
            full_pinyin: pinyin::full_pinyin(&quick.name),
            tab: "quick".into(),
            tag: "快速启动".into(),
            action: LauncherAction::Open(quick.target.clone()),
        });
    }

    let builtins: &[(&str, &str, &str, BuiltinCommand)] = &[
        (
            "打开设置",
            "WanxTools · 配置界面",
            "wanxtools settings 配置 设置 偏好",
            BuiltinCommand::OpenSettings,
        ),
        (
            "退出 WanxTools",
            "关闭主进程",
            "wanxtools quit exit 退出 关闭",
            BuiltinCommand::QuitApp,
        ),
        (
            "打开配置文件",
            "config.json",
            "wanxtools config 配置 文件",
            BuiltinCommand::OpenConfigFile,
        ),
        (
            "打开配置目录",
            "WanxTools 配置文件夹",
            "wanxtools config dir 配置 目录",
            BuiltinCommand::OpenConfigDir,
        ),
        (
            "刷新索引",
            "重新扫描开始菜单与文件",
            "refresh 刷新 索引",
            BuiltinCommand::RefreshIndex,
        ),
        (
            "隐藏启动器",
            "关闭当前面板",
            "hide 隐藏",
            BuiltinCommand::HideLauncher,
        ),
    ];
    for (i, (title, subtitle, kw, cmd)) in builtins.iter().enumerate() {
        items.push(LauncherItem {
            id: format!("builtin-{i}"),
            title: (*title).into(),
            subtitle: (*subtitle).into(),
            keywords: (*kw).into(),
            initials: pinyin::initials(title),
            full_pinyin: pinyin::full_pinyin(title),
            tab: "commands".into(),
            tag: "命令".into(),
            action: LauncherAction::Builtin(cmd.clone()),
        });
    }

    for (i, cmd) in settings.custom_commands.iter().enumerate() {
        if cmd.name.trim().is_empty() || cmd.target.trim().is_empty() {
            continue;
        }
        let tab = if cmd.tab == "files" {
            "files"
        } else {
            "commands"
        };
        items.push(LauncherItem {
            id: format!("custom-{i}"),
            title: cmd.name.clone(),
            subtitle: cmd.target.clone(),
            keywords: cmd.keyword.clone(),
            initials: pinyin::initials(&cmd.name),
            full_pinyin: pinyin::full_pinyin(&cmd.name),
            tab: tab.into(),
            tag: if tab == "files" {
                "位置".into()
            } else {
                "命令".into()
            },
            action: LauncherAction::Open(cmd.target.clone()),
        });
    }

    if settings.scan_start_menu && settings.search_apps {
        let apps = cached_start_menu_apps();
        for (i, app) in apps.iter().enumerate() {
            items.push(LauncherItem {
                id: format!("app-{i}"),
                title: app.name.clone(),
                subtitle: app.path.clone(),
                keywords: String::new(),
                initials: pinyin::initials(&app.name),
                full_pinyin: pinyin::full_pinyin(&app.name),
                tab: "apps".into(),
                tag: "应用".into(),
                action: LauncherAction::Open(app.path.clone()),
            });
        }
    }
    items
}

/// 由启动历史构造条目（新的在前），仅归入「历史记录」选项卡。
pub fn history_items(settings: &LauncherSettings) -> Vec<LauncherItem> {
    settings
        .history
        .iter()
        .enumerate()
        .filter(|(_, h)| !h.title.trim().is_empty() && !h.target.trim().is_empty())
        .map(|(i, h)| LauncherItem {
            id: format!("history-{i}"),
            title: h.title.clone(),
            subtitle: h.target.clone(),
            keywords: "历史 记录 history".into(),
            initials: pinyin::initials(&h.title),
            full_pinyin: pinyin::full_pinyin(&h.title),
            tab: "history".into(),
            tag: "历史".into(),
            action: LauncherAction::Open(h.target.clone()),
        })
        .collect()
}

#[cfg(target_os = "windows")]
fn start_menu_roots() -> Vec<PathBuf> {
    // 开始菜单「所有应用」目录 + 固定到开始菜单的快捷方式目录。
    const PROGRAMS: [&str; 4] = ["Microsoft", "Windows", "Start Menu", "Programs"];
    const PINNED: [&str; 5] = [
        "Microsoft",
        "Internet Explorer",
        "Quick Launch",
        "User Pinned",
        "StartMenu",
    ];
    const IMPLICIT_PINNED: [&str; 5] = [
        "Microsoft",
        "Internet Explorer",
        "Quick Launch",
        "User Pinned",
        "ImplicitAppShortcuts",
    ];
    let mut roots = Vec::new();
    for var in ["APPDATA", "PROGRAMDATA"] {
        let Ok(base) = std::env::var(var) else {
            continue;
        };
        for parts in [&PROGRAMS[..], &PINNED[..], &IMPLICIT_PINNED[..]] {
            let mut p = PathBuf::from(&base);
            for part in parts {
                p = p.join(part);
            }
            roots.push(p);
        }
    }
    roots
}

#[cfg(not(target_os = "windows"))]
fn start_menu_roots() -> Vec<PathBuf> {
    vec![PathBuf::from("/usr/share/applications")]
}

fn scan_start_menu_paths() -> Vec<PathBuf> {
    const MAX_ITEMS: usize = 2000;
    let mut found: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for root in start_menu_roots() {
        if found.len() >= MAX_ITEMS {
            break;
        }
        walk_dir(&root, 0, &mut found, &mut seen, MAX_ITEMS);
    }
    found
}

fn walk_dir(
    dir: &Path,
    depth: usize,
    out: &mut Vec<PathBuf>,
    seen: &mut HashSet<String>,
    limit: usize,
) {
    if depth > 5 || out.len() >= limit {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    children.sort();
    for path in children {
        if out.len() >= limit {
            return;
        }
        if path.is_dir() {
            walk_dir(&path, depth + 1, out, seen, limit);
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let ext = ext.to_ascii_lowercase();
        if !matches!(ext.as_str(), "lnk" | "url" | "exe" | "bat" | "cmd") {
            continue;
        }
        let key = path
            .to_string_lossy()
            .replace('/', "\\")
            .to_ascii_lowercase();
        if key.is_empty() || !seen.contains(&key) {
            if seen.insert(key) {
                out.push(path);
            }
        }
    }
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string()
}

const TEXT_EXTENSIONS: &[&str] = &[
    "txt",
    "md",
    "markdown",
    "json",
    "toml",
    "yaml",
    "yml",
    "ini",
    "cfg",
    "conf",
    "xml",
    "csv",
    "log",
    "sql",
    "rs",
    "py",
    "js",
    "ts",
    "tsx",
    "jsx",
    "html",
    "htm",
    "css",
    "scss",
    "c",
    "h",
    "cpp",
    "hpp",
    "java",
    "go",
    "sh",
    "ps1",
    "bat",
    "cmd",
    "gitignore",
    "sln",
    "csproj",
    "rc",
];
const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "AppData",
    "$Recycle.Bin",
    "System Volume Information",
    "__pycache__",
    "venv",
    ".venv",
];

/// 搜索目录文件索引内存快照。
static FILE_INDEX_CACHE: OnceLock<RwLock<Option<Arc<FileIndex>>>> = OnceLock::new();
static FILE_INDEX_REFRESHING: AtomicBool = AtomicBool::new(false);

fn file_index_cache() -> &'static RwLock<Option<Arc<FileIndex>>> {
    FILE_INDEX_CACHE.get_or_init(|| RwLock::new(None))
}

/// 清空文件索引缓存（内存与磁盘），重建索引时调用。
fn reset_file_index() {
    if let Ok(mut g) = file_index_cache().write() {
        *g = None;
    }
    cache::remove_file_index();
}

/// 后台重建过期的搜索目录文件索引。
fn refresh_file_index_in_background(dirs: Vec<String>) {
    if FILE_INDEX_REFRESHING.swap(true, Ordering::AcqRel) {
        return;
    }
    let guard = FlagReset(&FILE_INDEX_REFRESHING);
    let _ = std::thread::Builder::new()
        .name("wanx-file-index".into())
        .spawn(move || {
            let _guard = guard;
            let entries = scan_file_index(&dirs);
            cache::save_file_index(&dirs, entries.clone());
            let fresh = Arc::new(FileIndex {
                version: cache::CACHE_VERSION,
                built_at: cache::now_secs(),
                dirs,
                entries,
            });
            if let Ok(mut g) = file_index_cache().write() {
                *g = Some(fresh);
            }
        });
}

/// 取得与当前搜索目录匹配的文件索引：内存 → 磁盘 → 同步扫描（调用方位于后台线程）。
fn current_file_index(dirs: &[String]) -> Arc<FileIndex> {
    if let Ok(g) = file_index_cache().read() {
        if let Some(idx) = g.as_ref() {
            if idx.dirs == dirs {
                let idx = idx.clone();
                let fresh = idx.is_fresh();
                drop(g);
                if !fresh {
                    refresh_file_index_in_background(dirs.to_vec());
                }
                return idx;
            }
        }
    }
    if let Some(idx) = cache::load_file_index(dirs) {
        let idx = Arc::new(idx);
        if let Ok(mut g) = file_index_cache().write() {
            *g = Some(idx.clone());
        }
        if !idx.is_fresh() {
            refresh_file_index_in_background(dirs.to_vec());
        }
        return idx;
    }
    let entries = scan_file_index(dirs);
    cache::save_file_index(dirs, entries.clone());
    let idx = Arc::new(FileIndex {
        version: cache::CACHE_VERSION,
        built_at: cache::now_secs(),
        dirs: dirs.to_vec(),
        entries,
    });
    if let Ok(mut g) = file_index_cache().write() {
        *g = Some(idx.clone());
    }
    idx
}

/// 扫描搜索目录生成文件索引：仅记录元数据，文件内容在搜索命中时按需读取。
fn scan_file_index(dirs: &[String]) -> Vec<FileEntry> {
    let mut out: Vec<FileEntry> = Vec::new();
    for dir in dirs {
        if out.len() >= cache::MAX_INDEX_ENTRIES {
            break;
        }
        let root = PathBuf::from(dir);
        if !root.is_dir() {
            continue;
        }
        scan_index_dir(&root, 0, &mut out);
    }
    out
}

fn scan_index_dir(dir: &Path, depth: usize, out: &mut Vec<FileEntry>) {
    if depth > cache::MAX_INDEX_DEPTH || out.len() >= cache::MAX_INDEX_ENTRIES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    children.sort();
    for path in children {
        if out.len() >= cache::MAX_INDEX_ENTRIES {
            return;
        }
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        if name.is_empty() {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            if name.starts_with('.') || SKIP_DIRS.iter().any(|skip| name.eq_ignore_ascii_case(skip))
            {
                continue;
            }
            scan_index_dir(&path, depth + 1, out);
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let size = meta.len();
        let is_text = size <= 1024 * 1024 && is_text_file(&name.to_ascii_lowercase());
        out.push(FileEntry {
            path: path.to_string_lossy().to_string(),
            initials: pinyin::initials(&name),
            full_pinyin: pinyin::full_pinyin(&name),
            name,
            size,
            is_text,
        });
    }
}

/// 在后台线程调用：基于持久化文件索引按文件名与文件内容搜索配置目录。
pub fn search_files(settings: &LauncherSettings, query: &str) -> Vec<LauncherItem> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty()
        || (!settings.search_filenames && !settings.search_contents)
        || settings.search_dirs.is_empty()
    {
        return Vec::new();
    }
    let started = Instant::now();
    let max_results = (settings.max_results * 4).max(24);
    let index = current_file_index(&settings.search_dirs);
    let mut out: Vec<LauncherItem> = Vec::new();
    let mut visited = 0usize;

    for entry in &index.entries {
        if out.len() >= max_results
            || visited >= 8000
            || started.elapsed() > Duration::from_millis(400)
        {
            break;
        }
        visited += 1;
        if settings.search_filenames
            && (contains_ignore_case_lower(&entry.name, &q)
                || subsequence_score(&entry.name, &q) > 0
                || ascii_letters_only(&q)
                    && (entry.initials.contains(&q)
                        || pinyin::full_pinyin_matches(&entry.full_pinyin, &q)))
        {
            out.push(LauncherItem {
                id: format!("file-{}", out.len()),
                title: entry.name.clone(),
                subtitle: entry.path.clone(),
                keywords: String::new(),
                initials: entry.initials.clone(),
                full_pinyin: entry.full_pinyin.clone(),
                tab: "files".into(),
                tag: "文件名".into(),
                action: LauncherAction::Open(entry.path.clone()),
            });
            continue;
        }
        if !settings.search_contents || !entry.is_text || entry.size > 1024 * 1024 {
            continue;
        }
        let Ok(bytes) = std::fs::read(&entry.path) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes).to_lowercase();
        if let Some(pos) = text.find(&q) {
            let snippet = content_snippet(&text, pos, q.len());
            out.push(LauncherItem {
                id: format!("content-{}", out.len()),
                title: entry.name.clone(),
                subtitle: format!("{} · {snippet}", entry.path),
                keywords: String::new(),
                initials: entry.initials.clone(),
                full_pinyin: entry.full_pinyin.clone(),
                tab: "content".into(),
                tag: "内容".into(),
                action: LauncherAction::Open(entry.path.clone()),
            });
        }
    }
    out
}

fn is_text_file(lower_name: &str) -> bool {
    let ext = lower_name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    TEXT_EXTENSIONS.contains(&ext)
}

fn content_snippet(text: &str, pos: usize, len: usize) -> String {
    let mut start = pos.saturating_sub(24);
    while start > 0 && !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (pos + len + 48).min(text.len());
    while end > start && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut s: String = text[start..end]
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    if start > 0 {
        s.insert_str(0, "…");
    }
    if end < text.len() {
        s.push('…');
    }
    if s.chars().count() > 72 {
        s = s.chars().take(72).collect();
    }
    s
}

/// 返回符合选项卡、搜索范围与关键字的结果下标，按匹配分数降序。
pub fn filter_items(
    items: &[Arc<LauncherItem>],
    query: &str,
    tab: &str,
    limit: usize,
    settings: &LauncherSettings,
) -> Vec<usize> {
    let q = query.trim().to_ascii_lowercase();
    let is_search = matches!(tab, "search" | "all");
    // 搜索选项卡中，快速启动固定的应用若与开始菜单应用指向同一目标，只保留开始菜单项，
    // 避免同一条目重复出现，也不对快速启动固定项做置顶加权。
    let app_items: Vec<(&str, &str)> = if is_search {
        items
            .iter()
            .filter(|it| it.tab == "apps")
            .filter_map(|it| match &it.action {
                LauncherAction::Open(t) => Some((it.title.as_str(), t.as_str())),
                _ => None,
            })
            .collect()
    } else {
        Vec::new()
    };
    let now = cache::now_secs();
    let mut scored: Vec<(i32, usize)> = Vec::with_capacity(limit.min(items.len()));
    for (ix, item) in items.iter().enumerate() {
        if !tab_allows(tab, item, &q, settings) {
            continue;
        }
        if !app_items.is_empty() && item.tab == "quick" {
            if let LauncherAction::Open(t) = &item.action {
                if app_items
                    .iter()
                    .any(|(title, target)| quick_matches_target(&item.title, t, title, target))
                {
                    continue;
                }
            }
        }
        let score = if q.is_empty() {
            if is_search {
                // 空查询：自然顺序（应用 → 自定义项 → 命令 → 文件），不置顶固定项。
                match item.tab.as_str() {
                    "apps" => 80,
                    "quick" => 70,
                    "commands" => 60,
                    "files" => 50,
                    "content" => 40,
                    _ => 30,
                }
            } else {
                match item.tab.as_str() {
                    "quick" => 100,
                    "commands" => 80,
                    "files" | "content" => 60,
                    _ => 40,
                }
            }
        } else {
            let mut s = score_item(item, &q);
            if s >= 0 {
                if let LauncherAction::Open(target) = &item.action {
                    s += usage_bonus(settings, target, now);
                }
            }
            s
        };
        if score >= 0 {
            scored.push((score, ix));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.truncate(limit);
    scored.into_iter().map(|(_, ix)| ix).collect()
}

/// 按使用频率与最近使用时间计算排序加权分（0..=160）。
fn usage_bonus(settings: &LauncherSettings, target: &str, now: u64) -> i32 {
    let Some(u) = settings
        .usage
        .iter()
        .find(|u| u.target.eq_ignore_ascii_case(target))
    else {
        return 0;
    };
    let freq = ((u.count as f32).ln_1p() * 28.0).min(80.0).round() as i32;
    let age = now.saturating_sub(u.last_used);
    let recency = if age <= 3_600 {
        80
    } else if age <= 86_400 {
        60
    } else if age <= 7 * 86_400 {
        40
    } else if age <= 30 * 86_400 {
        20
    } else {
        5
    };
    freq + recency
}

fn tab_allows(tab: &str, item: &LauncherItem, q: &str, settings: &LauncherSettings) -> bool {
    match tab {
        "quick" => {
            if item.tab == "quick" {
                return true;
            }
            if q.is_empty() {
                return false;
            }
            match item.tab.as_str() {
                "apps" => settings.search_apps,
                "files" => settings.search_filenames,
                "content" => settings.search_contents,
                "commands" | "all" => true,
                _ => false,
            }
        }
        "apps" => item.tab == "apps",
        "files" => {
            matches!(item.tab.as_str(), "files" | "content")
                || (item.tab == "all" && settings.search_filenames)
        }
        "commands" => item.tab == "commands",
        "history" => item.tab == "history",
        // 搜索选项卡：应用（含快速启动固定项）、文件、命令统一检索。
        "search" | "all" => match item.tab.as_str() {
            "quick" | "apps" => settings.search_apps,
            "content" => settings.search_contents,
            "files" => settings.search_filenames,
            "history" => false,
            _ => true,
        },
        _ => item.tab == tab || item.tab == "all",
    }
}

/// 查询是否只包含 ASCII 字母数字（用于匹配预生成的中文拼音首字母键）。
fn ascii_letters_only(q: &str) -> bool {
    !q.is_empty() && q.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// 取启动目标（路径 / shell:AppsFolder 目标）的文件名主干（去除常见扩展名，借用原串，无堆分配），
/// 用于跨 `.lnk` 与 AppsFolder 目标比较是否指向同一应用。
fn target_stem(target: &str) -> &str {
    let t = target.trim().trim_matches('"');
    let seg = t.rsplit(['\\', '/']).next().unwrap_or(t);
    for ext in [".lnk", ".url", ".exe", ".bat", ".cmd", ".msc"] {
        if let Some(stripped) = strip_suffix_ignore_ascii_case(seg, ext) {
            return stripped;
        }
    }
    seg
}

/// 忽略 ASCII 大小写去除后缀（借用原串，不分配）。
fn strip_suffix_ignore_ascii_case<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let sb = s.as_bytes();
    let eb = suffix.as_bytes();
    if sb.len() >= eb.len() && sb[sb.len() - eb.len()..].eq_ignore_ascii_case(eb) {
        Some(&s[..s.len() - eb.len()])
    } else {
        None
    }
}

/// 启动目标规范化后是否等价：去空白与包裹引号、`/` 视同 `\`、忽略 ASCII 大小写（无堆分配）。
fn normalized_target_eq(a: &str, b: &str) -> bool {
    let a = a.trim().trim_matches('"');
    let b = b.trim().trim_matches('"');
    if a.is_empty() {
        return false;
    }
    let mut bi = b.chars();
    for ca in a.chars() {
        let Some(cb) = bi.next() else {
            return false;
        };
        let na = if ca == '/' { '\\' } else { ca };
        let nb = if cb == '/' { '\\' } else { cb };
        if !na.eq_ignore_ascii_case(&nb) {
            return false;
        }
    }
    bi.next().is_none()
}

/// 判断快速启动固定项与另一条目是否指向同一应用：
/// 兼容旧配置中的 `.lnk` 路径目标、可执行文件路径与新的 `shell:AppsFolder\...` 目标。
pub fn quick_matches_target(
    quick_title: &str,
    quick_target: &str,
    item_title: &str,
    item_target: &str,
) -> bool {
    if normalized_target_eq(quick_target, item_target) {
        return true;
    }
    let qn = quick_title.trim();
    let iname = item_title.trim();
    if !qn.is_empty() && qn.eq_ignore_ascii_case(iname) {
        return true;
    }
    let qs = target_stem(quick_target);
    let is = target_stem(item_target);
    !qs.is_empty() && qs.eq_ignore_ascii_case(is)
}

/// 判断 `hay` 是否与已小写的 `needle` 忽略 ASCII 大小写相等。
#[inline]
fn eq_ignore_case_lower(hay: &str, needle: &str) -> bool {
    hay.len() == needle.len()
        && hay
            .as_bytes()
            .iter()
            .zip(needle.as_bytes())
            .all(|(a, b)| a.to_ascii_lowercase() == *b)
}

/// 判断 `hay` 是否以已小写的 `needle` 为前缀（忽略 ASCII 大小写）。
#[inline]
fn starts_with_ignore_case_lower(hay: &str, needle: &str) -> bool {
    let h = hay.as_bytes();
    let n = needle.as_bytes();
    h.len() >= n.len()
        && h[..n.len()]
            .iter()
            .zip(n.iter())
            .all(|(a, b)| a.to_ascii_lowercase() == *b)
}

/// 判断 `hay` 是否包含已小写的 `needle`（忽略 ASCII 大小写，无堆分配）。
#[inline]
pub fn contains_ignore_ascii_case(hay: &str, needle_lower: &str) -> bool {
    contains_ignore_case_lower(hay, needle_lower)
}

/// 判断 `hay` 是否包含已小写的 `needle`（忽略 ASCII 大小写，无堆分配）。
#[inline]
fn contains_ignore_case_lower(hay: &str, needle: &str) -> bool {
    let h = hay.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| {
        w.iter()
            .zip(n.iter())
            .all(|(a, b)| a.to_ascii_lowercase() == *b)
    })
}

fn score_item(item: &LauncherItem, q: &str) -> i32 {
    let title = item.title.as_str();
    if eq_ignore_case_lower(title, q) {
        return 1000;
    }
    let kw = item.keywords.as_str();
    let sub = item.subtitle.as_str();

    let mut score = 0;
    if starts_with_ignore_case_lower(title, q) {
        score += 500;
    } else if contains_ignore_case_lower(title, q) {
        score += 300;
    } else if subsequence_score(title, q) > 0 {
        score += 120;
    }
    if contains_ignore_case_lower(kw, q) {
        score += 180;
    }
    if contains_ignore_case_lower(sub, q) {
        score += 80;
    }
    // 预生成的中文拼音首字母键匹配：仅在查询为纯 ASCII 字母数字时参与。
    if ascii_letters_only(q) && !item.initials.is_empty() {
        if item.initials.starts_with(q) {
            score += 460;
        } else if item.initials.contains(q) {
            score += 240;
        }
    }
    // 预生成的中文全拼键匹配（含多音字变体）：全拼前缀匹配得分高于首字母，子串匹配次之。
    if ascii_letters_only(q) && !item.full_pinyin.is_empty() {
        if item.full_pinyin.iter().any(|p| p.starts_with(q)) {
            score += 480;
        } else if item.full_pinyin.iter().any(|p| p.contains(q)) {
            score += 260;
        }
    }
    // 多词查询：所有词都出现在标题、关键词或副标题中才显示
    if q.contains(' ')
        && !q.split_whitespace().all(|t| {
            contains_ignore_case_lower(title, t)
                || contains_ignore_case_lower(kw, t)
                || contains_ignore_case_lower(sub, t)
        })
    {
        return -1;
    }
    // 无任何文本匹配则过滤掉，避免无关条目始终占据结果列表
    if score == 0 {
        return -1;
    }
    // 在匹配基础上加权：文件名次之，文件内容最后；快速启动固定项不额外置顶。
    match item.tab.as_str() {
        "files" => score += 40,
        "content" => score -= 60,
        _ => {}
    }
    score
}

/// 子序列匹配评分：忽略 ASCII 大小写（`needle` 已小写），无堆分配。
fn subsequence_score(haystack: &str, needle: &str) -> i32 {
    let mut chars = haystack.chars();
    let mut matched = 0usize;
    let mut gap_penalty = 0i32;
    for nc in needle.chars() {
        let mut found = false;
        while let Some(c) = chars.next() {
            if c.to_ascii_lowercase() == nc {
                found = true;
                break;
            }
            gap_penalty += 1;
        }
        if !found {
            return 0;
        }
        matched += 1;
    }
    if matched == needle.chars().count() {
        (100 - gap_penalty.min(90)).max(10)
    } else {
        0
    }
}

/// 估算启动器索引与内存缓存（开始菜单、图标队列、搜索目录文件索引）当前占用字节。
/// 使用非阻塞锁，缓存正被后台线程写入时跳过该部分，避免影响界面刷新。
pub fn memory_estimate_bytes() -> usize {
    let mut bytes = 0usize;
    if let Some(lock) = START_MENU_CACHE.get() {
        if let Ok(g) = lock.try_read() {
            bytes += g.apps.capacity() * std::mem::size_of::<StartMenuApp>();
            for app in g.apps.iter() {
                bytes += app.name.capacity() + app.path.capacity();
            }
        }
    }
    if let Some(q) = ICON_QUEUE.get() {
        if let Ok(q) = q.try_lock() {
            bytes += (q.priority.capacity() + q.warm.capacity())
                * std::mem::size_of::<(String, String)>();
            for (k, v) in q.priority.iter().chain(q.warm.iter()) {
                bytes += k.capacity() + v.capacity();
            }
            for k in q.queued.iter().chain(q.prioritized.iter()) {
                bytes += k.capacity() + 24;
            }
            bytes += (q.queued.capacity() + q.prioritized.capacity()) * 8;
        }
    }
    if let Some(lock) = FILE_INDEX_CACHE.get() {
        if let Ok(g) = lock.try_read() {
            if let Some(idx) = g.as_ref() {
                bytes += std::mem::size_of::<FileIndex>();
                bytes += idx.dirs.capacity() * std::mem::size_of::<String>();
                for d in &idx.dirs {
                    bytes += d.capacity();
                }
                bytes += idx.entries.capacity() * std::mem::size_of::<FileEntry>();
                for e in &idx.entries {
                    bytes += e.path.capacity() + e.name.capacity() + e.initials.capacity();
                    bytes += e.full_pinyin.capacity() * std::mem::size_of::<String>();
                    for p in &e.full_pinyin {
                        bytes += p.capacity();
                    }
                }
            }
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::LauncherSettings;

    fn item(tab: &str, title: &str, target: &str, initials: &str) -> Arc<LauncherItem> {
        Arc::new(LauncherItem {
            id: format!("{tab}-{title}"),
            title: title.into(),
            subtitle: target.into(),
            keywords: String::new(),
            initials: initials.into(),
            full_pinyin: crate::pinyin::full_pinyin(title),
            tab: tab.into(),
            tag: tab.into(),
            action: LauncherAction::Open(target.into()),
        })
    }

    #[test]
    fn quick_target_matches_lnk_and_apps_folder() {
        // 名称一致（旧 .lnk 固定项 vs AppsFolder 应用）。
        assert!(quick_matches_target(
            "AIMP",
            r"C:/Users/me/Start Menu/Programs/AIMP.lnk",
            "AIMP",
            r"shell:AppsFolder\C:/Program Files\AIMP\AIMP.exe",
        ));
        // 名称不同，但快捷方式文件名与 AppsFolder 解析名中的可执行文件同名。
        assert!(quick_matches_target(
            "LiveCaptions",
            r"C:/Users/me/Start Menu/Programs/Accessibility/LiveCaptions.lnk",
            "实时字幕",
            r"shell:AppsFolder\{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\LiveCaptions.exe",
        ));
        assert!(!quick_matches_target(
            "AIMP",
            r"C:/Programs/AIMP.lnk",
            "计算器",
            r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App",
        ));
    }

    #[test]
    fn search_scope_respects_settings() {
        let items = vec![
            item("apps", "计算器", r"shell:AppsFolder\Calc!App", "jsq"),
            item("commands", "打开设置", "config", "dksz"),
            item("files", "报告.txt", r"C:/docs/报告.txt", "bgtxt"),
            item("content", "笔记.md", r"C:/docs/笔记.md", "bjmd"),
        ];

        let mut settings = LauncherSettings {
            search_apps: true,
            search_filenames: true,
            search_contents: true,
            ..Default::default()
        };
        let titles = |q: &str, s: &LauncherSettings| -> Vec<String> {
            filter_items(&items, q, "search", 20, s)
                .into_iter()
                .map(|ix| items[ix].title.clone())
                .collect()
        };
        assert!(titles("计算器", &settings).contains(&"计算器".into()));
        assert!(titles("jsq", &settings).contains(&"计算器".into()));
        assert!(titles("报告", &settings).contains(&"报告.txt".into()));
        assert!(titles("笔记", &settings).contains(&"笔记.md".into()));

        settings.search_apps = false;
        assert!(!titles("计算器", &settings).contains(&"计算器".into()));
        assert!(!titles("jsq", &settings).contains(&"计算器".into()));
        // 命令不受应用程序范围影响。
        assert!(titles("设置", &settings).contains(&"打开设置".into()));

        settings.search_filenames = false;
        assert!(!titles("报告", &settings).contains(&"报告.txt".into()));
        assert!(titles("笔记", &settings).contains(&"笔记.md".into()));

        settings.search_contents = false;
        assert!(!titles("笔记", &settings).contains(&"笔记.md".into()));
    }

    #[test]
    fn history_tab_orders_by_recency_and_stays_out_of_search() {
        let mut settings = LauncherSettings::default();
        settings.record_launch(crate::settings::LaunchHistoryEntry {
            title: "旧应用".into(),
            target: r"C:\old.exe".into(),
            launched_at: 1,
        });
        settings.record_launch(crate::settings::LaunchHistoryEntry {
            title: "新应用".into(),
            target: r"C:\new.exe".into(),
            launched_at: 2,
        });
        let mut items: Vec<Arc<LauncherItem>> = vec![item("apps", "旧应用", r"C:\old.exe", "jyy")];
        items.extend(history_items(&settings).into_iter().map(Arc::new));

        let titles = |q: &str, tab: &str| -> Vec<String> {
            filter_items(&items, q, tab, 20, &settings)
                .into_iter()
                .map(|ix| items[ix].title.clone())
                .collect()
        };
        // 空查询保持最近启动在前。
        assert_eq!(titles("", "history"), ["新应用", "旧应用"]);
        // 历史内仍可过滤。
        assert_eq!(titles("旧", "history"), ["旧应用"]);
        // 「搜索」选项卡不重复展示历史条目。
        assert!(!titles("新", "search").iter().any(|t| t == "新应用"));
        assert!(!titles("应用", "search").iter().any(|t| t == "新应用"));
    }

    #[test]
    fn pinyin_search_matches_initials_and_full_pinyin() {
        let items = vec![
            item("apps", "计算器", r"shell:AppsFolder\Calc!App", "jsq"),
            item("apps", "记事本", "notepad.exe", "jsb"),
            item("apps", "网易云音乐", r"C:\music.exe", "wyyyy"),
            item("apps", "重庆银行", r"C:\bank.exe", "zqyh"),
        ];
        let settings = LauncherSettings::default();
        let top = |q: &str| -> Option<String> {
            filter_items(&items, q, "search", 20, &settings)
                .first()
                .map(|&ix| items[ix].title.clone())
        };
        // 首字母（原有能力）
        assert_eq!(top("jsq").as_deref(), Some("计算器"));
        assert_eq!(top("jsb").as_deref(), Some("记事本"));
        // 全拼前缀 / 完整全拼 / 全拼子串
        assert_eq!(top("jisuanqi").as_deref(), Some("计算器"));
        assert_eq!(top("jis").as_deref(), Some("计算器"));
        assert_eq!(top("jishiben").as_deref(), Some("记事本"));
        assert_eq!(top("shiben").as_deref(), Some("记事本"));
        // 多音字变体：音乐 yinyue、重庆 chongqing。
        assert_eq!(top("yinyue").as_deref(), Some("网易云音乐"));
        assert_eq!(top("chongqing").as_deref(), Some("重庆银行"));
        assert_eq!(top("zzzzzz"), None);
    }
}
