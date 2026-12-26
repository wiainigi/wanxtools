//! 本地日期换算、鼠标历史序列与折线图坐标轴刻度计算。

use crate::data::{MouseCounts, MouseStats};

/// 鼠标历史折线图的显示范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChartRange {
    Today,
    Last3Days,
    Last7Days,
    Last30Days,
}

impl ChartRange {
    pub const ALL: [Self; 4] = [
        Self::Today,
        Self::Last3Days,
        Self::Last7Days,
        Self::Last30Days,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Today => "今天",
            Self::Last3Days => "近3天",
            Self::Last7Days => "近7天",
            Self::Last30Days => "近1月",
        }
    }

    /// 包含今天在内的天数。
    pub fn days(self) -> usize {
        match self {
            Self::Today => 1,
            Self::Last3Days => 3,
            Self::Last7Days => 7,
            Self::Last30Days => 30,
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::Today => 0,
            Self::Last3Days => 1,
            Self::Last7Days => 2,
            Self::Last30Days => 3,
        }
    }
}

/// 鼠标历史序列的单个数据点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MouseDayPoint {
    pub epoch_day: i64,
    /// `YYYY-MM-DD`
    pub date: String,
    /// `MM-DD`
    pub short: String,
    pub counts: MouseCounts,
}

/// 公历日期 → 自 1970-01-01 起的天数（Howard Hinnant 算法）。
pub fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u32;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era as i64 * 146_097 + doe as i64 - 719_468
}

/// 自 1970-01-01 起的天数 → 公历 `(年, 月, 日)`。
pub fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    (y as i32, m, d)
}

pub fn format_date(epoch_day: i64) -> String {
    let (y, m, d) = civil_from_days(epoch_day);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn format_short_date(epoch_day: i64) -> String {
    let (_, m, d) = civil_from_days(epoch_day);
    format!("{m:02}-{d:02}")
}

/// 当前本地日期对应的 epoch day。
pub fn today_epoch_day() -> i64 {
    #[cfg(target_os = "windows")]
    {
        unsafe {
            let mut st: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
            windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut st);
            if st.wYear >= 1970 {
                return days_from_civil(st.wYear as i32, st.wMonth as u32, st.wDay as u32);
            }
        }
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    secs.div_euclid(86_400)
}

/// 按显示范围生成连续日期序列（缺失的日期补零），日期升序、末尾为今天。
pub fn mouse_series(stats: &MouseStats, range: ChartRange, today: i64) -> Vec<MouseDayPoint> {
    let n = range.days() as i64;
    let mut out = Vec::with_capacity(n as usize);
    for epoch_day in (today - n + 1)..=today {
        let date = format_date(epoch_day);
        let counts = stats.days.get(&date).copied().unwrap_or_default();
        out.push(MouseDayPoint {
            epoch_day,
            short: format_short_date(epoch_day),
            date,
            counts,
        });
    }
    out
}

/// 计算纵轴刻度：返回 `(轴最大值, 每格步长)`，固定 4 等分。
///
/// 轴最大值一定为 `step * 4`，且不小于当前数据最大值；全零数据时返回 `(4, 1)`。
pub fn axis_scale(max_value: u64) -> (u64, u64) {
    if max_value == 0 {
        return (4, 1);
    }
    let raw = (max_value as f64 / 4.0).ceil().max(1.0);
    let mag = 10f64.powf(raw.log10().floor());
    let norm = raw / mag;
    let step_n = if norm <= 1.0 {
        1.0
    } else if norm <= 2.0 {
        2.0
    } else if norm <= 3.0 {
        3.0
    } else if norm <= 5.0 {
        5.0
    } else {
        10.0
    };
    let step = ((step_n * mag) as u64).max(1);
    (step.saturating_mul(4), step)
}

/// X 轴日期标签显示的下标：7 天以内每天显示，30 天均匀取 6 个。
pub fn x_label_indices(n: usize) -> Vec<usize> {
    if n == 0 {
        return Vec::new();
    }
    if n <= 7 {
        return (0..n).collect();
    }
    let mut out = Vec::with_capacity(6);
    for i in 0..6 {
        let idx = (i as f32 * (n - 1) as f32 / 5.0).round() as usize;
        if out.last() != Some(&idx) {
            out.push(idx);
        }
    }
    out
}

/// 坐标轴刻度文本：大于等于 1 万时使用“万”缩写。
pub fn format_axis_value(value: u64) -> String {
    if value >= 10_000 {
        let w = value as f64 / 10_000.0;
        if (w.fract() * 10.0).abs() < 0.05 {
            format!("{w:.0}万")
        } else {
            format!("{w:.1}万")
        }
    } else {
        value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_date_roundtrip_and_epoch() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        for &(y, m, d) in &[
            (2024, 2, 29),
            (2025, 1, 1),
            (2026, 12, 26),
            (2026, 12, 31),
            (2027, 1, 1),
        ] {
            assert_eq!(civil_from_days(days_from_civil(y, m, d)), (y, m, d));
        }
        assert_eq!(format_date(days_from_civil(2026, 12, 26)), "2026-12-26");
        assert_eq!(format_short_date(days_from_civil(2026, 1, 5)), "01-05");
    }

    #[test]
    fn mouse_series_pads_missing_days_and_crosses_month() {
        let mut stats = MouseStats::default();
        let mut c = MouseCounts::default();
        c.left = 4;
        c.wheel = 2;
        let today = days_from_civil(2027, 1, 2);
        stats.record("2027-01-02", &c);
        stats.record("2026-12-28", &c);
        let pts = mouse_series(&stats, ChartRange::Last7Days, today);
        assert_eq!(pts.len(), 7);
        assert_eq!(pts[0].date, "2026-12-27");
        assert_eq!(pts.last().unwrap().date, "2027-01-02");
        assert_eq!(pts[1].counts.left, 4);
        assert!(pts[2].counts.is_zero());
        assert!(pts[5].counts.is_zero());
        assert_eq!(pts[6].counts.wheel, 2);

        let today_pts = mouse_series(&stats, ChartRange::Today, today);
        assert_eq!(today_pts.len(), 1);
        assert_eq!(today_pts[0].counts.left, 4);
        assert_eq!(
            mouse_series(&stats, ChartRange::Last30Days, today).len(),
            30
        );
        assert_eq!(mouse_series(&stats, ChartRange::Last3Days, today).len(), 3);
    }

    #[test]
    fn axis_scale_covers_max_with_four_divisions() {
        for max in [0u64, 1, 2, 3, 4, 7, 8, 9, 17, 100, 12_345] {
            let (axis, step) = axis_scale(max);
            assert_eq!(axis, step * 4);
            assert!(axis >= max);
            assert!(step >= 1);
        }
        assert_eq!(axis_scale(0), (4, 1));
        assert_eq!(axis_scale(8), (8, 2));
    }

    #[test]
    fn x_labels_cover_range() {
        assert_eq!(x_label_indices(1), vec![0]);
        assert_eq!(x_label_indices(7), (0..7).collect::<Vec<_>>());
        let labels = x_label_indices(30);
        assert_eq!(labels.first(), Some(&0));
        assert_eq!(labels.last(), Some(&29));
        assert!(labels.len() <= 6);
    }

    #[test]
    fn axis_value_formats_large_numbers() {
        assert_eq!(format_axis_value(0), "0");
        assert_eq!(format_axis_value(9999), "9999");
        assert_eq!(format_axis_value(10_000), "1万");
        assert_eq!(format_axis_value(12_000), "1.2万");
    }
}
