//! 应用统计：前台应用使用时长与切换次数，按本地日期保存。
//!
//! 数据文件：`<程序运行目录>/data/statistics/apps/stats.json`。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::chart;

/// 应用统计文件夹英文名：`data/statistics/apps`。
pub const APPS_DIR: &str = "apps";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppDay {
    /// 应用名（进程文件名，取不到时退回窗口标题）→ 使用秒数。
    #[serde(default)]
    pub apps: BTreeMap<String, u64>,
    /// 当天前台应用切换次数。
    #[serde(default)]
    pub switches: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppStats {
    #[serde(default)]
    pub total_apps: BTreeMap<String, u64>,
    #[serde(default)]
    pub total_switches: u64,
    #[serde(default)]
    pub days: BTreeMap<String, AppDay>,
}

impl AppStats {
    /// 记录一次前台采样：`secs` 为本次累计秒数；`switched` 表示发生了前台应用切换。
    pub fn record(&mut self, day: &str, app: &str, secs: u64, switched: bool) {
        if app.trim().is_empty() {
            return;
        }
        if secs > 0 {
            *self.total_apps.entry(app.to_string()).or_insert(0) += secs;
            *self
                .days
                .entry(day.to_string())
                .or_default()
                .apps
                .entry(app.to_string())
                .or_insert(0) += secs;
        }
        if switched {
            self.total_switches = self.total_switches.saturating_add(1);
            let d = self.days.entry(day.to_string()).or_default();
            d.switches = d.switches.saturating_add(1);
        }
    }
}

/// 报告周期：日报、三天日报、周报、月报。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppReportKind {
    Daily,
    ThreeDays,
    Weekly,
    Monthly,
}

impl AppReportKind {
    pub const ALL: [Self; 4] = [Self::Daily, Self::ThreeDays, Self::Weekly, Self::Monthly];

    pub fn label(self) -> &'static str {
        match self {
            Self::Daily => "日报",
            Self::ThreeDays => "三天日报",
            Self::Weekly => "周报",
            Self::Monthly => "月报",
        }
    }

    pub fn days(self) -> usize {
        match self {
            Self::Daily => 1,
            Self::ThreeDays => 3,
            Self::Weekly => 7,
            Self::Monthly => 30,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppReport {
    pub total_secs: u64,
    pub switches: u64,
    /// `(应用名, 秒数)`，按使用时长降序。
    pub apps: Vec<(String, u64)>,
    /// 每日汇总：`(日期, 使用秒数, 切换次数)`，日期升序。
    pub daily: Vec<(String, u64, u64)>,
}

/// 生成指定周期（截至今天）的应用统计报告。
pub fn app_report(stats: &AppStats, kind: AppReportKind, today: i64) -> AppReport {
    let n = kind.days() as i64;
    let mut total_secs = 0u64;
    let mut switches = 0u64;
    let mut apps: BTreeMap<String, u64> = BTreeMap::new();
    let mut daily = Vec::with_capacity(n as usize);
    for epoch_day in (today - n + 1)..=today {
        let date = chart::format_date(epoch_day);
        let day = stats.days.get(&date).cloned().unwrap_or_default();
        let day_total: u64 = day.apps.values().sum();
        total_secs = total_secs.saturating_add(day_total);
        switches = switches.saturating_add(day.switches);
        for (name, secs) in day.apps {
            *apps.entry(name).or_insert(0) += secs;
        }
        daily.push((date, day_total, day.switches));
    }
    let mut list: Vec<(String, u64)> = apps.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    AppReport {
        total_secs,
        switches,
        apps: list,
        daily,
    }
}

pub fn apps_file(root: &Path) -> PathBuf {
    root.join(APPS_DIR).join("stats.json")
}

pub fn load_apps(root: &Path) -> AppStats {
    match std::fs::read_to_string(apps_file(root)) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => AppStats::default(),
    }
}

pub fn save_apps(root: &Path, stats: &AppStats) -> Result<(), String> {
    let path = apps_file(root);
    let dir = path
        .parent()
        .ok_or_else(|| "应用统计数据路径缺少父目录".to_string())?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(stats).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_aggregates_ranges() {
        let mut s = AppStats::default();
        s.record("2026-12-26", "code.exe", 120, false);
        s.record("2026-12-26", "chrome.exe", 60, true);
        s.record("2026-12-27", "code.exe", 180, true);
        let today = chart::days_from_civil(2026, 12, 27);
        let day = app_report(&s, AppReportKind::Daily, today);
        assert_eq!(day.total_secs, 180);
        assert_eq!(day.switches, 1);
        assert_eq!(day.apps[0], ("code.exe".into(), 180));
        let week = app_report(&s, AppReportKind::Weekly, today);
        assert_eq!(week.total_secs, 360);
        assert_eq!(week.switches, 2);
        assert_eq!(week.apps[0], ("code.exe".into(), 300));
        assert_eq!(week.daily.len(), 7);
    }

    #[test]
    fn apps_roundtrip() {
        let root = std::env::temp_dir().join(format!(
            "wanx-apps-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut s = AppStats::default();
        s.record("2026-12-27", "a.exe", 5, true);
        save_apps(&root, &s).unwrap();
        assert_eq!(load_apps(&root), s);
        assert!(apps_file(&root).ends_with("apps/stats.json"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
