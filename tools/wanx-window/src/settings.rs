//! 窗口工具配置：触发快捷键、九套窗口布局与配置序列化。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wanx_core::hotkey::key_to_vk;
use wanx_core::{MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_WIN};

/// 窗口排布默认触发快捷键：纯修饰键 Shift（按住并拖动窗口才显示布局区域）。
pub const ARRANGE_HOTKEY_DEFAULT: &str = "shift";
/// 窗口辅助默认触发快捷键：Alt + Win（统一用于任意拖动 / 任意缩放 / 窗口扩展菜单）。
pub const ASSIST_HOTKEY_DEFAULT: &str = "alt-win";

/// 窗口排布覆盖层顶部的感应条高度（逻辑像素）：按住排布快捷键拖动窗口时显示。
pub const TRIGGER_STRIP_HEIGHT: i32 = 20;

/// 窗口布局中的一个小区域，坐标为相对显示器工作区的 0..1 比例。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Zone {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// 九套窗口布局（顺序即设置页与顶部排布条的展示顺序）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LayoutKind {
    /// 左右均分：左 1/2、右 1/2。
    LeftRightEqual,
    /// 左 2/3、右 1/3。
    LeftTwoThirdsRight,
    /// 左 1/3、右 2/3。
    LeftThirdRightTwoThirds,
    /// 左侧上下各 1/2，右侧整高 1/2。
    LeftSplitRight,
    /// 左侧整高 1/2，右侧上下各 1/2。
    LeftRightSplit,
    /// 左 1/4、中 2/4、右 1/4。
    LeftCenterRightQuarter,
    /// 左 1/3、中 1/3、右 1/3。
    LeftCenterRightThird,
    /// 上下各 1/2。
    TopBottomEqual,
    /// 四角各占 1/4（左上、右上、左下、右下）。
    Corners,
}

const fn zone(x: f32, y: f32, w: f32, h: f32) -> Zone {
    Zone { x, y, w, h }
}

const LEFT_RIGHT_EQUAL: [Zone; 2] = [zone(0.0, 0.0, 0.5, 1.0), zone(0.5, 0.0, 0.5, 1.0)];
const LEFT_TWO_THIRDS_RIGHT: [Zone; 2] = [
    zone(0.0, 0.0, 2.0 / 3.0, 1.0),
    zone(2.0 / 3.0, 0.0, 1.0 / 3.0, 1.0),
];
const LEFT_THIRD_RIGHT_TWO_THIRDS: [Zone; 2] = [
    zone(0.0, 0.0, 1.0 / 3.0, 1.0),
    zone(1.0 / 3.0, 0.0, 2.0 / 3.0, 1.0),
];
const LEFT_SPLIT_RIGHT: [Zone; 3] = [
    zone(0.0, 0.0, 0.5, 0.5),
    zone(0.0, 0.5, 0.5, 0.5),
    zone(0.5, 0.0, 0.5, 1.0),
];
const LEFT_RIGHT_SPLIT: [Zone; 3] = [
    zone(0.0, 0.0, 0.5, 1.0),
    zone(0.5, 0.0, 0.5, 0.5),
    zone(0.5, 0.5, 0.5, 0.5),
];
const LEFT_CENTER_RIGHT_QUARTER: [Zone; 3] = [
    zone(0.0, 0.0, 0.25, 1.0),
    zone(0.25, 0.0, 0.5, 1.0),
    zone(0.75, 0.0, 0.25, 1.0),
];
const LEFT_CENTER_RIGHT_THIRD: [Zone; 3] = [
    zone(0.0, 0.0, 1.0 / 3.0, 1.0),
    zone(1.0 / 3.0, 0.0, 1.0 / 3.0, 1.0),
    zone(2.0 / 3.0, 0.0, 1.0 / 3.0, 1.0),
];
const TOP_BOTTOM_EQUAL: [Zone; 2] = [zone(0.0, 0.0, 1.0, 0.5), zone(0.0, 0.5, 1.0, 0.5)];
const CORNERS: [Zone; 4] = [
    zone(0.0, 0.0, 0.5, 0.5),
    zone(0.5, 0.0, 0.5, 0.5),
    zone(0.0, 0.5, 0.5, 0.5),
    zone(0.5, 0.5, 0.5, 0.5),
];

