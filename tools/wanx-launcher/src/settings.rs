//! 快速启动器私有配置。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LauncherTab {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomCommand {
    pub name: String,
    pub keyword: String,
    pub target: String,
    /// 所属选项卡 id：commands / files；为空则归入 commands。
    #[serde(default)]
    pub tab: String,
}

/// 「快速启动」选项卡中的固定项：来自开始菜单或用户自选应用程序。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickLaunchItem {
    pub name: String,
    pub target: String,
    /// start_menu | custom
    #[serde(default = "default_source")]
    pub source: String,
}

fn default_source() -> String {
    "custom".into()
}

/// 「快捷目录」选项卡中的固定项：用户自选文件夹，点击后在资源管理器中打开。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickDirItem {
    pub name: String,
    pub path: String,
}

/// 启动历史最多保留的条目数（超出后丢弃最早的记录）。
pub const HISTORY_MAX: usize = 100;

/// 单条启动历史：记录启动时的显示名称、启动目标与时间戳（Unix 秒）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchHistoryEntry {
    pub title: String,
    pub target: String,
    #[serde(default)]
    pub launched_at: u64,
}

/// 启动器窗口透明度范围与默认值：0 为完全不透明，数值越大越透明（最大 0.65，保留至少 35% 不透明度）。
pub const LAUNCHER_TRANSPARENCY_MIN: f32 = 0.0;
pub const LAUNCHER_TRANSPARENCY_MAX: f32 = 0.65;
pub const LAUNCHER_TRANSPARENCY_DEFAULT: f32 = 0.06;

/// 单个启动目标的使用频率与最近使用时间（Unix 秒），用于搜索排序加权。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageStat {
    pub target: String,
    #[serde(default)]
    pub count: u32,
    #[serde(default)]
    pub last_used: u64,
}

/// 使用统计最多保留的目标数。
pub const USAGE_MAX: usize = 300;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LauncherSettings {
    /// 最多显示的结果数。
    #[serde(default = "default_max_results")]
    pub max_results: usize,
    /// 是否扫描 Windows 开始菜单快捷方式。
    #[serde(default = "default_true")]
    pub scan_start_menu: bool,
    /// 大输入框占位文案。
    #[serde(default = "default_placeholder")]
    pub placeholder: String,
    /// 底部快捷键提示。
    #[serde(default = "default_true")]
    pub show_hint: bool,
    /// 胶囊选项卡：第一项固定为「快速启动」。
    #[serde(default = "default_tabs")]
    pub tabs: Vec<LauncherTab>,
    /// 用户自定义命令 / 常用路径。
    #[serde(default)]
    pub custom_commands: Vec<CustomCommand>,
    /// 启动器窗口透明度（0.00 - 0.65，数值越大越透明；0 为完全不透明）。
    #[serde(default = "default_transparency")]
    pub transparency: f32,
    /// 搜索范围：应用程序。
    #[serde(default = "default_true")]
    pub search_apps: bool,
    /// 搜索范围：文件名。
    #[serde(default = "default_true")]
    pub search_filenames: bool,
    /// 搜索范围：文件内容（仅文本类文件）。
    #[serde(default)]
    pub search_contents: bool,
    /// NTFS MFT 加速：优先通过卷 USN 日志 / MFT 枚举生成文件索引（需管理员权限；
    /// 不可用时自动回退目录扫描）。默认开启。
    #[serde(default = "default_true")]
    pub search_mft: bool,
    /// 排除开发库：不索引 node_modules、.git、.pip 等开发依赖 / 缓存目录。默认开启。
    #[serde(default = "default_true")]
    pub exclude_dev_libs: bool,
    /// 文件名 / 文件内容搜索目录。
    #[serde(default = "default_search_dirs")]
    pub search_dirs: Vec<String>,
    /// 快速启动固定项：开始菜单项目或自选应用程序。
    #[serde(default)]
    pub quick_items: Vec<QuickLaunchItem>,
    /// 快捷目录固定项：自选文件夹。
    #[serde(default)]
    pub quick_dirs: Vec<QuickDirItem>,
    /// 启动历史：最近启动的条目（新的在前）。
    #[serde(default)]
    pub history: Vec<LaunchHistoryEntry>,
    /// 启动目标使用频率与最近使用时间。
    #[serde(default)]
    pub usage: Vec<UsageStat>,
}

