//! 鼠标特效场景状态（与 Windows 绘制解耦，便于单测）。
//!
//! 所有坐标均为叠加层本地坐标（物理像素 = 屏幕坐标 - 虚拟桌面原点）；
//! 动画使用单调秒数时间轴，绘制层按 `now` 计算当前帧状态。

use crate::settings::{ClickEffectStyle, MouseSettings, TrailStyle};
use crate::{ClickButton, MonitorBox, OsdKind};
use std::collections::VecDeque;

/// 轨迹采样最小移动距离（像素）。
const TRAIL_MIN_DIST: f32 = 6.0;
const TRAIL_MAX_POINTS: usize = 48;
/// 寻找鼠标：聚焦出现、扩散消失、两次触发最小间隔。
pub(crate) const FIND_FOCUS_DURATION: f64 = 0.16;
pub(crate) const FIND_DISMISS_DURATION: f64 = 0.45;
const FIND_COOLDOWN: f64 = 0.55;
/// OSD 显示总时长与淡入 / 淡出时长。
pub(crate) const OSD_DURATION: f64 = 1.35;
pub(crate) const OSD_FADE_IN: f64 = 0.10;
pub(crate) const OSD_FADE_OUT: f64 = 0.28;
const MAX_CLICKS: usize = 24;
/// 摇动触发参数：默认单段行程（可由配置覆盖）、所需反向次数、统计窗口。
const SHAKE_DEFAULT_LEG: f32 = 200.0;
const SHAKE_MIN_MOVE: f32 = 6.0;
const SHAKE_REVERSALS: usize = 4;
const SHAKE_WINDOW: f64 = 0.9;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self {
            r: r.clamp(0.0, 1.0),
            g: g.clamp(0.0, 1.0),
            b: b.clamp(0.0, 1.0),
            a: a.clamp(0.0, 1.0),
        }
    }

    pub fn hex(hex: &str, a: f32) -> Self {
        let v = u32::from_str_radix(hex, 16).unwrap_or(0xffffff);
        Self::from_u32(v, a)
    }

    pub fn from_u32(v: u32, a: f32) -> Self {
        Self::new(
            ((v >> 16) & 0xff) as f32 / 255.0,
            ((v >> 8) & 0xff) as f32 / 255.0,
            (v & 0xff) as f32 / 255.0,
            a,
        )
    }

    pub fn with_alpha(self, a: f32) -> Self {
        Self {
            a: a.clamp(0.0, 1.0),
            ..self
        }
    }

    pub fn mix(self, other: Rgba, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self::new(
            self.r + (other.r - self.r) * t,
            self.g + (other.g - self.g) * t,
            self.b + (other.b - self.b) * t,
            self.a + (other.a - self.a) * t,
        )
    }

    /// 向白色混合，用于高亮 / 热核色。
    pub fn lighten(self, t: f32) -> Self {
        self.mix(Rgba::new(1.0, 1.0, 1.0, self.a), t)
    }

    #[cfg(test)]
    pub fn to_u32(self) -> u32 {
        let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
        (c(self.r) << 16) | (c(self.g) << 8) | c(self.b)
    }
}

/// 预解析的 1–3 色轨迹调色板：每帧解析一次十六进制颜色，逐粒子取色不再分配内存。
#[derive(Clone, Copy)]
pub(crate) struct Palette3 {
    cols: [Rgba; 3],
    len: usize,
}

impl Palette3 {
    pub fn from_hexes(colors: &[String]) -> Self {
        let mut cols = [Rgba::new(1.0, 1.0, 1.0, 1.0); 3];
        let len = colors.len().min(3);
        for (slot, hex) in cols.iter_mut().zip(colors.iter()) {
            *slot = Rgba::hex(hex, 1.0);
        }
        Self { cols, len }
    }

    pub fn at(&self, u: f32) -> Rgba {
        let u = u.clamp(0.0, 1.0);
        match self.len {
            0 => Rgba::new(1.0, 1.0, 1.0, 1.0),
            1 => self.cols[0],
            2 => self.cols[0].mix(self.cols[1], u),
            _ => {
                if u <= 0.5 {
                    self.cols[0].mix(self.cols[1], u * 2.0)
                } else {
                    self.cols[1].mix(self.cols[2], (u - 0.5) * 2.0)
                }
            }
        }
    }
}

