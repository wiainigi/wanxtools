//! 统计数据模型与本地存储。
//!
//! 数据文件位于 `<程序运行目录>/data/statistics/<mouse|keyboard>/stats.json`。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::apps::{AppStats, load_apps};
use crate::keys::{KeyCategory, key_category};
use crate::{FEATURE_DIR, KEYBOARD_DIR, MOUSE_DIR};

/// 鼠标点击热区网格列数。
pub const HEAT_COLS: usize = 16;
/// 鼠标点击热区网格行数。
pub const HEAT_ROWS: usize = 9;
/// 点击热区单元格总数（按主屏幕宽高归一化）。
pub const HEAT_CELLS: usize = HEAT_COLS * HEAT_ROWS;

/// 鼠标统计维度在单日 / 累计中的计数。
///
/// 前四项为点击 / 滚轮次数，后四项为移动距离（像素）、滚轮上 / 下滑动格数与拖拽次数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MouseCounts {
    #[serde(default)]
    pub left: u64,
    #[serde(default)]
    pub middle: u64,
    #[serde(default)]
    pub right: u64,
    #[serde(default)]
    pub wheel: u64,
    #[serde(default)]
    pub move_px: u64,
    #[serde(default)]
    pub wheel_up: u64,
    #[serde(default)]
    pub wheel_down: u64,
    #[serde(default)]
    pub drags: u64,
}

impl MouseCounts {
    /// 四个点击 / 滚轮维度：[左键, 中键, 右键, 滚轮]。
    pub fn as_array(&self) -> [u64; 4] {
        [self.left, self.middle, self.right, self.wheel]
    }

    pub fn add(&mut self, other: &Self) {
        self.left = self.left.saturating_add(other.left);
        self.middle = self.middle.saturating_add(other.middle);
        self.right = self.right.saturating_add(other.right);
        self.wheel = self.wheel.saturating_add(other.wheel);
        self.move_px = self.move_px.saturating_add(other.move_px);
        self.wheel_up = self.wheel_up.saturating_add(other.wheel_up);
        self.wheel_down = self.wheel_down.saturating_add(other.wheel_down);
        self.drags = self.drags.saturating_add(other.drags);
    }

    pub fn is_zero(&self) -> bool {
        self.left == 0
            && self.middle == 0
            && self.right == 0
            && self.wheel == 0
            && self.move_px == 0
            && self.wheel_up == 0
            && self.wheel_down == 0
            && self.drags == 0
    }
}

/// 鼠标累计数据、按天历史（日期键为本地日期 `YYYY-MM-DD`）与点击热区网格。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MouseStats {
    #[serde(default)]
    pub total: MouseCounts,
    #[serde(default)]
    pub days: BTreeMap<String, MouseCounts>,
    /// 点击热区累计计数，下标 `row * HEAT_COLS + col`；不足时可能为空。
    #[serde(default)]
    pub heat: Vec<u64>,
}

impl MouseStats {
    /// 把一组增量同时计入累计与指定日期。
    pub fn record(&mut self, day: &str, delta: &MouseCounts) {
        if delta.is_zero() {
            return;
        }
        self.total.add(delta);
        self.days.entry(day.to_string()).or_default().add(delta);
    }

    /// 累加一个点击热区单元格的计数。
    pub fn record_heat(&mut self, cell: usize, count: u64) {
        if cell >= HEAT_CELLS || count == 0 {
            return;
        }
        if self.heat.len() < HEAT_CELLS {
            self.heat.resize(HEAT_CELLS, 0);
        }
        self.heat[cell] = self.heat[cell].saturating_add(count);
    }

    /// 读取热区单元格计数（越界或未初始化返回 0）。
    pub fn heat_at(&self, cell: usize) -> u64 {
        self.heat.get(cell).copied().unwrap_or(0)
    }
}

/// 键盘单日数据：总次数、按按键聚合次数与活跃打字时长（毫秒）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyboardDay {
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub keys: BTreeMap<String, u64>,
    #[serde(default)]
    pub active_ms: u64,
}

/// 键盘累计数据：`total` 为总按键次数，`keys` 为按按键名称聚合的次数，
/// `days` 保存按日数据（用于打字速度等按天指标）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyboardStats {
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub keys: BTreeMap<String, u64>,
    #[serde(default)]
    pub active_ms: u64,
    #[serde(default)]
    pub days: BTreeMap<String, KeyboardDay>,
}