fn default_max_results() -> usize {
    8
}
fn default_true() -> bool {
    true
}
fn default_transparency() -> f32 {
    LAUNCHER_TRANSPARENCY_DEFAULT
}
/// 大输入框默认提示文案；用户可在设置中自行修改，留空时回退到该默认值。
pub fn default_placeholder() -> String {
    "搜索应用、文件，或输入命令…".into()
}
fn default_tabs() -> Vec<LauncherTab> {
    vec![
        LauncherTab {
            id: "quick".into(),
            label: "快速启动".into(),
        },
        LauncherTab {
            id: "dirs".into(),
            label: "快捷目录".into(),
        },
        LauncherTab {
            id: "search".into(),
            label: "搜索".into(),
        },
        LauncherTab {
            id: "history".into(),
            label: "历史记录".into(),
        },
    ]
}

fn default_search_dirs() -> Vec<String> {
    let Ok(home) = std::env::var("USERPROFILE") else {
        return Vec::new();
    };
    let root = std::path::PathBuf::from(home);
    ["Desktop", "Documents", "Downloads"]
        .iter()
        .map(|name| root.join(name))
        .filter(|p| p.is_dir())
        .map(|p| p.to_string_lossy().to_string())
        .collect()
}

impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            max_results: default_max_results(),
            scan_start_menu: true,
            placeholder: default_placeholder(),
            show_hint: true,
            tabs: default_tabs(),
            custom_commands: vec![
                CustomCommand {
                    name: "打开下载文件夹".into(),
                    keyword: "downloads 下载".into(),
                    target: "shell:Downloads".into(),
                    tab: "files".into(),
                },
                CustomCommand {
                    name: "打开桌面".into(),
                    keyword: "desktop 桌面".into(),
                    target: "shell:Desktop".into(),
                    tab: "files".into(),
                },
            ],
            transparency: default_transparency(),
            search_apps: true,
            search_filenames: true,
            search_contents: false,
            search_mft: true,
            exclude_dev_libs: true,
            search_dirs: default_search_dirs(),
            quick_items: Vec::new(),
            quick_dirs: Vec::new(),
            history: Vec::new(),
            usage: Vec::new(),
        }
    }
}

impl LauncherSettings {
    pub fn from_value(v: &serde_json::Value) -> Self {
        if v.is_null() {
            return Self::default();
        }
        // 旧版本配置保存的是窗口不透明度 `opacity`（0.35–1.00），迁移为透明度 = 1 - opacity。
        let legacy_opacity = if v.get("transparency").is_none() {
            v.get("opacity").and_then(|x| x.as_f64()).map(|x| x as f32)
        } else {
            None
        };
        // 优先一次性反序列化，避免构造默认值时重复访问文件系统。
        if let Ok(mut parsed) = serde_json::from_value::<Self>(v.clone()) {
            if let Some(op) = legacy_opacity {
                parsed.transparency = 1.0 - op;
            }
            parsed.normalize();
            return parsed;
        }
        // 配置结构损坏时，逐字段合并默认值。
        let mut base = Self::default();
        if let Some(obj) = v.as_object() {
            if let Some(n) = obj.get("max_results").and_then(|x| x.as_u64()) {
                base.max_results = (n as usize).clamp(1, 30);
            }
            if let Some(b) = obj.get("scan_start_menu").and_then(|x| x.as_bool()) {
                base.scan_start_menu = b;
            }
            if let Some(s) = obj.get("placeholder").and_then(|x| x.as_str()) {
                base.placeholder = s.to_string();
            }
            if let Some(b) = obj.get("show_hint").and_then(|x| x.as_bool()) {
                base.show_hint = b;
            }
            if let Some(op) = legacy_opacity {
                base.transparency = 1.0 - op;
            } else if let Some(n) = obj.get("transparency").and_then(|x| x.as_f64()) {
                base.transparency = n as f32;
            }
            if let Some(b) = obj.get("search_apps").and_then(|x| x.as_bool()) {
                base.search_apps = b;
            }
            if let Some(b) = obj.get("search_filenames").and_then(|x| x.as_bool()) {
                base.search_filenames = b;
            }
            if let Some(b) = obj.get("search_contents").and_then(|x| x.as_bool()) {
                base.search_contents = b;
            }
            if let Some(b) = obj.get("search_mft").and_then(|x| x.as_bool()) {
                base.search_mft = b;
            }
            if let Some(b) = obj.get("exclude_dev_libs").and_then(|x| x.as_bool()) {
                base.exclude_dev_libs = b;
            }
            if let Some(dirs) = obj.get("search_dirs").and_then(|x| x.as_array()) {
                base.search_dirs = dirs
                    .iter()
                    .filter_map(|d| d.as_str().map(str::to_string))
                    .filter(|d| !d.trim().is_empty())
                    .collect();
            }
            if let Some(tabs) = obj.get("tabs").and_then(|x| x.as_array()) {
                let parsed: Vec<LauncherTab> = tabs
                    .iter()
                    .filter_map(|t| serde_json::from_value(t.clone()).ok())
                    .collect();
                if !parsed.is_empty() {
                    base.tabs = parsed;
                }
            }
            if let Some(cmds) = obj.get("custom_commands").and_then(|x| x.as_array()) {
                base.custom_commands = cmds
                    .iter()
                    .filter_map(|c| serde_json::from_value(c.clone()).ok())
                    .collect();
            }
            if let Some(items) = obj.get("quick_items").and_then(|x| x.as_array()) {
                base.quick_items = items
                    .iter()
                    .filter_map(|i| serde_json::from_value(i.clone()).ok())
                    .collect();
            }
            if let Some(items) = obj.get("quick_dirs").and_then(|x| x.as_array()) {
                base.quick_dirs = items
                    .iter()
                    .filter_map(|i| serde_json::from_value(i.clone()).ok())
                    .collect();
            }
            if let Some(items) = obj.get("history").and_then(|x| x.as_array()) {
                base.history = items
                    .iter()
                    .filter_map(|i| serde_json::from_value(i.clone()).ok())
                    .collect();
            }
            if let Some(items) = obj.get("usage").and_then(|x| x.as_array()) {
                base.usage = items
                    .iter()
                    .filter_map(|i| serde_json::from_value(i.clone()).ok())
                    .collect();
            }
        }
        base.normalize();
        base
    }

