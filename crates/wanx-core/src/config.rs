//! WanxTools 单文件配置模型。
//!
//! 全局配置、主题配置和每个工具的配置全部保存在同一个 JSON 文件中：
//! `%APPDATA%\WanxTools\config.json`（可用 `WANXTOOLS_CONFIG` 环境变量覆盖；
//! 更名前的 `%APPDATA%\WanX\config.json` 会在首次启动时自动迁移）。
//! 工具通过 `tools[<tool_id>].settings` 保存各自的结构化配置。
//! 缓存数据不放在配置目录，默认位于程序运行目录的 `cache` 文件夹，
//! 可通过 `general.cache_dir` 修改。

use crate::hotkey::normalize_hotkey;
use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock, mpsc};
use std::time::Duration;

pub const CONFIG_VERSION: u32 = 1;
pub const DEFAULT_TOOL: &str = "quick_launcher";

/// 进程内生效的缓存根目录覆盖值（由 [`Config::apply_cache_dir`] 写入）。
static CACHE_ROOT_OVERRIDE: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub general: GeneralConfig,
    #[serde(default)]
    pub theme: ThemeConfig,
    #[serde(default)]
    pub tools: BTreeMap<String, ToolConfig>,
    #[serde(default)]
    pub ui: UiState,
}

