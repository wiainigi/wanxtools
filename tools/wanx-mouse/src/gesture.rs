//! 滚轮边缘手势的纯逻辑：与 Win32 调用解耦，便于单元测试。

/// Windows 标准滚轮一格对应的增量（WHEEL_DELTA）。
pub const WHEEL_DELTA: i32 = 120;
/// 判定光标位于显示器顶部 / 底部边缘的容差（物理像素）。
pub const EDGE_BAND_PX: i32 = 2;

/// 顶部滚轮调节亮度开关。
pub const FLAG_TOP_BRIGHTNESS: u8 = 0b01;
/// 底部滚轮调节音量开关。
pub const FLAG_BOTTOM_VOLUME: u8 = 0b10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeAction {
    Brightness,
    Volume,
}

/// 显示器矩形（物理像素），右 / 下边界为开区间，与 Windows 光标坐标约定一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// 根据光标位置判定当前生效的滚轮手势；仅在功能开启且位于显示器边缘带内时返回。
pub fn edge_action(rect: ScreenRect, flags: u8, x: i32, y: i32) -> Option<EdgeAction> {
    if x < rect.left || x >= rect.right || y < rect.top || y >= rect.bottom {
        return None;
    }
    if flags & FLAG_TOP_BRIGHTNESS != 0 && y < rect.top + EDGE_BAND_PX {
        return Some(EdgeAction::Brightness);
    }
    if flags & FLAG_BOTTOM_VOLUME != 0 && y >= rect.bottom - EDGE_BAND_PX {
        return Some(EdgeAction::Volume);
    }
    None
}

/// 累加滚轮增量并折算为整格步进：正值表示向上滚动（增大），负值表示向下滚动（减小）。
/// 不足一格的余量保留在 `accum` 中，供后续事件累计。
pub fn accumulate_steps(accum: &mut i32, delta: i32) -> i32 {
    if delta == 0 {
        return 0;
    }
    *accum = accum.saturating_add(delta);
    let steps = *accum / WHEEL_DELTA;
    *accum -= steps * WHEEL_DELTA;
    steps
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECT: ScreenRect = ScreenRect {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };

    #[test]
    fn top_edge_requires_enabled_flag() {
        assert_eq!(
            edge_action(RECT, FLAG_TOP_BRIGHTNESS, 400, 0),
            Some(EdgeAction::Brightness)
        );
        assert_eq!(
            edge_action(RECT, FLAG_TOP_BRIGHTNESS, 400, EDGE_BAND_PX - 1),
            Some(EdgeAction::Brightness)
        );
        assert_eq!(
            edge_action(RECT, FLAG_TOP_BRIGHTNESS, 400, EDGE_BAND_PX),
            None
        );
        assert_eq!(edge_action(RECT, FLAG_BOTTOM_VOLUME, 400, 0), None);
        assert_eq!(edge_action(RECT, 0, 400, 0), None);
    }

    #[test]
    fn bottom_edge_uses_last_cursor_row() {
        // 光标最大可到达 bottom - 1；边缘带覆盖 bottom - EDGE_BAND_PX ..= bottom - 1。
        assert_eq!(
            edge_action(RECT, FLAG_BOTTOM_VOLUME, 400, 1079),
            Some(EdgeAction::Volume)
        );
        assert_eq!(
            edge_action(RECT, FLAG_BOTTOM_VOLUME, 400, 1080 - EDGE_BAND_PX),
            Some(EdgeAction::Volume)
        );
        assert_eq!(
            edge_action(RECT, FLAG_BOTTOM_VOLUME, 400, 1080 - EDGE_BAND_PX - 1),
            None
        );
        assert_eq!(edge_action(RECT, FLAG_TOP_BRIGHTNESS, 400, 1079), None);
    }

    #[test]
    fn secondary_monitor_rect_is_respected() {
        let rect = ScreenRect {
            left: -1920,
            top: -200,
            right: 0,
            bottom: 880,
        };
        assert_eq!(
            edge_action(rect, FLAG_TOP_BRIGHTNESS, -100, -200),
            Some(EdgeAction::Brightness)
        );
        assert_eq!(
            edge_action(rect, FLAG_BOTTOM_VOLUME, -1, 879),
            Some(EdgeAction::Volume)
        );
        // 矩形外不触发。
        assert_eq!(edge_action(rect, FLAG_TOP_BRIGHTNESS, 0, -200), None);
        assert_eq!(edge_action(rect, FLAG_BOTTOM_VOLUME, -100, 880), None);
    }

    #[test]
    fn missing_flag_disables_matching_edge() {
        let flags = FLAG_TOP_BRIGHTNESS;
        assert_eq!(
            edge_action(RECT, flags, 100, 0),
            Some(EdgeAction::Brightness)
        );
        assert_eq!(edge_action(RECT, flags, 100, 1079), None);
    }

    #[test]
    fn accumulate_steps_handles_notches_and_remainders() {
        let mut accum = 0;
        assert_eq!(accumulate_steps(&mut accum, 120), 1);
        assert_eq!(accum, 0);
        assert_eq!(accumulate_steps(&mut accum, -120), -1);
        assert_eq!(accumulate_steps(&mut accum, 240), 2);
        assert_eq!(accumulate_steps(&mut accum, 100), 0);
        assert_eq!(accum, 100);
        assert_eq!(accumulate_steps(&mut accum, 20), 1);
        assert_eq!(accum, 0);
        assert_eq!(accumulate_steps(&mut accum, 0), 0);
    }

    #[test]
    fn accumulate_steps_is_symmetric_for_negative_deltas() {
        let mut accum = 0;
        assert_eq!(accumulate_steps(&mut accum, -100), 0);
        assert_eq!(accum, -100);
        assert_eq!(accumulate_steps(&mut accum, -20), -1);
        assert_eq!(accum, 0);
        assert_eq!(accumulate_steps(&mut accum, -250), -2);
        assert_eq!(accum, -10);
    }
}