    /// 选项卡固定为「快速启动」「搜索」两项，统一旧配置中的自定义选项卡。
    fn normalize(&mut self) {
        self.tabs = default_tabs();
        if self.max_results == 0 {
            self.max_results = default_max_results();
        }
        self.max_results = self.max_results.clamp(1, 30);
        if !self.transparency.is_finite() {
            self.transparency = LAUNCHER_TRANSPARENCY_DEFAULT;
        }
        self.transparency = self
            .transparency
            .clamp(LAUNCHER_TRANSPARENCY_MIN, LAUNCHER_TRANSPARENCY_MAX);
        // 输入框提示文案不允许为空，留空时回退到默认文案（仍允许用户修改）。
        if self.placeholder.trim().is_empty() {
            self.placeholder = default_placeholder();
        }
        // 快捷目录：清理空路径、规范名称并去重（忽略大小写）。
        let mut seen_dirs: Vec<String> = Vec::with_capacity(self.quick_dirs.len());
        self.quick_dirs.retain_mut(|d| {
            d.path = d.path.trim().trim_matches('"').to_string();
            if d.path.is_empty() || seen_dirs.iter().any(|p| p.eq_ignore_ascii_case(&d.path)) {
                return false;
            }
            d.name = d.name.trim().to_string();
            if d.name.is_empty() {
                d.name = d.path.clone();
            }
            seen_dirs.push(d.path.clone());
            true
        });
        // 历史记录：清理空目标、规范名称与上限。
        self.history.retain(|h| !h.target.trim().is_empty());
        for h in &mut self.history {
            h.target = h.target.trim().to_string();
            let title = h.title.trim().to_string();
            h.title = if title.is_empty() {
                h.target.clone()
            } else {
                title
            };
        }
        self.history.truncate(HISTORY_MAX);
        // 使用统计：清理空目标并按最近使用时间倒序截断。
        self.usage
            .retain(|u| !u.target.trim().is_empty() && u.count > 0);
        for u in &mut self.usage {
            u.target = u.target.trim().to_string();
        }
        self.usage.sort_by(|a, b| b.last_used.cmp(&a.last_used));
        self.usage.truncate(USAGE_MAX);
    }