fn default_version() -> u32 {
    CONFIG_VERSION
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeneralConfig {
    /// 启动时最小化到系统托盘（隐藏主窗口），仅通过托盘或快捷键唤出。
    /// 兼容旧配置键 `start_hidden`。
    #[serde(default, alias = "start_hidden")]
    pub start_minimized: bool,
    /// 随 Windows 开机启动：开启时写入当前用户注册表 Run 项，关闭时清除。
    #[serde(default)]
    pub auto_start: bool,
    /// 以管理员身份启动：开启后进程始终以管理员权限运行（未提权时自动请求提权重启），
    /// 且开机自启动转为任务计划程序中的最高权限登录任务（静默提权，不弹 UAC）。
    #[serde(default)]
    pub run_as_admin: bool,
    /// 关闭主窗口时隐藏到后台而不是退出进程。
    #[serde(default = "default_true")]
    pub close_to_tray: bool,
    /// 显示任务栏通知区域的托盘图标。
    #[serde(default = "default_true")]
    pub show_tray_icon: bool,
    /// 语言标识，预留。
    #[serde(default = "default_language")]
    pub language: String,
    /// 自定义缓存根目录；留空表示使用默认 `<运行目录>/cache`。
    #[serde(default)]
    pub cache_dir: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
    System,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThemeConfig {
    #[serde(default)]
    pub mode: ThemeMode,
    /// 强调色，6 位十六进制（不带 #）。
    #[serde(default = "default_accent")]
    pub accent: String,
    /// 全局圆角（像素），默认 8px。
    #[serde(default = "default_radius")]
    pub radius: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolConfig {
    #[serde(default)]
    pub enabled: bool,
    /// 全局快捷键（规范化后的形式），None 表示不注册。
    #[serde(default)]
    pub shortcut: Option<String>,
    /// 工具私有配置；由工具 crate 自行反序列化。
    #[serde(default)]
    pub settings: Value,
}

impl Default for ToolConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            shortcut: None,
            settings: Value::Object(JsonMap::new()),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UiState {
    #[serde(default)]
    pub settings_menu: String,
    #[serde(default)]
    pub settings_tool: String,
    /// 工具箱卡片顺序（工具 ID）；未列出的工具按注册表顺序追加在后。
    #[serde(default)]
    pub tool_order: Vec<String>,
}

/// 工具静态元信息，编译期注册；实际启用状态由 config.json 决定。
#[derive(Debug, Clone, Copy)]
pub struct ToolMeta {
    pub id: &'static str,
    pub name: &'static str,
    /// 左侧菜单中的分组名。
    pub group: &'static str,
    pub description: &'static str,
    pub default_shortcut: Option<&'static str>,
    /// 新配置（或升级后首次出现该工具）时是否默认启用。
    pub default_enabled: bool,
    /// 缓存子目录名：工具组件的英文名（如 `wanx-launcher`）。
    pub cache_dir: &'static str,
    /// 是否在工具箱 / 侧边栏 / 缓存列表中隐藏（仅作为独立快捷键路由项，如需在截图工具设置页内配置）。
    pub hidden: bool,
}

pub const TOOL_REGISTRY: &[ToolMeta] = &[
    ToolMeta {
        id: "quick_launcher",
        name: "快速启动器",
        group: "工具设置",
        description: "居中搜索面板，快速启动应用、命令与文件",
        default_shortcut: Some("alt-space"),
        default_enabled: true,
        cache_dir: "wanx-launcher",
        hidden: false,
    },
    ToolMeta {
        id: "mouse_tool",
        name: "鼠标工具",
        group: "工具设置",
        description: "鼠标移至屏幕顶部/底部滚动滚轮，调节屏幕亮度或音量",
        default_shortcut: None,
        default_enabled: true,
        cache_dir: "wanx-mouse",
        hidden: false,
    },
    ToolMeta {
        id: "stats_tool",
        name: "统计工具",
        group: "工具设置",
        description: "统计鼠标点击、滚轮与键盘按键的使用情况",
        default_shortcut: None,
        default_enabled: true,
        cache_dir: "wanx-stats",
        hidden: false,
    },
    ToolMeta {
        id: "health_tool",
        name: "健康工作",
        group: "工具设置",
        description: "久坐提醒、连续使用提醒与护眼提醒，右下角温馨小卡片提示",
        default_shortcut: None,
        default_enabled: true,
        cache_dir: "wanx-health",
        hidden: false,
    },
    ToolMeta {
        id: "key_mapping",
        name: "键盘工具",
        group: "工具设置",
        description: "按键映射（单键 / 多键组合）与按键回显",
        default_shortcut: None,
        default_enabled: true,
        cache_dir: "wanx-keymap",
        hidden: false,
    },
    ToolMeta {
        id: "keymap_show_defs",
        name: "显示快捷键",
        group: "工具设置",
        description: "在当前屏幕居中弹出前台软件的快捷键列表（键盘工具的独立快捷键路由项）",
        default_shortcut: Some("ctrl-`"),
        default_enabled: true,
        cache_dir: "wanx-keymap",
        hidden: true,
    },
    ToolMeta {
        id: "window_tool",
        name: "窗口工具",
        group: "工具设置",
        description: "窗口排布（拖动窗口到屏幕顶部选择布局）、任意拖动与缩放、窗口扩展菜单",
        default_shortcut: None,
        default_enabled: true,
        cache_dir: "wanx-window",
        hidden: false,
    },
    ToolMeta {
        id: "clipboard_tool",
        name: "剪贴板",
        group: "工具设置",
        description: "记录复制的文本、图片、视频地址与目录路径，支持分组、自定义短语与快捷面板",
        default_shortcut: Some("alt-`"),
        default_enabled: true,
        cache_dir: "wanx-clipboard",
        hidden: false,
    },
    ToolMeta {
        id: "todo_tool",
        name: "待办记事",
        group: "工具设置",
        description: "屏幕左/右侧贴边半胶囊，左键展开收起待办与记事；右键管理并点击打开对象编辑窗口",
        default_shortcut: None,
        default_enabled: true,
        cache_dir: "wanx-todo",
        hidden: false,
    },
    ToolMeta {
        id: "screenshot_tool",
        name: "屏幕工具",
        group: "工具设置",
        description: "框选截图、标注编辑、长截图、贴图、GIF / 视频录制与二维码识别",
        default_shortcut: Some("f1"),
        default_enabled: true,
        cache_dir: "wanx-shot",
        hidden: false,
    },
    ToolMeta {
        id: "screenshot_translate",
        name: "截图翻译",
        group: "工具设置",
        description: "框选截图后自动贴图并原位显示英译中译文",
        default_shortcut: Some("ctrl-shift-f1"),
        default_enabled: true,
        cache_dir: "wanx-shot",
        hidden: true,
    },
    ToolMeta {
        id: "screenshot_quick_pin",
        name: "快速贴图",
        group: "工具设置",
        description: "框选区域后直接贴图到屏幕上，跳过工具栏标注步骤",
        default_shortcut: Some("ctrl-f1"),
        default_enabled: true,
        cache_dir: "wanx-shot",
        hidden: true,
    },
    ToolMeta {
        id: "screenshot_file_pin",
        name: "文件贴图",
        group: "工具设置",
        description: "在资源管理器中选中图片文件后按快捷键直接贴图",
        default_shortcut: Some("alt-f2"),
        default_enabled: true,
        cache_dir: "wanx-shot",
        hidden: true,
    },
    ToolMeta {
        id: "screenshot_last_pin",
        name: "上一个贴图",
        group: "工具设置",
        description: "将贴图历史中的最后一张图片再次贴到屏幕上",
        default_shortcut: Some("ctrl-f2"),
        default_enabled: true,
        cache_dir: "wanx-shot",
        hidden: true,
    },
    ToolMeta {
        id: "screen_annotation",
        name: "屏幕标注",
        group: "工具设置",
        description: "在屏幕上直接绘制（内容穿透），支持矩形、圆形、直线、荧光笔、箭头、马赛克、文字、序号、局部橡皮擦与白板",
        default_shortcut: Some("alt-q"),
        default_enabled: true,
        cache_dir: "wanx-shot",
        hidden: true,
    },
    ToolMeta {
        id: "translate_tool",
        name: "查词工具",
        group: "工具设置",
        description: "内置汉英双向轻量词典：汉译英显示音标并支持英文朗读，英译汉显示拼音；未收录时回退本地离线翻译模型",
        default_shortcut: Some("alt-a"),
        default_enabled: true,
        cache_dir: "wanx-translate",
        hidden: false,
    },
];

pub fn tool_meta(id: &str) -> Option<&'static ToolMeta> {
    TOOL_REGISTRY.iter().find(|t| t.id == id)
}

fn default_true() -> bool {
    true
}
fn default_language() -> String {
    "zh-CN".into()
}
fn default_accent() -> String {
    "60a5fa".into()
}
fn default_radius() -> f32 {
    8.0
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            start_minimized: false,
            auto_start: false,
            run_as_admin: false,
            close_to_tray: true,
            show_tray_icon: true,
            language: default_language(),
            cache_dir: String::new(),
        }
    }
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            mode: ThemeMode::Dark,
            accent: default_accent(),
            radius: default_radius(),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        let mut tools = BTreeMap::new();
        for meta in TOOL_REGISTRY {
            tools.insert(
                meta.id.to_string(),
                ToolConfig {
                    enabled: meta.default_enabled,
                    shortcut: meta.default_shortcut.map(str::to_string),
                    settings: Value::Object(JsonMap::new()),
                },
            );
        }
        Self {
            version: CONFIG_VERSION,
            general: GeneralConfig::default(),
            theme: ThemeConfig::default(),
            tools,
            ui: UiState::default(),
        }
    }
}