impl LayoutKind {
    /// 全部九套布局，按需求描述的顺序排列。
    pub const ALL: [LayoutKind; 9] = [
        LayoutKind::LeftRightEqual,
        LayoutKind::LeftTwoThirdsRight,
        LayoutKind::LeftThirdRightTwoThirds,
        LayoutKind::LeftSplitRight,
        LayoutKind::LeftRightSplit,
        LayoutKind::LeftCenterRightQuarter,
        LayoutKind::LeftCenterRightThird,
        LayoutKind::TopBottomEqual,
        LayoutKind::Corners,
    ];

    /// 配置存储用的稳定标识。
    pub const fn id(self) -> &'static str {
        match self {
            LayoutKind::LeftRightEqual => "left_right_equal",
            LayoutKind::LeftTwoThirdsRight => "left_2_3_right_1_3",
            LayoutKind::LeftThirdRightTwoThirds => "left_1_3_right_2_3",
            LayoutKind::LeftSplitRight => "left_split_right",
            LayoutKind::LeftRightSplit => "left_right_split",
            LayoutKind::LeftCenterRightQuarter => "left_center_right_quarter",
            LayoutKind::LeftCenterRightThird => "left_center_right_third",
            LayoutKind::TopBottomEqual => "top_bottom_equal",
            LayoutKind::Corners => "corners",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.id() == id)
    }

    /// 设置页与排布条上的中文名称。
    pub const fn label(self) -> &'static str {
        match self {
            LayoutKind::LeftRightEqual => "左右均分",
            LayoutKind::LeftTwoThirdsRight => "左 2/3 · 右 1/3",
            LayoutKind::LeftThirdRightTwoThirds => "左 1/3 · 右 2/3",
            LayoutKind::LeftSplitRight => "左上下 · 右整高",
            LayoutKind::LeftRightSplit => "左整高 · 右上下",
            LayoutKind::LeftCenterRightQuarter => "左1/4 · 中1/2 · 右1/4",
            LayoutKind::LeftCenterRightThird => "左中右三分",
            LayoutKind::TopBottomEqual => "上下均分",
            LayoutKind::Corners => "四角均分",
        }
    }

    /// 该布局包含的小区域（按从左到右、从上到下的顺序）。
    pub fn zones(self) -> &'static [Zone] {
        match self {
            LayoutKind::LeftRightEqual => &LEFT_RIGHT_EQUAL,
            LayoutKind::LeftTwoThirdsRight => &LEFT_TWO_THIRDS_RIGHT,
            LayoutKind::LeftThirdRightTwoThirds => &LEFT_THIRD_RIGHT_TWO_THIRDS,
            LayoutKind::LeftSplitRight => &LEFT_SPLIT_RIGHT,
            LayoutKind::LeftRightSplit => &LEFT_RIGHT_SPLIT,
            LayoutKind::LeftCenterRightQuarter => &LEFT_CENTER_RIGHT_QUARTER,
            LayoutKind::LeftCenterRightThird => &LEFT_CENTER_RIGHT_THIRD,
            LayoutKind::TopBottomEqual => &TOP_BOTTOM_EQUAL,
            LayoutKind::Corners => &CORNERS,
        }
    }
}

/// 全部布局 id（默认启用全部布局）。
fn all_layout_ids() -> Vec<String> {
    LayoutKind::ALL.iter().map(|k| k.id().to_string()).collect()
}

fn default_arrange_hotkey() -> String {
    ARRANGE_HOTKEY_DEFAULT.to_string()
}

fn default_assist_hotkey() -> String {
    ASSIST_HOTKEY_DEFAULT.to_string()
}

