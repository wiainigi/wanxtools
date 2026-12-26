//! 统计数据模型与本地存储。
//!
//! 数据文件位于 `<程序运行目录>/data/statistics/<mouse|keyboard>/stats.json`。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::{FEATURE_DIR, KEYBOARD_DIR, MOUSE_DIR};

/// 鼠标四个统计维度在单日 / 累计中的计数。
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
}

impl MouseCounts {
    /// 四个维度：[左键, 中键, 右键, 滚轮]。
    pub fn as_array(&self) -> [u64; 4] {
        [self.left, self.middle, self.right, self.wheel]
    }

    pub fn add(&mut self, other: &Self) {
        self.left = self.left.saturating_add(other.left);
        self.middle = self.middle.saturating_add(other.middle);
        self.right = self.right.saturating_add(other.right);
        self.wheel = self.wheel.saturating_add(other.wheel);
    }

    pub fn is_zero(&self) -> bool {
        self.left == 0 && self.middle == 0 && self.right == 0 && self.wheel == 0
    }
}

/// 鼠标累计数据与按天历史（日期键为本地日期 `YYYY-MM-DD`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MouseStats {
    #[serde(default)]
    pub total: MouseCounts,
    #[serde(default)]
    pub days: BTreeMap<String, MouseCounts>,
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
}

/// 键盘累计数据：`total` 为总按键次数，`keys` 为按按键名称聚合的次数。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyboardStats {
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub keys: BTreeMap<String, u64>,
}

impl KeyboardStats {
    pub fn record(&mut self, key: &str, count: u64) {
        if count == 0 {
            return;
        }
        *self.keys.entry(key.to_string()).or_insert(0) += count;
        self.total = self.total.saturating_add(count);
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
                wheel: 8
            }
        );
        assert_eq!(stats.days["2026-12-26"].wheel, 8);
        assert_eq!(stats.days["2026-12-27"].left, 1);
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
            },
        );
        let mut kb = KeyboardStats::default();
        kb.record("Enter", 4);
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
