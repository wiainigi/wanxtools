//! 快捷键定义：按键回显时在键帽后显示快捷键作用。
//!
//! - 内置一份 Windows 系统快捷键表（只读）；
//! - 用户可按软件（exe 文件名）自行添加快捷键定义，通过 JSON 文件导入 / 导出；
//! - 回显时优先显示当前前台软件的自定义定义，其次用户为 `windows` 自定义的
//!   覆盖项，再次内置系统快捷键表；都没有定义时仅显示按键本身。

use serde::{Deserialize, Serialize};

/// 内置快捷键定义所属软件名（用户自定义 `windows` 软件定义优先于内置表）。
pub const WINDOWS_APP_KEY: &str = "windows";

/// 内置 Windows 系统快捷键表：`(按键列表, 作用)`。
/// 按键为规范化按键名（ctrl / alt / shift / win / 字母 / f1 等）。
pub const WINDOWS_HOTKEYS: &[(&[&str], &str)] = &[
    (&["ctrl", "c"], "复制"),
    (&["ctrl", "v"], "粘贴"),
    (&["ctrl", "x"], "剪切"),
    (&["ctrl", "z"], "撤销"),
    (&["ctrl", "y"], "恢复"),
    (&["ctrl", "a"], "全选"),
    (&["ctrl", "s"], "保存"),
    (&["ctrl", "f"], "查找"),
    (&["ctrl", "n"], "新建"),
    (&["ctrl", "o"], "打开"),
    (&["ctrl", "p"], "打印"),
    (&["ctrl", "w"], "关闭窗口 / 标签页"),
    (&["ctrl", "t"], "新建标签页"),
    (&["ctrl", "tab"], "切换标签页"),
    (&["ctrl", "backspace"], "删除前一个词"),
    (&["ctrl", "enter"], "换行 / 确认"),
    (&["ctrl", "left"], "跳到词首"),
    (&["ctrl", "right"], "跳到词尾"),
    (&["ctrl", "backquote"], "切换输入法"),
    (&["ctrl", "shift", "esc"], "打开任务管理器"),
    (&["ctrl", "alt", "delete"], "安全选项界面"),
    (&["alt", "tab"], "切换窗口"),
    (&["alt", "left"], "后退"),
    (&["alt", "right"], "前进"),
    (&["alt", "f4"], "关闭窗口"),
    (&["alt", "enter"], "属性 / 全屏切换"),
    (&["alt", "space"], "窗口系统菜单"),
    (&["shift", "delete"], "永久删除"),
    (&["win"], "打开开始菜单"),
    (&["win", "d"], "显示桌面"),
    (&["win", "e"], "打开资源管理器"),
    (&["win", "i"], "打开设置"),
    (&["win", "l"], "锁定计算机"),
    (&["win", "m"], "最小化所有窗口"),
    (&["win", "r"], "运行命令"),
    (&["win", "s"], "打开搜索"),
    (&["win", "v"], "打开剪贴板历史"),
    (&["win", "tab"], "打开任务视图"),
    (&["win", "left"], "窗口贴靠左侧"),
    (&["win", "right"], "窗口贴靠右侧"),
    (&["win", "up"], "最大化窗口"),
    (&["win", "down"], "还原 / 最小化窗口"),
    (&["win", "period"], "打开表情面板"),
    (&["win", "printscreen"], "截图并保存"),
    (&["f1"], "帮助"),
    (&["f2"], "重命名"),
    (&["f3"], "查找下一个"),
    (&["f5"], "刷新"),
    (&["f11"], "全屏切换"),
    (&["f12"], "开发者工具"),
    (&["delete"], "删除"),
    (&["insert"], "插入 / 覆盖"),
    (&["home"], "跳到行首"),
    (&["end"], "跳到行尾"),
    (&["pageup"], "上一页"),
    (&["pagedown"], "下一页"),
    (&["printscreen"], "截取全屏"),
];

/// 一条快捷键定义：按键组合 + 作用描述。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyEntry {
    /// 规范化按键名列表（顺序无关，如 `["ctrl", "c"]`）。
    #[serde(default)]
    pub keys: Vec<String>,
    /// 快捷键作用。
    #[serde(default)]
    pub desc: String,
}