impl Config {
    /// 配置文件路径：优先 `WANXTOOLS_CONFIG`，兼容旧 `WANX_CONFIG`；
    /// 默认位于 `%APPDATA%\WanxTools\config.json`（非 Windows 为 `~/.config/wanxtools/config.json`）。
    pub fn path() -> PathBuf {
        if let Some(p) = Self::config_env_override() {
            return PathBuf::from(p);
        }
        Self::default_config_path("WanxTools", "wanxtools")
    }

    /// 更名前（WanX）的默认配置路径，仅用于首次迁移旧配置。
    pub fn legacy_path() -> PathBuf {
        Self::default_config_path("WanX", "wanx")
    }

    /// 环境变量覆盖值（新名优先，旧名回退）；为空表示使用默认路径。
    fn config_env_override() -> Option<String> {
        for key in ["WANXTOOLS_CONFIG", "WANX_CONFIG"] {
            if let Ok(p) = std::env::var(key)
                && !p.trim().is_empty()
            {
                return Some(p);
            }
        }
        None
    }

    fn default_config_path(windows_dir: &str, unix_dir: &str) -> PathBuf {
        #[cfg(target_os = "windows")]
        {
            if let Ok(appdata) = std::env::var("APPDATA") {
                return PathBuf::from(appdata).join(windows_dir).join("config.json");
            }
        }
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        PathBuf::from(home)
            .join(".config")
            .join(unix_dir)
            .join("config.json")
    }