/// 窗口工具配置（保存在工具配置的 `settings` 字段）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowSettings {
    /// 窗口排布开关，默认关闭。
    pub arrange_enabled: bool,
    /// 窗口排布触发快捷键（规范化形式，可为纯修饰键如 `shift`），默认 Shift。
    pub arrange_hotkey: String,
    /// 窗口辅助开关（任意拖动 / 任意缩放 / 窗口扩展菜单同一开关），默认开启。
    pub assist_enabled: bool,
    /// 窗口辅助触发快捷键，默认 Alt + Win。
    pub assist_hotkey: String,
    /// 启用并展示在顶部排布条中的布局（顺序按 [`LayoutKind::ALL`] 归一化）。
    pub layouts: Vec<String>,
    /// 运行时主题信息（不写入配置）：深浅色与强调色，供自绘覆盖层配色。
    #[serde(skip)]
    pub theme_dark: bool,
    /// 运行时主题强调色（0xRRGGBB，不写入配置）。
    #[serde(skip)]
    pub theme_accent: u32,
}

impl Default for WindowSettings {
    fn default() -> Self {
        Self {
            arrange_enabled: false,
            arrange_hotkey: default_arrange_hotkey(),
            assist_enabled: true,
            assist_hotkey: default_assist_hotkey(),
            layouts: all_layout_ids(),
            theme_dark: true,
            theme_accent: 0x60a5fa,
        }
    }
}

impl WindowSettings {
    pub fn from_value(value: &Value) -> Self {
        let mut s: Self = serde_json::from_value(value.clone()).unwrap_or_default();
        s.sanitize();
        s
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    /// 规范化快捷键为可解析的规范形式；无效值回退默认；布局去重且按固定顺序排列。
    pub fn sanitize(&mut self) {
        self.arrange_hotkey = parse_trigger(&self.arrange_hotkey)
            .map(|t| t.canonical().to_string())
            .unwrap_or_else(|_| default_arrange_hotkey());
        self.assist_hotkey = parse_trigger(&self.assist_hotkey)
            .map(|t| t.canonical().to_string())
            .unwrap_or_else(|_| default_assist_hotkey());
        let mut enabled: Vec<LayoutKind> = LayoutKind::ALL
            .iter()
            .copied()
            .filter(|k| self.layouts.iter().any(|id| k.id() == id))
            .collect();
        if enabled.is_empty() {
            enabled = LayoutKind::ALL.to_vec();
        }
        self.layouts = enabled.iter().map(|k| k.id().to_string()).collect();
    }

    /// 当前启用的布局列表（按固定展示顺序）。
    pub fn enabled_layouts(&self) -> Vec<LayoutKind> {
        LayoutKind::ALL
            .iter()
            .copied()
            .filter(|k| self.layouts.iter().any(|id| k.id() == id))
            .collect()
    }

    /// 指定布局是否启用。
    pub fn layout_enabled(&self, kind: LayoutKind) -> bool {
        self.layouts.iter().any(|id| id == kind.id())
    }
}

/// 触发快捷键：可仅为修饰键组合（如 Shift、Alt+Win），也可为修饰键 + 主键。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trigger {
    pub modifiers: u8,
    /// 主键虚拟键码；None 表示纯修饰键触发。
    pub vk: Option<u32>,
    canonical: String,
}

impl Trigger {
    pub fn canonical(&self) -> &str {
        &self.canonical
    }

    /// 展示名，如 `Shift`、`Alt + Win`、`Ctrl + Shift + K`。
    pub fn display(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.modifiers & MOD_CTRL != 0 {
            parts.push("Ctrl".into());
        }
        if self.modifiers & MOD_ALT != 0 {
            parts.push("Alt".into());
        }
        if self.modifiers & MOD_SHIFT != 0 {
            parts.push("Shift".into());
        }
        if self.modifiers & MOD_WIN != 0 {
            parts.push("Win".into());
        }
        if self.vk.is_some()
            && let Some(key) = self.canonical.rsplit('-').next()
        {
            parts.push(key.to_ascii_uppercase());
        }
        parts.join(" + ")
    }
}