impl KeyboardStats {
    pub fn record(&mut self, key: &str, count: u64) {
        if count == 0 {
            return;
        }
        *self.keys.entry(key.to_string()).or_insert(0) += count;
        self.total = self.total.saturating_add(count);
    }

    /// 记录指定日期的一次按键增量（同时计入累计与按日数据）。
    pub fn record_on(&mut self, day: &str, key: &str, count: u64) {
        if count == 0 {
            return;
        }
        self.record(key, count);
        let d = self.days.entry(day.to_string()).or_default();
        *d.keys.entry(key.to_string()).or_insert(0) += count;
        d.total = d.total.saturating_add(count);
    }

    /// 把一段活跃打字时长（毫秒）计入指定日期与累计。
    pub fn add_active_ms(&mut self, day: &str, ms: u64) {
        if ms == 0 {
            return;
        }
        self.active_ms = self.active_ms.saturating_add(ms);
        let d = self.days.entry(day.to_string()).or_default();
        d.active_ms = d.active_ms.saturating_add(ms);
    }

    /// 按键分类统计：[字母, 数字, 功能键, 其他]。
    pub fn category_totals(&self) -> [u64; 4] {
        let mut out = [0u64; 4];
        for (key, count) in &self.keys {
            let ix = match key_category(key) {
                KeyCategory::Letter => 0,
                KeyCategory::Digit => 1,
                KeyCategory::Function => 2,
                KeyCategory::Other => 3,
            };
            out[ix] = out[ix].saturating_add(*count);
        }
        out
    }

    /// 指定日期的打字速度：`(WPM, KPM, 活跃毫秒)`；无活跃记录时返回 `None`。
    ///
    /// 按标准换算 1 词 = 5 次按键，KPM 为每分钟按键次数。
    pub fn typing_speed_on(&self, day: &str) -> Option<(f64, f64, u64)> {
        let d = self.days.get(day)?;
        if d.active_ms == 0 || d.total == 0 {
            return None;
        }
        let minutes = d.active_ms as f64 / 60_000.0;
        let kpm = d.total as f64 / minutes;
        Some((kpm / 5.0, kpm, d.active_ms))
    }

    /// 按使用次数排序的 `(按键名称, 次数)`；默认从高到低，次数相同按按键名称排序。
    pub fn sorted_keys(&self, ascending: bool) -> Vec<(String, u64)> {
        let mut out: Vec<(String, u64)> = self
            .keys
            .iter()
            .filter(|entry| *entry.1 > 0)
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        out.sort_by(|a, b| {
            if ascending {
                a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0))
            } else {
                b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0))
            }
        });
        out
    }
}

/// 一次统计快照：供界面读取。
#[derive(Debug, Clone, Default)]
pub struct StatsSnapshot {
    pub mouse: MouseStats,
    pub keyboard: KeyboardStats,
    pub apps: AppStats,
}

/// 程序运行目录下的统计数据根目录：`<运行目录>/data/statistics`。
pub fn data_root() -> PathBuf {
    wanx_core::Config::runtime_dir()
        .join("data")
        .join(FEATURE_DIR)
}

pub fn mouse_file(root: &Path) -> PathBuf {
    root.join(MOUSE_DIR).join("stats.json")
}

pub fn keyboard_file(root: &Path) -> PathBuf {
    root.join(KEYBOARD_DIR).join("stats.json")
}

fn read_json<T: serde::de::DeserializeOwned + Default>(path: &Path) -> T {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str::<T>(&text).unwrap_or_else(|e| {
            eprintln!(
                "[WanxTools] 统计数据解析失败（{}）：{e}",
                path.to_string_lossy()
            );
            T::default()
        }),
        Err(_) => T::default(),
    }
}

pub fn load_mouse(root: &Path) -> MouseStats {
    read_json(&mouse_file(root))
}

pub fn load_keyboard(root: &Path) -> KeyboardStats {
    read_json(&keyboard_file(root))
}

