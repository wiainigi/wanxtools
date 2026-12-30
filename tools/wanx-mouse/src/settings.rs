//! 鼠标工具私有配置。

use crate::gesture::{FLAG_BOTTOM_VOLUME, FLAG_TOP_BRIGHTNESS};
use serde::{Deserialize, Serialize};

/// 微调档每滚动一格调整的屏幕亮度百分比。
pub const BRIGHTNESS_STEP: i32 = 1;
/// 微调档每滚动一格调整的系统音量百分比。
pub const VOLUME_STEP: i32 = 1;
/// 微调档 / 快速档步进范围。
pub const FAST_STEP_MIN: i32 = 1;
pub const FAST_STEP_MAX: i32 = 20;
/// 点击特效扩散半径（像素，步进 10）与粒子数量范围（步进 5）。
pub const CLICK_RADIUS_MIN: i32 = 20;
pub const CLICK_RADIUS_MAX: i32 = 200;
pub const CLICK_RADIUS_STEP: i32 = 10;
pub const CLICK_PARTICLES_MIN: i32 = 4;
pub const CLICK_PARTICLES_MAX: i32 = 80;
pub const CLICK_PARTICLES_STEP: i32 = 5;
/// 鼠标轨迹消失延迟范围（毫秒）。
pub const TRAIL_LIFETIME_MIN_MS: i32 = 100;
pub const TRAIL_LIFETIME_MAX_MS: i32 = 3000;
/// 荧光笔透明度范围与步进（%）。
pub const HIGHLIGHTER_ALPHA_MIN: i32 = 20;
pub const HIGHLIGHTER_ALPHA_MAX: i32 = 90;
pub const HIGHLIGHTER_ALPHA_STEP: i32 = 5;
/// 荧光笔半径范围与步进（像素）。
pub const HIGHLIGHTER_RADIUS_MIN: i32 = 10;
pub const HIGHLIGHTER_RADIUS_MAX: i32 = 100;
pub const HIGHLIGHTER_RADIUS_STEP: i32 = 1;
/// 寻找鼠标高亮圈透明度步进（%）。
pub const FIND_RING_ALPHA_STEP: i32 = 10;
/// 寻找鼠标左右摇晃检测距离范围与步进（像素）。
pub const FIND_SHAKE_DISTANCE_MIN: i32 = 100;
pub const FIND_SHAKE_DISTANCE_MAX: i32 = 600;
pub const FIND_SHAKE_DISTANCE_STEP: i32 = 20;
/// 寻找鼠标聚焦半径范围、步进与默认值（像素，步进 20，默认 60）。
pub const FIND_FOCUS_RADIUS_MIN: i32 = 60;
pub const FIND_FOCUS_RADIUS_MAX: i32 = 180;
pub const FIND_FOCUS_RADIUS_STEP: i32 = 20;
/// 寻找鼠标扩散半径范围、步进与默认值（像素，步进 20，默认 200）。
pub const FIND_EXPAND_RADIUS_MIN: i32 = 200;
pub const FIND_EXPAND_RADIUS_MAX: i32 = 400;
pub const FIND_EXPAND_RADIUS_STEP: i32 = 20;
/// 寻找鼠标热键连按时间窗口（毫秒，步进 100，默认 1000）。
/// 只有在窗口时间内连续按完指定次数才会触发寻找鼠标。
pub const FIND_HOTKEY_WINDOW_MIN_MS: i32 = 300;
pub const FIND_HOTKEY_WINDOW_MAX_MS: i32 = 3000;
pub const FIND_HOTKEY_WINDOW_STEP_MS: i32 = 100;
pub const FIND_HOTKEY_WINDOW_DEFAULT_MS: i32 = 1000;

/// 点击特效样式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ClickEffectStyle {
    /// 扩散波纹：多层光环由内向外扩散。
    #[default]
    Ripple,
    /// 扩散烟花：多方向粒子带拖尾向外散开并下坠。
    Firework,
    /// 扩散闪电：从点击点向四周迸射折线电弧。
    Lightning,
    /// 扩散电路：沿折线路径向外生长的电路走线与焊盘节点。
    Circuit,
    /// 冲击光晕：带柔边的能量冲击波。
    Shockwave,
    /// 星芒绽放：放射状长短光芒。
    Starburst,
}

impl ClickEffectStyle {
    pub const ALL: [Self; 6] = [
        Self::Ripple,
        Self::Firework,
        Self::Lightning,
        Self::Circuit,
        Self::Shockwave,
        Self::Starburst,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Ripple => "扩散波纹",
            Self::Firework => "扩散烟花",
            Self::Lightning => "扩散闪电",
            Self::Circuit => "扩散电路",
            Self::Shockwave => "冲击光晕",
            Self::Starburst => "星芒绽放",
        }
    }
}