/// 解析触发快捷键。支持纯修饰键（`shift`、`win-alt`）以及修饰键 + 主键（`ctrl-shift-k`、`f1`）。
pub fn parse_trigger(input: &str) -> Result<Trigger, String> {
    let raw = input.trim().to_ascii_lowercase();
    if raw.is_empty() {
        return Err("快捷键不能为空".into());
    }
    let parts: Vec<&str> = raw
        .split(|c: char| c == '+' || c == '-' || c == '_' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        return Err("快捷键不能为空".into());
    }
    let mut modifiers = 0u8;
    let mut key: Option<&str> = None;
    for part in &parts {
        match *part {
            "alt" | "menu" => modifiers |= MOD_ALT,
            "ctrl" | "control" | "secondary" => modifiers |= MOD_CTRL,
            "shift" => modifiers |= MOD_SHIFT,
            "win" | "super" | "meta" | "primary" => modifiers |= MOD_WIN,
            other => {
                if key.is_some() {
                    return Err(format!("无法确定主键：{input}"));
                }
                key = Some(other);
            }
        }
    }
    let mut canon: Vec<String> = Vec::new();
    if modifiers & MOD_CTRL != 0 {
        canon.push("ctrl".into());
    }
    if modifiers & MOD_ALT != 0 {
        canon.push("alt".into());
    }
    if modifiers & MOD_SHIFT != 0 {
        canon.push("shift".into());
    }
    if modifiers & MOD_WIN != 0 {
        canon.push("win".into());
    }
    let vk = if let Some(k) = key {
        let vk = key_to_vk(k).ok_or_else(|| format!("不支持的按键：{k}"))?;
        let is_function_key = (0x70..=0x7B).contains(&vk);
        if modifiers == 0 && !is_function_key {
            return Err("请同时按下至少一个修饰键（Ctrl / Alt / Shift / Win）".into());
        }
        canon.push(k.to_string());
        Some(vk)
    } else {
        if modifiers == 0 {
            return Err("快捷键不能为空".into());
        }
        None
    };
    Ok(Trigger {
        modifiers,
        vk,
        canonical: canon.join("-"),
    })
}

/// 将配置中的快捷键规范化为展示名（无法解析时原样返回）。
pub fn trigger_display(canonical: &str) -> String {
    match parse_trigger(canonical) {
        Ok(t) => t.display(),
        Err(_) => canonical.to_string(),
    }
}

/// 按键列表（`ctrl` / `shift` 等）拼成规范快捷键串并校验，供设置页快捷键录制使用。
pub fn trigger_from_keys(keys: &[String]) -> Result<String, String> {
    if keys.is_empty() {
        return Err("快捷键不能为空".into());
    }
    let raw = keys.join("-");
    parse_trigger(&raw).map(|t| t.canonical().to_string())
}