/// 依据 1–3 个配置颜色在 `u`（0–1）处插值；单色时恒为自身。
#[cfg(test)]
pub(crate) fn palette_color(colors: &[String], u: f32) -> Rgba {
    Palette3::from_hexes(colors).at(u)
}

/// 确定性伪随机（0–1），供没有随机数依赖的粒子参数复用。
#[inline]
pub(crate) fn hash01(seed: u32, index: u32, salt: u32) -> f32 {
    let mut x = seed
        .wrapping_mul(0x9e37_79b9)
        .wrapping_add(index.wrapping_mul(0x85eb_ca6b))
        .wrapping_add(salt.wrapping_mul(0xc2b2_ae35));
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    (x & 0x00ff_ffff) as f32 / 16_777_215.0
}

pub(crate) fn click_duration(style: ClickEffectStyle) -> f64 {
    match style {
        ClickEffectStyle::Ripple => 0.72,
        ClickEffectStyle::Firework => 0.95,
        ClickEffectStyle::Lightning => 0.58,
        ClickEffectStyle::Circuit => 0.88,
        ClickEffectStyle::Shockwave => 0.72,
        ClickEffectStyle::Starburst => 0.62,
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TrailPoint {
    pub x: f32,
    pub y: f32,
    pub t: f64,
    pub seq: u32,
}

/// 浮游轨迹标记（气泡 / 光球）：按移动距离间隔在场景线程生成并持久存活，
/// 与采样点解耦，保证气泡与光球沿路径分布均匀、位置稳定不漂移。
#[derive(Clone, Copy, Debug)]
pub(crate) struct TrailMark {
    /// 本地坐标出生位置。
    pub x: f32,
    pub y: f32,
    /// 出生时间（秒）。
    pub t: f64,
    /// 确定性随机种子（摆动相位等）。
    pub seed: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ClickAnim {
    pub style: ClickEffectStyle,
    pub x: f32,
    pub y: f32,
    pub start: f64,
    pub color: u32,
    pub seed: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FindAnim {
    pub x: f32,
    pub y: f32,
    pub start: f64,
    pub dismiss_start: Option<f64>,
    pub delay: f64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct OsdAnim {
    pub kind: OsdKind,
    pub value: i32,
    pub muted: bool,
    pub monitor: MonitorBox,
    /// 首次出现时间：仅用于淡入动画，持续调节时保持不变以避免闪烁。
    pub start: f64,
    /// 最近一次数值更新时间：用于延长显示与计算淡出。
    pub updated_at: f64,
}

#[derive(Default)]
struct ShakeState {
    dir: i8,
    armed: bool,
    anchor_x: f32,
    extreme_x: f32,
    reversals: VecDeque<f64>,
}

pub(crate) struct Scene {
    pub settings: MouseSettings,
    pub origin_x: i32,
    pub origin_y: i32,
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    pub now: f64,
    pub cursor: Option<(f32, f32)>,
    pub trail: VecDeque<TrailPoint>,
    /// 气泡 / 光球标记队列（按出生时间从旧到新）。
    pub trail_marks: VecDeque<TrailMark>,
    pub clicks: Vec<ClickAnim>,
    pub find: Option<FindAnim>,
    find_cooldown_until: f64,
    pub osd: Option<OsdAnim>,
    shake: ShakeState,
    trail_seq: u32,
    click_seed: u32,
    /// 上一次发射气泡 / 光球的位置与时间（与当前移动点累计距离，达到间距即发射）。
    trail_anchor: Option<(f32, f32, f64)>,
    mark_seq: u32,
    pub paused: bool,
}

impl Scene {
    pub fn new(
        settings: MouseSettings,
        origin_x: i32,
        origin_y: i32,
        width: f32,
        height: f32,
        scale: f32,
    ) -> Self {
        Self {
            settings,
            origin_x,
            origin_y,
            width,
            height,
            scale,
            now: 0.0,
            cursor: None,
            trail: VecDeque::new(),
            trail_marks: VecDeque::new(),
            clicks: Vec::new(),
            find: None,
            find_cooldown_until: 0.0,
            osd: None,
            shake: ShakeState::default(),
            trail_seq: 0,
            click_seed: 1,
            trail_anchor: None,
            mark_seq: 0,
            paused: false,
        }
    }

    pub fn set_viewport(
        &mut self,
        origin_x: i32,
        origin_y: i32,
        width: f32,
        height: f32,
        scale: f32,
    ) {
        self.origin_x = origin_x;
        self.origin_y = origin_y;
        self.width = width;
        self.height = height;
        self.scale = scale;
        self.clear_effects();
    }

    pub fn update_settings(&mut self, settings: MouseSettings) {
        let style_changed = self.settings.trail_style != settings.trail_style;
        self.settings = settings;
        if !self.settings.trail_enabled {
            self.trail.clear();
        }
        if style_changed || !self.settings.trail_enabled {
            self.trail_marks.clear();
            self.trail_anchor = None;
        }
        if !self.settings.click_effect_enabled {
            self.clicks.clear();
        }
        if !self.settings.find_cursor_enabled {
            self.find = None;
        }
        if !self.settings.show_osd {
            self.osd = None;
        }
    }

    pub fn set_paused(&mut self, paused: bool) {
        if paused != self.paused {
            self.paused = paused;
            if paused {
                self.clear_effects();
            }
        }
    }

    /// 暂停或配置关闭时清理所有临时视觉（保留设置）。
    pub fn clear_effects(&mut self) {
        self.trail.clear();
        self.trail_marks.clear();
        self.trail_anchor = None;
        self.clicks.clear();
        self.find = None;
        self.osd = None;
        self.shake = ShakeState::default();
        self.cursor = None;
    }

    fn to_local(&self, x: i32, y: i32) -> (f32, f32) {
        ((x - self.origin_x) as f32, (y - self.origin_y) as f32)
    }

    pub fn push_move(&mut self, x: i32, y: i32, t: f64) {
        self.now = self.now.max(t);
        if self.paused {
            return;
        }
        let (lx, ly) = self.to_local(x, y);
        self.cursor = Some((lx, ly));
        if self.settings.trail_enabled && t >= 0.0 {
            self.emit_trail_marks(lx, ly, t);
            let should_push = match self.trail.back() {
                None => true,
                Some(last) => {
                    let dx = lx - last.x;
                    let dy = ly - last.y;
                    let dist = (dx * dx + dy * dy).sqrt();
                    dist >= TRAIL_MIN_DIST || (t - last.t) >= 0.02
                }
            };
            if should_push {
                self.trail_seq = self.trail_seq.wrapping_add(1);
                self.trail.push_back(TrailPoint {
                    x: lx,
                    y: ly,
                    t,
                    seq: self.trail_seq,
                });
                while self.trail.len() > TRAIL_MAX_POINTS {
                    self.trail.pop_front();
                }
            }
        }
        // 寻找鼠标：仅当未显示且不在冷却期时检测摇动。
        let shake_leg = if self.settings.find_shake_distance > 0 {
            self.settings.find_shake_distance as f32
        } else {
            SHAKE_DEFAULT_LEG
        };
        if self.settings.find_cursor_enabled
            && self.find.is_none()
            && t >= self.find_cooldown_until
            && self.shake.on_move(lx, t, shake_leg)
        {
            self.find = Some(FindAnim {
                x: lx,
                y: ly,
                start: t,
                dismiss_start: None,
                delay: self.settings.find_delay_ms as f64 / 1000.0,
            });
            self.find_cooldown_until =
                t + FIND_COOLDOWN + self.settings.find_delay_ms as f64 / 1000.0;
        }
    }

    /// 热键直接触发寻找鼠标：从当前光标位置开始显示并重置冷却。
    pub fn push_find(&mut self, x: i32, y: i32, t: f64) {
        self.now = self.now.max(t);
        if self.paused || !self.settings.find_cursor_enabled {
            return;
        }
        let (lx, ly) = self.to_local(x, y);
        self.cursor = Some((lx, ly));
        self.find = Some(FindAnim {
            x: lx,
            y: ly,
            start: t,
            dismiss_start: None,
            delay: self.settings.find_delay_ms as f64 / 1000.0,
        });
        self.find_cooldown_until = t + FIND_COOLDOWN + self.settings.find_delay_ms as f64 / 1000.0;
    }

    /// 寻找鼠标聚光灯的中心：始终跟随当前光标，未收到移动事件时退回触发位置。
    pub fn find_center(&self) -> Option<(f32, f32)> {
        self.find.map(|f| self.cursor.unwrap_or((f.x, f.y)))
    }

    pub fn push_button_down(&mut self, button: ClickButton, x: i32, y: i32, t: f64) {
        self.now = self.now.max(t);
        if self.paused {
            return;
        }
        let (lx, ly) = self.to_local(x, y);
        self.cursor = Some((lx, ly));
        // 寻找鼠标显示期间，任何按键最高优先级：立即触发扩散消失，
        // 本次点击不再叠加点击特效；点击事件本身仍会正常传递给下层窗口。
        if let Some(find) = self.find.as_mut() {
            if find.dismiss_start.is_none() {
                find.dismiss_start = Some(t);
            }
            return;
        }
        if !self.settings.click_effect_enabled || button == ClickButton::Other {
            return;
        }
        let Some(color) = self.settings.click_color(button) else {
            return;
        };
        self.click_seed = self.click_seed.wrapping_add(1);
        if self.clicks.len() >= MAX_CLICKS {
            self.clicks.remove(0);
        }
        self.clicks.push(ClickAnim {
            style: self.settings.click_effect_style,
            x: lx,
            y: ly,
            start: t,
            color,
            seed: self.click_seed.wrapping_mul(2_654_435_761),
        });
    }

    pub fn push_osd(
        &mut self,
        kind: OsdKind,
        value: i32,
        muted: bool,
        monitor: MonitorBox,
        t: f64,
    ) {
        if self.paused || !self.settings.show_osd {
            return;
        }
        self.now = self.now.max(t);
        // 同类 HUD 持续调节时只更新数值并延长显示，不重置淡入起点，避免闪烁。
        if let Some(osd) = self.osd.as_mut()
            && osd.kind == kind
            && t - osd.updated_at < OSD_DURATION
        {
            osd.value = value.clamp(0, 100);
            osd.muted = muted;
            osd.monitor = monitor;
            osd.updated_at = osd.updated_at.max(t);
            return;
        }
        self.osd = Some(OsdAnim {
            kind,
            value: value.clamp(0, 100),
            muted,
            monitor,
            start: t,
            updated_at: t,
        });
    }

    /// 按移动距离间隔发射气泡 / 光球标记；其余轨迹样式不产生标记。
    fn emit_trail_marks(&mut self, x: f32, y: f32, t: f64) {
        let scale = self.scale.max(0.5);
        let (spacing, cap) = match self.settings.trail_style {
            TrailStyle::Bubbles => (18.0 * scale, 96usize),
            TrailStyle::Orbs => (22.0 * scale, 72usize),
            _ => {
                if !self.trail_marks.is_empty() {
                    self.trail_marks.clear();
                    self.trail_anchor = None;
                }
                return;
            }
        };
        let Some((px, py, pt)) = self.trail_anchor else {
            self.trail_anchor = Some((x, y, t));
            return;
        };
        let dx = x - px;
        let dy = y - py;
        let dist = (dx * dx + dy * dy).sqrt();
        if dist < spacing {
            return;
        }
        let ux = dx / dist;
        let uy = dy / dist;
        let mut traveled = 0.0f32;
        let mut last_t = pt;
        let mut steps = 0usize;
        // 单次移动最多发射 16 个，避免光标瞬移时一次性灌满队列。
        while dist - traveled >= spacing && steps < 16 {
            traveled += spacing;
            steps += 1;
            let birth = pt + (t - pt) * (traveled / dist) as f64;
            self.mark_seq = self.mark_seq.wrapping_add(1);
            self.trail_marks.push_back(TrailMark {
                x: px + ux * traveled,
                y: py + uy * traveled,
                t: birth,
                seed: self.mark_seq,
            });
            last_t = birth;
        }
        if steps > 0 {
            self.trail_anchor = Some((px + ux * traveled, py + uy * traveled, last_t));
            while self.trail_marks.len() > cap {
                self.trail_marks.pop_front();
            }
        }
    }

    /// 推进到时刻 `t`，清理过期动画并触发定时消失。
    pub fn advance(&mut self, t: f64) {
        self.now = t;
        if self.paused {
            return;
        }
        let lifetime = self.settings.trail_lifetime_secs();
        while let Some(front) = self.trail.front() {
            if t - front.t >= lifetime {
                self.trail.pop_front();
            } else {
                break;
            }
        }
        while let Some(front) = self.trail_marks.front() {
            if t - front.t >= lifetime {
                self.trail_marks.pop_front();
            } else {
                break;
            }
        }
        self.clicks
            .retain(|c| t - c.start < click_duration(c.style) + 0.05);
        if let Some(find) = self.find.as_mut() {
            if find.dismiss_start.is_none() && t - find.start >= find.delay {
                find.dismiss_start = Some(t);
            }
        }
        if let Some(find) = self.find {
            if let Some(dismiss) = find.dismiss_start {
                if t - dismiss >= FIND_DISMISS_DURATION {
                    self.find = None;
                }
            }
        }
        if let Some(osd) = self.osd {
            if t - osd.updated_at >= OSD_DURATION {
                self.osd = None;
            }
        }
    }

    /// 是否存在需要逐帧推进的动画（轨迹、点击、寻找鼠标、OSD）。
    pub fn needs_continuous(&self) -> bool {
        !self.paused
            && (!self.trail.is_empty()
                || !self.trail_marks.is_empty()
                || !self.clicks.is_empty()
                || self.find.is_some()
                || self.osd.is_some())
    }

    /// 当前帧是否没有任何可绘制内容（用于决定是否必须提交透明帧）。
    #[cfg(test)]
    pub fn has_visuals(&self) -> bool {
        if self.paused {
            return false;
        }
        self.settings.highlighter_enabled && self.cursor.is_some()
            || !self.trail.is_empty()
            || !self.trail_marks.is_empty()
            || !self.clicks.is_empty()
            || self.find.is_some()
            || self.osd.is_some()
    }
}

impl ShakeState {
    fn on_move(&mut self, x: f32, t: f64, leg: f32) -> bool {
        // 清理窗口外的反向记录。
        while let Some(front) = self.reversals.front() {
            if t - front > SHAKE_WINDOW {
                self.reversals.pop_front();
            } else {
                break;
            }
        }
        if !self.armed {
            self.armed = true;
            self.dir = 0;
            self.anchor_x = x;
            self.extreme_x = x;
            return false;
        }
        if self.dir == 0 {
            if (x - self.anchor_x).abs() >= SHAKE_MIN_MOVE {
                self.dir = if x > self.anchor_x { 1 } else { -1 };
                self.extreme_x = x;
            } else {
                self.anchor_x = x;
            }
            return false;
        }
        if self.dir > 0 {
            if x > self.extreme_x {
                self.extreme_x = x;
            } else if self.extreme_x - x >= leg {
                self.reversals.push_back(t);
                self.dir = -1;
                self.extreme_x = x;
            }
        } else if x < self.extreme_x {
            self.extreme_x = x;
        } else if x - self.extreme_x >= leg {
            self.reversals.push_back(t);
            self.dir = 1;
            self.extreme_x = x;
        }
        if self.reversals.len() >= SHAKE_REVERSALS {
            self.reversals.clear();
            self.dir = 0;
            self.armed = false;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MonitorBox;

    fn monitor() -> MonitorBox {
        MonitorBox {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1440,
            work_left: 0,
            work_top: 0,
            work_right: 2560,
            work_bottom: 1392,
        }
    }

    fn scene() -> Scene {
        Scene::new(MouseSettings::default(), 0, 0, 2560.0, 1440.0, 1.25)
    }

    #[test]
    fn palette_interpolates_for_one_two_three_colors() {
        let one = vec!["ff0000".to_string()];
        assert_eq!(palette_color(&one, 0.5).to_u32(), 0xff0000);
        let two = vec!["000000".to_string(), "ffffff".to_string()];
        assert_eq!(palette_color(&two, 0.5).to_u32(), 0x808080);
        let three = vec![
            "ff0000".to_string(),
            "00ff00".to_string(),
            "0000ff".to_string(),
        ];
        assert_eq!(palette_color(&three, 0.0).to_u32(), 0xff0000);
        assert_eq!(palette_color(&three, 0.5).to_u32(), 0x00ff00);
        assert_eq!(palette_color(&three, 1.0).to_u32(), 0x0000ff);
    }

    #[test]
    fn shake_triggers_find_cursor_then_times_out() {
        let mut s = scene();
        let mut t = 0.0;
        let mut x = 500.0;
        // 快速左右摇动，每段行程 > 默认检测距离 200px。
        for i in 0..8 {
            let target = if i % 2 == 0 { x + 260.0 } else { x - 260.0 };
            let steps = 6;
            for k in 1..=steps {
                t += 0.008;
                s.push_move((x + (target - x) * k as f32 / steps as f32) as i32, 400, t);
            }
            x = target;
            if s.find.is_some() {
                break;
            }
        }
        let find = s.find.expect("shake should trigger find cursor");
        assert!(find.dismiss_start.is_none());
        // 默认 1 秒后自动开始扩散消失，再过 0.45s 结束。
        s.advance(find.start + 0.99);
        assert!(s.find.unwrap().dismiss_start.is_none());
        s.advance(find.start + 1.01);
        assert!(s.find.unwrap().dismiss_start.is_some());
        s.advance(find.start + 1.7);
        assert!(s.find.is_none());
    }

    #[test]
    fn find_center_follows_cursor() {
        let mut s = scene();
        s.find = Some(FindAnim {
            x: 100.0,
            y: 100.0,
            start: 0.0,
            dismiss_start: None,
            delay: 5.0,
        });
        s.cursor = Some((100.0, 100.0));
        assert_eq!(s.find_center(), Some((100.0, 100.0)));
        s.push_move(420, 360, 0.02);
        assert_eq!(s.find_center(), Some((420.0, 360.0)));
        assert!(
            s.find.is_some(),
            "find overlay stays active while following"
        );
    }

    #[test]
    fn click_dismisses_find_cursor_first_and_suppresses_click_effect() {
        let mut s = scene();
        let find = FindAnim {
            x: 100.0,
            y: 100.0,
            start: 0.0,
            dismiss_start: None,
            delay: 5.0,
        };
        s.find = Some(find);
        s.push_button_down(ClickButton::Left, 120, 130, 0.2);
        let f = s.find.expect("find cursor should remain while dismissing");
        assert_eq!(f.dismiss_start, Some(0.2));
        assert!(
            s.clicks.is_empty(),
            "click effect suppressed while find active"
        );
        s.advance(0.7);
        assert!(s.find.is_none());
        s.push_button_down(ClickButton::Left, 120, 130, 0.8);
        assert_eq!(s.clicks.len(), 1);
        assert_eq!(s.clicks[0].color, 0x34d399);
        assert_eq!(s.clicks[0].x, 120.0);
    }

    #[test]
    fn click_colors_follow_mouse_button() {
        let mut s = scene();
        s.push_button_down(ClickButton::Middle, 10, 20, 0.1);
        s.push_button_down(ClickButton::Right, 10, 20, 0.2);
        s.push_button_down(ClickButton::Other, 10, 20, 0.3);
        assert_eq!(s.clicks.len(), 2);
        assert_eq!(s.clicks[0].color, 0xf97316);
        assert_eq!(s.clicks[1].color, 0x3b82f6);
    }

    #[test]
    fn trail_samples_and_expires() {
        let mut s = scene();
        s.push_move(500, 500, 0.05);
        s.push_move(502, 500, 0.06); // 距离不足且时间差不足：合并
        s.push_move(520, 500, 0.07);
        assert_eq!(s.trail.len(), 2);
        assert!(s.needs_continuous());
        s.advance(0.70);
        assert!(s.trail.is_empty());
        assert!(!s.needs_continuous());
    }

    #[test]
    fn osd_tracks_kind_and_expires() {
        let mut s = scene();
        s.push_osd(OsdKind::Volume, 42, false, monitor(), 1.0);
        let osd = s.osd.expect("osd shown");
        assert_eq!(osd.value, 42);
        assert_eq!(osd.kind, OsdKind::Volume);
        s.advance(1.0 + OSD_DURATION + 0.01);
        assert!(s.osd.is_none());
        s.push_osd(OsdKind::Brightness, 80, false, monitor(), 3.0);
        assert_eq!(s.osd.unwrap().monitor.work_bottom, 1392);
    }

    #[test]
    fn osd_update_extends_without_resetting_fade_in() {
        let mut s = scene();
        s.push_osd(OsdKind::Brightness, 50, false, monitor(), 1.0);
        let first = s.osd.unwrap();
        // 持续调节：保持淡入起点，仅更新数值并顺延显示时长。
        s.push_osd(OsdKind::Brightness, 51, false, monitor(), 1.08);
        let second = s.osd.unwrap();
        assert_eq!(second.start, first.start);
        assert_eq!(second.value, 51);
        assert_eq!(second.updated_at, 1.08);
        s.advance(1.0 + OSD_DURATION + 0.01);
        assert!(s.osd.is_some(), "osd should be extended by updates");
        s.push_osd(OsdKind::Brightness, 52, false, monitor(), 1.5);
        s.advance(1.5 + OSD_DURATION + 0.01);
        assert!(s.osd.is_none());
    }

    #[test]
    fn trail_lifetime_follows_setting() {
        let mut s = scene();
        s.settings.trail_lifetime_ms = 200;
        s.push_move(100, 100, 0.0);
        s.advance(0.15);
        assert_eq!(s.trail.len(), 1);
        s.advance(0.21);
        assert!(s.trail.is_empty());
        s.settings.trail_lifetime_ms = 1200;
        s.push_move(200, 200, 1.0);
        s.advance(1.9);
        assert_eq!(s.trail.len(), 1);
        s.advance(2.21);
        assert!(s.trail.is_empty());
    }

    #[test]
    fn float_trail_marks_emit_and_reset_on_style_change() {
        let mut s = scene();
        s.settings.trail_style = TrailStyle::Bubbles;
        s.push_move(100, 100, 0.0);
        // 80px 行程、间距 18*1.25=22.5px：等距生成 3 个气泡标记。
        s.push_move(180, 100, 0.1);
        assert_eq!(s.trail_marks.len(), 3);
        let mut next = s.settings.clone();
        next.trail_style = TrailStyle::Orbs;
        s.update_settings(next);
        assert!(s.trail_marks.is_empty());
        s.push_move(200, 100, 0.2);
        s.push_move(240, 100, 0.3);
        assert!(!s.trail_marks.is_empty());
        s.advance(10.0);
        assert!(s.trail_marks.is_empty());
        assert!(!s.needs_continuous());
    }

    #[test]
    fn shake_uses_configured_detection_distance() {
        let mut s = scene();
        s.settings.find_shake_distance = 120;
        let mut t = 0.0;
        let mut x = 400.0;
        // 70px 的晃动小于配置的 120px 检测距离，不应触发。
        for i in 0..10 {
            let target = if i % 2 == 0 { x + 70.0 } else { x - 70.0 };
            for k in 1..=5 {
                t += 0.01;
                s.push_move((x + (target - x) * k as f32 / 5.0) as i32, 300, t);
            }
            x = target;
        }
        assert!(s.find.is_none(), "short shakes must not trigger");
        // 超过 120px 的连续反向晃动触发。
        for i in 0..8 {
            let target = if i % 2 == 0 { x + 150.0 } else { x - 150.0 };
            for k in 1..=6 {
                t += 0.01;
                s.push_move((x + (target - x) * k as f32 / 6.0) as i32, 300, t);
            }
            x = target;
            if s.find.is_some() {
                break;
            }
        }
        assert!(s.find.is_some(), "long enough shakes should trigger");
    }

    #[test]
    fn paused_scene_swallows_and_clears_effects() {
        let mut s = scene();
        s.push_button_down(ClickButton::Left, 10, 10, 0.0);
        s.push_move(20, 20, 0.01);
        s.set_paused(true);
        assert!(s.clicks.is_empty() && s.trail.is_empty() && s.cursor.is_none());
        assert!(!s.has_visuals());
        assert!(!s.needs_continuous());
        s.push_button_down(ClickButton::Left, 10, 10, 0.2);
        s.push_move(30, 30, 0.3);
        s.push_osd(OsdKind::Volume, 50, false, monitor(), 0.4);
        assert!(s.clicks.is_empty() && s.trail.is_empty() && s.osd.is_none());
        s.set_paused(false);
        s.push_move(30, 30, 0.5);
        assert!(s.trail.len() == 1);
    }

    #[test]
    fn negative_monitor_origin_maps_local_coordinates() {
        let mut s = Scene::new(MouseSettings::default(), -1920, 0, 4480.0, 1440.0, 1.0);
        s.push_button_down(ClickButton::Left, -1000, 50, 0.0);
        assert_eq!(s.clicks[0].x, 920.0);
        assert_eq!(s.clicks[0].y, 50.0);
    }
}