    /// 配置所在目录，即程序允许写入配置数据的目录。
    pub fn dir() -> PathBuf {
        Self::path()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    }

    /// 程序运行目录：可执行文件所在目录；无法取得时回退当前工作目录。
    pub fn runtime_dir() -> PathBuf {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
    }

    /// 默认缓存根目录：`<运行目录>/cache`。
    pub fn default_cache_root() -> PathBuf {
        Self::runtime_dir().join("cache")
    }

    /// 当前生效的缓存根目录。
    ///
    /// 优先级：已应用的配置覆盖（[`Self::apply_cache_dir`]）→ `WANXTOOLS_CACHE` 环境变量
    /// （兼容旧 `WANX_CACHE`）→ 默认 `<运行目录>/cache`。环境变量仅用于测试隔离等未加载配置的场景。
    pub fn cache_root() -> PathBuf {
        if let Some(root) = CACHE_ROOT_OVERRIDE
            .get()
            .and_then(|lock| lock.read().ok().and_then(|g| g.clone()))
        {
            return root;
        }
        if let Ok(raw) = std::env::var(crate::cache::CACHE_ENV)
            .or_else(|_| std::env::var(crate::cache::LEGACY_CACHE_ENV))
        {
            let cleaned = crate::cache::sanitize_root_input(&raw);
            if !cleaned.is_empty() {
                return crate::cache::resolve_cache_root(&cleaned);
            }
        }
        Self::default_cache_root()
    }

    /// 按配置项 `general.cache_dir` 更新进程内生效的缓存根目录（空值恢复默认位置）。
    pub fn apply_cache_dir(&self) {
        let root = crate::cache::resolve_cache_root(&self.general.cache_dir);
        if let Ok(mut g) = CACHE_ROOT_OVERRIDE
            .get_or_init(|| RwLock::new(None))
            .write()
        {
            *g = Some(root);
        }
    }

    /// 启动初始化：应用缓存配置，并在旧版缓存仍位于 `<配置目录>/cache`（含更名前 WanX 目录）时自动迁移一次，
    /// 使默认位置切换到运行目录后继续复用已有图标与索引缓存。
    pub fn init_cache(&self) {
        self.apply_cache_dir();
        let target = Self::cache_root();
        let mut legacy_dirs = vec![Self::dir().join("cache")];
        if let Some(parent) = Self::legacy_path().parent() {
            legacy_dirs.push(parent.join("cache"));
        }
        for legacy in legacy_dirs {
            if crate::cache::same_path(&legacy, &target) || !legacy.is_dir() {
                continue;
            }
            if TOOL_REGISTRY
                .iter()
                .any(|meta| target.join(meta.cache_dir).is_dir())
            {
                return;
            }
            if let Err(e) = crate::cache::migrate_cache_root(&legacy, &target) {
                eprintln!("[WanxTools] 旧版缓存迁移失败：{e}");
            } else {
                return;
            }
        }
    }

    /// 工具缓存目录：`<缓存根目录>/<工具组件英文名>`，用于存放图标、搜索索引等可重建数据。
    pub fn cache_dir(tool_cache_name: &str) -> PathBuf {
        Self::cache_root().join(tool_cache_name)
    }

    /// 按工具 id 取缓存目录：目录名取自工具注册表中的组件英文名（如 `wanx-launcher`）。
    pub fn tool_cache_dir(tool_id: &str) -> PathBuf {
        let name = tool_meta(tool_id)
            .map(|meta| meta.cache_dir)
            .unwrap_or(tool_id);
        Self::cache_dir(name)
    }