/// 配置中的快捷键展示名（设置页直接调用）。
pub fn trigger_label(canonical: &str) -> String {
    trigger_display(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_settings_match_requirements() {
        let s = WindowSettings::default();
        assert!(!s.arrange_enabled, "窗口排布默认关闭");
        assert!(s.assist_enabled, "窗口辅助默认开启");
        assert_eq!(s.arrange_hotkey, "shift");
        assert_eq!(s.assist_hotkey, "alt-win");
        assert_eq!(s.enabled_layouts().len(), 9, "默认启用全部九套布局");
    }

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        let s = WindowSettings::from_value(&serde_json::json!({}));
        assert!(!s.arrange_enabled);
        assert!(s.assist_enabled);
        assert_eq!(s.arrange_hotkey, "shift");
        assert_eq!(s.assist_hotkey, "alt-win");
        assert_eq!(s.layouts.len(), 9);
        // 关闭排布与辅助后能往返序列化。
        let mut t = WindowSettings::default();
        t.arrange_enabled = true;
        t.assist_enabled = false;
        t.layouts = vec!["corners".into(), "left_right_equal".into(), "bad".into()];
        let back = WindowSettings::from_value(&t.to_value());
        assert!(back.arrange_enabled);
        assert!(!back.assist_enabled);
        // 无效项被剔除，顺序按固定展示顺序归一化。
        assert_eq!(
            back.layouts,
            vec!["left_right_equal".to_string(), "corners".to_string()]
        );
    }

    #[test]
    fn layouts_keep_requirement_order_and_all_ids_unique() {
        let ids: Vec<&str> = LayoutKind::ALL.iter().map(|k| k.id()).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len(), "布局 id 不可重复");
        for (i, kind) in LayoutKind::ALL.iter().enumerate() {
            assert_eq!(LayoutKind::from_id(kind.id()), Some(*kind));
            assert!(!kind.zones().is_empty());
            assert!(
                LayoutKind::ALL[..i].iter().all(|k| k.id() != kind.id()),
                "id 唯一"
            );
        }
    }

    #[test]
    fn layout_zones_cover_monitor_without_overlap() {
        for kind in LayoutKind::ALL {
            let zones = kind.zones();
            let area: f32 = zones.iter().map(|z| z.w * z.h).sum();
            assert!(
                (area - 1.0).abs() < 1e-4,
                "{kind:?} 面积应为 1，实际 {area}"
            );
            for z in zones {
                assert!(z.x >= 0.0 && z.y >= 0.0 && z.w > 0.0 && z.h > 0.0);
                assert!(z.x + z.w <= 1.0 + 1e-4 && z.y + z.h <= 1.0 + 1e-4);
            }
            for (i, a) in zones.iter().enumerate() {
                for b in &zones[i + 1..] {
                    let overlap_x = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
                    let overlap_y = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
                    assert!(
                        overlap_x <= 1e-4 || overlap_y <= 1e-4,
                        "{kind:?} 区域重叠：{a:?} / {b:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn relative_layouts_match_expected_zones() {
        // 左（上下）右：左半屏上下各 1/2、右侧整高 1/2。
        let z = LayoutKind::LeftSplitRight.zones();
        assert_eq!((z[0].x, z[0].y, z[0].w, z[0].h), (0.0, 0.0, 0.5, 0.5));
        assert_eq!((z[1].x, z[1].y, z[1].w, z[1].h), (0.0, 0.5, 0.5, 0.5));
        assert_eq!((z[2].x, z[2].y, z[2].w, z[2].h), (0.5, 0.0, 0.5, 1.0));
        // 左右（上下）：左整高、右侧上下各 1/2。
        let z = LayoutKind::LeftRightSplit.zones();
        assert_eq!((z[0].x, z[0].y, z[0].w, z[0].h), (0.0, 0.0, 0.5, 1.0));
        assert_eq!((z[1].x, z[1].y, z[1].w, z[1].h), (0.5, 0.0, 0.5, 0.5));
        assert_eq!((z[2].x, z[2].y, z[2].w, z[2].h), (0.5, 0.5, 0.5, 0.5));
    }

    #[test]
    fn trigger_parsing_supports_modifier_only_and_regular_combos() {
        let shift = parse_trigger("shift").unwrap();
        assert_eq!(shift.modifiers, MOD_SHIFT);
        assert_eq!(shift.vk, None);
        assert_eq!(shift.canonical(), "shift");
        assert_eq!(shift.display(), "Shift");

        let assist = parse_trigger("win-alt").unwrap();
        assert_eq!(assist.modifiers, MOD_WIN | MOD_ALT);
        assert_eq!(assist.vk, None);
        assert_eq!(assist.canonical(), "alt-win");
        assert_eq!(assist.display(), "Alt + Win");

        let combo = parse_trigger("Ctrl+Shift+K").unwrap();
        assert_eq!(combo.modifiers, MOD_CTRL | MOD_SHIFT);
        assert_eq!(combo.vk, Some(0x4B));
        assert_eq!(combo.canonical, "ctrl-shift-k");
        assert_eq!(combo.display(), "Ctrl + Shift + K");

        assert!(parse_trigger("").is_err());
        assert!(parse_trigger("k").is_err(), "单独字母需搭配修饰键");
        assert!(parse_trigger("f1").is_ok(), "功能键可单独使用");
        assert!(parse_trigger("nokey").is_err());
        assert!(parse_trigger("a-b").is_err());
    }

    #[test]
    fn sanitize_replaces_invalid_hotkeys_with_defaults() {
        let mut s = WindowSettings {
            arrange_hotkey: "not a key".into(),
            assist_hotkey: "".into(),
            layouts: vec![],
            ..WindowSettings::default()
        };
        s.sanitize();
        assert_eq!(s.arrange_hotkey, "shift");
        assert_eq!(s.assist_hotkey, "alt-win");
        assert_eq!(s.layouts.len(), 9);
    }
}