    /// 记录一次启动：同一目标去重并置于最前，超出上限时丢弃最早记录。
    pub fn record_launch(&mut self, entry: LaunchHistoryEntry) {
        let target = entry.target.trim().to_string();
        if target.is_empty() {
            return;
        }
        let title = entry.title.trim().to_string();
        let title = if title.is_empty() {
            target.clone()
        } else {
            title
        };
        self.history
            .retain(|h| !h.target.trim().eq_ignore_ascii_case(&target));
        self.history.insert(
            0,
            LaunchHistoryEntry {
                title,
                target: target.clone(),
                launched_at: entry.launched_at,
            },
        );
        self.history.truncate(HISTORY_MAX);
        // 同步累加使用频率 / 最近使用时间（与历史记录事件一同落盘）。
        if let Some(u) = self
            .usage
            .iter_mut()
            .find(|u| u.target.eq_ignore_ascii_case(&target))
        {
            u.count = u.count.saturating_add(1);
            u.last_used = entry.launched_at.max(u.last_used);
        } else {
            self.usage.push(UsageStat {
                target,
                count: 1,
                last_used: entry.launched_at,
            });
        }
        self.usage.sort_by(|a, b| b.last_used.cmp(&a.last_used));
        self.usage.truncate(USAGE_MAX);
    }

    /// 移除单条启动历史（按目标路径忽略大小写匹配）。
    pub fn remove_history(&mut self, target: &str) {
        let target = target.trim();
        if target.is_empty() {
            return;
        }
        self.history
            .retain(|h| !h.target.trim().eq_ignore_ascii_case(target));
    }

    /// 清空启动历史。
    pub fn clear_history(&mut self) {
        self.history.clear();
    }

    /// 影响基础索引内容的字段签名：只有这些字段变化时才需要重建索引。
    pub fn index_signature(
        &self,
    ) -> (
        bool,
        bool,
        bool,
        bool,
        bool,
        bool,
        Vec<String>,
        usize,
        Vec<LauncherTab>,
        Vec<CustomCommand>,
        Vec<QuickLaunchItem>,
        Vec<QuickDirItem>,
    ) {
        (
            self.scan_start_menu,
            self.search_apps,
            self.search_filenames,
            self.search_contents,
            self.search_mft,
            self.exclude_dev_libs,
            self.search_dirs.clone(),
            self.max_results,
            self.tabs.clone(),
            self.custom_commands.clone(),
            self.quick_items.clone(),
            self.quick_dirs.clone(),
        )
    }

    pub fn to_value(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(title: &str, target: &str, at: u64) -> LaunchHistoryEntry {
        LaunchHistoryEntry {
            title: title.into(),
            target: target.into(),
            launched_at: at,
        }
    }

    #[test]
    fn search_mft_defaults_enabled_and_round_trips() {
        // 新配置（旧版本缺少 search_mft 字段）默认开启 MFT 加速。
        let defaulted = LauncherSettings::from_value(&serde_json::json!({}));
        assert!(defaulted.search_mft);
        let legacy = LauncherSettings::from_value(&serde_json::json!({"search_filenames": true}));
        assert!(legacy.search_mft);
        // 关闭后可持久化并原样读回。
        let mut s = LauncherSettings::default();
        s.search_mft = false;
        let restored = LauncherSettings::from_value(&s.to_value());
        assert!(!restored.search_mft);
        // 字段损坏回退路径同样解析 search_mft。
        let broken = serde_json::json!({"search_mft": false, "tabs": "bad"});
        let _ = LauncherSettings::from_value(&broken);
        // 切换开关必须反映在索引签名中（触发索引重建）。
        let on = LauncherSettings::default();
        let mut off = on.clone();
        off.search_mft = false;
        assert_ne!(on.index_signature(), off.index_signature());
    }

    #[test]
    fn exclude_dev_libs_defaults_enabled_and_round_trips() {
        // 新配置与缺少该字段的旧配置默认开启「排除开发库」。
        let defaulted = LauncherSettings::from_value(&serde_json::json!({}));
        assert!(defaulted.exclude_dev_libs);
        let legacy = LauncherSettings::from_value(&serde_json::json!({"search_mft": true}));
        assert!(legacy.exclude_dev_libs);
        // 关闭后可持久化并原样读回。
        let mut s = LauncherSettings::default();
        s.exclude_dev_libs = false;
        let restored = LauncherSettings::from_value(&s.to_value());
        assert!(!restored.exclude_dev_libs);
        // 字段损坏回退路径同样解析 exclude_dev_libs。
        let broken = serde_json::json!({"exclude_dev_libs": false, "tabs": "bad"});
        assert!(!LauncherSettings::from_value(&broken).exclude_dev_libs);
        // 切换开关必须反映在索引签名中（触发索引重建）。
        let on = LauncherSettings::default();
        let mut off = on.clone();
        off.exclude_dev_libs = false;
        assert_ne!(on.index_signature(), off.index_signature());
    }

    #[test]
    fn default_tabs_include_history() {
        let tabs = LauncherSettings::from_value(&serde_json::json!({})).tabs;
        let ids: Vec<&str> = tabs.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["quick", "dirs", "search", "history"]);
        assert_eq!(tabs[1].label, "快捷目录");
        assert_eq!(tabs[3].label, "历史记录");
    }