/// 鼠标轨迹特效样式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TrailStyle {
    /// 闪电线路：带锯齿放电的闪电轨迹。
    Lightning,
    /// 气泡：一串逐渐上浮变大的空心气泡。
    Bubbles,
    /// 特斯拉电路：沿轨迹闪烁逸散的电火花粒子（高亮核心 + 微电弧）。
    Tesla,
    /// 光痕：宽窄渐变的光带拖尾（默认）。
    #[default]
    Streak,
    /// 光球：柔和径向渐变光球。
    Orbs,
    /// 碎裂：沿轨迹飞散、旋转的玻璃碎片粒子。
    Shatter,
}

impl TrailStyle {
    pub const ALL: [Self; 6] = [
        Self::Lightning,
        Self::Bubbles,
        Self::Tesla,
        Self::Streak,
        Self::Orbs,
        Self::Shatter,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Lightning => "闪电线路",
            Self::Bubbles => "气泡",
            Self::Tesla => "特斯拉电路",
            Self::Streak => "光痕",
            Self::Orbs => "光球",
            Self::Shatter => "碎裂",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MouseSettings {
    /// 鼠标位于屏幕顶部滚动滚轮：调节屏幕亮度。
    #[serde(default = "default_true")]
    pub brightness_at_top: bool,
    /// 鼠标位于屏幕底部滚动滚轮：调节系统音量。
    #[serde(default = "default_true")]
    pub volume_at_bottom: bool,
    /// 音量记忆：开启后接入新播放设备（如耳机）或外部修改音量时，
    /// 自动恢复为记忆音量；滚轮调节音量时同步更新记忆值。
    #[serde(default)]
    pub volume_memory_enabled: bool,
    /// 音量记忆值（百分比 0–100），保存到配置文件。
    #[serde(default = "default_volume_memory_pct")]
    pub volume_memory_pct: i32,
    /// 按住 Ctrl 时使用的快速档步进（%）；默认不按 Ctrl 为 1% 微调档。
    #[serde(default = "default_fast_step")]
    pub fast_step: i32,
    /// 调节亮度 / 音量时在对应屏幕边缘显示 HUD。
    #[serde(default = "default_true")]
    pub show_osd: bool,

    // ── 点击特效 ──
    #[serde(default = "default_true")]
    pub click_effect_enabled: bool,
    #[serde(default)]
    pub click_effect_style: ClickEffectStyle,
    #[serde(default = "default_click_left_color")]
    pub click_left_color: String,
    #[serde(default = "default_click_middle_color")]
    pub click_middle_color: String,
    #[serde(default = "default_click_right_color")]
    pub click_right_color: String,
    /// 点击特效扩散半径（像素，20–200，步进 10，默认 100）。
    /// 兼容旧配置字段名 `click_radius_pct`（旧百分比数值与新像素值按 100% = 100px 对齐）。
    #[serde(default = "default_click_radius_px", alias = "click_radius_pct")]
    pub click_radius_px: i32,
    /// 点击特效粒子数量（4–80，步进 5，默认 30）。
    #[serde(default = "default_click_particles")]
    pub click_particles: i32,

    // ── 鼠标轨迹 ──
    #[serde(default = "default_true")]
    pub trail_enabled: bool,
    #[serde(default)]
    pub trail_style: TrailStyle,
    /// 轨迹配色：最少 1 个、最多 3 个 `RRGGBB` 颜色，特效按数量混合使用。
    #[serde(default = "default_trail_colors")]
    pub trail_colors: Vec<String>,
    /// 轨迹消失延迟（毫秒，100–3000，默认 550）。
    #[serde(default = "default_trail_lifetime_ms")]
    pub trail_lifetime_ms: i32,

    // ── 荧光笔 ──
    #[serde(default = "default_true")]
    pub highlighter_enabled: bool,
    #[serde(default = "default_highlighter_color")]
    pub highlighter_color: String,
    /// 透明度百分比（20–90，步进 5；数值越大越透明，实际绘制不透明度 = 100 − 该值）。
    #[serde(default = "default_highlighter_alpha")]
    pub highlighter_alpha: i32,
    /// 半径（物理像素，10–100，步进 1，默认 24）。
    #[serde(default = "default_highlighter_radius")]
    pub highlighter_radius: i32,

    // ── 寻找鼠标 ──
    #[serde(default = "default_true")]
    pub find_cursor_enabled: bool,
    /// 全屏遮罩透明度百分比（0–95）。
    #[serde(default = "default_find_mask_alpha")]
    pub find_mask_alpha: i32,
    #[serde(default = "default_find_ring_color")]
    pub find_ring_color: String,
    /// 高亮圈透明度百分比（0–100，步进 10）。
    #[serde(default = "default_find_ring_alpha")]
    pub find_ring_alpha: i32,
    /// 自动扩散消失前的停留时长（毫秒，200–10000，默认 1000）。
    #[serde(default = "default_find_delay_ms")]
    pub find_delay_ms: i32,
    /// 左右摇晃检测距离（像素，100–600，步进 20，默认 200）：连续反向行程大于该值才触发寻找鼠标。
    #[serde(default = "default_find_shake_distance")]
    pub find_shake_distance: i32,
    /// 聚焦半径（像素，60–180，步进 20，默认 60）：寻找鼠标出现后收敛并停留的高亮圈半径。
    #[serde(default = "default_find_focus_radius")]
    pub find_focus_radius: i32,
    /// 扩散半径（像素，200–400，步进 20，默认 200）：出现时由该半径聚焦，消失时由聚焦半径扩散到该半径。
    #[serde(default = "default_find_expand_radius")]
    pub find_expand_radius: i32,
    /// 热键触发寻找鼠标：快速连按触发热键（默认 Ctrl）两次或三次。
    #[serde(default = "default_true")]
    pub find_hotkey_enabled: bool,
    /// 热键名称：ctrl / alt / shift。
    #[serde(default = "default_find_hotkey_key")]
    pub find_hotkey_key: String,
    /// 热键连按次数：2（双击）或 3（三击）。
    #[serde(default = "default_find_hotkey_clicks")]
    pub find_hotkey_clicks: u8,
    /// 热键连按时间窗口（毫秒，300–3000，步进 100，默认 1000）：
    /// 仅在该时间内连续按完指定次数才触发寻找鼠标。
    #[serde(default = "default_find_hotkey_window_ms")]
    pub find_hotkey_window_ms: i32,

    // ── 暂停 ──
    /// 前台为全屏应用 / 游戏时自动暂停拦截与特效。
    #[serde(default = "default_true")]
    pub pause_on_fullscreen: bool,
    /// 配置结构修订号：用于把旧版本默认值一次性迁移到新默认值。
    #[serde(default)]
    pub revision: u32,
    /// 运行时主题信息（不写入配置）：HUD 按主题切换黑白文字与主题色进度条。
    #[serde(skip, default = "default_theme_dark")]
    pub theme_dark: bool,
    /// 运行时主题强调色（不写入配置，`RRGGBB`）。
    #[serde(skip, default = "default_theme_accent")]
    pub theme_accent: String,
}

/// 当前配置结构修订号（1：荧光笔默认半径 56 → 24；2：寻找鼠标检测距离 42 → 200；3：荧光笔“透明度”语义修正，默认 30 → 70；4：寻找鼠标半径范围收紧，默认聚焦 50 → 60、扩散 400 → 200）。
const CONFIG_REVISION: u32 = 4;
/// 旧版本荧光笔默认半径。
const LEGACY_HIGHLIGHTER_RADIUS: i32 = 56;
/// 旧版本荧光笔默认“透明度”（实际按不透明度生效）。
const LEGACY_HIGHLIGHTER_ALPHA: i32 = 30;
/// 旧版本寻找鼠标检测距离默认值。
const LEGACY_FIND_SHAKE_DISTANCE: i32 = 42;
/// 旧版本寻找鼠标聚焦半径默认值（小于新下限 60，规范化后同为 60）。
const LEGACY_FIND_FOCUS_RADIUS: i32 = 50;
/// 旧版本寻找鼠标扩散半径默认值。
const LEGACY_FIND_EXPAND_RADIUS: i32 = 400;

fn default_true() -> bool {
    true
}
fn default_fast_step() -> i32 {
    5
}
fn default_volume_memory_pct() -> i32 {
    50
}
fn default_click_left_color() -> String {
    "34d399".into()
}
fn default_click_middle_color() -> String {
    "f97316".into()
}
fn default_click_right_color() -> String {
    "3b82f6".into()
}
fn default_trail_colors() -> Vec<String> {
    vec!["60a5fa".into(), "a78bfa".into()]
}
fn default_highlighter_color() -> String {
    "fde047".into()
}
fn default_highlighter_alpha() -> i32 {
    70
}
fn default_highlighter_radius() -> i32 {
    24
}
fn default_click_radius_px() -> i32 {
    100
}
fn default_click_particles() -> i32 {
    30
}
fn default_trail_lifetime_ms() -> i32 {
    550
}
fn default_find_shake_distance() -> i32 {
    200
}
fn default_find_focus_radius() -> i32 {
    60
}
fn default_find_expand_radius() -> i32 {
    200
}
fn default_theme_dark() -> bool {
    true
}
fn default_theme_accent() -> String {
    "60a5fa".into()
}
fn default_find_mask_alpha() -> i32 {
    50
}
fn default_find_ring_color() -> String {
    "60a5fa".into()
}
fn default_find_ring_alpha() -> i32 {
    90
}
fn default_find_delay_ms() -> i32 {
    1000
}
fn default_find_hotkey_key() -> String {
    "ctrl".into()
}
fn default_find_hotkey_clicks() -> u8 {
    2
}
fn default_find_hotkey_window_ms() -> i32 {
    FIND_HOTKEY_WINDOW_DEFAULT_MS
}

impl Default for MouseSettings {
    fn default() -> Self {
        Self {
            brightness_at_top: true,
            volume_at_bottom: true,
            volume_memory_enabled: false,
            volume_memory_pct: default_volume_memory_pct(),
            fast_step: default_fast_step(),
            show_osd: true,
            click_effect_enabled: true,
            click_effect_style: ClickEffectStyle::default(),
            click_left_color: default_click_left_color(),
            click_middle_color: default_click_middle_color(),
            click_right_color: default_click_right_color(),
            click_radius_px: default_click_radius_px(),
            click_particles: default_click_particles(),
            trail_enabled: true,
            trail_style: TrailStyle::default(),
            trail_colors: default_trail_colors(),
            trail_lifetime_ms: default_trail_lifetime_ms(),
            highlighter_enabled: true,
            highlighter_color: default_highlighter_color(),
            highlighter_alpha: default_highlighter_alpha(),
            highlighter_radius: default_highlighter_radius(),
            find_cursor_enabled: true,
            find_mask_alpha: default_find_mask_alpha(),
            find_ring_color: default_find_ring_color(),
            find_ring_alpha: default_find_ring_alpha(),
            find_delay_ms: default_find_delay_ms(),
            find_shake_distance: default_find_shake_distance(),
            find_focus_radius: default_find_focus_radius(),
            find_expand_radius: default_find_expand_radius(),
            find_hotkey_enabled: true,
            find_hotkey_key: default_find_hotkey_key(),
            find_hotkey_clicks: default_find_hotkey_clicks(),
            find_hotkey_window_ms: default_find_hotkey_window_ms(),
            pause_on_fullscreen: true,
            revision: CONFIG_REVISION,
            theme_dark: default_theme_dark(),
            theme_accent: default_theme_accent(),
        }
    }
}

/// 将任意输入规范为 6 位小写十六进制颜色；无法解析时返回 `fallback`。
pub fn normalize_hex(input: &str, fallback: &str) -> String {
    let cleaned: String = input
        .trim()
        .trim_start_matches('#')
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .take(6)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if cleaned.len() == 6 {
        cleaned
    } else {
        fallback.to_string()
    }
}

/// 将数值按 `step` 四舍五入到 `min + k * step`。
fn round_to_step(value: i32, step: i32, min: i32) -> i32 {
    if step <= 0 {
        return value;
    }
    let k = ((value - min) as f32 / step as f32).round() as i32;
    min + k * step
}

impl MouseSettings {
    pub fn from_value(v: &serde_json::Value) -> Self {
        if v.is_null() {
            return Self::default();
        }
        serde_json::from_value::<Self>(v.clone())
            .unwrap_or_default()
            .sanitized()
    }

    pub fn to_value(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }

    /// 将数值与颜色规范到合法范围；用于读取旧配置或手改配置文件后的防御。
    pub fn sanitized(mut self) -> Self {
        let d = Self::default();
        self.volume_memory_pct = self.volume_memory_pct.clamp(0, 100);
        self.fast_step = self.fast_step.clamp(FAST_STEP_MIN, FAST_STEP_MAX);
        self.click_left_color = normalize_hex(&self.click_left_color, &d.click_left_color);
        self.click_middle_color = normalize_hex(&self.click_middle_color, &d.click_middle_color);
        self.click_right_color = normalize_hex(&self.click_right_color, &d.click_right_color);
        // 扩散半径步进 10px、粒子数量步进 5：先按步进取整再钳制。
        self.click_radius_px =
            round_to_step(self.click_radius_px, CLICK_RADIUS_STEP, CLICK_RADIUS_MIN)
                .clamp(CLICK_RADIUS_MIN, CLICK_RADIUS_MAX);
        self.click_particles = round_to_step(self.click_particles, CLICK_PARTICLES_STEP, 0)
            .clamp(CLICK_PARTICLES_MIN, CLICK_PARTICLES_MAX);
        self.trail_colors = self
            .trail_colors
            .iter()
            .take(3)
            .map(|c| normalize_hex(c, &d.trail_colors[0]))
            .collect();
        if self.trail_colors.is_empty() {
            self.trail_colors = d.trail_colors;
        }
        self.trail_lifetime_ms = self
            .trail_lifetime_ms
            .clamp(TRAIL_LIFETIME_MIN_MS, TRAIL_LIFETIME_MAX_MS);
        self.highlighter_color = normalize_hex(&self.highlighter_color, &d.highlighter_color);
        // v3：旧版该值按不透明度生效；旧默认 30（等效 70% 透明）迁移为新默认 70。
        if self.revision < 3 && self.highlighter_alpha == LEGACY_HIGHLIGHTER_ALPHA {
            self.highlighter_alpha = default_highlighter_alpha();
        }
        // 透明度步进 5%：先按 5% 取整再钳制到 20–90。
        self.highlighter_alpha = round_to_step(
            self.highlighter_alpha,
            HIGHLIGHTER_ALPHA_STEP,
            HIGHLIGHTER_ALPHA_MIN,
        )
        .clamp(HIGHLIGHTER_ALPHA_MIN, HIGHLIGHTER_ALPHA_MAX);
        // v1：旧默认半径 56 统一迁移为更小的新默认值（仅迁移旧默认值，保留用户自调值）。
        if self.revision < 1 && self.highlighter_radius == LEGACY_HIGHLIGHTER_RADIUS {
            self.highlighter_radius = default_highlighter_radius();
        }
        // v2：旧默认检测距离 42 迁移为新默认 200，其余旧值按新范围规范化。
        if self.revision < 2 && self.find_shake_distance == LEGACY_FIND_SHAKE_DISTANCE {
            self.find_shake_distance = default_find_shake_distance();
        }
        // v4：旧默认半径（聚焦 50 / 扩散 400）迁移为新默认（60 / 200），用户自调值按新范围规范化。
        if self.revision < 4 {
            if self.find_focus_radius == LEGACY_FIND_FOCUS_RADIUS {
                self.find_focus_radius = default_find_focus_radius();
            }
            if self.find_expand_radius == LEGACY_FIND_EXPAND_RADIUS {
                self.find_expand_radius = default_find_expand_radius();
            }
        }
        self.revision = CONFIG_REVISION;
        self.highlighter_radius = self
            .highlighter_radius
            .clamp(HIGHLIGHTER_RADIUS_MIN, HIGHLIGHTER_RADIUS_MAX);
        self.find_mask_alpha = self.find_mask_alpha.clamp(0, 95);
        self.find_ring_color = normalize_hex(&self.find_ring_color, &d.find_ring_color);
        self.find_ring_alpha =
            round_to_step(self.find_ring_alpha, FIND_RING_ALPHA_STEP, 0).clamp(0, 100);
        self.find_delay_ms = self.find_delay_ms.clamp(200, 10_000);
        self.find_shake_distance = round_to_step(
            self.find_shake_distance,
            FIND_SHAKE_DISTANCE_STEP,
            FIND_SHAKE_DISTANCE_MIN,
        )
        .clamp(FIND_SHAKE_DISTANCE_MIN, FIND_SHAKE_DISTANCE_MAX);
        self.find_focus_radius = round_to_step(
            self.find_focus_radius,
            FIND_FOCUS_RADIUS_STEP,
            FIND_FOCUS_RADIUS_MIN,
        )
        .clamp(FIND_FOCUS_RADIUS_MIN, FIND_FOCUS_RADIUS_MAX);
        self.find_expand_radius = round_to_step(
            self.find_expand_radius,
            FIND_EXPAND_RADIUS_STEP,
            FIND_EXPAND_RADIUS_MIN,
        )
        .clamp(FIND_EXPAND_RADIUS_MIN, FIND_EXPAND_RADIUS_MAX);
        self.find_hotkey_key = match self.find_hotkey_key.trim().to_ascii_lowercase().as_str() {
            "alt" => "alt".into(),
            "shift" => "shift".into(),
            "win" => "win".into(),
            _ => "ctrl".into(),
        };
        self.find_hotkey_clicks = if self.find_hotkey_clicks >= 3 { 3 } else { 2 };
        self.find_hotkey_window_ms = round_to_step(
            self.find_hotkey_window_ms,
            FIND_HOTKEY_WINDOW_STEP_MS,
            FIND_HOTKEY_WINDOW_MIN_MS,
        )
        .clamp(FIND_HOTKEY_WINDOW_MIN_MS, FIND_HOTKEY_WINDOW_MAX_MS);
        self.theme_accent = normalize_hex(&self.theme_accent, &d.theme_accent);
        self
    }

    /// 转为钩子回调使用的标志位。
    pub(crate) fn flags(&self) -> u8 {
        let mut flags = 0;
        if self.brightness_at_top {
            flags |= FLAG_TOP_BRIGHTNESS;
        }
        if self.volume_at_bottom {
            flags |= FLAG_BOTTOM_VOLUME;
        }
        flags
    }

    /// 是否启用了任意需要接收鼠标事件的叠加层视觉（含 OSD 与寻找鼠标）。
    pub fn visuals_active(&self) -> bool {
        self.click_effect_enabled
            || self.trail_enabled
            || self.highlighter_enabled
            || self.find_cursor_enabled
            || self.show_osd
    }

    /// 点击特效扩散半径比例（0.2–2.0，按像素 / 100 换算，100px 对应 1.0）。
    pub fn click_radius_scale(&self) -> f32 {
        self.click_radius_px
            .clamp(CLICK_RADIUS_MIN, CLICK_RADIUS_MAX) as f32
            / 100.0
    }

    /// 点击特效粒子数量。
    pub fn click_particle_count(&self) -> u32 {
        self.click_particles
            .clamp(CLICK_PARTICLES_MIN, CLICK_PARTICLES_MAX) as u32
    }

    /// 轨迹消失延迟（秒）。
    pub fn trail_lifetime_secs(&self) -> f64 {
        self.trail_lifetime_ms
            .clamp(TRAIL_LIFETIME_MIN_MS, TRAIL_LIFETIME_MAX_MS) as f64
            / 1000.0
    }

    /// 寻找鼠标聚焦半径（物理像素）。
    pub fn find_focus_radius_px(&self) -> f32 {
        self.find_focus_radius
            .clamp(FIND_FOCUS_RADIUS_MIN, FIND_FOCUS_RADIUS_MAX) as f32
    }

    /// 寻找鼠标扩散半径（物理像素）。
    pub fn find_expand_radius_px(&self) -> f32 {
        self.find_expand_radius
            .clamp(FIND_EXPAND_RADIUS_MIN, FIND_EXPAND_RADIUS_MAX) as f32
    }

    /// 寻找鼠标热键触发对应的虚拟键码；关闭时返回 0。
    pub(crate) fn find_hotkey_vk(&self) -> u32 {
        if !self.find_cursor_enabled || !self.find_hotkey_enabled {
            return 0;
        }
        match self.find_hotkey_key.as_str() {
            "alt" => 0x12,
            "shift" => 0x10,
            "win" => 0x5B,
            _ => 0x11,
        }
    }

    /// 点击特效按按键取色：左键 / 中键 / 右键，其余按键无独立颜色。
    pub fn click_color(&self, button: crate::ClickButton) -> Option<u32> {
        use crate::ClickButton;
        let hex = match button {
            ClickButton::Left => &self.click_left_color,
            ClickButton::Middle => &self.click_middle_color,
            ClickButton::Right => &self.click_right_color,
            ClickButton::Other => return None,
        };
        u32::from_str_radix(hex, 16).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_enable_both_gestures() {
        let s = MouseSettings::from_value(&serde_json::json!({}));
        assert!(s.brightness_at_top);
        assert!(s.volume_at_bottom);
        assert_eq!(s.fast_step, 5);
        assert_eq!(s.find_delay_ms, 1000);
        assert_eq!(s.click_left_color, "34d399");
        assert_eq!(s.click_middle_color, "f97316");
        assert_eq!(s.click_right_color, "3b82f6");
        assert_eq!(s.trail_colors.len(), 2);
        assert!(s.click_effect_enabled && s.trail_enabled && s.highlighter_enabled);
        assert!(s.find_cursor_enabled && s.show_osd && s.pause_on_fullscreen);
        assert_eq!(s.highlighter_radius, 24);
        assert_eq!(s.highlighter_alpha, 70);
        assert_eq!(s.click_radius_px, 100);
        assert_eq!(s.click_particles, 30);
        assert_eq!(s.trail_lifetime_ms, 550);
        assert_eq!(s.find_shake_distance, 200);
        assert_eq!(s.find_focus_radius, 60);
        assert_eq!(s.find_expand_radius, 200);
        assert_eq!(s.find_focus_radius_px(), 60.0);
        assert_eq!(s.find_expand_radius_px(), 200.0);
        assert!(!s.volume_memory_enabled);
        assert_eq!(s.volume_memory_pct, 50);
        assert_eq!(s, MouseSettings::default());
        assert_eq!(s.flags(), FLAG_TOP_BRIGHTNESS | FLAG_BOTTOM_VOLUME);
    }

    #[test]
    fn volume_memory_settings_round_trip_and_clamp() {
        // 旧配置未包含新字段：保持默认值（关闭、50%）。
        let s = MouseSettings::from_value(&serde_json::json!({
            "volume_at_bottom": true,
        }));
        assert!(!s.volume_memory_enabled);
        assert_eq!(s.volume_memory_pct, 50);
        // 新字段随配置往返保留。
        let s = MouseSettings::from_value(&serde_json::json!({
            "volume_memory_enabled": true,
            "volume_memory_pct": 35,
        }));
        assert!(s.volume_memory_enabled);
        assert_eq!(s.volume_memory_pct, 35);
        let restored = MouseSettings::from_value(&s.to_value());
        assert_eq!(restored, s);
        // 越界值钳制到 0–100。
        assert_eq!(
            MouseSettings::from_value(&serde_json::json!({ "volume_memory_pct": 250 }))
                .volume_memory_pct,
            100
        );
        assert_eq!(
            MouseSettings::from_value(&serde_json::json!({ "volume_memory_pct": -8 }))
                .volume_memory_pct,
            0
        );
    }

    #[test]
    fn old_config_keeps_new_defaults() {
        let s = MouseSettings::from_value(&serde_json::json!({
            "brightness_at_top": false,
            "volume_at_bottom": true,
        }));
        assert!(!s.brightness_at_top);
        assert!(s.volume_at_bottom);
        assert!(s.click_effect_enabled);
        assert_eq!(s.clone().sanitized(), s);
    }

    #[test]
    fn round_trips_through_json() {
        let mut s = MouseSettings {
            brightness_at_top: false,
            volume_at_bottom: true,
            ..MouseSettings::default()
        };
        s.trail_colors = vec!["#FF0000".into(), "00FF00".into(), "zzzzzz".into()];
        s.fast_step = 99;
        s.find_mask_alpha = 500;
        s.highlighter_radius = 1;
        s.highlighter_alpha = 5;
        s.click_radius_px = 999;
        s.click_particles = 1000;
        s.trail_lifetime_ms = 10;
        s.find_shake_distance = 999;
        s.find_ring_alpha = 47;
        s.find_focus_radius = 999;
        s.find_expand_radius = 1;
        s.find_hotkey_window_ms = 99_999;
        let restored = MouseSettings::from_value(&s.to_value());
        assert_eq!(restored.fast_step, FAST_STEP_MAX);
        assert_eq!(restored.find_mask_alpha, 95);
        assert_eq!(restored.highlighter_radius, HIGHLIGHTER_RADIUS_MIN);
        assert_eq!(restored.highlighter_alpha, HIGHLIGHTER_ALPHA_MIN);
        assert_eq!(restored.click_radius_px, CLICK_RADIUS_MAX);
        assert_eq!(restored.click_particles, CLICK_PARTICLES_MAX);
        assert_eq!(restored.trail_lifetime_ms, TRAIL_LIFETIME_MIN_MS);
        assert_eq!(restored.find_shake_distance, FIND_SHAKE_DISTANCE_MAX);
        assert_eq!(restored.find_ring_alpha, 50);
        assert_eq!(restored.find_focus_radius, FIND_FOCUS_RADIUS_MAX);
        assert_eq!(restored.find_expand_radius, FIND_EXPAND_RADIUS_MIN);
        assert_eq!(restored.find_hotkey_window_ms, FIND_HOTKEY_WINDOW_MAX_MS);
        // 非法颜色回退到该位置的默认色。
        assert_eq!(restored.trail_colors, vec!["ff0000", "00ff00", "60a5fa"]);
        assert_eq!(restored.flags(), FLAG_BOTTOM_VOLUME);
    }

    #[test]
    fn empty_or_extra_trail_colors_are_normalized() {
        let s = MouseSettings::from_value(&serde_json::json!({ "trail_colors": [] }));
        assert_eq!(s.trail_colors.len(), 2);
        let s = MouseSettings::from_value(&serde_json::json!({
            "trail_colors": ["ff0000", "00ff00", "0000ff", "ffffff"]
        }));
        assert_eq!(s.trail_colors, vec!["ff0000", "00ff00", "0000ff"]);
        assert_eq!(
            MouseSettings::from_value(&serde_json::json!({"highlighter_color":"#AbCdEf"}))
                .highlighter_color,
            "abcdef"
        );
    }

    #[test]
    fn legacy_highlighter_radius_migrates_to_smaller_default() {
        // 旧版本保存的默认半径 56 一次性迁移为 24。
        let s = MouseSettings::from_value(&serde_json::json!({ "highlighter_radius": 56 }));
        assert_eq!(s.highlighter_radius, 24);
        assert_eq!(s.revision, CONFIG_REVISION);
        // 用户自行调整过的半径保留。
        let s = MouseSettings::from_value(&serde_json::json!({ "highlighter_radius": 80 }));
        assert_eq!(s.highlighter_radius, 80);
        assert_eq!(s.revision, CONFIG_REVISION);
        // 新默认配置往返后不重复迁移。
        let s = MouseSettings::from_value(&MouseSettings::default().to_value());
        assert_eq!(s, MouseSettings::default());
    }

    #[test]
    fn highlighter_alpha_rounds_to_five_percent_steps() {
        let s = MouseSettings::from_value(&serde_json::json!({ "highlighter_alpha": 32 }));
        assert_eq!(s.highlighter_alpha, 30);
        let s = MouseSettings::from_value(&serde_json::json!({ "highlighter_alpha": 97 }));
        assert_eq!(s.highlighter_alpha, HIGHLIGHTER_ALPHA_MAX);
        let s = MouseSettings::from_value(&serde_json::json!({ "highlighter_alpha": 18 }));
        assert_eq!(s.highlighter_alpha, HIGHLIGHTER_ALPHA_MIN);
        let s = MouseSettings::from_value(&serde_json::json!({ "highlighter_alpha": 73 }));
        assert_eq!(s.highlighter_alpha, 75);
    }

    #[test]
    fn legacy_highlighter_alpha_migrates_to_transparency_default() {
        // 旧版默认 30（按不透明度 30% 生效）迁移为等效的透明度 70%。
        let s = MouseSettings::from_value(&serde_json::json!({ "highlighter_alpha": 30 }));
        assert_eq!(s.highlighter_alpha, 70);
        assert_eq!(s.revision, CONFIG_REVISION);
        // 用户自行调整过的值保留，按新语义解释。
        let s = MouseSettings::from_value(&serde_json::json!({ "highlighter_alpha": 50 }));
        assert_eq!(s.highlighter_alpha, 50);
        // 新默认配置往返后不重复迁移。
        let s = MouseSettings::from_value(&MouseSettings::default().to_value());
        assert_eq!(s, MouseSettings::default());
    }

    #[test]
    fn click_radius_px_rounds_to_steps_and_accepts_legacy_field() {
        let s = MouseSettings::from_value(&serde_json::json!({ "click_radius_px": 63 }));
        assert_eq!(s.click_radius_px, 60);
        let s = MouseSettings::from_value(&serde_json::json!({ "click_radius_px": 3 }));
        assert_eq!(s.click_radius_px, CLICK_RADIUS_MIN);
        let s = MouseSettings::from_value(&serde_json::json!({ "click_radius_px": 500 }));
        assert_eq!(s.click_radius_px, CLICK_RADIUS_MAX);
        // 旧配置字段 click_radius_pct 直接按像素读取并规范化。
        let s = MouseSettings::from_value(&serde_json::json!({ "click_radius_pct": 250 }));
        assert_eq!(s.click_radius_px, CLICK_RADIUS_MAX);
        let s = MouseSettings::from_value(&serde_json::json!({ "click_radius_pct": 80 }));
        assert_eq!(s.click_radius_px, 80);
        assert!((s.click_radius_scale() - 0.8).abs() < 1e-6);
    }

    #[test]
    fn click_particles_and_find_alpha_round_to_steps() {
        let s = MouseSettings::from_value(&serde_json::json!({
            "click_particles": 33,
            "find_ring_alpha": 47,
            "find_shake_distance": 331,
        }));
        assert_eq!(s.click_particles, 35);
        assert_eq!(s.find_ring_alpha, 50);
        assert_eq!(s.find_shake_distance, 340);
        let s = MouseSettings::from_value(&serde_json::json!({ "find_ring_alpha": 13 }));
        assert_eq!(s.find_ring_alpha, 10);
    }

    #[test]
    fn find_radii_round_to_twenty_steps() {
        let s = MouseSettings::from_value(&serde_json::json!({
            "find_focus_radius": 123,
            "find_expand_radius": 317,
        }));
        assert_eq!(s.find_focus_radius, 120);
        assert_eq!(s.find_expand_radius, 320);
        let s = MouseSettings::from_value(&serde_json::json!({
            "find_focus_radius": 10,
            "find_expand_radius": 100,
        }));
        assert_eq!(s.find_focus_radius, FIND_FOCUS_RADIUS_MIN);
        assert_eq!(s.find_expand_radius, FIND_EXPAND_RADIUS_MIN);
        let s = MouseSettings::from_value(&serde_json::json!({
            "find_focus_radius": 900,
            "find_expand_radius": 5000,
        }));
        assert_eq!(s.find_focus_radius, FIND_FOCUS_RADIUS_MAX);
        assert_eq!(s.find_expand_radius, FIND_EXPAND_RADIUS_MAX);
        // 新默认配置往返后不重复迁移。
        let s = MouseSettings::from_value(&MouseSettings::default().to_value());
        assert_eq!(s, MouseSettings::default());
    }

    #[test]
    fn legacy_find_radii_migrate_to_new_defaults() {
        // 旧默认半径：聚焦 50 → 60，扩散 400 → 200。
        let s = MouseSettings::from_value(&serde_json::json!({
            "find_focus_radius": 50,
            "find_expand_radius": 400,
        }));
        assert_eq!(s.find_focus_radius, 60);
        assert_eq!(s.find_expand_radius, 200);
        assert_eq!(s.revision, CONFIG_REVISION);
        // 用户自调值按新范围与步进规范化。
        let s = MouseSettings::from_value(&serde_json::json!({
            "find_focus_radius": 130,
            "find_expand_radius": 330,
        }));
        assert_eq!(s.find_focus_radius, 140);
        assert_eq!(s.find_expand_radius, 340);
        // 超出新上限的旧值钳制到上限。
        let s = MouseSettings::from_value(&serde_json::json!({
            "find_focus_radius": 300,
            "find_expand_radius": 650,
        }));
        assert_eq!(s.find_focus_radius, FIND_FOCUS_RADIUS_MAX);
        assert_eq!(s.find_expand_radius, FIND_EXPAND_RADIUS_MAX);
        // 新版本配置不再迁移。
        let s = MouseSettings::from_value(&serde_json::json!({
            "revision": CONFIG_REVISION,
            "find_focus_radius": 180,
            "find_expand_radius": 400,
        }));
        assert_eq!(s.find_focus_radius, 180);
        assert_eq!(s.find_expand_radius, 400);
    }

    #[test]
    fn legacy_find_shake_distance_migrates_to_larger_default() {
        let s = MouseSettings::from_value(&serde_json::json!({ "find_shake_distance": 42 }));
        assert_eq!(s.find_shake_distance, 200);
        assert_eq!(s.revision, CONFIG_REVISION);
        let s = MouseSettings::from_value(&serde_json::json!({ "find_shake_distance": 300 }));
        assert_eq!(s.find_shake_distance, 300);
        let s = MouseSettings::from_value(&serde_json::json!({ "find_shake_distance": 30 }));
        assert_eq!(s.find_shake_distance, FIND_SHAKE_DISTANCE_MIN);
    }

    #[test]
    fn click_colors_follow_button() {
        let s = MouseSettings::default();
        assert_eq!(s.click_color(crate::ClickButton::Left), Some(0x34d399));
        assert_eq!(s.click_color(crate::ClickButton::Right), Some(0x3b82f6));
        assert_eq!(s.click_color(crate::ClickButton::Other), None);
    }
}
