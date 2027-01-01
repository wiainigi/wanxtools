//! 快速启动器条目索引、开始菜单枚举与文件搜索。
//!
//! 开始菜单与搜索目录索引持久化在 `<缓存根目录>/wanx-launcher/index`
//! （缓存根目录默认位于程序运行目录的 `cache`），
//! 启动时优先复用磁盘缓存，过期或缺失时再扫描并在后台刷新。

use crate::cache::{self, FileEntry, FileIndex, MftCursor};
use crate::pinyin;
use crate::quota::RootQuotaCollector;
use crate::settings::LauncherSettings;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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

    // 「快捷目录」固定项：用户自选文件夹。
    for (i, dir) in settings.quick_dirs.iter().enumerate() {
        let path = dir.path.trim();
        if path.is_empty() {
            continue;
        }
        let name = if dir.name.trim().is_empty() {
            path.to_string()
        } else {
            dir.name.clone()
        };
        items.push(LauncherItem {
            id: format!("dir-{i}"),
            title: name.clone(),
            subtitle: path.to_string(),
            keywords: "快捷目录 目录 文件夹 folder".into(),
            initials: pinyin::initials(&name),
            full_pinyin: pinyin::full_pinyin(&name),
            tab: "dirs".into(),
            tag: "快捷目录".into(),
            action: LauncherAction::Open(path.to_string()),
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
/// 系统 / 回收站等目录：始终不参与文件索引。
pub(crate) const ALWAYS_SKIP_DIRS: &[&str] = &[
    "AppData",
    "$Recycle.Bin",
    "System Volume Information",
];
/// 开发依赖 / 缓存 / 构建产物目录：开启「排除开发库」时不参与索引。
pub(crate) const DEV_SKIP_DIRS: &[&str] = &[
    "node_modules",
    "bower_components",
    "vendor",
    ".git",
    ".svn",
    ".hg",
    ".pip",
    ".venv",
    "venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".tox",
    ".conda",
    "conda-meta",
    "target",
    ".cargo",
    ".rustup",
    ".npm",
    ".pnpm-store",
    ".yarn",
    ".bun",
    ".gradle",
    ".m2",
    ".sbt",
    ".ivy2",
    ".nuget",
    ".next",
    ".nuxt",
    ".turbo",
    ".parcel-cache",
];

/// 目录名是否应跳过索引：
/// - 系统目录（`ALWAYS_SKIP_DIRS`）始终跳过；
/// - 开发库目录（`DEV_SKIP_DIRS`）仅在 `exclude_dev_libs` 开启时跳过；
/// - 其余点开头的隐藏目录始终跳过。
pub(crate) fn should_skip_dir(name: &str, exclude_dev_libs: bool) -> bool {
    if ALWAYS_SKIP_DIRS
        .iter()
        .any(|skip| name.eq_ignore_ascii_case(skip))
    {
        return true;
    }
    if DEV_SKIP_DIRS
        .iter()
        .any(|skip| name.eq_ignore_ascii_case(skip))
    {
        return exclude_dev_libs;
    }
    name.starts_with('.')
}

/// 搜索目录文件索引内存快照。
static FILE_INDEX_CACHE: OnceLock<RwLock<Option<Arc<FileIndex>>>> = OnceLock::new();
static FILE_INDEX_REFRESHING: AtomicBool = AtomicBool::new(false);
/// 上次 USN 增量检查时间（Unix 秒）：无变化时在 TTL 内跳过重复检查。
static LAST_USN_CHECK_SECS: AtomicU64 = AtomicU64::new(0);
/// 上次文件索引缓存写盘时间（Unix 秒）：写入节流用。
static LAST_INDEX_SAVE_SECS: AtomicU64 = AtomicU64::new(0);
/// 两次文件索引缓存写盘的最小间隔（秒）：避免短时间内反复重建造成重复写入。
const INDEX_SAVE_MIN_INTERVAL_SECS: u64 = 60;

fn file_index_cache() -> &'static RwLock<Option<Arc<FileIndex>>> {
    FILE_INDEX_CACHE.get_or_init(|| RwLock::new(None))
}

/// 清空文件索引缓存（内存与磁盘），重建索引时调用。
fn reset_file_index() {
    if let Ok(mut g) = file_index_cache().write() {
        *g = None;
    }
    LAST_USN_CHECK_SECS.store(0, Ordering::Release);
    LAST_INDEX_SAVE_SECS.store(0, Ordering::Release);
    cache::remove_file_index();
}

/// 构建文件索引：`search_mft` 开启时优先走 NTFS MFT/USN 枚举；任何失败
/// （无管理员权限、非 NTFS、无 USN 日志、UNC / 非盘符目录等）自动回退现有目录扫描。
/// `exclude_dev_libs` 为「排除开发库」开关：开启时不收录开发依赖 / 缓存目录。
fn build_file_index(
    dirs: &[String],
    search_mft: bool,
    exclude_dev_libs: bool,
) -> (Vec<FileEntry>, Vec<MftCursor>) {
    if search_mft && crate::mft::available() {
        if let Ok(res) = crate::mft::scan(
            dirs,
            cache::MAX_INDEX_ENTRIES,
            cache::MAX_INDEX_DEPTH,
            exclude_dev_libs,
        ) {
            return (res.entries, res.cursors);
        }
    }
    (scan_file_index(dirs, exclude_dev_libs), Vec::new())
}

/// 按需写盘：仅当条目内容与旧索引不同、且距离上次写盘超过最小间隔时才写入 `files.json`。
fn persist_file_index(dirs: &[String], idx: &FileIndex, previous: Option<&FileIndex>) {
    if let Some(prev) = previous {
        if prev.dirs == idx.dirs && prev.entries == idx.entries {
            return; // 内容未变化：跳过写盘
        }
    }
    let now = cache::now_secs();
    let last = LAST_INDEX_SAVE_SECS.load(Ordering::Acquire);
    if last != 0 && now.saturating_sub(last) < INDEX_SAVE_MIN_INTERVAL_SECS {
        return; // 写入节流
    }
    if cache::save_file_index(
        dirs,
        idx.entries.clone(),
        idx.mft_cursors.clone(),
        idx.exclude_dev_libs,
    ) {
        LAST_INDEX_SAVE_SECS.store(now.max(1), Ordering::Release);
    }
}

/// 后台重建搜索目录文件索引（MFT 或目录扫描，由 `search_mft` 决定）。
fn refresh_file_index_in_background(
    dirs: Vec<String>,
    search_mft: bool,
    exclude_dev_libs: bool,
) {
    if FILE_INDEX_REFRESHING.swap(true, Ordering::AcqRel) {
        return;
    }
    let guard = FlagReset(&FILE_INDEX_REFRESHING);
    let _ = std::thread::Builder::new()
        .name("wanx-file-index".into())
        .spawn(move || {
            let _guard = guard;
            let previous = file_index_cache()
                .read()
                .ok()
                .and_then(|g| g.as_ref().cloned());
            let (entries, cursors) = build_file_index(&dirs, search_mft, exclude_dev_libs);
            let fresh = Arc::new(FileIndex {
                version: cache::CACHE_VERSION,
                built_at: cache::now_secs(),
                dirs: dirs.clone(),
                entries,
                mft_cursors: cursors,
                exclude_dev_libs,
            });
            persist_file_index(&dirs, &fresh, previous.as_deref());
            if let Ok(mut g) = file_index_cache().write() {
                *g = Some(fresh);
            }
            LAST_USN_CHECK_SECS.store(cache::now_secs(), Ordering::Release);
        });
}

/// 索引过期时的刷新决策：若索引由 MFT 构建且卷上没有任何 USN 增量变化，
/// 只更新检查时间、不重建；否则（有变化 / 游标失效 / 目录扫描索引）后台重建。
fn maybe_refresh_file_index(
    dirs: &[String],
    search_mft: bool,
    exclude_dev_libs: bool,
    idx: &FileIndex,
) {
    if search_mft && !idx.mft_cursors.is_empty() {
        let now = cache::now_secs();
        let last = LAST_USN_CHECK_SECS.load(Ordering::Acquire);
        if last != 0 && now.saturating_sub(last) < cache::FILE_INDEX_TTL_SECS {
            return; // 刚检查过，等待下一周期或后台重建完成
        }
        LAST_USN_CHECK_SECS.store(now, Ordering::Release);
        if crate::mft::volumes_unchanged(&idx.mft_cursors) {
            return; // 卷上无相关变化：复用现有索引
        }
    }
    refresh_file_index_in_background(dirs.to_vec(), search_mft, exclude_dev_libs);
}

/// 取得与当前搜索目录匹配的文件索引：内存 → 磁盘 → 同步扫描（调用方位于后台线程）。
fn current_file_index(
    dirs: &[String],
    search_mft: bool,
    exclude_dev_libs: bool,
) -> Arc<FileIndex> {
    // 关闭 MFT 加速时忽略由 MFT 构建的旧缓存（按目录扫描重新生成）；
    // 「排除开发库」开关不同则索引内容不同，必须重建。
    let usable =
        |idx: &FileIndex| (search_mft || idx.mft_cursors.is_empty()) && idx.exclude_dev_libs == exclude_dev_libs;
    if let Ok(g) = file_index_cache().read() {
        if let Some(idx) = g.as_ref() {
            if idx.dirs == dirs && usable(idx) {
                let idx = idx.clone();
                let fresh = idx.is_fresh();
                drop(g);
                if !fresh {
                    maybe_refresh_file_index(dirs, search_mft, exclude_dev_libs, &idx);
                }
                return idx;
            }
        }
    }
    if let Some(idx) = cache::load_file_index(dirs) {
        if usable(&idx) {
            let idx = Arc::new(idx);
            if let Ok(mut g) = file_index_cache().write() {
                *g = Some(idx.clone());
            }
            if !idx.is_fresh() {
                maybe_refresh_file_index(dirs, search_mft, exclude_dev_libs, &idx);
            }
            return idx;
        }
    }
    let (entries, cursors) = build_file_index(dirs, search_mft, exclude_dev_libs);
    let idx = Arc::new(FileIndex {
        version: cache::CACHE_VERSION,
        built_at: cache::now_secs(),
        dirs: dirs.to_vec(),
        entries,
        mft_cursors: cursors,
        exclude_dev_libs,
    });
    persist_file_index(dirs, &idx, None);
    if let Ok(mut g) = file_index_cache().write() {
        *g = Some(idx.clone());
    }
    LAST_USN_CHECK_SECS.store(cache::now_secs(), Ordering::Release);
    idx
}

/// 扫描搜索目录生成文件索引：仅记录元数据，文件内容在搜索命中时按需读取。
/// 条目总上限按实际存在的搜索根目录公平分配，避免靠前目录独占全部名额。
fn scan_file_index(dirs: &[String], exclude_dev_libs: bool) -> Vec<FileEntry> {
    scan_file_index_with_limit(dirs, cache::MAX_INDEX_ENTRIES, exclude_dev_libs)
}

fn scan_file_index_with_limit(
    dirs: &[String],
    limit: usize,
    exclude_dev_libs: bool,
) -> Vec<FileEntry> {
    let roots: Vec<&String> = dirs
        .iter()
        .filter(|d| Path::new(d.as_str()).is_dir())
        .collect();
    if roots.is_empty() {
        return Vec::new();
    }
    let mut collector = RootQuotaCollector::new(roots.len(), limit);
    for (root_ix, dir) in roots.iter().enumerate() {
        if collector.all_quotas_met() {
            break;
        }
        scan_index_dir(
            Path::new(dir.as_str()),
            0,
            root_ix,
            exclude_dev_libs,
            &mut collector,
        );
    }
    collector.finish()
}

fn scan_index_dir(
    dir: &Path,
    depth: usize,
    root_ix: usize,
    exclude_dev_libs: bool,
    collector: &mut RootQuotaCollector,
) {
    if depth > cache::MAX_INDEX_DEPTH
        || collector.all_quotas_met()
        || collector.root_saturated(root_ix)
    {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    children.sort();
    for path in children {
        if collector.all_quotas_met() || collector.root_saturated(root_ix) {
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
            if should_skip_dir(&name, exclude_dev_libs) {
                continue;
            }
            scan_index_dir(&path, depth + 1, root_ix, exclude_dev_libs, collector);
            continue;
        }
        if !meta.is_file() || !collector.wants(root_ix) {
            continue;
        }
        let size = meta.len();
        let is_text = size <= 1024 * 1024 && is_text_file(&name.to_ascii_lowercase());
        collector.push(
            root_ix,
            FileEntry {
                path: path.to_string_lossy().to_string(),
                initials: pinyin::initials(&name),
                full_pinyin: pinyin::full_pinyin(&name),
                name,
                size,
                is_text,
            },
        );
    }
}

/// 单次文件搜索（文件名 + 内容）的总时间预算。
const FILE_SEARCH_BUDGET: Duration = Duration::from_millis(400);
/// 文件名匹配阶段的子预算：全部索引条目都应在此时间内完成匹配，并为内容检索留出时间。
const FILE_NAME_SCAN_BUDGET: Duration = Duration::from_millis(260);
/// 内容检索单次最多探测的候选文件数；候选更多时按等距抽样，避免预算被局部大文件耗尽。
const CONTENT_PROBE_LIMIT: usize = 256;

fn filename_hit(entry: &FileEntry, q: &str) -> bool {
    contains_ignore_case_lower(&entry.name, q)
        || subsequence_score(&entry.name, q) > 0
        || ascii_letters_only(q)
            && (entry.initials.contains(q) || pinyin::full_pinyin_matches(&entry.full_pinyin, q))
}

fn content_searchable(entry: &FileEntry) -> bool {
    entry.is_text && entry.size <= 1024 * 1024
}

fn file_item(entry: &FileEntry, tab: &str, tag: &str, subtitle: String) -> LauncherItem {
    LauncherItem {
        id: String::new(),
        title: entry.name.clone(),
        subtitle,
        keywords: String::new(),
        initials: entry.initials.clone(),
        full_pinyin: entry.full_pinyin.clone(),
        tab: tab.into(),
        tag: tag.into(),
        action: LauncherAction::Open(entry.path.clone()),
    }
}

/// 在给定索引条目上执行文件名与内容检索，受时间预算与结果数上限约束。
///
/// 检索分两阶段：
/// 1. 文件名阶段遍历**全部**索引条目（受子预算约束），命中即收录，未命中的文本类条目
///    登记为内容检索候选；
/// 2. 内容阶段只探测候选条目，候选数超过 `content_probe_limit` 时按等距桶中点抽样，
///    保证前后段均有机会被检索，同时避免时间预算被前几个大文件耗尽。
fn search_entries_within(
    entries: &[FileEntry],
    settings: &LauncherSettings,
    q: &str,
    budget: Duration,
    content_probe_limit: usize,
) -> Vec<LauncherItem> {
    let started = Instant::now();
    let max_results = (settings.max_results * 4).max(24);
    let mut out: Vec<LauncherItem> = Vec::new();
    let mut content_candidates: Vec<usize> = Vec::new();

    if settings.search_filenames {
        let name_deadline = started + budget.min(FILE_NAME_SCAN_BUDGET);
        for (ix, entry) in entries.iter().enumerate() {
            if out.len() >= max_results || Instant::now() >= name_deadline {
                break;
            }
            if filename_hit(entry, q) {
                out.push(file_item(
                    entry,
                    "files",
                    "文件名",
                    entry.path.clone(),
                ));
            } else if settings.search_contents && content_searchable(entry) {
                content_candidates.push(ix);
            }
        }
    } else if settings.search_contents {
        content_candidates.extend(
            entries
                .iter()
                .enumerate()
                .filter(|(_, e)| content_searchable(e))
                .map(|(ix, _)| ix),
        );
    }

    if settings.search_contents
        && !content_candidates.is_empty()
        && out.len() < max_results
        && content_probe_limit > 0
    {
        let deadline = started + budget;
        let n = content_candidates.len();
        let probes = content_probe_limit.min(n);
        for k in 0..probes {
            if out.len() >= max_results || Instant::now() >= deadline {
                break;
            }
            // 候选不超过探测上限时按顺序全量探测；否则取等距桶中点，均匀覆盖全部候选。
            let ci = if probes == n {
                k
            } else {
                ((2 * k + 1) * n) / (2 * probes)
            };
            let Some(entry) = content_candidates
                .get(ci)
                .and_then(|&ix| entries.get(ix))
            else {
                continue;
            };
            let Ok(bytes) = std::fs::read(&entry.path) else {
                continue;
            };
            // 纯 ASCII 文本（绝大多数源码 / 配置）：直接在原始字节上做 ASCII 大小写无关匹配，
            // 未命中时不构造整份小写拷贝；其余情况保持原有 Unicode 小写匹配路径。
            if bytes.is_ascii() && q.is_ascii() {
                let Some(pos) = find_ascii_ci(&bytes, q.as_bytes()) else {
                    continue;
                };
                let text = String::from_utf8_lossy(&bytes);
                let snippet = content_snippet(&text, pos, q.len()).to_lowercase();
                out.push(file_item(
                    entry,
                    "content",
                    "内容",
                    format!("{} · {snippet}", entry.path),
                ));
                continue;
            }
            let text = String::from_utf8_lossy(&bytes).to_lowercase();
            if let Some(pos) = text.find(q) {
                let snippet = content_snippet(&text, pos, q.len());
                out.push(file_item(
                    entry,
                    "content",
                    "内容",
                    format!("{} · {snippet}", entry.path),
                ));
            }
        }
    }
    for (ix, item) in out.iter_mut().enumerate() {
        let prefix = if item.tab == "content" { "content" } else { "file" };
        item.id = format!("{prefix}-{ix}");
    }
    out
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
    let index = current_file_index(
        &settings.search_dirs,
        settings.search_mft,
        settings.exclude_dev_libs,
    );
    // 索引构建（首次扫描 / 重建等待）不计入 400ms 的查询预算，避免首次搜索直接空结果。
    search_entries_within(
        &index.entries,
        settings,
        &q,
        FILE_SEARCH_BUDGET,
        CONTENT_PROBE_LIMIT,
    )
}

pub(crate) fn is_text_file(lower_name: &str) -> bool {
    let ext = lower_name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    TEXT_EXTENSIONS.contains(&ext)
}

/// 在字节序列中查找 ASCII 大小写无关的子串，返回首个匹配的字节偏移。
fn find_ascii_ci(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if needle.len() > haystack.len() {
        return None;
    }
    let first = needle[0];
    let first_upper = first.to_ascii_uppercase();
    let last_start = haystack.len() - needle.len();
    let mut i = 0;
    while i <= last_start {
        let b = haystack[i];
        if b == first || b == first_upper {
            let mut ok = true;
            for j in 1..needle.len() {
                let mut h = haystack[i + j];
                if h.is_ascii_uppercase() {
                    h += 32;
                }
                if h != needle[j] {
                    ok = false;
                    break;
                }
            }
            if ok {
                return Some(i);
            }
        }
        i += 1;
    }
    None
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
                    "dirs" => 75,
                    "quick" => 70,
                    "commands" => 60,
                    "files" => 50,
                    "content" => 40,
                    _ => 30,
                }
            } else {
                match item.tab.as_str() {
                    "quick" => 100,
                    "dirs" => 95,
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
                "dirs" => true,
                "files" => settings.search_filenames,
                "content" => settings.search_contents,
                "commands" | "all" => true,
                _ => false,
            }
        }
        "dirs" => item.tab == "dirs",
        "apps" => item.tab == "apps",
        "files" => {
            matches!(item.tab.as_str(), "files" | "content")
                || (item.tab == "all" && settings.search_filenames)
        }
        "commands" => item.tab == "commands",
        "history" => item.tab == "history",
        // 搜索选项卡：应用（含快速启动固定项）、快捷目录、文件、命令统一检索。
        "search" | "all" => match item.tab.as_str() {
            "quick" | "apps" => settings.search_apps,
            "dirs" => true,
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
                bytes += idx.mft_cursors.capacity() * std::mem::size_of::<MftCursor>();
                for c in &idx.mft_cursors {
                    bytes += c.volume.capacity();
                }
            }
        }
    }
    // MFT 扫描期间的目录路径表临时占用（扫描结束后归零）。
    bytes += crate::mft::working_bytes();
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
    fn quick_dir_items_show_in_dirs_tab_and_search() {
        let items = vec![
            item("dirs", "项目仓库", r"D:/Projects", "xmck"),
            item("apps", "计算器", r"shell:AppsFolder\Calc!App", "jsq"),
        ];
        let settings = LauncherSettings::default();
        let titles = |q: &str, tab: &str| -> Vec<String> {
            filter_items(&items, q, tab, 20, &settings)
                .into_iter()
                .map(|ix| items[ix].title.clone())
                .collect()
        };
        assert_eq!(titles("", "dirs"), ["项目仓库"]);
        assert_eq!(titles("项目", "search"), ["项目仓库"]);
        assert_eq!(titles("xmck", "search"), ["项目仓库"]);
        // 即使关闭应用搜索范围，快捷目录仍参与搜索。
        let mut no_apps = LauncherSettings::default();
        no_apps.search_apps = false;
        let hits = filter_items(&items, "项目", "search", 20, &no_apps);
        assert_eq!(hits.len(), 1);
        assert_eq!(items[hits[0]].tab, "dirs");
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
    fn filename_search_scans_entries_beyond_8000() {
        // 20,000 条满额索引中，位于末尾的条目也必须参与文件名匹配（不再有 8,000 条扫描上限）。
        let mut entries: Vec<FileEntry> = (0..20_000)
            .map(|i| FileEntry {
                path: format!(r"C:\idx\filler-{i:05}.txt"),
                name: format!("filler-{i:05}.txt"),
                size: 1,
                is_text: false,
                initials: String::new(),
                full_pinyin: Vec::new(),
            })
            .collect();
        entries[19_999].name = "deep-target-omega.txt".into();
        entries[19_999].path = r"C:\idx\deep-target-omega.txt".into();

        let settings = LauncherSettings {
            search_filenames: true,
            search_contents: false,
            ..Default::default()
        };
        let hits = search_entries_within(
            &entries,
            &settings,
            "deep-target-omega",
            Duration::from_secs(5),
            0,
        );
        assert!(
            hits.iter()
                .any(|h| h.title == "deep-target-omega.txt" && h.tab == "files"),
            "末尾条目未被检索：{}",
            hits.len()
        );
    }

    #[test]
    fn content_search_samples_candidates_uniformly() {
        let base = std::env::temp_dir().join(format!("wanx_content_probe_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let mut entries: Vec<FileEntry> = Vec::new();
        for i in 0..10 {
            let path = base.join(format!("file-{i:02}.txt"));
            let body = if i == 0 || i == 8 { "needle inside" } else { "nothing" };
            std::fs::write(&path, body).unwrap();
            entries.push(FileEntry {
                path: path.to_string_lossy().to_string(),
                name: format!("file-{i:02}.txt"),
                size: body.len() as u64,
                is_text: true,
                initials: String::new(),
                full_pinyin: Vec::new(),
            });
        }
        let settings = LauncherSettings {
            search_filenames: false,
            search_contents: true,
            ..Default::default()
        };
        // 候选 10 个、探测上限 4：按等距桶中点抽到下标 1、3、6、8，
        // 末尾段的 file-08 应被命中，开头未抽到的 file-00 不命中。
        let hits = search_entries_within(
            &entries,
            &settings,
            "needle",
            Duration::from_secs(5),
            4,
        );
        assert!(hits.iter().any(|h| h.title == "file-08.txt"), "抽样未覆盖后段候选");
        assert!(hits.iter().all(|h| h.title != "file-00.txt"), "未抽中的候选不应被检索");
        assert!(hits.iter().all(|h| h.tab == "content"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn content_search_skips_entries_matched_by_filename() {
        let base = std::env::temp_dir().join(format!("wanx_content_skip_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let path = base.join("needle-note.txt");
        std::fs::write(&path, "needle in body").unwrap();
        let entries = vec![FileEntry {
            path: path.to_string_lossy().to_string(),
            name: "needle-note.txt".into(),
            size: 14,
            is_text: true,
            initials: String::new(),
            full_pinyin: Vec::new(),
        }];
        let settings = LauncherSettings {
            search_filenames: true,
            search_contents: true,
            ..Default::default()
        };
        let hits = search_entries_within(&entries, &settings, "needle", Duration::from_secs(5), 8);
        // 文件名已命中的条目不再进入内容检索，不产生重复结果。
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].tab, "files");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn directory_scan_distributes_quota_across_roots() {
        let base = std::env::temp_dir().join(format!("wanx_dir_quota_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let a = base.join("a");
        let b = base.join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        for i in 0..20 {
            std::fs::write(a.join(format!("a{i:02}.txt")), "x").unwrap();
        }
        for i in 0..3 {
            std::fs::write(b.join(format!("b{i:02}.txt")), "x").unwrap();
        }
        let dirs = vec![
            a.to_string_lossy().to_string(),
            b.to_string_lossy().to_string(),
        ];
        let entries = scan_file_index_with_limit(&dirs, 10, true);
        assert_eq!(entries.len(), 10);
        let a_count = entries.iter().filter(|e| e.name.starts_with('a')).count();
        let b_count = entries.iter().filter(|e| e.name.starts_with('b')).count();
        // 两目录各 5 条配额；第二个目录仅 3 个文件全部保留，剩余名额由第一个目录溢出池补齐。
        assert_eq!(b_count, 3, "靠后的小目录不应被靠前目录挤掉");
        assert_eq!(a_count, 7, "未被使用的配额应由溢出的目录补齐");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn directory_scan_respects_exclude_dev_libs_switch() {
        let base = std::env::temp_dir().join(format!("wanx_dir_devlibs_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("src")).unwrap();
        std::fs::create_dir_all(base.join("node_modules")).unwrap();
        std::fs::create_dir_all(base.join(".git")).unwrap();
        std::fs::create_dir_all(base.join(".pip")).unwrap();
        std::fs::create_dir_all(base.join(".hidden")).unwrap();
        std::fs::write(base.join("src").join("main.rs"), "x").unwrap();
        std::fs::write(base.join("node_modules").join("pkg.js"), "x").unwrap();
        std::fs::write(base.join(".git").join("config"), "x").unwrap();
        std::fs::write(base.join(".pip").join("cache.txt"), "x").unwrap();
        std::fs::write(base.join(".hidden").join("h.txt"), "x").unwrap();
        let dirs = vec![base.to_string_lossy().to_string()];

        // 默认开启：node_modules / .git / .pip 等开发库目录及其文件不收录。
        let on = scan_file_index_with_limit(&dirs, 100, true);
        let names: Vec<&str> = on.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["main.rs"]);

        // 关闭后开发库目录内文件被收录；普通隐藏目录仍跳过。
        let off = scan_file_index_with_limit(&dirs, 100, false);
        let mut names: Vec<&str> = off.iter().map(|e| e.name.as_str()).collect();
        names.sort();
        assert_eq!(names, vec!["cache.txt", "config", "main.rs", "pkg.js"]);
        let _ = std::fs::remove_dir_all(&base);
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