pub fn load_snapshot(root: &Path) -> StatsSnapshot {
    StatsSnapshot {
        mouse: load_mouse(root),
        keyboard: load_keyboard(root),
        apps: load_apps(root),
    }
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let dir = path
        .parent()
        .ok_or_else(|| "统计数据路径缺少父目录".to_string())?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn save_mouse(root: &Path, stats: &MouseStats) -> Result<(), String> {
    write_json(&mouse_file(root), stats)
}

pub fn save_keyboard(root: &Path, stats: &KeyboardStats) -> Result<(), String> {
    write_json(&keyboard_file(root), stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_record_accumulates_total_and_day() {
        let mut stats = MouseStats::default();
        let d1 = MouseCounts {
            left: 3,
            middle: 1,
            right: 2,
            wheel: 4,
            move_px: 120,
            wheel_up: 3,
            wheel_down: 1,
            drags: 2,
        };
        stats.record("2026-12-26", &d1);
        stats.record("2026-12-26", &d1);
        stats.record(
            "2026-12-27",
            &MouseCounts {
                left: 1,
                ..Default::default()
            },
        );
        assert_eq!(
            stats.total,
            MouseCounts {
                left: 7,
                middle: 2,
                right: 4,
                wheel: 8,
                move_px: 240,
                wheel_up: 6,
                wheel_down: 2,
                drags: 4,
            }
        );
        assert_eq!(stats.days["2026-12-26"].wheel, 8);
        assert_eq!(stats.days["2026-12-26"].move_px, 240);
        assert_eq!(stats.days["2026-12-27"].left, 1);
    }

    #[test]
    fn mouse_heat_grid_expands_and_accumulates() {
        let mut stats = MouseStats::default();
        stats.record_heat(HEAT_CELLS + 5, 1);
        assert!(stats.heat.is_empty());
        stats.record_heat(3, 2);
        stats.record_heat(3, 1);
        assert_eq!(stats.heat.len(), HEAT_CELLS);
        assert_eq!(stats.heat_at(3), 3);
        assert_eq!(stats.heat_at(HEAT_CELLS), 0);
    }

    #[test]
    fn keyboard_sorted_desc_default_and_asc() {
        let mut kb = KeyboardStats::default();
        kb.record("A", 5);
        kb.record("Space", 12);
        kb.record("B", 5);
        assert_eq!(kb.total, 22);
        let desc = kb.sorted_keys(false);
        assert_eq!(desc[0], ("Space".into(), 12));
        assert!(desc.iter().any(|(k, _)| k == "A"));
        assert!(desc.iter().any(|(k, _)| k == "B"));
        // 次数相同的按键按名称升序放在末尾。
        assert_eq!(desc[1], ("A".into(), 5));
        let asc = kb.sorted_keys(true);
        assert_eq!(asc.last().unwrap(), &("Space".to_string(), 12));
    }

    #[test]
    fn keyboard_daily_categories_and_speed() {
        let mut kb = KeyboardStats::default();
        kb.record_on("2026-12-27", "A", 20);
        kb.record_on("2026-12-27", "8", 5);
        kb.record_on("2026-12-27", "Enter", 5);
        kb.add_active_ms("2026-12-27", 30_000);
        assert_eq!(kb.days["2026-12-27"].total, 30);
        assert_eq!(kb.category_totals(), [20, 5, 5, 0]);
        let (wpm, kpm, active) = kb.typing_speed_on("2026-12-27").unwrap();
        assert_eq!(active, 30_000);
        assert!((kpm - 60.0).abs() < 0.001);
        assert!((wpm - 12.0).abs() < 0.001);
        assert!(kb.typing_speed_on("2026-12-28").is_none());
    }

    #[test]
    fn save_and_load_roundtrip_in_isolated_root() {
        let root = std::env::temp_dir().join(format!(
            "wanx-stats-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut mouse = MouseStats::default();
        mouse.record(
            "2026-12-26",
            &MouseCounts {
                left: 9,
                middle: 2,
                right: 3,
                wheel: 7,
                ..Default::default()
            },
        );
        mouse.record_heat(10, 4);
        let mut kb = KeyboardStats::default();
        kb.record_on("2026-12-26", "Enter", 4);
        kb.add_active_ms("2026-12-26", 5000);
        save_mouse(&root, &mouse).unwrap();
        save_keyboard(&root, &kb).unwrap();
        assert!(mouse_file(&root).ends_with("mouse/stats.json"));
        assert!(keyboard_file(&root).ends_with("keyboard/stats.json"));
        let snap = load_snapshot(&root);
        assert_eq!(snap.mouse, mouse);
        assert_eq!(snap.keyboard, kb);
        let _ = std::fs::remove_dir_all(&root);
    }
}