/// 一个软件的快捷键定义集合。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppHotkeyDef {
    /// 软件标识：exe 文件名（小写，如 `chrome.exe`）；`windows` 表示系统快捷键覆盖项。
    #[serde(default)]
    pub app: String,
    /// 软件显示名称（可选，仅用于设置页展示）。
    #[serde(default)]
    pub name: String,
    /// 快捷键定义列表。
    #[serde(default)]
    pub entries: Vec<HotkeyEntry>,
}

/// 规范化软件标识：取文件名（可带路径）、转小写并去掉空白。
pub fn normalize_app_name(input: &str) -> String {
    let trimmed = input.trim();
    // 允许填写完整路径：取最后一段文件名。
    let file = trimmed
        .rsplit(['\\', '/'])
        .find(|s| !s.is_empty())
        .unwrap_or(trimmed);
    file.trim().to_ascii_lowercase()
}

/// 软件标识是否匹配（允许带 / 不带 `.exe` 后缀的宽松匹配）。
fn app_matches(def_app: &str, exe: &str) -> bool {
    if def_app == exe {
        return true;
    }
    let def_stem = def_app.strip_suffix(".exe").unwrap_or(def_app);
    let exe_stem = exe.strip_suffix(".exe").unwrap_or(exe);
    def_stem == exe_stem && !def_stem.is_empty()
}

fn same_keys(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().all(|k| b.contains(k))
}

/// 查找快捷键定义：软件自定义 → 用户 `windows` 覆盖 → 内置系统快捷键表。
/// `app` 为前台软件 exe 文件名（内部会再次规范化），`keys` 为按键名列表。
pub fn lookup_def(defs: &[AppHotkeyDef], app: &str, keys: &[String]) -> Option<String> {
    let app = normalize_app_name(app);
    let mut norm: Vec<String> = Vec::new();
    for k in keys {
        let name = crate::settings::normalize_key(k)?;
        if !norm.contains(&name) {
            norm.push(name);
        }
    }
    if norm.is_empty() {
        return None;
    }
    // 1. 当前软件的自定义定义。
    for def in defs {
        if app_matches(&def.app, &app) {
            if let Some(e) = def.entries.iter().find(|e| same_keys(&e.keys, &norm)) {
                return Some(e.desc.clone());
            }
        }
    }
    // 2. 用户为 windows 自定义的覆盖项。
    for def in defs {
        if def.app == WINDOWS_APP_KEY {
            if let Some(e) = def.entries.iter().find(|e| same_keys(&e.keys, &norm)) {
                return Some(e.desc.clone());
            }
        }
    }
    // 3. 内置系统快捷键表。
    for (builtin, desc) in WINDOWS_HOTKEYS {
        let builtin: Vec<String> = builtin.iter().map(|s| s.to_string()).collect();
        if same_keys(&builtin, &norm) {
            return Some((*desc).to_string());
        }
    }
    None
}

/// 清理定义集合：软件标识小写化、按键名规范化去重、去掉空作用 / 空条目 / 空软件。
pub fn sanitize_defs(defs: &mut Vec<AppHotkeyDef>) {
    let mut out: Vec<AppHotkeyDef> = Vec::new();
    for def in defs.drain(..) {
        let app = normalize_app_name(&def.app);
        if app.is_empty() {
            continue;
        }
        let name = def.name.trim().to_string();
        let mut entries: Vec<HotkeyEntry> = Vec::new();
        for e in def.entries {
            let desc = e.desc.trim().to_string();
            if desc.is_empty() {
                continue;
            }
            let mut keys: Vec<String> = Vec::new();
            let mut valid = true;
            for k in &e.keys {
                match crate::settings::normalize_key(k) {
                    Some(name) => {
                        if !keys.contains(&name) {
                            keys.push(name);
                        }
                    }
                    // 含无效按键的条目整条丢弃，避免用户笔误变成残缺组合键。
                    None => {
                        valid = false;
                        break;
                    }
                }
            }
            if !valid || keys.is_empty() {
                continue;
            }
            entries.push(HotkeyEntry { keys, desc });
        }
        if entries.is_empty() {
            continue;
        }
        if let Some(existing) = out.iter_mut().find(|d| d.app == app) {
            // 同软件重复时合并条目（同按键组合保留先出现的）。
            for e in entries {
                if !existing.entries.iter().any(|x| same_keys(&x.keys, &e.keys)) {
                    existing.entries.push(e);
                }
            }
        } else {
            out.push(AppHotkeyDef { app, name, entries });
        }
    }
    *defs = out;
}