    pub fn load() -> Self {
        let path = Self::path();
        let mut cfg = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str::<Self>(&text).unwrap_or_else(|e| {
                eprintln!("[WanxTools] 配置文件解析失败（{e}），已使用默认配置");
                Self::default()
            }),
            Err(_) => {
                // 首次以 WanxTools 名称启动：把更名前 WanX 目录的配置迁移过来，避免丢失用户数据。
                let legacy = Self::legacy_path();
                if Self::config_env_override().is_none() && !path.exists() && legacy.is_file() {
                    std::fs::read_to_string(&legacy)
                        .ok()
                        .and_then(|text| serde_json::from_str::<Self>(&text).ok())
                        .unwrap_or_default()
                } else {
                    Self::default()
                }
            }
        };
        cfg.normalize();
        if !path.exists() {
            let _ = cfg.save();
        }
        cfg
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::path();
        let dir = path
            .parent()
            .ok_or_else(|| "配置文件路径缺少父目录".to_string())?;
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 补齐缺失的工具项、规范化快捷键、校正圆角范围。
    pub fn normalize(&mut self) {
        self.version = CONFIG_VERSION;
        if !(1.0..=32.0).contains(&self.theme.radius) {
            self.theme.radius = 8.0;
        }
        self.general.cache_dir = crate::cache::sanitize_root_input(&self.general.cache_dir);
        // 新增「快速贴图」默认占用 Ctrl+F1 前，把旧版默认 Ctrl+F1 的截图翻译迁移到新默认，
        // 避免两个隐藏快捷键路由冲突（仅首次补齐快速贴图时执行一次）。
        let had_quick_pin = self.tools.contains_key("screenshot_quick_pin");
        for meta in TOOL_REGISTRY {
            self.tools
                .entry(meta.id.to_string())
                .or_insert_with(|| ToolConfig {
                    enabled: meta.default_enabled,
                    shortcut: meta.default_shortcut.map(str::to_string),
                    settings: Value::Object(JsonMap::new()),
                });
        }
        for tool in self.tools.values_mut() {
            if let Some(s) = tool.shortcut.as_deref() {
                if s.trim().is_empty() {
                    tool.shortcut = None;
                } else if let Ok(canonical) = normalize_hotkey(s) {
                    tool.shortcut = Some(canonical);
                }
            }
        }
        if !had_quick_pin
            && let Some(translate) = self.tools.get_mut("screenshot_translate")
            && translate.shortcut.as_deref() == Some("ctrl-f1")
        {
            translate.shortcut = Some("ctrl-shift-f1".to_string());
        }
        // 文件贴图历史默认值迁移：旧默认 F2、随后短暂默认的 Shift+F2 统一迁移为 Alt+F2；
        // 迁移后写入标记，之后用户手动设置（包括改回旧快捷键）不再被覆盖。
        if let Some(file_pin) = self.tools.get_mut("screenshot_file_pin") {
            let migrated = file_pin
                .settings
                .as_object()
                .and_then(|s| s.get("alt_f2_shortcut_migrated"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !migrated {
                if matches!(file_pin.shortcut.as_deref(), Some("f2" | "shift-f2")) {
                    file_pin.shortcut = Some("alt-f2".to_string());
                }
                if let Some(settings) = file_pin.settings.as_object_mut() {
                    settings.insert("legacy_f2_shortcut_migrated".to_string(), Value::Bool(true));
                    settings.insert("alt_f2_shortcut_migrated".to_string(), Value::Bool(true));
                }
            }
        }
        self.migrate_key_echo_settings();
    }

    /// 旧版按键回显配置保存在统计工具下；迁移到键盘工具（仅当键盘工具尚无回显配置时）。
    fn migrate_key_echo_settings(&mut self) {
        const KEYS: [&str; 4] = [
            "key_echo_enabled",
            "key_echo_pos",
            "key_echo_duration_ms",
            "key_echo_size_px",
        ];
        let Some(stats) = self
            .tools
            .get("stats_tool")
            .and_then(|t| t.settings.as_object())
            .cloned()
        else {
            return;
        };
        if !KEYS.iter().any(|k| stats.contains_key(*k)) {
            return;
        }
        let Some(km) = self
            .tools
            .get_mut("key_mapping")
            .and_then(|t| t.settings.as_object_mut())
        else {
            return;
        };
        if km.contains_key("key_echo_enabled") {
            return;
        }
        for k in KEYS {
            if let Some(v) = stats.get(k) {
                km.insert(k.to_string(), v.clone());
            }
        }
    }

    pub fn tool(&self, id: &str) -> ToolConfig {
        self.tools.get(id).cloned().unwrap_or_default()
    }

    pub fn set_tool(&mut self, id: &str, cfg: ToolConfig) {
        self.tools.insert(id.to_string(), cfg);
    }

    pub fn is_enabled(&self, id: &str) -> bool {
        self.tools.get(id).map(|t| t.enabled).unwrap_or(false)
    }

    /// 已启用且配置了快捷键的工具路由表。
    pub fn active_shortcuts(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for meta in TOOL_REGISTRY {
            if let Some(t) = self.tools.get(meta.id) {
                if t.enabled {
                    if let Some(s) = t.shortcut.as_deref() {
                        if !s.trim().is_empty() {
                            out.push((s.to_string(), meta.id.to_string()));
                        }
                    }
                }
            }
        }
        out
    }

    /// 工具箱中可见的全部工具（按用户拖动排序后的顺序）。
    pub fn ordered_tools(&self) -> Vec<&'static ToolMeta> {
        let mut out: Vec<&'static ToolMeta> = Vec::new();
        for id in &self.ui.tool_order {
            if let Some(meta) = TOOL_REGISTRY
                .iter()
                .find(|meta| !meta.hidden && meta.id == id.as_str())
            {
                if !out.iter().any(|m| m.id == meta.id) {
                    out.push(meta);
                }
            }
        }
        for meta in TOOL_REGISTRY.iter().filter(|meta| !meta.hidden) {
            if !out.iter().any(|m| m.id == meta.id) {
                out.push(meta);
            }
        }
        out
    }

    /// 已启用工具的静态元信息，供左侧「工具设置」分组渲染（与工具箱顺序一致）。
    pub fn enabled_tools(&self) -> Vec<&'static ToolMeta> {
        self.ordered_tools()
            .into_iter()
            .filter(|meta| self.is_enabled(meta.id))
            .collect()
    }
}