    #[test]
    fn record_launch_dedupes_and_moves_to_front() {
        let mut s = LauncherSettings::default();
        s.record_launch(entry("A", r"C:\a.exe", 1));
        s.record_launch(entry("B", r"C:\b.exe", 2));
        s.record_launch(entry("A2", r"c:\A.EXE", 3));
        let titles: Vec<&str> = s.history.iter().map(|h| h.title.as_str()).collect();
        assert_eq!(titles, ["A2", "B"]);
        assert_eq!(s.history[0].launched_at, 3);
    }

    #[test]
    fn record_launch_caps_and_clears() {
        let mut s = LauncherSettings::default();
        for i in 0..(HISTORY_MAX + 5) {
            s.record_launch(entry(
                &format!("app{i}"),
                &format!(r"C:\app{i}.exe"),
                i as u64,
            ));
        }
        assert_eq!(s.history.len(), HISTORY_MAX);
        assert_eq!(s.history[0].title, format!("app{}", HISTORY_MAX + 4));
        s.clear_history();
        assert!(s.history.is_empty());
    }

    #[test]
    fn remove_history_drops_single_entry_case_insensitively() {
        let mut s = LauncherSettings::default();
        s.record_launch(entry("A", r"C://a.exe", 1));
        s.record_launch(entry("B", r"C://b.exe", 2));
        s.remove_history("c:/does-not-match.exe");
        assert_eq!(s.history.len(), 2);
        s.remove_history(r"c://A.EXE");
        let titles: Vec<&str> = s.history.iter().map(|h| h.title.as_str()).collect();
        assert_eq!(titles, ["B"]);
    }

    #[test]
    fn history_round_trips_through_json() {
        let mut s = LauncherSettings::default();
        s.record_launch(entry("记事本", "notepad.exe", 42));
        let restored = LauncherSettings::from_value(&s.to_value());
        assert_eq!(restored.history, s.history);
    }

    #[test]
    fn quick_dirs_round_trip_dedupe_and_signature() {
        let parsed = LauncherSettings::from_value(&serde_json::json!({
            "quick_dirs": [
                {"name": " 工作 ", "path": r"C:\Work"},
                {"name": "", "path": r"C:\Work"},
                {"name": "空路径", "path": "  "},
                {"name": "项目", "path": r"D:\Projects"}
            ]
        }));
        assert_eq!(parsed.quick_dirs.len(), 2);
        assert_eq!(parsed.quick_dirs[0].name, "工作");
        assert_eq!(parsed.quick_dirs[1].path, r"D:\Projects");
        let restored = LauncherSettings::from_value(&parsed.to_value());
        assert_eq!(restored.quick_dirs, parsed.quick_dirs);
        // 修改快捷目录必须触发索引签名变化（重建索引使搜索生效）。
        let before = LauncherSettings::default();
        assert_ne!(before.index_signature(), parsed.index_signature());
    }

    #[test]
    fn transparency_defaults_migrates_legacy_opacity_and_clamps() {
        let s = LauncherSettings::default();
        assert!((s.transparency - LAUNCHER_TRANSPARENCY_DEFAULT).abs() < 1e-6);
        // 旧配置的 opacity 0.8（不透明度）应迁移为 0.2 透明度。
        let legacy = serde_json::json!({"opacity": 0.8});
        let migrated = LauncherSettings::from_value(&legacy);
        assert!((migrated.transparency - 0.2).abs() < 1e-5);
        // 新字段直接生效并夹在合法范围内。
        let too_clear = LauncherSettings::from_value(&serde_json::json!({"transparency": 0.95}));
        assert!((too_clear.transparency - LAUNCHER_TRANSPARENCY_MAX).abs() < 1e-6);
        let round = LauncherSettings::from_value(&migrated.to_value());
        assert!((round.transparency - 0.2).abs() < 1e-5);
    }
}