/// 导入合并：`incoming` 中同软件定义替换 / 合并到 `base`，新软件追加。
/// 后导入的软件定义优先（同按键组合覆盖既有描述）。
pub fn merge_defs(base: &mut Vec<AppHotkeyDef>, incoming: Vec<AppHotkeyDef>) {
    let mut merged = incoming;
    merged.extend(base.clone());
    sanitize_defs(&mut merged);
    *base = merged;
}

/// 解析导入文件内容：支持整体 `{ "apps": [...] }` 或单个软件对象。
pub fn parse_defs_json(text: &str) -> Result<Vec<AppHotkeyDef>, String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("快捷键定义文件不是有效的 JSON：{e}"))?;
    let apps_value = if let Some(apps) = value.get("apps") {
        apps.clone()
    } else if value.get("app").is_some() {
        serde_json::Value::Array(vec![value])
    } else {
        return Err("快捷键定义文件缺少 apps 数组".into());
    };
    let defs: Vec<AppHotkeyDef> =
        serde_json::from_value(apps_value).map_err(|e| format!("快捷键定义文件格式不正确：{e}"))?;
    if defs.is_empty() {
        return Err("快捷键定义文件中没有可用的软件定义".into());
    }
    Ok(defs)
}

/// 序列化定义集合为可导入的 JSON 文本。
pub fn defs_to_json(defs: &[AppHotkeyDef]) -> String {
    let doc = serde_json::json!({ "version": 1, "apps": defs });
    serde_json::to_string_pretty(&doc).unwrap_or_else(|_| "{\"apps\":[]}".into())
}

/// 生成软件快捷键定义文件模板文本（文件名 hotkey）。
pub fn template_json() -> String {
    let doc = serde_json::json!({
        "说明": "软件快捷键定义模板：填写后保存为 JSON 文件，在 WanxTools 设置页「快捷键定义」中导入。app 填软件 exe 文件名（如 chrome.exe，大小写不限，可带 .exe）；name 为软件显示名（可省略）；keys 为按键名（ctrl / alt / shift / win / 字母 / 数字 / f1 / esc 等）按顺序列出；desc 为快捷键作用。app 填 windows 的定义将优先于系统内置快捷键；没有匹配定义时按键回显仅显示按键。",
        "apps": [
            {
                "app": "windows",
                "name": "系统快捷键覆盖（可选）",
                "entries": [
                    { "keys": ["win", "v"], "desc": "打开剪贴板历史" }
                ]
            },
            {
                "app": "chrome.exe",
                "name": "示例软件",
                "entries": [
                    { "keys": ["ctrl", "t"], "desc": "新建标签页" },
                    { "keys": ["ctrl", "w"], "desc": "关闭标签页" },
                    { "keys": ["ctrl", "l"], "desc": "定位地址栏" }
                ]
            }
        ]
    });
    serde_json::to_string_pretty(&doc).unwrap_or_default()
}