/// 合并短时间内的连续配置修改，并在单个后台线程中落盘，避免每次按键都同步写盘阻塞 UI。
#[derive(Clone)]
pub struct ConfigSaver {
    tx: mpsc::Sender<SaveCommand>,
}

enum SaveCommand {
    Schedule(Config),
    Flush(mpsc::SyncSender<()>),
}

impl ConfigSaver {
    /// 合并窗口 120ms；应用退出前调用 [`Self::flush`] 保证最后一次修改落盘。
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::channel::<SaveCommand>();
        std::thread::Builder::new()
            .name("wanxtools-config-saver".into())
            .spawn(move || {
                let mut pending: Option<Config> = None;
                let mut last_written: Option<String> = None;
                loop {
                    let msg = match rx.recv_timeout(Duration::from_millis(120)) {
                        Ok(m) => m,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if let Some(config) = pending.take() {
                                Self::serialize_and_write(&config, &mut last_written);
                            }
                            continue;
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    };
                    match msg {
                        SaveCommand::Schedule(config) => pending = Some(config),
                        SaveCommand::Flush(ack) => {
                            if let Some(config) = pending.take() {
                                Self::serialize_and_write(&config, &mut last_written);
                            }
                            let _ = ack.send(());
                        }
                    }
                }
                if let Some(config) = pending {
                    Self::serialize_and_write(&config, &mut last_written);
                }
            })
            .ok();
        Self { tx }
    }

    /// 仅克隆快照投递到后台线程；序列化与落盘均不在 UI 线程执行。
    pub fn schedule(&self, config: &Config) {
        let _ = self.tx.send(SaveCommand::Schedule(config.clone()));
    }

    fn serialize_and_write(config: &Config, last_written: &mut Option<String>) {
        let Ok(text) = serde_json::to_string_pretty(config) else {
            return;
        };
        if last_written.as_deref() == Some(text.as_str()) {
            return;
        }
        Self::write(&text);
        *last_written = Some(text);
    }

    pub fn flush(&self) {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if self.tx.send(SaveCommand::Flush(ack_tx)).is_ok() {
            let _ = ack_rx.recv_timeout(Duration::from_secs(2));
        }
    }

    fn write(text: &str) {
        let path = Config::path();
        let Some(dir) = path.parent() else { return };
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_start_hidden_alias_is_read() {
        let cfg: Config =
            serde_json::from_str(r#"{"general":{"start_hidden":true,"show_tray_icon":false}}"#)
                .unwrap();
        assert!(cfg.general.start_minimized);
        assert!(!cfg.general.show_tray_icon);
        assert!(!cfg.general.auto_start);
        assert!(!cfg.general.run_as_admin);
    }

    #[test]
    fn mouse_tool_defaults_enabled_when_new_or_migrated() {
        let cfg = Config::default();
        assert!(cfg.is_enabled("quick_launcher"));
        assert!(cfg.is_enabled("mouse_tool"));
        let mouse = cfg.tool("mouse_tool");
        assert_eq!(mouse.shortcut, None);
        assert!(mouse.settings.is_object());

        // 旧配置缺少鼠标工具时，规范化自动补齐并默认启用；用户显式关闭则保持关闭。
        let mut legacy: Config = serde_json::from_str(
            r#"{"tools":{"quick_launcher":{"enabled":true,"shortcut":"alt-space","settings":{}}}}"#,
        )
        .unwrap();
        legacy.normalize();
        assert!(legacy.is_enabled("mouse_tool"));
        assert_eq!(legacy.tool("mouse_tool").shortcut, None);

        let mut disabled: Config =
            serde_json::from_str(r#"{"tools":{"mouse_tool":{"enabled":false,"settings":{}}}}"#)
                .unwrap();
        disabled.normalize();
        assert!(!disabled.is_enabled("mouse_tool"));
    }

    #[test]
    fn shot_hidden_shortcuts_default_and_migrate_translate() {
        let cfg = Config::default();
        assert!(cfg.is_enabled("screenshot_translate"));
        assert_eq!(
            cfg.tool("screenshot_translate").shortcut.as_deref(),
            Some("ctrl-shift-f1")
        );
        assert_eq!(
            cfg.tool("screenshot_quick_pin").shortcut.as_deref(),
            Some("ctrl-f1")
        );
        assert_eq!(
            cfg.tool("screenshot_file_pin").shortcut.as_deref(),
            Some("alt-f2")
        );
        assert_eq!(
            cfg.tool("screenshot_last_pin").shortcut.as_deref(),
            Some("ctrl-f2")
        );
        let routes = cfg.active_shortcuts();
        assert!(
            routes
                .iter()
                .any(|(s, id)| s == "ctrl-f1" && id == "screenshot_quick_pin")
        );
        assert!(
            routes
                .iter()
                .any(|(s, id)| s == "alt-f2" && id == "screenshot_file_pin")
        );
        assert!(
            routes
                .iter()
                .any(|(s, id)| s == "ctrl-f2" && id == "screenshot_last_pin")
        );
        assert!(cfg.enabled_tools().iter().all(|m| !m.hidden));
        assert!(
            cfg.enabled_tools()
                .iter()
                .all(|m| m.id != "screenshot_translate")
        );

        // 旧配置升级时自动补齐隐藏快捷键项；旧默认 Ctrl+F1 的截图翻译迁移到 Ctrl+Shift+F1。
        let mut legacy: Config = serde_json::from_str(
            r#"{"tools":{"screenshot_tool":{"enabled":true,"shortcut":"f1","settings":{}},"screenshot_translate":{"enabled":true,"shortcut":"ctrl-f1","settings":{}}}}"#,
        )
        .unwrap();
        legacy.normalize();
        assert_eq!(
            legacy.tool("screenshot_translate").shortcut.as_deref(),
            Some("ctrl-shift-f1")
        );
        assert_eq!(
            legacy.tool("screenshot_quick_pin").shortcut.as_deref(),
            Some("ctrl-f1")
        );
        assert_eq!(
            legacy.tool("screenshot_file_pin").shortcut.as_deref(),
            Some("alt-f2")
        );
        assert_eq!(
            legacy.tool("screenshot_last_pin").shortcut.as_deref(),
            Some("ctrl-f2")
        );

        // 旧版本已保存的 F2 或 Shift+F2（文件贴图旧默认）升级后迁移为 Alt+F2；
        // 迁移标记写入后，用户手动改为其他快捷键不会被再次覆盖。
        for legacy_shortcut in ["f2", "shift-f2"] {
            let json = format!(
                r#"{{"tools":{{"screenshot_file_pin":{{"enabled":true,"shortcut":"{legacy_shortcut}","settings":{{}}}}}}}}"#
            );
            let mut old: Config = serde_json::from_str(&json).unwrap();
            old.normalize();
            assert_eq!(
                old.tool("screenshot_file_pin").shortcut.as_deref(),
                Some("alt-f2")
            );
            old.tools.get_mut("screenshot_file_pin").unwrap().shortcut = Some("alt-p".to_string());
            old.normalize();
            assert_eq!(
                old.tool("screenshot_file_pin").shortcut.as_deref(),
                Some("alt-p")
            );
        }
        // 已迁移过旧默认（保留 legacy 标记）的配置仍会迁移到 Alt+F2。
        let mut shift_migrated: Config = serde_json::from_str(
            r#"{"tools":{"screenshot_file_pin":{"enabled":true,"shortcut":"shift-f2","settings":{"legacy_f2_shortcut_migrated":true}}}}"#,
        )
        .unwrap();
        shift_migrated.normalize();
        assert_eq!(
            shift_migrated
                .tool("screenshot_file_pin")
                .shortcut
                .as_deref(),
            Some("alt-f2")
        );
        // 用户迁移后手动选择的 Shift+F2 不再被覆盖。
        shift_migrated
            .tools
            .get_mut("screenshot_file_pin")
            .unwrap()
            .shortcut = Some("shift-f2".to_string());
        shift_migrated.normalize();
        assert_eq!(
            shift_migrated
                .tool("screenshot_file_pin")
                .shortcut
                .as_deref(),
            Some("shift-f2")
        );

        // 用户自定义的翻译快捷键保持不变。
        let mut custom: Config = serde_json::from_str(
            r#"{"tools":{"screenshot_translate":{"enabled":true,"shortcut":"alt-t","settings":{}}}}"#,
        )
        .unwrap();
        custom.normalize();
        assert_eq!(
            custom.tool("screenshot_translate").shortcut.as_deref(),
            Some("alt-t")
        );
    }

    #[test]
    fn new_tools_receive_default_shortcuts_on_normalize() {
        let mut cfg: Config = serde_json::from_str(r#"{"tools":{}}"#).unwrap();
        cfg.normalize();
        let annot = cfg.tool("screen_annotation");
        assert_eq!(annot.shortcut.as_deref(), Some("alt-q"));
        assert!(annot.enabled);
        let translate = cfg.tool("translate_tool");
        assert_eq!(translate.shortcut.as_deref(), Some("alt-a"));
        assert!(translate.enabled);
        assert!(
            cfg.active_shortcuts()
                .iter()
                .any(|(_, id)| id == "screen_annotation")
        );
        assert!(
            cfg.active_shortcuts()
                .iter()
                .any(|(_, id)| id == "translate_tool")
        );
    }
}