/// 组合键显示文本：`["ctrl", "t"]` → `Ctrl + T`。
pub fn display_keys(keys: &[String]) -> String {
    keys.iter()
        .map(|k| match k.as_str() {
            "ctrl" => "Ctrl".to_string(),
            "alt" => "Alt".to_string(),
            "shift" => "Shift".to_string(),
            "win" => "Win".to_string(),
            "esc" => "Esc".to_string(),
            "space" => "Space".to_string(),
            "enter" => "Enter".to_string(),
            "tab" => "Tab".to_string(),
            "backspace" => "Backspace".to_string(),
            "delete" => "Delete".to_string(),
            "insert" => "Insert".to_string(),
            "home" => "Home".to_string(),
            "end" => "End".to_string(),
            "pageup" => "PageUp".to_string(),
            "pagedown" => "PageDown".to_string(),
            "left" => "←".to_string(),
            "right" => "→".to_string(),
            "up" => "↑".to_string(),
            "down" => "↓".to_string(),
            "capslock" => "CapsLock".to_string(),
            "backquote" => "`".to_string(),
            other => {
                if let Some(rest) = other.strip_prefix('f') {
                    if rest.parse::<u32>().is_ok() && !rest.is_empty() {
                        return format!("F{rest}");
                    }
                }
                other.to_ascii_uppercase()
            }
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

// ───────────────────────── 「显示快捷键」居中弹窗 ─────────────────────────

/// 弹窗单行高度（逻辑像素）。
pub const DEFS_POPUP_ROW_H: f32 = 34.0;
/// 弹窗单列宽度（逻辑像素）。
pub const DEFS_POPUP_COL_W: f32 = 272.0;
/// 弹窗列间距 / 行间距（逻辑像素）。
pub const DEFS_POPUP_GAP: f32 = 10.0;
/// 弹窗内边距（逻辑像素）。
pub const DEFS_POPUP_PAD: f32 = 16.0;
/// 弹窗标题区高度（逻辑像素）。
pub const DEFS_POPUP_HEADER_H: f32 = 30.0;
/// 弹窗单列最大行数。
pub const DEFS_POPUP_MAX_ROWS: usize = 12;
/// 弹窗最大列数。
pub const DEFS_POPUP_MAX_COLS: usize = 6;

/// 「显示快捷键」居中弹窗的网格布局：按条目数量决定列数、行数与窗口尺寸。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DefsPopupLayout {
    /// 列数（纵向填充，从左到右排列）。
    pub cols: usize,
    /// 每列行数。
    pub rows: usize,
    /// 建议窗口宽度（逻辑像素）。
    pub width: f32,
    /// 建议窗口高度（逻辑像素）。
    pub height: f32,
}

/// 按条目数量计算弹窗网格：行数取 `ceil(sqrt(n))` 并限幅，列数随之收敛；
/// 多列纵向（列内自上而下、列间从左到右）布局。
pub fn defs_popup_layout(count: usize) -> DefsPopupLayout {
    let count = count.max(1);
    let mut rows = (count as f64).sqrt().ceil() as usize;
    rows = rows.clamp(1, DEFS_POPUP_MAX_ROWS);
    let mut cols = count.div_ceil(rows);
    if cols > DEFS_POPUP_MAX_COLS {
        cols = DEFS_POPUP_MAX_COLS;
        rows = count.div_ceil(cols).clamp(1, DEFS_POPUP_MAX_ROWS);
    }
    let width = (cols as f32) * DEFS_POPUP_COL_W
        + ((cols - 1) as f32) * DEFS_POPUP_GAP
        + DEFS_POPUP_PAD * 2.0;
    let height = (rows as f32) * DEFS_POPUP_ROW_H
        + ((rows - 1) as f32) * DEFS_POPUP_GAP
        + DEFS_POPUP_PAD * 2.0
        + DEFS_POPUP_HEADER_H;
    DefsPopupLayout {
        cols,
        rows,
        width,
        height,
    }
}

/// 收集某软件在「显示快捷键」弹窗中展示的条目：
/// 软件自定义定义优先；其次用户 `windows` 覆盖定义；最后回退内置系统快捷键表。
/// 空作用 / 空按键条目不参与展示；某一级过滤后为空则继续降级。
/// 返回 `(按键显示文本, 作用)` 列表。
pub fn display_entries(defs: &[AppHotkeyDef], app: &str) -> Vec<(String, String)> {
    let app_norm = normalize_app_name(app);
    let from_def = |entries: &[HotkeyEntry]| -> Vec<(String, String)> {
        entries
            .iter()
            .filter(|e| !e.desc.trim().is_empty() && !e.keys.is_empty())
            .map(|e| (display_keys(&e.keys), e.desc.clone()))
            .collect()
    };
    let mut candidates: Vec<&[HotkeyEntry]> = Vec::new();
    if !app_norm.is_empty() && app_norm != "windows" {
        if let Some(def) = defs.iter().find(|d| d.app == app_norm) {
            candidates.push(&def.entries);
        }
    }
    if let Some(win) = defs.iter().find(|d| d.app == "windows") {
        candidates.push(&win.entries);
    }
    for entries in candidates {
        let out = from_def(entries);
        if !out.is_empty() {
            return out;
        }
    }
    WINDOWS_HOTKEYS
        .iter()
        .map(|(keys, desc)| {
            (
                display_keys(&keys.iter().map(|s| s.to_string()).collect::<Vec<_>>()),
                desc.to_string(),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(app: &str, keys: &[&str], desc: &str) -> AppHotkeyDef {
        AppHotkeyDef {
            app: app.into(),
            name: String::new(),
            entries: vec![HotkeyEntry {
                keys: keys.iter().map(|s| s.to_string()).collect(),
                desc: desc.into(),
            }],
        }
    }

    fn keys(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn normalize_app_takes_file_name_and_lowercases() {
        assert_eq!(
            normalize_app_name(r"C:\Program Files\X\Chrome.EXE"),
            "chrome.exe"
        );
        assert_eq!(normalize_app_name(" /usr/bin/Foo "), "foo");
        assert_eq!(normalize_app_name("chrome.exe"), "chrome.exe");
    }

    #[test]
    fn lookup_prefers_app_then_windows_override_then_builtin() {
        let defs = vec![
            def("chrome.exe", &["ctrl", "t"], "软件定义：新建标签"),
            def(WINDOWS_APP_KEY, &["win", "v"], "覆盖：剪贴板"),
        ];
        let chrome = normalize_app_name("chrome.exe");
        // 软件定义优先于内置表（ctrl+t 内置为新建标签页）。
        assert_eq!(
            lookup_def(&defs, &chrome, &keys(&["ctrl", "t"])).as_deref(),
            Some("软件定义：新建标签")
        );
        // 未定义的软件回退内置表。
        assert_eq!(
            lookup_def(&defs, "notepad.exe", &keys(&["ctrl", "c"])).as_deref(),
            Some("复制")
        );
        // 用户 windows 覆盖优先于内置表。
        assert_eq!(
            lookup_def(&defs, "notepad.exe", &keys(&["win", "v"])).as_deref(),
            Some("覆盖：剪贴板")
        );
        // 内置表也没有时返回 None（仅显示按键）。
        assert_eq!(lookup_def(&defs, "notepad.exe", &keys(&["f9"])), None);
    }

    #[test]
    fn lookup_matches_keys_order_independently_and_leniently() {
        let defs = vec![def("app.exe", &["ctrl", "shift", "k"], "组合")];
        assert_eq!(
            lookup_def(&defs, "app", &keys(&["shift", "k", "ctrl"])).as_deref(),
            Some("组合")
        );
        // 大小写与左右修饰键名不影响匹配。
        assert_eq!(
            lookup_def(&defs, "APP.EXE", &keys(&["Ctrl", "K", "Shift"])).as_deref(),
            Some("组合")
        );
    }

    #[test]
    fn sanitize_normalizes_and_merges_duplicates() {
        let mut defs = vec![
            def("Chrome.EXE", &["CTRL", "T"], "新建标签页"),
            def("chrome.exe", &["ctrl", "W"], "关闭标签页"),
            def("", &["ctrl", "a"], "无效：空软件"),
            def("bad.exe", &["ctrl", "notakey"], "无效：按键不合法"),
            def("bad.exe", &["ctrl", "q"], ""),
        ];
        sanitize_defs(&mut defs);
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].app, "chrome.exe");
        assert_eq!(defs[0].entries.len(), 2);
        assert_eq!(defs[0].entries[0].keys, vec!["ctrl", "t"]);
    }

    #[test]
    fn merge_replaces_same_app_and_appends_new() {
        let mut base = vec![
            def("a.exe", &["ctrl", "a"], "旧 A"),
            def("b.exe", &["ctrl", "b"], "B"),
        ];
        let incoming = vec![
            def("A.EXE", &["ctrl", "a"], "新 A"),
            def("c.exe", &["ctrl", "c"], "C"),
        ];
        merge_defs(&mut base, incoming);
        let a = base.iter().find(|d| d.app == "a.exe").unwrap();
        assert_eq!(a.entries[0].desc, "新 A");
        assert_eq!(base.len(), 3);
    }

    #[test]
    fn json_parse_template_export_round_trip() {
        // 模板可被导入解析。
        let parsed = parse_defs_json(&template_json()).unwrap();
        assert_eq!(parsed.len(), 2);
        // 导出内容可再次解析并保持一致。
        sanitize_defs(&mut parsed.clone());
        let text = defs_to_json(&parsed);
        let back = parse_defs_json(&text).unwrap();
        assert_eq!(back, parsed);
        // 单软件对象也能解析。
        let single = r#"{"app":"app.exe","entries":[{"keys":["ctrl","k"],"desc":"测试"}]}"#;
        assert_eq!(parse_defs_json(single).unwrap().len(), 1);
        // 非法内容给出错误信息。
        assert!(parse_defs_json("not json").is_err());
        assert!(parse_defs_json("{\"foo\":1}").is_err());
    }

    #[test]
    fn display_keys_formats_readable_labels() {
        assert_eq!(display_keys(&["ctrl".into(), "t".into()]), "Ctrl + T");
        assert_eq!(display_keys(&["win".into(), "left".into()]), "Win + ←");
        assert_eq!(display_keys(&["f5".into()]), "F5");
        assert_eq!(display_keys(&["a".into()]), "A");
    }

    #[test]
    fn defs_popup_layout_scales_with_count() {
        // 空列表也给出最小可用布局。
        let one = defs_popup_layout(0);
        assert_eq!((one.cols, one.rows), (1, 1));
        assert!(one.width > 0.0 && one.height > 0.0);
        // 4 条 → 2 列 × 2 行；尺寸随行 / 列线性增长。
        let four = defs_popup_layout(4);
        assert_eq!((four.cols, four.rows), (2, 2));
        assert!(four.width > one.width && four.height > one.height);
        // 列数不超过上限：55 条内置表 → 6 列、10 行。
        let many = defs_popup_layout(55);
        assert_eq!((many.cols, many.rows), (6, 10));
        // 100 条也收敛到上限网格。
        let huge = defs_popup_layout(100);
        assert_eq!(huge.cols, DEFS_POPUP_MAX_COLS);
        assert_eq!(huge.rows, DEFS_POPUP_MAX_ROWS);
    }

    #[test]
    fn display_entries_prefers_app_then_windows_then_builtin() {
        let mut defs = vec![def("chrome.exe", &["ctrl", "t"], "软件定义：新建标签")];
        defs.push(AppHotkeyDef {
            app: "windows".into(),
            name: String::new(),
            entries: vec![HotkeyEntry {
                keys: vec!["win".into(), "v".into()],
                desc: "覆盖：剪贴板".into(),
            }],
        });
        // 软件定义优先。
        let chrome = display_entries(&defs, "chrome.exe");
        assert_eq!(chrome.len(), 1);
        assert_eq!(chrome[0], ("Ctrl + T".into(), "软件定义：新建标签".into()));
        // 未定义软件回退 windows 覆盖。
        let other = display_entries(&defs, "notepad.exe");
        assert_eq!(other.len(), 1);
        assert_eq!(other[0], ("Win + V".into(), "覆盖：剪贴板".into()));
        // 无任何用户定义回退内置表。
        let builtin = display_entries(&[], "notepad.exe");
        assert_eq!(builtin.len(), WINDOWS_HOTKEYS.len());
        assert!(
            builtin
                .iter()
                .all(|(keys, desc)| !keys.is_empty() && !desc.is_empty())
        );
        // 空条目定义不参与匹配（视为未定义）。
        let empty = vec![def("app.exe", &["ctrl", "k"], "")];
        assert_eq!(
            display_entries(&empty, "app.exe").len(),
            WINDOWS_HOTKEYS.len()
        );
    }
}
