//! 截图覆盖层引擎：覆盖层窗口（选区 / 标注 / 工具栏 / 弹窗）、钉图窗口、录制工具栏与录制控制。

mod paint;

use crate::annot::{
    Anno, AnnoKind, Icon, Tool, compose, draw_icon, text_caret_offset, text_size_for_width,
};
use crate::gdi::{
    Dib, ImageBuf, Rect, capture_region, capture_region_dib, copy_text_to_clipboard, now_ms, rgb,
    timestamp_name, virtual_screen,
};
use crate::picker;
use crate::record::{GifRecorder, VideoRecorder};
use crate::settings::{ColorMode, DrawStyle, LineStyle, Quality, SaveFormat, ShotSettings};
use crate::{
    Shared, WM_APP_FOLDER_DONE, WM_APP_PIN_FOLDER_DONE, WM_APP_SETTINGS, WM_APP_SHUTDOWN,
    WM_APP_STOP_REC, WM_APP_TRIGGER,
};
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, EndPaint,
    InvalidateRect, MapWindowPoints, PAINTSTRUCT, RGN_DIFF, RGN_OR, SetWindowRgn,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::Input::Ime::{
    CANDIDATEFORM, CFS_CANDIDATEPOS, CFS_FORCE_POSITION, CFS_POINT, COMPOSITIONFORM, ImmGetContext,
    ImmReleaseContext, ImmSetCandidateWindow, ImmSetCompositionWindow,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, RegisterHotKey, ReleaseCapture, SetCapture, SetFocus, UnregisterHotKey,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, CallNextHookEx,
    ChildWindowFromPointEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GW_HWNDNEXT, GWL_EXSTYLE, GWLP_USERDATA, GetClassNameW, GetClientRect, GetCursorPos,
    GetForegroundWindow, GetMessageW, GetTopWindow, GetWindow, GetWindowLongPtrW, GetWindowLongW,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, HHOOK,
    HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_IBEAM, IDC_SIZEALL,
    IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, IsIconic, IsWindowVisible, KillTimer,
    LWA_ALPHA, LWA_COLORKEY, LoadCursorW, MA_ACTIVATE, MSG, MSLLHOOKSTRUCT, PostMessageW,
    PostQuitMessage, RegisterClassExW, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetCursor, SetCursorPos,
    SetForegroundWindow, SetLayeredWindowAttributes, SetTimer, SetWindowDisplayAffinity,
    SetWindowLongPtrW, SetWindowPos, SetWindowsHookExW, ShowWindow, TranslateMessage,
    UnhookWindowsHookEx, WDA_EXCLUDEFROMCAPTURE, WH_MOUSE_LL, WM_APP, WM_CAPTURECHANGED, WM_CHAR,
    WM_CONTEXTMENU, WM_DESTROY, WM_ERASEBKGND, WM_HOTKEY, WM_IME_COMPOSITION,
    WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_SETCURSOR, WM_SETFOCUS, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSEXW, WS_EX_APPWINDOW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

#[link(name = "winmm")]
unsafe extern "system" {
    fn timeBeginPeriod(uperiod: u32) -> u32;
    fn timeEndPeriod(uperiod: u32) -> u32;
}

pub(crate) const OVERLAY_CLASS: &str = "WanxShotOverlay";
pub(crate) const CTRL_CLASS: &str = "WanxShotEngine";
pub(crate) const RECBAR_CLASS: &str = "WanxShotRecBar";
pub(crate) const RECBORDER_CLASS: &str = "WanxShotRecBorder";
pub(crate) const PIN_CLASS: &str = "WanxShotPin";
pub(crate) const PINMENU_CLASS: &str = "WanxShotPinMenu";

/// 备份根目录：`<运行目录>/data/screenshot`。
const BACKUP_FEATURE_DIR: &str = "screenshot";
/// 备份分类（英文名）：截图。
const BACKUP_CAPTURE_DIR: &str = "capture";
/// 备份分类（英文名）：钉图（贴图）图片。
const BACKUP_PIN_DIR: &str = "pin";
/// 备份分类（英文名）：GIF 录制。
const BACKUP_GIF_DIR: &str = "gif";
/// 备份分类（英文名）：视频录制。
const BACKUP_VIDEO_DIR: &str = "video";

const PIN_TOOLBAR_H: i32 = 50;
const PIN_TOOLBAR_BAR_W: i32 = 13 * 34 + 12 * 2 + 16;
const PIN_MENU_W: i32 = 208;
const PIN_MENU_ITEM_H: i32 = 34;
const PIN_MENU_PAD: i32 = 6;
const PIN_MENU_SEP_H: i32 = 9;

const WM_APP_CANCEL_REC: u32 = WM_APP + 0x320;

const T_LONG_POLL: usize = 1;
/// 长截图滚动检测间隔（毫秒）：约 100Hz，配合低层滚轮钩子逐格转发，避免漏帧。
const T_LONG_POLL_MS: u32 = 10;
const T_GIF: usize = 3;
const T_RECUI: usize = 4;
const T_FLASH: usize = 5;

const HOTKEY_STOP: i32 = 0x5191;
const VK_F9: u32 = 0x78;

const RECBAR_W: i32 = 300;
const RECBAR_H: i32 = 46;
/// 录制区域边框窗口的透明色键（洋红，COLORREF 0x00FF00FF）。
const KEY_COLOR: u32 = 0x00FF_00FF;

// ───────────────────────────── 工具栏动作 ─────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TbAction {
    Tool(Tool),
    LongShot,
    Pin,
    Gif,
    Video,
    Qr,
    Download,
    Close,
    Confirm,
}

/// 工具栏按钮顺序、图标与提示文本（17 个，全部图标）。
pub(crate) const TOOLBAR_ACTIONS: &[(TbAction, Icon, &str)] = &[
    (TbAction::Tool(Tool::Rect), Icon::Rect, "绘制矩形"),
    (TbAction::Tool(Tool::Ellipse), Icon::Ellipse, "绘制圆形"),
    (TbAction::Tool(Tool::Line), Icon::Line, "绘制直线"),
    (
        TbAction::Tool(Tool::Highlighter),
        Icon::Highlighter,
        "绘制荧光笔",
    ),
    (TbAction::Tool(Tool::Mosaic), Icon::Mosaic, "马赛克笔"),
    (TbAction::Tool(Tool::Arrow), Icon::Arrow, "绘制箭头"),
    (TbAction::Tool(Tool::Text), Icon::Text, "绘制文字"),
    (TbAction::Tool(Tool::Number), Icon::Number, "绘制序号"),
    (TbAction::Tool(Tool::Eraser), Icon::Eraser, "橡皮擦"),
    (TbAction::LongShot, Icon::LongShot, "长截图"),
    (TbAction::Pin, Icon::Pin, "钉图"),
    (TbAction::Gif, Icon::Gif, "录制 GIF"),
    (TbAction::Video, Icon::Video, "录制视频"),
    (TbAction::Qr, Icon::Qr, "识别二维码"),
    (TbAction::Download, Icon::Download, "下载"),
    (TbAction::Close, Icon::Close, "关闭"),
    (TbAction::Confirm, Icon::Confirm, "确定"),
];

#[derive(Clone, Copy, Default)]
pub(crate) struct ToolbarLayout {
    pub bar: Rect,
    pub items: [Rect; 17],
    pub valid: bool,
}

// ───────────────────────────── 弹窗 ─────────────────────────────

#[derive(Clone, Debug)]
pub(crate) struct GifDialog {
    pub fps: u32,
    pub quality: Quality,
}

#[derive(Clone, Debug)]
pub(crate) struct VideoDialog {
    pub fps: u32,
    pub quality: Quality,
    pub sys_audio: bool,
    pub mic: bool,
    pub show_toolbar: bool,
}

#[derive(Clone, Debug)]
pub(crate) enum Dialog {
    Gif(GifDialog),
    Video(VideoDialog),
    Qr { text: Option<String>, copied: bool },
    Message { title: String, text: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DlgHit {
    GifFps(u32),
    GifQuality(Quality),
    VidFps(u32),
    VidQuality(Quality),
    VidSys,
    VidMic,
    VidToolbar,
    Start,
    Cancel,
    CopyText,
    Ok,
}

impl Dialog {
    fn button_hit(&self, hit: DlgHit) -> Option<Dialog> {
        match self {
            Dialog::Gif(d) => {
                let mut d = d.clone();
                match hit {
                    DlgHit::GifFps(v) => d.fps = v,
                    DlgHit::GifQuality(q) => d.quality = q,
                    _ => {}
                }
                Some(Dialog::Gif(d))
            }
            Dialog::Video(d) => {
                let mut d = d.clone();
                match hit {
                    DlgHit::VidFps(v) => d.fps = v,
                    DlgHit::VidQuality(q) => d.quality = q,
                    DlgHit::VidSys => d.sys_audio = !d.sys_audio,
                    DlgHit::VidMic => d.mic = !d.mic,
                    DlgHit::VidToolbar => d.show_toolbar = !d.show_toolbar,
                    _ => {}
                }
                Some(Dialog::Video(d))
            }
            _ => None,
        }
    }
}

// ───────────────────────────── 会话状态 ─────────────────────────────

#[derive(Clone, Debug)]
pub(crate) struct LongState {
    /// 屏幕坐标下的抓取区域 (x, y, w, h)。
    pub region: (i32, i32, i32, i32),
    /// 最近一次抓取的整帧（长截图模式叠层内显示实时滚动画面）。
    pub last_frame: ImageBuf,
    /// 已拼接的长图。
    pub stitched: ImageBuf,
    /// 是否已用实时画面建立基准帧（进入长截图后的第一帧）。
    pub baselined: bool,
}

#[derive(Clone, Debug)]
pub(crate) enum ObjDrag {
    Creating {
        index: usize,
    },
    Freehand {
        index: usize,
    },
    Move {
        index: usize,
        last: (i32, i32),
    },
    Resize {
        index: usize,
        handle: usize,
        old_bounds: Rect,
        orig: Anno,
    },
    Erase,
}

/// 拖拽选区边框八方向手柄调整截图区域大小的状态。
#[derive(Clone, Copy, Debug)]
pub(crate) struct FrameResize {
    /// 手柄编号：0 左上、1 上、2 右上、3 右、4 右下、5 下、6 左下、7 左。
    pub handle: usize,
    /// 开始拖拽时的选区矩形（覆盖层局部坐标）。
    pub orig: Rect,
    /// 当前跟随鼠标的选区矩形。
    pub rect: Rect,
}

/// 整体拖动截图区域平移位置的状态。
#[derive(Clone, Copy, Debug)]
pub(crate) struct FrameMove {
    /// 按下时的选区矩形（覆盖层局部坐标）。
    pub orig: Rect,
    /// 按下时的光标位置。
    pub start: (i32, i32),
    /// 当前跟随鼠标的选区矩形。
    pub rect: Rect,
}

#[derive(Default)]
pub(crate) struct Edit {
    /// 选区左上角（覆盖层局部坐标）。
    pub origin: (i32, i32),
    /// 当前图像（选区截图或长截图合成结果）。
    pub base: ImageBuf,
    pub objects: Vec<Anno>,
    pub comp: Option<Dib>,
    pub comp_dirty: bool,
    pub tool: Tool,
    pub selected: Option<usize>,
    pub drag: Option<ObjDrag>,
    pub text_edit: Option<usize>,
    pub next_number: u32,
    pub long: Option<LongState>,
    /// 正在拖拽选区手柄调整大小。
    pub frame_resize: Option<FrameResize>,
    /// 刚完成框选且尚未进行任何操作：允许直接拖动截图区域改变位置。
    pub movable: bool,
    /// 正在整体拖动截图区域调整位置。
    pub frame_move: Option<FrameMove>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NumField {
    Width,
    Opacity,
}

#[derive(Clone, Debug)]
pub(crate) struct NumEdit {
    pub field: NumField,
    pub text: String,
    /// 首次输入时替换原有数值。
    pub fresh: bool,
}

impl Default for Tool {
    fn default() -> Self {
        Tool::Pointer
    }
}

pub(crate) enum Mode {
    Hover,
    Dragging { start: (i32, i32) },
    Editing(Edit),
}

pub(crate) struct Session {
    pub screen: Rect,
    pub shot: ImageBuf,
    pub shot_dib: Dib,
    pub dim_dib: Dib,
    pub back: Dib,
    pub accent: u32,
    pub settings: ShotSettings,
    pub mode: Mode,
    pub dialog: Option<Dialog>,
    pub cursor: (i32, i32),
    /// 自动识别的光标下窗口（局部坐标矩形 + 标题）。
    pub hovered: Option<(Rect, String)>,
    pub color_mode: ColorMode,
    pub copy_flash_until: u64,
    pub toolbar: ToolbarLayout,
    pub toolbar_hover: Option<usize>,
    pub draw_bar: paint::DrawBarLayout,
    pub draw_hover: Option<paint::DrawHit>,
    pub num_edit: Option<NumEdit>,
    pub dialog_bg: Option<Dib>,
    pub pending_action: Option<Action>,
    pub long_finish: Rect,
    pub long_cancel: Rect,
    pub picking: bool,
    pub surrogate: Option<u16>,
}

impl Session {
    fn editing(&self) -> Option<&Edit> {
        match &self.mode {
            Mode::Editing(e) => Some(e),
            _ => None,
        }
    }

    fn editing_mut(&mut self) -> Option<&mut Edit> {
        match &mut self.mode {
            Mode::Editing(e) => Some(e),
            _ => None,
        }
    }

    /// 当前编辑工具及其持久化键（仅 7 种带绘制设置栏的工具返回）。
    fn active_draw_tool(&self) -> Option<(Tool, &'static str)> {
        match &self.mode {
            Mode::Editing(e) => e.tool.key().map(|k| (e.tool, k)),
            _ => None,
        }
    }

    fn draw_style_of(&self, tool: Tool) -> DrawStyle {
        match tool.key() {
            Some(k) => self.settings.draw_style(k, self.accent),
            None => DrawStyle {
                width: tool.default_width(),
                style: LineStyle::Solid,
                opacity: 100,
                color: self.accent & 0x00ff_ffff,
            },
        }
    }

    fn store_style(&mut self, key: &'static str, style: DrawStyle) -> Option<Action> {
        self.settings.set_draw_style(key, style, self.accent);
        let style = self.settings.draw_style(key, self.accent);
        Some(Action::SetDrawStyle {
            tool_key: key,
            style,
        })
    }

    fn adjust_style_value(
        &mut self,
        _field: NumField,
        apply: impl FnOnce(&mut DrawStyle),
    ) -> Option<Action> {
        let (_, key) = self.active_draw_tool()?;
        let mut style = self.settings.draw_style(key, self.accent);
        apply(&mut style);
        self.store_style(key, style)
    }

    /// 手动输入数值（粗细 / 透明度百分比）并落盘。
    fn apply_manual_value(&mut self, field: NumField, value: f32) -> Option<Action> {
        let (_, key) = self.active_draw_tool()?;
        let mut style = self.settings.draw_style(key, self.accent);
        match field {
            NumField::Width => style.width = value.clamp(1.0, 60.0),
            NumField::Opacity => style.opacity = value.clamp(0.0, 100.0) as u32,
        }
        self.store_style(key, style)
    }

    fn handle_draw_hit(&mut self, hit: paint::DrawHit) -> Option<Action> {
        use paint::DrawHit as H;
        match hit {
            H::WidthDec => self.adjust_style_value(NumField::Width, |s| {
                s.width = (s.width - 1.0).clamp(1.0, 60.0)
            }),
            H::WidthInc => self.adjust_style_value(NumField::Width, |s| {
                s.width = (s.width + 1.0).clamp(1.0, 60.0)
            }),
            H::OpacityDec => self.adjust_style_value(NumField::Opacity, |s| {
                s.opacity = s.opacity.saturating_sub(5)
            }),
            H::OpacityInc => {
                self.adjust_style_value(NumField::Opacity, |s| s.opacity = (s.opacity + 5).min(100))
            }
            H::WidthInput => {
                let (_, key) = self.active_draw_tool()?;
                let st = self.settings.draw_style(key, self.accent);
                self.num_edit = Some(NumEdit {
                    field: NumField::Width,
                    text: format!("{}", st.width.round().max(1.0) as i32),
                    fresh: true,
                });
                None
            }
            H::OpacityInput => {
                let (_, key) = self.active_draw_tool()?;
                let st = self.settings.draw_style(key, self.accent);
                self.num_edit = Some(NumEdit {
                    field: NumField::Opacity,
                    text: format!("{}", st.opacity.min(100)),
                    fresh: true,
                });
                None
            }
            H::Style(style) => self.adjust_style_value(NumField::Width, |s| s.style = style),
            H::Color(c) => self.adjust_style_value(NumField::Width, |s| s.color = c),
            H::Custom => self
                .active_draw_tool()
                .map(|(_, key)| Action::PickCustomColor { tool_key: key }),
        }
    }

    fn cursor_color(&self) -> u32 {
        let (x, y) = self.cursor;
        let p = self.shot.get(x, y);
        p & 0x00ff_ffff
    }

    /// 提交当前文字编辑：`commit=false` 或空白文本时删除对象。
    fn commit_text_edit(&mut self, commit: bool) {
        let Some(edit) = self.editing_mut() else {
            return;
        };
        let Some(index) = edit.text_edit.take() else {
            return;
        };
        if index >= edit.objects.len() {
            return;
        }
        let keep = commit
            && match &edit.objects[index].kind {
                AnnoKind::Text { text, .. } => !text.trim().is_empty(),
                _ => true,
            };
        if keep {
            // 新建文字不显示包围框；仅双击进入编辑时保留点选状态
        } else {
            edit.objects.remove(index);
            if edit.selected == Some(index) {
                edit.selected = None;
            }
        }
        edit.comp_dirty = true;
    }

    fn frame_handle_at(&self, x: i32, y: i32) -> Option<usize> {
        frame_handle_hit(self, x, y)
    }

    /// 工具栏布局（工具栏与选区相关；绘制时也会刷新）。
    fn toolbar_at(&self, x: i32, y: i32) -> Option<(usize, TbAction)> {
        if !self.toolbar.valid {
            return None;
        }
        for (i, r) in self.toolbar.items.iter().enumerate() {
            if r.contains(x, y) {
                return Some((i, TOOLBAR_ACTIONS[i].0));
            }
        }
        None
    }

    fn on_mouse_move(&mut self, x: i32, y: i32) -> bool {
        let x = x.clamp(0, self.screen.w - 1);
        let y = y.clamp(0, self.screen.h - 1);
        self.cursor = (x, y);
        if self.picking {
            return false;
        }
        if self.dialog.is_some() {
            // 弹窗打开时仅更新光标以刷新悬停态（背景已缓存，重绘开销很低）。
            return true;
        }
        let draw_hit_now = paint::draw_hit(&self.draw_bar, x, y);
        let draw_hover_changed = draw_hit_now != self.draw_hover;
        self.draw_hover = draw_hit_now;
        let tb_hover = self.toolbar_at(x, y).map(|(i, _)| i);
        let tb_hover_changed = tb_hover != self.toolbar_hover;
        self.toolbar_hover = tb_hover;
        let mut need_repaint = draw_hover_changed || tb_hover_changed;
        let sw = self.screen.w;
        let sh = self.screen.h;
        match &mut self.mode {
            Mode::Hover => {
                self.hovered = window_at(self.screen.x + x, self.screen.y + y, self.screen);
                need_repaint = true;
            }
            Mode::Dragging { .. } => {
                need_repaint = true;
            }
            Mode::Editing(edit) => {
                if let Some(fr) = edit.frame_resize.as_mut() {
                    let r = resize_rect(fr.orig, fr.handle, x, y, sw, sh);
                    let changed = r != fr.rect;
                    fr.rect = r;
                    return need_repaint || changed;
                }
                if let Some(fm) = edit.frame_move.as_mut() {
                    let r = move_rect(fm.orig, x - fm.start.0, y - fm.start.1, sw, sh);
                    let changed = r != fm.rect;
                    fm.rect = r;
                    return need_repaint || changed;
                }
                if edit.long.is_some() {
                    return need_repaint;
                }
                if edit.text_edit.is_some() {
                    return need_repaint;
                }
                if let Some(drag) = edit.drag.clone() {
                    let (ix, iy) = (x - edit.origin.0, y - edit.origin.1);
                    match drag {
                        ObjDrag::Creating { index } => {
                            if let Some(obj) = edit.objects.get_mut(index) {
                                match &mut obj.kind {
                                    AnnoKind::Rect { p1, .. }
                                    | AnnoKind::Ellipse { p1, .. }
                                    | AnnoKind::Line { p1, .. }
                                    | AnnoKind::Arrow { p1, .. } => {
                                        *p1 = (ix, iy);
                                    }
                                    _ => {}
                                }
                            }
                            edit.comp_dirty = true;
                            need_repaint = true;
                        }
                        ObjDrag::Freehand { index } => {
                            if let Some(obj) = edit.objects.get_mut(index) {
                                let pts = match &mut obj.kind {
                                    AnnoKind::Highlighter { pts } => Some(pts),
                                    AnnoKind::Mosaic { pts } => Some(pts),
                                    _ => None,
                                };
                                if let Some(pts) = pts {
                                    let far = pts
                                        .last()
                                        .map(|&(px, py)| (px - ix).abs().max((py - iy).abs()) >= 2)
                                        .unwrap_or(true);
                                    if far {
                                        pts.push((ix, iy));
                                    }
                                }
                            }
                            edit.comp_dirty = true;
                            need_repaint = true;
                        }
                        ObjDrag::Move { index, last } => {
                            let dx = ix - last.0;
                            let dy = iy - last.1;
                            if dx != 0 || dy != 0 {
                                if let Some(obj) = edit.objects.get_mut(index) {
                                    obj.translate(dx, dy);
                                }
                                if let Some(d) = &mut edit.drag {
                                    *d = ObjDrag::Move {
                                        index,
                                        last: (ix, iy),
                                    };
                                }
                                edit.comp_dirty = true;
                                need_repaint = true;
                            }
                        }
                        ObjDrag::Resize {
                            index,
                            handle,
                            old_bounds,
                            orig,
                        } => {
                            let mut l = old_bounds.x;
                            let mut t = old_bounds.y;
                            let mut r = old_bounds.right();
                            let mut b = old_bounds.bottom();
                            let px = ix + edit.origin.0;
                            let py = iy + edit.origin.1;
                            match handle {
                                0 => {
                                    l = px;
                                    t = py;
                                }
                                1 => t = py,
                                2 => {
                                    r = px;
                                    t = py;
                                }
                                3 => r = px,
                                4 => {
                                    r = px;
                                    b = py;
                                }
                                5 => b = py,
                                6 => {
                                    l = px;
                                    b = py;
                                }
                                7 => l = px,
                                _ => {}
                            }
                            if (r - l).abs() < 4 {
                                if handle == 0 || handle == 6 || handle == 7 {
                                    r = l + 4 * if (r - l) < 0 { -1 } else { 1 };
                                } else {
                                    l = r - 4 * if (r - l) < 0 { -1 } else { 1 };
                                }
                            }
                            if (b - t).abs() < 4 {
                                if handle == 0 || handle == 1 || handle == 2 {
                                    b = t + 4 * if (b - t) < 0 { -1 } else { 1 };
                                } else {
                                    t = b - 4 * if (b - t) < 0 { -1 } else { 1 };
                                }
                            }
                            let new_bounds =
                                Rect::from_ltrb(l.min(r), t.min(b), l.max(r), t.max(b));
                            let mut next = orig.clone();
                            next.remap(old_bounds, new_bounds);
                            if let Some(obj) = edit.objects.get_mut(index) {
                                *obj = next;
                            }
                            edit.comp_dirty = true;
                            need_repaint = true;
                        }
                        ObjDrag::Erase => {
                            let (ix, iy) = (x - edit.origin.0, y - edit.origin.1);
                            if erase_at(edit, ix, iy) {
                                edit.comp_dirty = true;
                                need_repaint = true;
                            }
                        }
                    }
                } else if edit.tool == Tool::Eraser {
                    // 悬停时无需额外处理
                }
            }
        }
        need_repaint
    }

    /// 选区阶段（悬停 / 拖动框选）用键盘微调光标位置，每次 1px。
    fn nudge_cursor(&mut self, dx: i32, dy: i32) {
        let (cx, cy) = self.cursor;
        let nx = (cx + dx).clamp(0, (self.screen.w - 1).max(0));
        let ny = (cy + dy).clamp(0, (self.screen.h - 1).max(0));
        if (nx, ny) == (cx, cy) {
            return;
        }
        self.on_mouse_move(nx, ny);
        // 同步系统光标，避免视觉与选中点不一致；捕获状态下也会触发 WM_MOUSEMOVE。
        unsafe {
            SetCursorPos(self.screen.x + nx, self.screen.y + ny);
        }
    }

    fn on_lbutton_down(&mut self, x: i32, y: i32) -> Option<Action> {
        if self.picking {
            return None;
        }
        let x = x.clamp(0, self.screen.w - 1);
        let y = y.clamp(0, self.screen.h - 1);
        self.cursor = (x, y);
        // 弹窗优先
        if let Some(dialog) = &self.dialog {
            let hit = paint::dialog_hit(self.screen.w, self.screen.h, dialog, x, y);
            if let Some(hit) = hit {
                return self.apply_dialog_hit(hit);
            }
            return None;
        }
        // 长截图模式：不提供绘制工具，仅完成 / 取消按钮；点击完成直接弹出保存
        if matches!(&self.mode, Mode::Editing(e) if e.long.is_some()) {
            let finish = self.long_finish.contains(x, y);
            let cancel = self.long_cancel.contains(x, y);
            if finish {
                return Some(Action::Download);
            }
            if cancel {
                if let Mode::Editing(edit) = &mut self.mode {
                    edit.long = None;
                    edit.comp_dirty = true;
                }
            }
            return None;
        }
        // 工具栏 / 绘制设置栏（在进入编辑分支的可变借用前处理，避免借用冲突）
        if matches!(&self.mode, Mode::Editing(e) if e.long.is_none()) {
            let draw_hit = paint::draw_hit(&self.draw_bar, x, y);
            let tb_hit = self.toolbar_at(x, y);
            if draw_hit.is_some() || tb_hit.is_some() {
                self.commit_text_edit(true);
                if let Some(hit) = draw_hit {
                    return self.handle_draw_hit(hit);
                }
                if let Some((_, action)) = tb_hit {
                    return self.toolbar_action(action);
                }
            }
        }
        // 选区八方向手柄：始终可拖拽调整截图区域大小（文字输入中先提交文字）
        if let Some(handle) = self.frame_handle_at(x, y) {
            self.commit_text_edit(true);
            self.num_edit = None;
            if let Mode::Editing(edit) = &mut self.mode {
                let orig = Rect::new(edit.origin.0, edit.origin.1, edit.base.w, edit.base.h);
                edit.frame_resize = Some(FrameResize {
                    handle,
                    orig,
                    rect: orig,
                });
                edit.selected = None;
                edit.drag = None;
                edit.movable = false;
                edit.frame_move = None;
            }
            return None;
        }
        // 文字输入中点击文本框以外区域：完成本次文字输入；本次点击仅用于结束，不再创建新对象
        if let Mode::Editing(edit) = &self.mode {
            if let Some(index) = edit.text_edit {
                let inside_text = edit.objects.get(index).is_some_and(|o| {
                    let b = o.bounds();
                    Rect::new(edit.origin.0 + b.x, edit.origin.1 + b.y, b.w, b.h).contains(x, y)
                });
                if !inside_text {
                    self.commit_text_edit(true);
                }
                return None;
            }
        }
        if self.num_edit.is_some() {
            self.num_edit = None;
        }
        if matches!(self.mode, Mode::Hover) {
            self.hovered = window_at(self.screen.x + x, self.screen.y + y, self.screen);
            self.mode = Mode::Dragging { start: (x, y) };
            return None;
        }
        let is_long = matches!(&self.mode, Mode::Editing(e) if e.long.is_some());
        if is_long {
            return None;
        }
        // 刚完成框选且尚未进行任何操作：按住截图区域内部可直接整体拖动改变位置
        if let Mode::Editing(edit) = &mut self.mode {
            if edit.movable && edit.tool == Tool::Pointer && edit.drag.is_none() {
                let (ix, iy) = (x - edit.origin.0, y - edit.origin.1);
                let inside = ix >= 0 && iy >= 0 && ix < edit.base.w && iy < edit.base.h;
                if inside {
                    let rect = Rect::new(edit.origin.0, edit.origin.1, edit.base.w, edit.base.h);
                    edit.frame_move = Some(FrameMove {
                        orig: rect,
                        start: (x, y),
                        rect,
                    });
                    edit.selected = None;
                    return None;
                }
            }
        }
        let draw_tool = match &self.mode {
            Mode::Editing(e) => e.tool,
            _ => return None,
        };
        let draw_style = self.draw_style_of(draw_tool);
        let edit = match &mut self.mode {
            Mode::Editing(e) => e,
            _ => return None,
        };
        let (ix, iy) = (x - edit.origin.0, y - edit.origin.1);
        let inside = ix >= 0 && iy >= 0 && ix < edit.base.w && iy < edit.base.h;
        if edit.tool == Tool::Eraser {
            edit.movable = false;
            if inside && erase_at(edit, ix, iy) {
                edit.comp_dirty = true;
            }
            edit.drag = Some(ObjDrag::Erase);
            return None;
        }
        if edit.tool == Tool::Pointer {
            if !inside {
                edit.selected = None;
                edit.comp_dirty = false;
                return None;
            }
            // 手柄命中（先于对象本体）
            if let Some((index, bounds)) = edit
                .selected
                .and_then(|i| edit.objects.get(i).map(|o| (i, o.bounds())))
            {
                if edit.objects[index].supports_resize() {
                    let hx = bounds.x + edit.origin.0;
                    let hy = bounds.y + edit.origin.1;
                    let pts = [
                        (hx, hy),
                        (hx + bounds.w / 2, hy),
                        (hx + bounds.w, hy),
                        (hx + bounds.w, hy + bounds.h / 2),
                        (hx + bounds.w, hy + bounds.h),
                        (hx + bounds.w / 2, hy + bounds.h),
                        (hx, hy + bounds.h),
                        (hx, hy + bounds.h / 2),
                    ];
                    for (k, (px, py)) in pts.iter().enumerate() {
                        if (x - px).abs() <= 7 && (y - py).abs() <= 7 {
                            let orig = edit.objects[index].clone();
                            edit.drag = Some(ObjDrag::Resize {
                                index,
                                handle: k,
                                old_bounds: bounds,
                                orig,
                            });
                            return None;
                        }
                    }
                }
            }
            // 命中对象（最上层优先）
            if let Some(index) = hit_object(edit, x, y, 4) {
                edit.selected = Some(index);
                edit.drag = Some(ObjDrag::Move {
                    index,
                    last: (ix, iy),
                });
                return None;
            }
            edit.selected = None;
            return None;
        }
        if !inside {
            return None;
        }
        edit.movable = false;
        // 绘制工具：创建对象（保留当前工具，绘制后不自动退出）
        let (_index, drag) = match edit.tool {
            Tool::Rect | Tool::Ellipse | Tool::Line | Tool::Arrow => {
                let kind = match edit.tool {
                    Tool::Rect => AnnoKind::Rect {
                        p0: (ix, iy),
                        p1: (ix, iy),
                    },
                    Tool::Ellipse => AnnoKind::Ellipse {
                        p0: (ix, iy),
                        p1: (ix, iy),
                    },
                    Tool::Line => AnnoKind::Line {
                        p0: (ix, iy),
                        p1: (ix, iy),
                    },
                    _ => AnnoKind::Arrow {
                        p0: (ix, iy),
                        p1: (ix, iy),
                    },
                };
                edit.objects
                    .push(Anno::with_style(kind, &draw_style, self.accent));
                let idx = edit.objects.len() - 1;
                (idx, ObjDrag::Creating { index: idx })
            }
            Tool::Highlighter | Tool::Mosaic => {
                let pts = vec![(ix, iy)];
                let kind = if edit.tool == Tool::Highlighter {
                    AnnoKind::Highlighter { pts }
                } else {
                    AnnoKind::Mosaic { pts }
                };
                edit.objects
                    .push(Anno::with_style(kind, &draw_style, self.accent));
                let idx = edit.objects.len() - 1;
                (idx, ObjDrag::Freehand { index: idx })
            }
            Tool::Text => {
                let kind = AnnoKind::Text {
                    pos: (ix, iy),
                    text: String::new(),
                    size: text_size_for_width(draw_style.width),
                };
                edit.objects
                    .push(Anno::with_style(kind, &draw_style, self.accent));
                let idx = edit.objects.len() - 1;
                edit.text_edit = Some(idx);
                edit.selected = None;
                edit.comp_dirty = true;
                return None;
            }
            Tool::Number => {
                let n = edit.next_number.max(1);
                edit.next_number = n + 1;
                let kind = AnnoKind::Number { pos: (ix, iy), n };
                edit.objects
                    .push(Anno::with_style(kind, &draw_style, self.accent));
                edit.selected = None;
                edit.comp_dirty = true;
                return None;
            }
            _ => return None,
        };
        edit.selected = None;
        edit.drag = Some(drag);
        edit.comp_dirty = true;
        None
    }

    fn on_lbutton_up(&mut self, _x: i32, _y: i32) -> Option<Action> {
        if self.picking {
            return None;
        }
        match &mut self.mode {
            Mode::Hover => None,
            Mode::Dragging { start } => {
                let (x, y) = self.cursor;
                let drag_rect = Rect::from_points(start.0, start.1, x, y);
                // 单击（未拖动）直接抓取悬停高亮的窗口；拖动则使用框选矩形。
                let rect = if drag_rect.w >= 4 && drag_rect.h >= 4 {
                    Some(drag_rect)
                } else {
                    self.hovered.as_ref().map(|(r, _)| *r)
                };
                if let Some(rect) = rect {
                    let rect = rect.intersect(&Rect::new(0, 0, self.shot.w, self.shot.h));
                    if rect.w >= 4 && rect.h >= 4 {
                        // 从全屏截图裁剪选区，进入编辑
                        let base = self.shot.crop(rect.x, rect.y, rect.w, rect.h);
                        self.mode = Mode::Editing(Edit {
                            origin: (rect.x, rect.y),
                            base,
                            comp: None,
                            comp_dirty: true,
                            next_number: 1,
                            movable: true,
                            ..Default::default()
                        });
                        self.hovered = None;
                        self.toolbar_hover = None;
                        self.toolbar.valid = false;
                        self.draw_bar.valid = false;
                        self.draw_hover = None;
                        self.dialog_bg = None;
                        unsafe {
                            ReleaseCapture();
                        }
                        return None;
                    }
                }
                self.mode = Mode::Hover;
                unsafe {
                    ReleaseCapture();
                }
                None
            }
            Mode::Editing(edit) => {
                if let Some(fm) = edit.frame_move.take() {
                    let old = Rect::new(edit.origin.0, edit.origin.1, edit.base.w, edit.base.h);
                    let new = fm.rect;
                    if new != old && new.w >= 4 && new.h >= 4 {
                        let dx = old.x - new.x;
                        let dy = old.y - new.y;
                        if dx != 0 || dy != 0 {
                            for obj in &mut edit.objects {
                                obj.translate(dx, dy);
                            }
                        }
                        edit.origin = (new.x, new.y);
                        edit.base = self.shot.crop(new.x, new.y, new.w, new.h);
                        edit.comp = None;
                        edit.comp_dirty = true;
                    }
                    unsafe {
                        ReleaseCapture();
                    }
                    return None;
                }
                if let Some(fr) = edit.frame_resize.take() {
                    let old = Rect::new(edit.origin.0, edit.origin.1, edit.base.w, edit.base.h);
                    let new = fr.rect;
                    if new != old && new.w >= 4 && new.h >= 4 {
                        let dx = old.x - new.x;
                        let dy = old.y - new.y;
                        if dx != 0 || dy != 0 {
                            for obj in &mut edit.objects {
                                obj.translate(dx, dy);
                            }
                        }
                        edit.origin = (new.x, new.y);
                        edit.base = self.shot.crop(new.x, new.y, new.w, new.h);
                        edit.comp = None;
                        edit.comp_dirty = true;
                    }
                    unsafe {
                        ReleaseCapture();
                    }
                    return None;
                }
                if let Some(drag) = edit.drag.take() {
                    match drag {
                        ObjDrag::Creating { index } => {
                            let mut remove = false;
                            if let Some(obj) = edit.objects.get(index) {
                                match &obj.kind {
                                    AnnoKind::Rect { p0, p1 } | AnnoKind::Ellipse { p0, p1 } => {
                                        remove = (p1.0 - p0.0).abs() < 3
                                            && (p1.1 - p0.1).abs() < 3
                                            && (p1.0 - p0.0).abs() < 3;
                                    }
                                    AnnoKind::Line { p0, p1 } | AnnoKind::Arrow { p0, p1 } => {
                                        remove = (p1.0 - p0.0).abs() < 3 && (p1.1 - p0.1).abs() < 3;
                                    }
                                    _ => {}
                                }
                            }
                            // 矩形/圆形判定需要同时看宽高；单独修正
                            if let Some(obj) = edit.objects.get(index) {
                                match &obj.kind {
                                    AnnoKind::Rect { p0, p1 } | AnnoKind::Ellipse { p0, p1 } => {
                                        remove = (p1.0 - p0.0).abs() < 3 || (p1.1 - p0.1).abs() < 3;
                                    }
                                    _ => {}
                                }
                            }
                            if remove {
                                edit.objects.remove(index);
                            }
                            edit.selected = None;
                            edit.comp_dirty = true;
                        }
                        ObjDrag::Freehand { index } => {
                            let _ = index;
                            edit.selected = None;
                            edit.comp_dirty = true;
                        }
                        ObjDrag::Move { .. } | ObjDrag::Resize { .. } => {
                            edit.comp_dirty = true;
                        }
                        ObjDrag::Erase => {
                            edit.comp_dirty = true;
                        }
                    }
                }
                unsafe {
                    ReleaseCapture();
                }
                None
            }
        }
    }

    fn on_dblclick(&mut self, x: i32, y: i32) -> Option<Action> {
        let x = x.clamp(0, self.screen.w - 1);
        let y = y.clamp(0, self.screen.h - 1);
        if self.dialog.is_some() {
            return None;
        }
        if let Mode::Editing(edit) = &mut self.mode {
            if edit.long.is_some() {
                return None;
            }
            // 双击文字对象进入编辑
            let hit = hit_object(edit, x, y, 4);
            if let Some(index) = hit {
                if matches!(edit.objects[index].kind, AnnoKind::Text { .. }) {
                    if let Some(ts) = &mut edit.text_edit {
                        if *ts != index {
                            self.commit_text_edit(true);
                        }
                    }
                    if let Mode::Editing(edit) = &mut self.mode {
                        edit.selected = Some(index);
                        edit.text_edit = Some(index);
                        edit.tool = Tool::Pointer;
                        edit.drag = None;
                    }
                }
            }
        }
        None
    }

    fn on_wheel(&mut self, delta: i32) -> Option<Action> {
        if self.dialog.is_some() {
            return None;
        }
        let long_region = match &self.mode {
            Mode::Editing(edit) => edit.long.as_ref().map(|l| l.region),
            _ => None,
        };
        if long_region.is_some() {
            // 长截图模式：滚轮统一排队逐格转发，便于逐帧截取拼接（避免快速滚动跳帧）。
            if delta > 0 {
                return None;
            }
            enqueue_long_wheel(((-delta) / 120).clamp(1, 8));
            return None;
        }
        // 绘制设置栏上的滚轮调节：粗细 ±1、透明度 ±5。
        if matches!(&self.mode, Mode::Editing(e) if e.text_edit.is_none()) {
            if let Some(hit) = paint::draw_hit(&self.draw_bar, self.cursor.0, self.cursor.1) {
                use paint::DrawHit as H;
                let notches = ((delta.abs() / 120).max(1)).min(6);
                let sign = if delta > 0 { 1 } else { -1 };
                match hit {
                    H::WidthDec | H::WidthInc | H::WidthInput => {
                        let d = (sign * notches) as f32;
                        return self.adjust_style_value(NumField::Width, |s| {
                            s.width = (s.width + d).clamp(1.0, 60.0)
                        });
                    }
                    H::OpacityDec | H::OpacityInc | H::OpacityInput => {
                        let d = sign * notches * 5;
                        return self.adjust_style_value(NumField::Opacity, |s| {
                            s.opacity = (s.opacity as i32 + d).clamp(0, 100) as u32
                        });
                    }
                    _ => {}
                }
            }
        }
        None
    }

    fn on_key_down(&mut self, vk: u32, lparam: isize) -> Option<Action> {
        if self.picking {
            return None;
        }
        let repeat = (lparam & (1 << 30)) != 0;
        if self.num_edit.is_some() {
            match vk {
                0x0D | 0x1B => {
                    self.pending_action = self.commit_num_edit(vk == 0x0D);
                    return None;
                }
                _ => return None,
            }
        }
        // Shift：仅在选区阶段切换颜色模式
        if vk == 0x10 || vk == 0xA0 || vk == 0xA1 {
            if !repeat
                && matches!(self.mode, Mode::Hover | Mode::Dragging { .. })
                && self.dialog.is_none()
            {
                return Some(Action::ToggleColorMode);
            }
            return None;
        }
        if self.dialog.is_some() {
            match vk {
                0x1B => {
                    self.dialog = None;
                    self.dialog_bg = None;
                    return None;
                }
                0x0D => {
                    return match self.dialog.as_ref()? {
                        Dialog::Gif(_) => Some(Action::StartGif),
                        Dialog::Video(_) => Some(Action::StartVideo),
                        Dialog::Qr { .. } => {
                            self.dialog = None;
                            self.dialog_bg = None;
                            None
                        }
                        Dialog::Message { .. } => {
                            self.dialog = None;
                            self.dialog_bg = None;
                            None
                        }
                    };
                }
                _ => return None,
            }
        }
        // 文字编辑状态：Esc 取消，其余由 WM_CHAR 处理
        if let Mode::Editing(edit) = &self.mode {
            if edit.text_edit.is_some() {
                if vk == 0x1B {
                    self.commit_text_edit(false);
                }
                return None;
            }
        }
        // 选区阶段（含拖动框选）：WASD / 方向键微调光标位置（每次 1px）
        if matches!(self.mode, Mode::Hover | Mode::Dragging { .. }) {
            let delta = match vk {
                0x57 | 0x26 => Some((0, -1)), // W / ↑
                0x53 | 0x28 => Some((0, 1)),  // S / ↓
                0x41 | 0x25 => Some((-1, 0)), // A / ←
                0x44 | 0x27 => Some((1, 0)),  // D / →
                _ => None,
            };
            if let Some((dx, dy)) = delta {
                self.nudge_cursor(dx, dy);
                return None;
            }
        }
        // 选区阶段：C 复制色值
        if vk == 0x43 && matches!(self.mode, Mode::Hover | Mode::Dragging { .. }) {
            return Some(Action::CopyColor);
        }
        match vk {
            0x1B => {
                // Esc
                if let Mode::Editing(edit) = &mut self.mode {
                    if edit.long.is_some() {
                        edit.long = None;
                        return None;
                    }
                    if edit.selected.is_some() || edit.tool != Tool::Pointer {
                        edit.selected = None;
                        edit.tool = Tool::Pointer;
                        edit.drag = None;
                        return None;
                    }
                }
                if matches!(self.mode, Mode::Dragging { .. }) {
                    self.mode = Mode::Hover;
                    return None;
                }
                Some(Action::Close)
            }
            0x0D => {
                // Enter
                if let Mode::Editing(edit) = &mut self.mode {
                    if edit.long.is_some() {
                        // 长截图 Enter：直接保存
                        return Some(Action::Download);
                    }
                    if edit.drag.is_some() {
                        return None;
                    }
                }
                if matches!(self.mode, Mode::Editing(_)) {
                    Some(Action::Confirm)
                } else {
                    None
                }
            }
            0x2E | 0x08 => {
                // Delete / Backspace：删除选中对象
                if let Some(edit) = self.editing_mut() {
                    if edit.long.is_some() {
                        return None;
                    }
                    if let Some(index) = edit.selected.take() {
                        if index < edit.objects.len() {
                            edit.objects.remove(index);
                            edit.comp_dirty = true;
                        }
                    }
                }
                None
            }
            0x25 | 0x26 | 0x27 | 0x28 => {
                // 方向键移动选中对象
                let step = if (unsafe { GetKeyState(0x10) } as u16 & 0x8000) != 0 {
                    10
                } else {
                    1
                };
                let (dx, dy) = match vk {
                    0x25 => (-step, 0),
                    0x26 => (0, -step),
                    0x27 => (step, 0),
                    _ => (0, step),
                };
                if let Some(edit) = self.editing_mut() {
                    if let Some(index) = edit.selected {
                        if let Some(obj) = edit.objects.get_mut(index) {
                            obj.translate(dx, dy);
                            edit.comp_dirty = true;
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn commit_num_edit(&mut self, apply: bool) -> Option<Action> {
        let ne = self.num_edit.take()?;
        if !apply {
            return None;
        }
        let val = ne.text.trim().parse::<f32>().unwrap_or(1.0);
        self.apply_manual_value(ne.field, val)
    }

    fn on_char(&mut self, code: u32) -> bool {
        if self.dialog.is_some() {
            return false;
        }
        if self.num_edit.is_some() {
            let mut end: Option<bool> = None;
            let mut changed = false;
            if let Some(ne) = self.num_edit.as_mut() {
                match code {
                    8 => {
                        if ne.fresh {
                            ne.text.clear();
                            ne.fresh = false;
                        } else {
                            ne.text.pop();
                        }
                        changed = true;
                    }
                    13 | 27 => {
                        end = Some(code == 13);
                    }
                    c if (48..=57).contains(&c) => {
                        let d = char::from_u32(c).unwrap_or('0');
                        if ne.fresh {
                            ne.text.clear();
                            ne.fresh = false;
                        }
                        if ne.text.len() < 3 && !(ne.text == "0" && d != '0') {
                            ne.text.push(d);
                            changed = true;
                        }
                    }
                    _ => {}
                }
            }
            if let Some(apply) = end {
                self.pending_action = self.commit_num_edit(apply);
                return true;
            }
            if changed {
                let parsed = self
                    .num_edit
                    .as_ref()
                    .map(|ne| (ne.field, ne.text.trim().parse::<f32>().unwrap_or(0.0)));
                if let Some((field, val)) = parsed {
                    if let Some(act) = self.apply_manual_value(field, val) {
                        self.pending_action = Some(act);
                    }
                }
            }
            return true;
        }
        if (0xD800..=0xDBFF).contains(&code) {
            self.surrogate = Some(code as u16);
            return false;
        }
        let high = self.surrogate.take();
        let Some(edit) = self.editing_mut() else {
            return false;
        };
        if edit.long.is_some() {
            return false;
        }
        let Some(index) = edit.text_edit else {
            return false;
        };
        let Some(obj) = edit.objects.get_mut(index) else {
            return false;
        };
        let AnnoKind::Text { text, .. } = &mut obj.kind else {
            return false;
        };
        let mut changed = true;
        match code {
            8 => {
                text.pop();
            }
            13 => {
                // 回车换行；点击其他位置或点击其他工具才完成文字绘制
                text.push('\n');
            }
            27 => {
                // Esc 取消由按键消息处理
                return false;
            }
            c if c < 32 => {
                changed = false;
            }
            c => {
                if let Some(hi) = high {
                    if let Some(ch) = char::decode_utf16([hi, c as u16])
                        .next()
                        .and_then(|r| r.ok())
                    {
                        text.push(ch);
                    }
                } else if let Some(ch) = char::from_u32(c) {
                    text.push(ch);
                }
            }
        }
        if changed {
            edit.comp_dirty = true;
        }
        changed
    }

    fn apply_dialog_hit(&mut self, hit: DlgHit) -> Option<Action> {
        let Some(dialog) = self.dialog.clone() else {
            return None;
        };
        match (&dialog, hit) {
            (Dialog::Gif(_), DlgHit::Start) | (Dialog::Video(_), DlgHit::Start) => {
                if matches!(dialog, Dialog::Gif(_)) {
                    Some(Action::StartGif)
                } else {
                    Some(Action::StartVideo)
                }
            }
            (_, DlgHit::Cancel) | (_, DlgHit::Ok) => {
                self.dialog = None;
                self.dialog_bg = None;
                None
            }
            (Dialog::Qr { text, .. }, DlgHit::CopyText) => {
                if let Some(t) = text {
                    copy_text_to_clipboard(t);
                    self.dialog = Some(Dialog::Qr {
                        text: Some(t.clone()),
                        copied: true,
                    });
                }
                None
            }
            _ => {
                if let Some(next) = dialog.button_hit(hit) {
                    self.dialog = Some(next);
                }
                None
            }
        }
    }

    fn toolbar_action(&mut self, action: TbAction) -> Option<Action> {
        match action {
            TbAction::Tool(t) => {
                if let Some(edit) = self.editing_mut() {
                    if edit.text_edit.is_some() {
                        self.commit_text_edit(true);
                    }
                    if let Some(edit) = self.editing_mut() {
                        if edit.tool == t {
                            edit.tool = Tool::Pointer;
                        } else {
                            edit.tool = t;
                        }
                        edit.selected = None;
                        edit.drag = None;
                        edit.movable = false;
                        edit.frame_move = None;
                        edit.comp_dirty = true;
                    }
                }
                None
            }
            TbAction::LongShot => {
                if let Some(session_accent) = Some(self.accent) {
                    let _ = session_accent;
                }
                let Mode::Editing(edit) = &mut self.mode else {
                    return None;
                };
                if edit.long.is_some() {
                    return None;
                }
                let sel = Rect::new(edit.origin.0, edit.origin.1, edit.base.w, edit.base.h);
                let vis = sel.intersect(&Rect::new(0, 0, self.screen.w, self.screen.h));
                if vis.w < 4 || vis.h < 4 {
                    return None;
                }
                let sx = self.screen.x + vis.x;
                let sy = self.screen.y + vis.y;
                // 初始帧取自选区纯净截图（不含选区边框/标注），避免边框像素干扰滚动位移匹配
                let frame =
                    edit.base
                        .crop(vis.x - edit.origin.0, vis.y - edit.origin.1, vis.w, vis.h);
                edit.long = Some(LongState {
                    region: (sx, sy, vis.w, vis.h),
                    last_frame: frame.clone(),
                    stitched: frame,
                    baselined: false,
                });
                edit.selected = None;
                edit.tool = Tool::Pointer;
                edit.text_edit = None;
                edit.drag = None;
                edit.frame_resize = None;
                edit.frame_move = None;
                edit.movable = false;
                None
            }
            TbAction::Pin => Some(Action::Pin),
            TbAction::Gif => {
                let fps = self.settings.gif_fps.clamp(5, 30);
                let quality = self.settings.gif_quality;
                self.dialog = Some(Dialog::Gif(GifDialog { fps, quality }));
                self.dialog_bg = None;
                None
            }
            TbAction::Video => {
                let d = VideoDialog {
                    fps: self.settings.video_fps.clamp(5, 60),
                    quality: self.settings.video_quality,
                    sys_audio: self.settings.record_system_audio,
                    mic: self.settings.record_mic,
                    show_toolbar: self.settings.show_video_toolbar,
                };
                self.dialog = Some(Dialog::Video(d));
                self.dialog_bg = None;
                None
            }
            TbAction::Qr => Some(Action::Qr),
            TbAction::Download => Some(Action::Download),
            TbAction::Close => Some(Action::Close),
            TbAction::Confirm => Some(Action::Confirm),
        }
    }
}

fn erase_at(edit: &mut Edit, ix: i32, iy: i32) -> bool {
    let ox = edit.origin.0;
    let oy = edit.origin.1;
    let mut hit = None;
    for (i, obj) in edit.objects.iter().enumerate().rev() {
        if obj.hit(ix, iy, 6) {
            let _ = (ox, oy);
            hit = Some(i);
            break;
        }
    }
    if let Some(i) = hit {
        edit.objects.remove(i);
        if let Some(sel) = edit.selected {
            if sel == i {
                edit.selected = None;
            } else if sel > i {
                edit.selected = Some(sel - 1);
            }
        }
        true
    } else {
        false
    }
}

/// 命中覆盖层坐标下的对象（最上层优先）。
fn hit_object(edit: &Edit, x: i32, y: i32, tol: i32) -> Option<usize> {
    let ix = x - edit.origin.0;
    let iy = y - edit.origin.1;
    for (i, obj) in edit.objects.iter().enumerate().rev() {
        if obj.hit(ix, iy, tol) {
            return Some(i);
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Action {
    Close,
    Confirm,
    StartGif,
    StartVideo,
    Pin,
    Download,
    Qr,
    ToggleColorMode,
    CopyColor,
    SetDrawStyle {
        tool_key: &'static str,
        style: DrawStyle,
    },
    PickCustomColor {
        tool_key: &'static str,
    },
}

// ───────────────────────────── 刷新 / 光标 ─────────────────────────────

pub(crate) fn invalidate(hwnd: HWND) {
    if !hwnd.is_null() {
        unsafe {
            InvalidateRect(hwnd, ptr::null(), 0);
        }
    }
}

fn force_foreground(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    unsafe {
        let fg = GetForegroundWindow();
        let cur = GetCurrentThreadId();
        let fg_tid = if fg.is_null() {
            0
        } else {
            GetWindowThreadProcessId(fg, ptr::null_mut())
        };
        let attached = fg_tid != 0 && fg_tid != cur && AttachThreadInput(cur, fg_tid, 1) != 0;
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
        if attached {
            AttachThreadInput(cur, fg_tid, 0);
        }
    }
}

/// 选区八方向手柄命中检测（覆盖层局部坐标）。
fn frame_handle_hit(session: &Session, x: i32, y: i32) -> Option<usize> {
    let Mode::Editing(edit) = &session.mode else {
        return None;
    };
    if edit.long.is_some() || edit.frame_resize.is_some() {
        return None;
    }
    let bounds = Rect::new(0, 0, edit.base.w, edit.base.h);
    let pts = paint::handle_points(edit.origin.0, edit.origin.1, bounds);
    for (k, (px, py)) in pts.iter().enumerate() {
        if (x - px).abs() <= 7 && (y - py).abs() <= 7 {
            return Some(k);
        }
    }
    None
}

/// 录制边框几何（屏幕坐标）：窗口包围盒与上、下、左、右四条边。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RecBorderGeom {
    pub view: Rect,
    pub bars: [Rect; 4],
}

/// 计算录制边框几何：某条边在屏幕内还有空间时画在录制区域外侧；贴屏幕边
/// （含全屏录制）时改为画在屏幕内侧同一位置，保证四条边都完整可见。
/// 边框窗口通过 WDA_EXCLUDEFROMCAPTURE 排除在录制画面与截屏之外。
pub(crate) fn rec_border_view(region: Rect, bw: i32, bounds: Rect) -> Option<RecBorderGeom> {
    if region.w <= 0 || region.h <= 0 || bounds.w <= 0 || bounds.h <= 0 {
        return None;
    }
    let region = region.intersect(&bounds);
    if region.w <= 0 || region.h <= 0 {
        return None;
    }
    // 边框厚度不超过录制区域短边的一半，避免贴边内缩时左右/上下边重叠。
    let bw = bw
        .max(1)
        .min((region.w / 2).max(1))
        .min((region.h / 2).max(1));
    let left_out = region.x - bw >= bounds.x;
    let right_out = region.right() + bw <= bounds.right();
    let top_out = region.y - bw >= bounds.y;
    let bottom_out = region.bottom() + bw <= bounds.bottom();
    let lx = if left_out { region.x - bw } else { region.x };
    let rx = if right_out {
        region.right()
    } else {
        region.right() - bw
    };
    let ty = if top_out { region.y - bw } else { region.y };
    let by = if bottom_out {
        region.bottom()
    } else {
        region.bottom() - bw
    };
    let frame_w = rx + bw - lx;
    let frame_h = by + bw - ty;
    if frame_w <= 0 || frame_h <= 0 {
        return None;
    }
    Some(RecBorderGeom {
        view: Rect::new(lx, ty, frame_w, frame_h),
        bars: [
            Rect::new(lx, ty, frame_w, bw),
            Rect::new(lx, by, frame_w, bw),
            Rect::new(lx, ty, bw, frame_h),
            Rect::new(rx, ty, bw, frame_h),
        ],
    })
}

/// 整体拖动截图区域：按鼠标位移平移选区并限制在屏幕内。
fn move_rect(orig: Rect, dx: i32, dy: i32, sw: i32, sh: i32) -> Rect {
    let nx = (orig.x + dx).clamp(0, (sw - orig.w).max(0));
    let ny = (orig.y + dy).clamp(0, (sh - orig.h).max(0));
    Rect::new(nx, ny, orig.w, orig.h)
}

/// 根据拖拽的手柄计算新的选区矩形（限制在屏幕内并保证最小 4px）。
fn resize_rect(orig: Rect, handle: usize, x: i32, y: i32, sw: i32, sh: i32) -> Rect {
    const MIN: i32 = 4;
    let px = x.clamp(0, sw);
    let py = y.clamp(0, sh);
    let mut l = orig.x;
    let mut t = orig.y;
    let mut r = orig.right();
    let mut b = orig.bottom();
    match handle {
        0 => {
            l = px.clamp(0, r - MIN);
            t = py.clamp(0, b - MIN);
        }
        1 => {
            t = py.clamp(0, b - MIN);
        }
        2 => {
            r = px.clamp(l + MIN, sw);
            t = py.clamp(0, b - MIN);
        }
        3 => {
            r = px.clamp(l + MIN, sw);
        }
        4 => {
            r = px.clamp(l + MIN, sw);
            b = py.clamp(t + MIN, sh);
        }
        5 => {
            b = py.clamp(t + MIN, sh);
        }
        6 => {
            l = px.clamp(0, r - MIN);
            b = py.clamp(t + MIN, sh);
        }
        7 => {
            l = px.clamp(0, r - MIN);
        }
        _ => {}
    }
    Rect::from_ltrb(l, t, r, b)
}

fn update_cursor_shape(session: &Session) {
    let (x, y) = session.cursor;
    let hand = if session.dialog.is_some() {
        paint::dialog_hit(
            session.screen.w,
            session.screen.h,
            session.dialog.as_ref().unwrap(),
            x,
            y,
        )
        .is_some()
    } else if session.toolbar_at(x, y).is_some() {
        true
    } else if let Mode::Editing(edit) = &session.mode {
        if edit.long.is_some() {
            session.long_finish.contains(x, y) || session.long_cancel.contains(x, y)
        } else {
            false
        }
    } else {
        false
    };
    let frame_handle = if hand || session.dialog.is_some() {
        None
    } else {
        match &session.mode {
            Mode::Editing(e) if e.long.is_none() => match e.frame_resize {
                Some(fr) => Some(fr.handle),
                None => frame_handle_hit(session, x, y),
            },
            _ => None,
        }
    };
    let frame_move_active = matches!(&session.mode, Mode::Editing(e) if e.frame_move.is_some());
    let can_drag_frame = if hand || session.dialog.is_some() || frame_handle.is_some() {
        false
    } else {
        match &session.mode {
            Mode::Editing(e) if e.long.is_none() && e.movable && e.tool == Tool::Pointer => {
                let ix = x - e.origin.0;
                let iy = y - e.origin.1;
                ix >= 0 && iy >= 0 && ix < e.base.w && iy < e.base.h
            }
            _ => false,
        }
    };
    let id = if hand {
        IDC_HAND
    } else if let Some(h) = frame_handle {
        match h {
            0 | 4 => IDC_SIZENWSE,
            2 | 6 => IDC_SIZENESW,
            1 | 5 => IDC_SIZENS,
            _ => IDC_SIZEWE,
        }
    } else if frame_move_active || can_drag_frame {
        IDC_SIZEALL
    } else {
        match &session.mode {
            Mode::Hover | Mode::Dragging { .. } => IDC_CROSS,
            Mode::Editing(edit) => {
                if edit.long.is_some() {
                    IDC_ARROW
                } else {
                    match edit.tool {
                        Tool::Pointer => IDC_ARROW,
                        Tool::Text => IDC_IBEAM,
                        _ => IDC_CROSS,
                    }
                }
            }
        }
    };
    unsafe {
        let cur = LoadCursorW(ptr::null_mut(), id);
        if !cur.is_null() {
            SetCursor(cur);
        }
    }
}

// ───────────────────────────── 窗口查找 ─────────────────────────────

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

fn window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 2];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if n <= 0 {
            String::new()
        } else {
            String::from_utf16_lossy(&buf[..n as usize])
        }
    }
}

fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            &mut cloaked as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        )
    };
    hr == 0 && cloaked != 0
}

fn window_bounds(hwnd: HWND) -> Option<Rect> {
    let mut rc: RECT = unsafe { std::mem::zeroed() };
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            &mut rc as *mut RECT as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        )
    };
    if hr != 0 || rc.right <= rc.left || rc.bottom <= rc.top {
        if unsafe { GetWindowRect(hwnd, &mut rc) } == 0 {
            return None;
        }
    }
    if rc.right <= rc.left || rc.bottom <= rc.top {
        return None;
    }
    Some(Rect::from_ltrb(rc.left, rc.top, rc.right, rc.bottom))
}

fn skip_window(hwnd: HWND) -> bool {
    let class = class_name(hwnd);
    if class.starts_with("WanxShot") {
        return true;
    }
    matches!(
        class.as_str(),
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Windows.UI.Core.CoreWindow"
            | "ApplicationFrameWindow_HandShadow"
            | "DV2ControlHost"
            | "MsgrIMEWindowClass"
            | "SysShadow"
            | "Windows.Infrastructure.WindowManagementHost"
            | "WanxMouseOverlayWindow"
    )
}

/// 查找屏幕坐标点下最顶层的普通窗口（跳过桌面 / 任务栏 / 本工具窗口），返回局部坐标矩形与标题。
fn window_at(sx: i32, sy: i32, screen: Rect) -> Option<(Rect, String)> {
    unsafe {
        let mut h = GetTopWindow(ptr::null_mut());
        while !h.is_null() {
            if IsWindowVisible(h) != 0 && IsIconic(h) == 0 && !is_cloaked(h) && !skip_window(h) {
                let ex = GetWindowLongW(h, GWL_EXSTYLE);
                let tool = (ex & WS_EX_TOOLWINDOW as i32) != 0;
                let app = (ex & WS_EX_APPWINDOW as i32) != 0;
                if !tool || app {
                    if let Some(b) = window_bounds(h) {
                        if b.w >= 24 && b.h >= 24 && b.contains(sx, sy) {
                            let local = Rect::new(b.x - screen.x, b.y - screen.y, b.w, b.h);
                            let local = local.intersect(&Rect::new(0, 0, screen.w, screen.h));
                            if local.w >= 24 && local.h >= 24 {
                                let title = window_title(h);
                                return Some((local, title));
                            }
                        }
                    }
                }
            }
            h = GetWindow(h, GW_HWNDNEXT);
        }
    }
    None
}

fn find_target_at(sx: i32, sy: i32) -> Option<HWND> {
    unsafe {
        let mut h = GetTopWindow(ptr::null_mut());
        while !h.is_null() {
            if IsWindowVisible(h) != 0 && IsIconic(h) == 0 && !is_cloaked(h) && !skip_window(h) {
                let ex = GetWindowLongW(h, GWL_EXSTYLE);
                let tool = (ex & WS_EX_TOOLWINDOW as i32) != 0;
                let app = (ex & WS_EX_APPWINDOW as i32) != 0;
                if !tool || app {
                    if let Some(b) = window_bounds(h) {
                        if b.contains(sx, sy) {
                            return Some(deepest_child(h, sx, sy));
                        }
                    }
                }
            }
            h = GetWindow(h, GW_HWNDNEXT);
        }
    }
    None
}

unsafe fn deepest_child(top: HWND, sx: i32, sy: i32) -> HWND {
    unsafe {
        let mut cur = top;
        for _ in 0..8 {
            let mut pt = POINT { x: sx, y: sy };
            MapWindowPoints(ptr::null_mut(), cur, &mut pt, 1);
            let child = ChildWindowFromPointEx(
                cur,
                pt,
                CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT,
            );
            if child.is_null() || child == cur {
                break;
            }
            cur = child;
        }
        cur
    }
}

/// 设置输入法组合/候选窗口到指定插入符位置（窗口客户区坐标 + 屏幕坐标）。
fn set_ime_caret(hwnd: HWND, client_x: i32, client_y: i32, screen_x: i32, screen_y: i32) {
    unsafe {
        let himc = ImmGetContext(hwnd);
        if himc.is_null() {
            return;
        }
        let form = COMPOSITIONFORM {
            dwStyle: CFS_POINT | CFS_FORCE_POSITION,
            ptCurrentPos: POINT {
                x: client_x,
                y: client_y,
            },
            rcArea: std::mem::zeroed(),
        };
        ImmSetCompositionWindow(himc, &form);
        let cand = CANDIDATEFORM {
            dwIndex: 0,
            dwStyle: CFS_CANDIDATEPOS,
            ptCurrentPos: POINT {
                x: screen_x,
                y: screen_y,
            },
            rcArea: std::mem::zeroed(),
        };
        ImmSetCandidateWindow(himc, &cand);
        ImmReleaseContext(hwnd, himc);
    }
}

/// 长截图模式下，覆盖层透明区域内的向下滚轮按格排队、逐格转发，避免快速滚动跳帧漏截。
static LONG_WHEEL_QUEUE: AtomicI32 = AtomicI32::new(0);
static LONG_HOOK_L: AtomicI32 = AtomicI32::new(0);
static LONG_HOOK_T: AtomicI32 = AtomicI32::new(0);
static LONG_HOOK_R: AtomicI32 = AtomicI32::new(0);
static LONG_HOOK_B: AtomicI32 = AtomicI32::new(0);

fn enqueue_long_wheel(notches: i32) {
    if notches <= 0 {
        return;
    }
    let cur = LONG_WHEEL_QUEUE.load(Ordering::Relaxed);
    let next = cur.saturating_add(notches).min(60);
    LONG_WHEEL_QUEUE.store(next, Ordering::Relaxed);
}

unsafe extern "system" fn long_mouse_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && wp as u32 == WM_MOUSEWHEEL {
        let info = unsafe { &*(lp as *const MSLLHOOKSTRUCT) };
        if info.pt.x >= LONG_HOOK_L.load(Ordering::Relaxed)
            && info.pt.x < LONG_HOOK_R.load(Ordering::Relaxed)
            && info.pt.y >= LONG_HOOK_T.load(Ordering::Relaxed)
            && info.pt.y < LONG_HOOK_B.load(Ordering::Relaxed)
        {
            let delta = (((info.mouseData >> 16) & 0xffff) as i16) as i32;
            if delta < 0 {
                enqueue_long_wheel(((-delta) / 120).clamp(1, 8));
                return 1;
            }
        }
    }
    unsafe { CallNextHookEx(ptr::null_mut(), code, wp, lp) }
}

fn forward_wheel(sx: i32, sy: i32, delta: i32) {
    if let Some(target) = find_target_at(sx, sy) {
        let wp = ((delta as i32 & 0xffff) as usize) << 16;
        let lp = (((sy & 0xffff) as usize) << 16) | ((sx & 0xffff) as usize);
        unsafe {
            PostMessageW(target, WM_MOUSEWHEEL, wp, lp as isize);
        }
    }
}

// ───────────────────────────── 引擎 ─────────────────────────────

enum RecKind {
    Gif(GifRecorder),
    Video(VideoRecorder),
}

struct RecState {
    kind: RecKind,
    started_ms: u64,
    bar: HWND,
    border: HWND,
    /// 录制边框四条边（屏幕坐标）。优先画在录制区域外侧，贴屏幕边时改画在屏幕内侧。
    border_bars: [Rect; 4],
    hotkey: bool,
}

impl RecState {
    fn elapsed_ms(&self) -> u64 {
        match &self.kind {
            RecKind::Gif(g) => g.elapsed_ms(),
            RecKind::Video(_) => now_ms().saturating_sub(self.started_ms),
        }
    }

    fn is_video(&self) -> bool {
        matches!(self.kind, RecKind::Video(_))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PinCmd {
    Copy,
    SaveAs,
    ResetSize,
    Toolbar,
    Border,
    Topmost,
    Close,
}

struct PinMenuItem {
    cmd: Option<PinCmd>,
    rect: Rect,
}

struct PinMenuState {
    hwnd: HWND,
    owner: HWND,
    items: Vec<PinMenuItem>,
    hover: Option<usize>,
    toolbar_on: bool,
    border_on: bool,
    topmost_on: bool,
}

#[derive(Clone, Copy)]
enum PinDrag {
    Creating(usize),
    Freehand(usize),
    Erase,
}

struct Pin {
    hwnd: HWND,
    image: ImageBuf,
    accent: u32,
    drag: Option<(i32, i32)>,
    /// 图像在屏幕上的左上角坐标。
    img_pos: (i32, i32),
    scale: f32,
    opacity: u8,
    focused: bool,
    topmost: bool,
    border_w: i32,
    show_border: bool,
    show_toolbar: bool,
    tool: Tool,
    objects: Vec<Anno>,
    comp: Option<ImageBuf>,
    comp_dirty: bool,
    drag_obj: Option<PinDrag>,
    selected: Option<usize>,
    text_edit: Option<usize>,
    next_number: u32,
    hover_tb: Option<usize>,
}

impl Pin {
    fn ensure_comp(&mut self) {
        if self.comp_dirty {
            self.comp = if self.objects.is_empty() {
                None
            } else {
                compose(&self.image, &self.objects).map(|d| d.to_image())
            };
            self.comp_dirty = false;
        }
    }

    fn current(&mut self) -> ImageBuf {
        self.ensure_comp();
        self.comp.clone().unwrap_or_else(|| self.image.clone())
    }
}

struct PinGeom {
    win: Rect,
    img_x: i32,
    img_y: i32,
    disp_w: i32,
    disp_h: i32,
    bw: i32,
    tb_x: i32,
    tb_y: i32,
    tb_w: i32,
}

fn pin_disp(pin: &Pin) -> (i32, i32) {
    let dw = ((pin.image.w as f32) * pin.scale).round().max(8.0) as i32;
    let dh = ((pin.image.h as f32) * pin.scale).round().max(8.0) as i32;
    (dw, dh)
}

fn pin_geometry(pin: &Pin) -> PinGeom {
    // 边框始终按配置粗细占位（显示与否由右键菜单控制），未聚焦时仅颜色变灰
    let bw = if pin.show_border {
        pin.border_w.max(1)
    } else {
        0
    };
    let (dw, dh) = pin_disp(pin);
    let bar_w = PIN_TOOLBAR_BAR_W;
    let need_w = dw + 2 * bw;
    let win_w = if pin.show_toolbar {
        need_w.max(bar_w + 2 * bw)
    } else {
        need_w
    }
    .max(20);
    let img_x = (win_w - dw) / 2;
    let img_y = bw;
    let mut win_h = 2 * bw + dh;
    let mut tb_x = 0;
    let mut tb_y = 0;
    if pin.show_toolbar {
        tb_x = (win_w - bar_w) / 2;
        tb_y = bw + dh + 8;
        win_h += 8 + PIN_TOOLBAR_H + 4;
    }
    PinGeom {
        win: Rect::new(pin.img_pos.0 - bw, pin.img_pos.1 - bw, win_w, win_h),
        img_x,
        img_y,
        disp_w: dw,
        disp_h: dh,
        bw,
        tb_x,
        tb_y,
        tb_w: bar_w,
    }
}

/// 仅同步大小/位置（不改变 Z 序，避免缩放/拖动时因重排层级产生闪烁）。
fn pin_sync_window(pin: &Pin) {
    let g = pin_geometry(pin);
    unsafe {
        SetWindowPos(
            pin.hwnd,
            ptr::null_mut(),
            g.win.x,
            g.win.y,
            g.win.w,
            g.win.h,
            SWP_NOACTIVATE | SWP_NOZORDER,
        );
    }
}

/// 切换置顶状态时才调整 Z 序。
fn pin_apply_zorder(pin: &Pin) {
    let g = pin_geometry(pin);
    unsafe {
        SetWindowPos(
            pin.hwnd,
            if pin.topmost {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            },
            g.win.x,
            g.win.y,
            g.win.w,
            g.win.h,
            SWP_NOACTIVATE,
        );
    }
}

fn pin_toolbar_actions() -> Vec<(TbAction, Icon, &'static str)> {
    TOOLBAR_ACTIONS
        .iter()
        .filter(|(a, _, _)| {
            !matches!(
                a,
                TbAction::Pin | TbAction::Gif | TbAction::Video | TbAction::LongShot
            )
        })
        .copied()
        .collect()
}

fn pin_toolbar_layout(pin: &Pin, g: &PinGeom) -> Option<(Rect, Vec<Rect>)> {
    if !pin.show_toolbar {
        return None;
    }
    let bar = Rect::new(g.tb_x, g.tb_y, g.tb_w, PIN_TOOLBAR_H);
    let actions = pin_toolbar_actions();
    let n = actions.len() as i32;
    let inner_w = n * 34 + (n - 1) * 2;
    let start = bar.x + (bar.w - inner_w) / 2;
    let items = (0..n)
        .map(|i| Rect::new(start + i * 36, bar.y + (PIN_TOOLBAR_H - 34) / 2, 34, 34))
        .collect();
    Some((bar, items))
}

fn pin_cmd_meta(cmd: PinCmd, m: &PinMenuState) -> (&'static str, &'static str, Option<bool>) {
    match cmd {
        PinCmd::Copy => ("复制", "Ctrl+C", None),
        PinCmd::SaveAs => ("另存为", "", None),
        PinCmd::ResetSize => ("重置大小", "", None),
        PinCmd::Toolbar => ("工具栏", "Space", Some(m.toolbar_on)),
        PinCmd::Border => ("边框", "", Some(m.border_on)),
        PinCmd::Topmost => ("置顶显示", "", Some(m.topmost_on)),
        PinCmd::Close => ("关闭", "ESC", None),
    }
}

enum PendingKind {
    Image {
        img: ImageBuf,
        format: SaveFormat,
        quality: u32,
    },
    Gif(Vec<u8>),
    Video(PathBuf),
}

struct PendingSave {
    kind: PendingKind,
}

pub(crate) struct Engine {
    shared: Arc<Shared>,
    ctrl: HWND,
    overlay: HWND,
    session: Option<Session>,
    pins: Vec<Pin>,
    pin_menu: Option<PinMenuState>,
    rec: Option<RecState>,
    pending: Option<PendingSave>,
    accent: u32,
    shutting_down: bool,
    /// 右键退出进行中：等到右键抬起再关闭，并吞掉本次右键避免传递给下层窗口。
    right_exit: bool,
    /// 长截图模式窗口透明区域缓存（选区与预览面板几何），变化时重建窗口区域。
    long_rgn_key: Option<(i32, i32, i32, i32, i32, i32, i32, i32)>,
    /// 长截图滚动轮询定时器是否已启动。
    long_poll_on: bool,
    /// 长截图低层鼠标滚轮钩子。
    long_hook: HHOOK,
    /// 是否已提升系统定时器精度（长截图期间）。
    long_highres: bool,
    /// 已转发一格滚轮、正在等待目标窗口滚动结果。
    long_inflight: bool,
    /// 最近一次转发滚轮的时间戳（毫秒）。
    long_inflight_at: u64,
}

impl Engine {
    fn new(shared: Arc<Shared>, ctrl: HWND) -> Self {
        let accent = shared.accent();
        Self {
            shared,
            ctrl,
            overlay: ptr::null_mut(),
            session: None,
            pins: Vec::new(),
            pin_menu: None,
            rec: None,
            pending: None,
            accent,
            shutting_down: false,
            right_exit: false,
            long_rgn_key: None,
            long_poll_on: false,
            long_hook: ptr::null_mut(),
            long_highres: false,
            long_inflight: false,
            long_inflight_at: 0,
        }
    }

    fn self_ptr(&self) -> isize {
        self as *const Engine as isize
    }

    // ── 抓取生命周期 ──

    fn start_capture(&mut self) {
        if self.shutting_down
            || self.session.is_some()
            || self.rec.is_some()
            || self.pending.is_some()
        {
            return;
        }
        let settings = self.shared.settings();
        if !settings.capture_enabled {
            return;
        }
        self.accent = self.shared.accent();
        let screen = virtual_screen();
        // 直接抓屏到 DIB，随后只做一次图像拷贝与暗化，减少进入截图模式的延迟
        let Some(shot_dib) = capture_region_dib(screen.x, screen.y, screen.w, screen.h) else {
            eprintln!("[WanxTools] 截图工具：抓取屏幕失败");
            return;
        };
        let shot = shot_dib.to_image();
        let Some(mut dim_dib) = Dib::new_uninit(screen.w, screen.h) else {
            return;
        };
        dim_pixels(&mut dim_dib, &shot, settings.mask_transparency);
        let Some(back) = Dib::new_uninit(screen.w, screen.h) else {
            return;
        };
        let mut cursor = (screen.w / 2, screen.h / 2);
        let mut pt = POINT { x: 0, y: 0 };
        if unsafe { GetCursorPos(&mut pt) } != 0 {
            cursor = (
                (pt.x - screen.x).clamp(0, screen.w - 1),
                (pt.y - screen.y).clamp(0, screen.h - 1),
            );
        }
        let hovered = window_at(screen.x + cursor.0, screen.y + cursor.1, screen);
        let session = Session {
            screen,
            shot,
            shot_dib,
            dim_dib,
            back,
            accent: self.accent,
            settings: settings.clone(),
            mode: Mode::Hover,
            dialog: None,
            cursor,
            hovered,
            color_mode: settings.color_mode,
            copy_flash_until: 0,
            toolbar: ToolbarLayout::default(),
            toolbar_hover: None,
            draw_bar: paint::DrawBarLayout::default(),
            draw_hover: None,
            num_edit: None,
            dialog_bg: None,
            pending_action: None,
            long_finish: Rect::default(),
            long_cancel: Rect::default(),
            picking: false,
            surrogate: None,
        };
        let hwnd = unsafe {
            let class = wide(OVERLAY_CLASS);
            let title = wide("WanxTools Screenshot");
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                screen.x,
                screen.y,
                screen.w,
                screen.h,
                ptr::null_mut(),
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        };
        if hwnd.is_null() {
            eprintln!("[WanxTools] 截图工具：创建覆盖层窗口失败");
            return;
        }
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, self.self_ptr());
        }
        self.overlay = hwnd;
        self.session = Some(session);
        unsafe {
            ShowWindow(hwnd, SW_SHOW);
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                screen.x,
                screen.y,
                screen.w,
                screen.h,
                SWP_SHOWWINDOW,
            );
            // 分层窗口：长截图模式通过切换颜色键/透明区域实现无遮罩显示
            SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
        }
        force_foreground(hwnd);
        invalidate(hwnd);
        crate::engine_log(format!(
            "capture started screen={}x{} at ({},{})",
            screen.w, screen.h, screen.x, screen.y
        ));
    }

    fn close_overlay(&mut self) {
        self.right_exit = false;
        unsafe {
            KillTimer(self.ctrl, T_LONG_POLL);
            KillTimer(self.ctrl, T_FLASH);
            ReleaseCapture();
        }
        self.stop_long_hook();
        self.long_poll_on = false;
        self.long_rgn_key = None;
        if !self.overlay.is_null() {
            unsafe {
                DestroyWindow(self.overlay);
            }
            self.overlay = ptr::null_mut();
        }
        self.session = None;
    }

    fn restore_overlay(&mut self) {
        if let Some(s) = self.session.as_mut() {
            s.picking = false;
        }
        if self.overlay.is_null() {
            return;
        }
        unsafe {
            ShowWindow(self.overlay, SW_SHOW);
            SetWindowPos(
                self.overlay,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
        }
        self.update_long_hook();
        force_foreground(self.overlay);
        invalidate(self.overlay);
    }

    fn show_message(&mut self, title: &str, text: &str) {
        if let Some(s) = self.session.as_mut() {
            s.dialog = Some(Dialog::Message {
                title: title.to_string(),
                text: text.to_string(),
            });
        }
        self.restore_overlay();
    }

    fn apply_settings(&mut self) {
        self.accent = self.shared.accent();
        let settings = self.shared.settings();
        if let Some(s) = self.session.as_mut() {
            s.settings = settings.clone();
            s.accent = self.accent;
            dim_pixels(&mut s.dim_dib, &s.shot, settings.mask_transparency);
            // 若正在选区阶段且未手动更改，颜色模式随配置同步
            if matches!(s.mode, Mode::Hover | Mode::Dragging { .. }) && s.dialog.is_none() {
                s.color_mode = settings.color_mode;
            }
        }
        if !self.overlay.is_null() {
            invalidate(self.overlay);
        }
        let bw = settings.border_width.clamp(1, 8) as i32;
        for pin in self.pins.iter_mut() {
            pin.accent = self.accent;
            if pin.border_w != bw {
                pin.border_w = bw;
                pin_sync_window(pin);
            }
            invalidate(pin.hwnd);
        }
    }

    // ── 消息处理 ──

    fn on_ctrl_msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_APP_TRIGGER => {
                self.start_capture();
                0
            }
            WM_APP_STOP_REC => {
                if self.rec.is_some() {
                    self.stop_recording(true);
                }
                0
            }
            WM_APP_CANCEL_REC => {
                if self.rec.is_some() {
                    self.stop_recording(false);
                }
                0
            }
            WM_APP_SETTINGS => {
                self.apply_settings();
                0
            }
            WM_APP_FOLDER_DONE => {
                let boxed = lp as *mut Option<String>;
                if !boxed.is_null() {
                    let res = unsafe { *Box::from_raw(boxed) };
                    self.on_folder_result(res);
                }
                0
            }
            WM_APP_PIN_FOLDER_DONE => {
                let pin_hwnd = wp as HWND;
                let boxed = lp as *mut Option<String>;
                if !boxed.is_null() {
                    let res = unsafe { *Box::from_raw(boxed) };
                    if let Some(dir) = res {
                        let settings = self.shared.settings();
                        let mut dir = PathBuf::from(dir);
                        let _ = std::fs::create_dir_all(&dir);
                        if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) {
                            let img = pin.current();
                            let ext = settings.save_format.ext();
                            dir.push(format!("{}.{ext}", timestamp_name()));
                            match img.save_image(&dir, settings.save_format, settings.save_quality)
                            {
                                Ok(()) => crate::engine_log(format!("pin saved {}", dir.display())),
                                Err(e) => crate::engine_log(format!("pin save failed: {e}")),
                            }
                        }
                    }
                }
                0
            }
            WM_TIMER => {
                self.on_timer(wp);
                0
            }
            WM_HOTKEY => {
                if wp as i32 == HOTKEY_STOP && self.rec.is_some() {
                    self.stop_recording(true);
                }
                0
            }
            WM_APP_SHUTDOWN => {
                self.shutdown();
                unsafe {
                    DestroyWindow(hwnd);
                }
                0
            }
            WM_DESTROY => {
                unsafe {
                    PostQuitMessage(0);
                }
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }

    fn on_timer(&mut self, id: usize) {
        match id {
            T_LONG_POLL => {
                let _ = self.step_long_scroll();
            }
            T_FLASH => {
                unsafe {
                    KillTimer(self.ctrl, T_FLASH);
                }
                if let Some(s) = self.session.as_mut() {
                    s.copy_flash_until = 0;
                }
                invalidate(self.overlay);
            }
            T_GIF => {
                let mut err: Option<String> = None;
                if let Some(rec) = self.rec.as_mut() {
                    if let RecKind::Gif(g) = &mut rec.kind {
                        if let Err(e) = g.capture() {
                            err = Some(e);
                        }
                    }
                }
                if let Some(e) = err {
                    self.stop_recording_with_error(e);
                } else if let Some(rec) = &self.rec {
                    if !rec.bar.is_null() {
                        invalidate(rec.bar);
                    }
                }
            }
            T_RECUI => {
                if let Some(rec) = &self.rec {
                    if !rec.bar.is_null() {
                        invalidate(rec.bar);
                    }
                }
            }
            _ => {}
        }
    }

    /// 将输入法组合窗口与候选窗口定位到当前文字光标下方（覆盖层坐标换算为屏幕坐标）。
    fn sync_ime_position(&self, hwnd: HWND) {
        let Some(s) = self.session.as_ref() else {
            return;
        };
        let Some(edit) = s.editing() else {
            return;
        };
        let Some(index) = edit.text_edit else {
            return;
        };
        let Some(obj) = edit.objects.get(index) else {
            return;
        };
        let AnnoKind::Text { pos, text, size } = &obj.kind else {
            return;
        };
        let (cx, cy) = text_caret_offset(text, *size);
        let line_h = ((*size as f32) * 1.35).round() as i32;
        let px = edit.origin.0 + pos.0 + cx;
        let py = edit.origin.1 + pos.1 + cy + line_h + 2;
        set_ime_caret(hwnd, px, py, s.screen.x + px, s.screen.y + py);
    }

    /// 将输入法窗口定位到钉图中正在编辑的文字光标下方。
    fn sync_pin_ime_position(&self, hwnd: HWND) {
        let Some(pin) = self.pins.iter().find(|p| p.hwnd == hwnd) else {
            return;
        };
        let Some(index) = pin.text_edit else {
            return;
        };
        let Some(obj) = pin.objects.get(index) else {
            return;
        };
        let AnnoKind::Text { pos, text, size } = &obj.kind else {
            return;
        };
        let g = pin_geometry(pin);
        let (cx, cy) = text_caret_offset(text, *size);
        let sc = pin.scale;
        let line_h = ((*size as f32) * 1.35).round() as i32;
        let px = g.img_x + ((pos.0 as f32 + cx as f32) * sc).round() as i32;
        let py = g.img_y + ((pos.1 as f32 + cy as f32 + line_h as f32) * sc).round() as i32 + 2;
        set_ime_caret(hwnd, px, py, g.win.x + px, g.win.y + py);
    }

    fn on_overlay_msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_MOUSEACTIVATE => MA_ACTIVATE as LRESULT,
            WM_SETCURSOR => {
                if let Some(s) = self.session.as_ref() {
                    update_cursor_shape(s);
                }
                1
            }
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                self.paint_overlay(hwnd);
                0
            }
            WM_MOUSEMOVE => {
                let x = lxor(lp);
                let y = lyor(lp);
                if let Some(s) = self.session.as_mut() {
                    let repaint = s.on_mouse_move(x, y);
                    if repaint {
                        invalidate(hwnd);
                    }
                }
                0
            }
            WM_LBUTTONDOWN => {
                let x = lxor(lp);
                let y = lyor(lp);
                let act = if let Some(s) = self.session.as_mut() {
                    s.on_lbutton_down(x, y)
                } else {
                    None
                };
                if act.is_none() {
                    if let Some(s) = self.session.as_ref() {
                        let capture = matches!(s.mode, Mode::Dragging { .. })
                            || matches!(&s.mode, Mode::Editing(e) if e.frame_resize.is_some()
                                || e.frame_move.is_some());
                        if capture {
                            unsafe {
                                SetCapture(hwnd);
                            }
                        }
                    }
                }
                invalidate(hwnd);
                if let Some(a) = act {
                    self.handle_action(a);
                }
                self.sync_ime_position(hwnd);
                0
            }
            WM_LBUTTONUP => {
                let x = lxor(lp);
                let y = lyor(lp);
                let act = if let Some(s) = self.session.as_mut() {
                    s.on_lbutton_up(x, y)
                } else {
                    None
                };
                invalidate(hwnd);
                if let Some(a) = act {
                    self.handle_action(a);
                }
                0
            }
            WM_LBUTTONDBLCLK => {
                let x = lxor(lp);
                let y = lyor(lp);
                if let Some(s) = self.session.as_mut() {
                    s.on_dblclick(x, y);
                }
                invalidate(hwnd);
                0
            }
            WM_RBUTTONDOWN => {
                // 右键退出：先捕获鼠标，等抬起时再关闭并吞掉本次右键，避免系统把右键传给下层窗口
                self.right_exit = true;
                unsafe {
                    SetCapture(hwnd);
                }
                0
            }
            WM_RBUTTONUP => {
                if self.right_exit {
                    self.right_exit = false;
                    unsafe {
                        ReleaseCapture();
                    }
                    self.handle_action(Action::Close);
                }
                0
            }
            WM_CAPTURECHANGED => {
                if self.right_exit {
                    self.right_exit = false;
                    self.handle_action(Action::Close);
                }
                0
            }
            WM_CONTEXTMENU => 0,
            WM_MOUSEWHEEL => {
                let delta = ((wp >> 16) & 0xffff) as i16 as i32;
                let act = if let Some(s) = self.session.as_mut() {
                    s.on_wheel(delta)
                } else {
                    None
                };
                if act.is_some() {
                    invalidate(hwnd);
                }
                if let Some(a) = act {
                    self.handle_action(a);
                }
                0
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let vk = wp as u32;
                let act = if let Some(s) = self.session.as_mut() {
                    s.on_key_down(vk, lp)
                } else {
                    None
                };
                invalidate(hwnd);
                if let Some(a) = act {
                    self.handle_action(a);
                }
                self.sync_ime_position(hwnd);
                0
            }
            WM_CHAR => {
                let code = wp as u32;
                let mut act: Option<Action> = None;
                if let Some(s) = self.session.as_mut() {
                    if s.num_edit.is_some() {
                        s.on_char(code);
                        act = s.pending_action.take();
                    } else {
                        let _ = s.on_char(code);
                    }
                }
                invalidate(hwnd);
                if let Some(a) = act {
                    self.handle_action(a);
                }
                self.sync_ime_position(hwnd);
                0
            }
            WM_IME_STARTCOMPOSITION | WM_IME_COMPOSITION => {
                self.sync_ime_position(hwnd);
                unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
            }
            WM_HOTKEY => {
                if wp as i32 == HOTKEY_STOP && self.rec.is_some() {
                    unsafe {
                        PostMessageW(self.ctrl, WM_APP_STOP_REC, 0, 0);
                    }
                }
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }

    fn paint_overlay(&mut self, hwnd: HWND) {
        self.sync_long_region(hwnd);
        // 绘制过程中产生的持久化动作（如绘制样式变更）在绘制前统一落盘并生效
        if let Some(act) = self.session.as_mut().and_then(|s| s.pending_action.take()) {
            self.handle_action(act);
        }
        let Some(session) = self.session.as_mut() else {
            unsafe {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let _hdc = BeginPaint(hwnd, &mut ps);
                EndPaint(hwnd, &ps);
            }
            return;
        };
        paint::paint_session(session);
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            crate::gdi::blit_dib(
                hdc,
                0,
                0,
                session.screen.w,
                session.screen.h,
                &session.back,
                0,
                0,
            );
            EndPaint(hwnd, &ps);
        }
    }

    // ── 动作分发 ──

    fn handle_action(&mut self, action: Action) {
        match action {
            Action::Close => self.close_overlay(),
            Action::Confirm => self.confirm_copy(),
            Action::StartGif => self.start_gif_recording(),
            Action::StartVideo => self.start_video_recording(),
            Action::Pin => self.do_pin(),
            Action::Download => self.do_download(),
            Action::Qr => self.do_qr(),
            Action::ToggleColorMode => self.toggle_color_mode(),
            Action::CopyColor => {
                // 复制颜色后退出截图状态
                self.copy_color();
                self.close_overlay();
            }
            Action::SetDrawStyle { tool_key, style } => {
                let mut settings = self.shared.settings();
                settings.set_draw_style(tool_key, style, self.accent);
                self.shared.update_settings(settings.clone());
                if let Some(s) = self.session.as_mut() {
                    s.settings = settings;
                }
                invalidate(self.overlay);
            }
            Action::PickCustomColor { tool_key } => {
                let initial = self
                    .session
                    .as_ref()
                    .map(|s| s.settings.draw_style(tool_key, s.accent).color)
                    .unwrap_or(self.accent & 0x00ff_ffff);
                if let Some(color) = crate::gdi::choose_color(self.overlay, initial) {
                    let mut settings = self.shared.settings();
                    let mut style = settings.draw_style(tool_key, self.accent);
                    style.color = color;
                    settings.set_draw_style(tool_key, style, self.accent);
                    self.shared.update_settings(settings.clone());
                    if let Some(s) = self.session.as_mut() {
                        s.settings = settings;
                    }
                }
                invalidate(self.overlay);
            }
        }
    }

    fn toggle_color_mode(&mut self) {
        let mut settings = self.shared.settings();
        settings.color_mode = settings.color_mode.toggled();
        self.shared.update_settings(settings.clone());
        if let Some(s) = self.session.as_mut() {
            s.color_mode = settings.color_mode;
            s.settings.color_mode = settings.color_mode;
        }
        invalidate(self.overlay);
    }

    fn copy_color(&mut self) {
        let Some(s) = self.session.as_mut() else {
            return;
        };
        let text = s.color_mode.format(s.cursor_color());
        if copy_text_to_clipboard(&text) {
            s.copy_flash_until = now_ms() + 1600;
            unsafe {
                SetTimer(self.ctrl, T_FLASH, 1650, None);
            }
            invalidate(self.overlay);
        }
        crate::engine_log(format!("copy color {text}"));
    }

    fn current_image(&self) -> Option<ImageBuf> {
        let s = self.session.as_ref()?;
        let edit = s.editing()?;
        if let Some(long) = &edit.long {
            return Some(long.stitched.clone());
        }
        compose(&edit.base, &edit.objects).map(|d| d.to_image())
    }

    fn confirm_copy(&mut self) {
        if let Some(img) = self.current_image() {
            if img.copy_to_clipboard() {
                let settings = self.shared.settings();
                if settings.backup_shot {
                    backup_image(
                        BACKUP_CAPTURE_DIR,
                        &img,
                        settings.save_format,
                        settings.save_quality,
                    );
                }
                crate::engine_log(format!("copied {}x{} to clipboard", img.w, img.h));
                self.close_overlay();
                return;
            }
        }
        self.show_message("复制失败", "无法将截图写入系统剪贴板。");
    }

    fn do_pin(&mut self) {
        let Some(img) = self.current_image() else {
            return;
        };
        let (origin_x, origin_y) = self
            .session
            .as_ref()
            .and_then(|s| s.editing().map(|e| e.origin))
            .unwrap_or((0, 0));
        let screen = self.session.as_ref().map(|s| s.screen).unwrap_or_default();
        let sx = screen.x + origin_x;
        let sy = screen.y + origin_y;
        let settings = self.shared.settings();
        if settings.backup_shot {
            backup_image(
                BACKUP_PIN_DIR,
                &img,
                settings.save_format,
                settings.save_quality,
            );
        }
        self.create_pin(image_or(&img), sx, sy);
        self.close_overlay();
    }

    fn create_pin(&mut self, image: ImageBuf, x: i32, y: i32) -> bool {
        if image.w <= 0 || image.h <= 0 || image.w > 12000 || image.h > 12000 {
            return false;
        }
        let settings = self.shared.settings();
        let border_w = settings.border_width.clamp(1, 8) as i32;
        let mut pin = Pin {
            hwnd: ptr::null_mut(),
            image,
            accent: self.accent,
            drag: None,
            img_pos: (x, y),
            scale: 1.0,
            opacity: 255,
            focused: false,
            topmost: true,
            border_w,
            show_border: true,
            show_toolbar: false,
            tool: Tool::Pointer,
            objects: Vec::new(),
            comp: None,
            comp_dirty: false,
            drag_obj: None,
            selected: None,
            text_edit: None,
            next_number: 1,
            hover_tb: None,
        };
        let g = pin_geometry(&pin);
        let class = wide(PIN_CLASS);
        let title = wide("WanxTools Pin");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                g.win.x,
                g.win.y,
                g.win.w,
                g.win.h,
                ptr::null_mut(),
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        };
        if hwnd.is_null() {
            return false;
        }
        pin.hwnd = hwnd;
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, self.self_ptr());
            SetLayeredWindowAttributes(hwnd, 0, pin.opacity, LWA_ALPHA);
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                g.win.x,
                g.win.y,
                g.win.w,
                g.win.h,
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            );
        }
        self.pins.push(pin);
        true
    }

    fn pin_index(&self, hwnd: HWND) -> Option<usize> {
        self.pins.iter().position(|p| p.hwnd == hwnd)
    }

    fn close_pin_menu(&mut self) {
        if let Some(m) = self.pin_menu.take() {
            if !m.hwnd.is_null() {
                unsafe {
                    DestroyWindow(m.hwnd);
                }
            }
        }
    }

    fn open_pin_menu(&mut self, pin_hwnd: HWND, screen_pt: (i32, i32)) {
        self.close_pin_menu();
        let (toolbar_on, border_on, topmost_on) =
            match self.pins.iter().find(|p| p.hwnd == pin_hwnd) {
                Some(p) => (p.show_toolbar, p.show_border, p.topmost),
                None => return,
            };
        let defs = [
            PinCmd::Copy,
            PinCmd::SaveAs,
            PinCmd::ResetSize,
            PinCmd::Toolbar,
            PinCmd::Border,
            PinCmd::Topmost,
            PinCmd::Close,
        ];
        let mut items: Vec<PinMenuItem> = Vec::new();
        let mut y = PIN_MENU_PAD;
        for (i, cmd) in defs.iter().enumerate() {
            items.push(PinMenuItem {
                cmd: Some(*cmd),
                rect: Rect::new(
                    PIN_MENU_PAD,
                    y,
                    PIN_MENU_W - PIN_MENU_PAD * 2,
                    PIN_MENU_ITEM_H,
                ),
            });
            y += PIN_MENU_ITEM_H;
            if i + 2 == defs.len() {
                items.push(PinMenuItem {
                    cmd: None,
                    rect: Rect::new(PIN_MENU_PAD, y + 4, PIN_MENU_W - PIN_MENU_PAD * 2, 1),
                });
                y += PIN_MENU_SEP_H;
            }
        }
        let h = y + PIN_MENU_PAD;
        let mon = crate::gdi::monitor_rect_at(screen_pt.0, screen_pt.1);
        let mut x = screen_pt.0;
        let mut yy = screen_pt.1;
        if x + PIN_MENU_W > mon.right() - 4 {
            x = (mon.right() - 4 - PIN_MENU_W).max(mon.x + 4);
        }
        if x < mon.x + 4 {
            x = mon.x + 4;
        }
        if yy + h > mon.bottom() - 4 {
            yy = (mon.bottom() - 4 - h).max(mon.y + 4);
        }
        if yy < mon.y + 4 {
            yy = mon.y + 4;
        }
        let class = wide(PINMENU_CLASS);
        let title = wide("WanxTools Pin Menu");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                x,
                yy,
                PIN_MENU_W,
                h,
                ptr::null_mut(),
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        };
        if hwnd.is_null() {
            return;
        }
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, self.self_ptr());
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                x,
                yy,
                PIN_MENU_W,
                h,
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            );
        }
        self.pin_menu = Some(PinMenuState {
            hwnd,
            owner: pin_hwnd,
            items,
            hover: None,
            toolbar_on,
            border_on,
            topmost_on,
        });
    }

    fn pin_command(&mut self, pin_hwnd: HWND, cmd: PinCmd) {
        match cmd {
            PinCmd::Copy => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) {
                    let img = pin.current();
                    if img.copy_to_clipboard() {
                        crate::engine_log(format!("pin copied {}x{} to clipboard", img.w, img.h));
                    }
                }
            }
            PinCmd::SaveAs => {
                let ctrl = self.ctrl as isize;
                let target = pin_hwnd as isize;
                std::thread::spawn(move || {
                    let res = picker::pick_folder(ptr::null_mut());
                    let boxed = Box::into_raw(Box::new(res));
                    unsafe {
                        PostMessageW(
                            ctrl as HWND,
                            WM_APP_PIN_FOLDER_DONE,
                            target as WPARAM,
                            boxed as isize,
                        );
                    }
                });
            }
            PinCmd::ResetSize => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) {
                    let g = pin_geometry(pin);
                    let cx = pin.img_pos.0 + g.disp_w / 2;
                    let cy = pin.img_pos.1 + g.disp_h / 2;
                    pin.scale = 1.0;
                    let (dw, dh) = pin_disp(pin);
                    pin.img_pos = (cx - dw / 2, cy - dh / 2);
                    pin_sync_window(pin);
                    invalidate(pin.hwnd);
                }
            }
            PinCmd::Toolbar => self.pin_toggle_toolbar(pin_hwnd),
            PinCmd::Border => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) {
                    pin.show_border = !pin.show_border;
                    pin_sync_window(pin);
                    invalidate(pin.hwnd);
                }
            }
            PinCmd::Topmost => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) {
                    pin.topmost = !pin.topmost;
                    pin_apply_zorder(pin);
                }
            }
            PinCmd::Close => unsafe {
                DestroyWindow(pin_hwnd);
            },
        }
    }

    fn pin_toggle_toolbar(&mut self, pin_hwnd: HWND) {
        if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) {
            pin.show_toolbar = !pin.show_toolbar;
            pin_sync_window(pin);
            invalidate(pin.hwnd);
        }
    }

    fn pin_commit_text(&mut self, hwnd: HWND, commit: bool) {
        let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == hwnd) else {
            return;
        };
        let Some(oi) = pin.text_edit.take() else {
            return;
        };
        let keep = commit
            && match pin.objects.get(oi).map(|o| &o.kind) {
                Some(AnnoKind::Text { text, .. }) => !text.trim().is_empty(),
                _ => true,
            };
        if !keep {
            if oi < pin.objects.len() {
                pin.objects.remove(oi);
            }
            if pin.selected == Some(oi) {
                pin.selected = None;
            }
        }
        pin.comp_dirty = true;
        invalidate(hwnd);
    }

    fn pin_lbutton_down(&mut self, hwnd: HWND, x: i32, y: i32) {
        let Some(idx) = self.pin_index(hwnd) else {
            return;
        };
        // 1) 工具栏命中
        let tb_action = {
            let pin = &self.pins[idx];
            let g = pin_geometry(pin);
            if let Some((_, items)) = pin_toolbar_layout(pin, &g) {
                let actions = pin_toolbar_actions();
                items
                    .iter()
                    .position(|r| r.contains(x, y))
                    .map(|i| actions[i].0)
            } else {
                None
            }
        };
        if let Some(act) = tb_action {
            self.pin_toolbar_click(hwnd, act);
            return;
        }
        self.pin_commit_text(hwnd, true);
        let Some(idx) = self.pin_index(hwnd) else {
            return;
        };
        let g = pin_geometry(&self.pins[idx]);
        let ix = x - g.img_x;
        let iy = y - g.img_y;
        let in_img = ix >= 0 && iy >= 0 && ix < g.disp_w && iy < g.disp_h;
        let tool = self.pins[idx].tool;
        if !in_img || tool == Tool::Pointer {
            let mut pt = POINT { x: 0, y: 0 };
            unsafe {
                GetCursorPos(&mut pt);
            }
            let pin = &mut self.pins[idx];
            pin.drag = Some((pt.x - pin.img_pos.0, pt.y - pin.img_pos.1));
            unsafe {
                SetCapture(hwnd);
            }
            return;
        }
        let settings = self.shared.settings();
        let accent = self.accent;
        let px = ((ix as f32) / self.pins[idx].scale).round() as i32;
        let py = ((iy as f32) / self.pins[idx].scale).round() as i32;
        let pin = &mut self.pins[idx];
        match tool {
            Tool::Rect | Tool::Ellipse | Tool::Line | Tool::Arrow => {
                let key = tool.key().unwrap_or("rect");
                let st = settings.draw_style(key, accent);
                let kind = match tool {
                    Tool::Rect => AnnoKind::Rect {
                        p0: (px, py),
                        p1: (px, py),
                    },
                    Tool::Ellipse => AnnoKind::Ellipse {
                        p0: (px, py),
                        p1: (px, py),
                    },
                    Tool::Line => AnnoKind::Line {
                        p0: (px, py),
                        p1: (px, py),
                    },
                    _ => AnnoKind::Arrow {
                        p0: (px, py),
                        p1: (px, py),
                    },
                };
                pin.objects.push(Anno::with_style(kind, &st, accent));
                let oi = pin.objects.len() - 1;
                pin.drag_obj = Some(PinDrag::Creating(oi));
                pin.selected = None;
                pin.comp_dirty = true;
                unsafe {
                    SetCapture(hwnd);
                }
            }
            Tool::Highlighter | Tool::Mosaic => {
                let key = if tool == Tool::Highlighter {
                    "highlighter"
                } else {
                    "mosaic"
                };
                let mut st = settings.draw_style(key, accent);
                if tool == Tool::Mosaic {
                    st.width = crate::annot::MOSAIC_WIDTH;
                }
                let pts = vec![(px, py)];
                let kind = if tool == Tool::Highlighter {
                    AnnoKind::Highlighter { pts }
                } else {
                    AnnoKind::Mosaic { pts }
                };
                pin.objects.push(Anno::with_style(kind, &st, accent));
                let oi = pin.objects.len() - 1;
                pin.drag_obj = Some(PinDrag::Freehand(oi));
                pin.selected = None;
                pin.comp_dirty = true;
                unsafe {
                    SetCapture(hwnd);
                }
            }
            Tool::Text => {
                let st = settings.draw_style("text", accent);
                pin.objects.push(Anno::with_style(
                    AnnoKind::Text {
                        pos: (px, py),
                        text: String::new(),
                        size: text_size_for_width(st.width),
                    },
                    &st,
                    accent,
                ));
                let oi = pin.objects.len() - 1;
                pin.text_edit = Some(oi);
                pin.selected = None;
                pin.comp_dirty = true;
            }
            Tool::Number => {
                let st = settings.draw_style("number", accent);
                let n = pin.next_number.max(1);
                pin.next_number = n + 1;
                pin.objects.push(Anno::with_style(
                    AnnoKind::Number { pos: (px, py), n },
                    &st,
                    accent,
                ));
                pin.selected = None;
                pin.comp_dirty = true;
            }
            Tool::Eraser => {
                let mut hit = None;
                for (i, obj) in pin.objects.iter().enumerate().rev() {
                    if obj.hit(px, py, 6) {
                        hit = Some(i);
                        break;
                    }
                }
                if let Some(i) = hit {
                    pin.objects.remove(i);
                    pin.selected = None;
                }
                pin.drag_obj = Some(PinDrag::Erase);
                pin.comp_dirty = true;
                unsafe {
                    SetCapture(hwnd);
                }
            }
            Tool::Pointer => {}
        }
        invalidate(hwnd);
    }

    fn pin_mouse_move(&mut self, hwnd: HWND, x: i32, y: i32) {
        let Some(idx) = self.pin_index(hwnd) else {
            return;
        };
        if let Some((ox, oy)) = self.pins[idx].drag {
            let mut pt = POINT { x: 0, y: 0 };
            unsafe {
                GetCursorPos(&mut pt);
            }
            let pin = &mut self.pins[idx];
            pin.img_pos = (pt.x - ox, pt.y - oy);
            pin_sync_window(pin);
            return;
        }
        let pin = &mut self.pins[idx];
        let g = pin_geometry(pin);
        let hov = pin_toolbar_layout(pin, &g)
            .and_then(|(_, items)| items.iter().position(|r| r.contains(x, y)));
        if hov != pin.hover_tb {
            pin.hover_tb = hov;
            invalidate(hwnd);
        }
        let Some(drag) = pin.drag_obj else {
            return;
        };
        let ix = x - g.img_x;
        let iy = y - g.img_y;
        let px = (ix as f32 / pin.scale).round() as i32;
        let py = (iy as f32 / pin.scale).round() as i32;
        let mut changed = false;
        match drag {
            PinDrag::Creating(oi) => {
                if let Some(obj) = pin.objects.get_mut(oi) {
                    match &mut obj.kind {
                        AnnoKind::Rect { p1, .. }
                        | AnnoKind::Ellipse { p1, .. }
                        | AnnoKind::Line { p1, .. }
                        | AnnoKind::Arrow { p1, .. } => {
                            *p1 = (px, py);
                            changed = true;
                        }
                        _ => {}
                    }
                }
            }
            PinDrag::Freehand(oi) => {
                if let Some(obj) = pin.objects.get_mut(oi) {
                    let pts = match &mut obj.kind {
                        AnnoKind::Highlighter { pts } => Some(pts),
                        AnnoKind::Mosaic { pts } => Some(pts),
                        _ => None,
                    };
                    if let Some(pts) = pts {
                        let far = pts
                            .last()
                            .map(|&(lx, ly)| (lx - px).abs().max((ly - py).abs()) >= 2)
                            .unwrap_or(true);
                        if far {
                            pts.push((px, py));
                            changed = true;
                        }
                    }
                }
            }
            PinDrag::Erase => {
                let mut hit = None;
                for (i, obj) in pin.objects.iter().enumerate().rev() {
                    if obj.hit(px, py, 6) {
                        hit = Some(i);
                        break;
                    }
                }
                if let Some(i) = hit {
                    pin.objects.remove(i);
                    pin.selected = None;
                    changed = true;
                }
            }
        }
        if changed {
            pin.comp_dirty = true;
            invalidate(hwnd);
        }
    }

    fn pin_wheel(&mut self, hwnd: HWND, delta: i32) {
        let ctrl = (unsafe { GetKeyState(0x11) } as u16 & 0x8000) != 0;
        let mut pt = POINT { x: 0, y: 0 };
        unsafe {
            GetCursorPos(&mut pt);
        }
        let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == hwnd) else {
            return;
        };
        if ctrl {
            // Ctrl + 滚轮：调整钉图透明度（20%–100%）
            let cur = (pin.opacity as i32 * 100 + 127) / 255;
            let step = if delta > 0 { 10 } else { -10 };
            let pct = (cur + step).clamp(20, 100);
            let next = (pct * 255 / 100) as u8;
            if next != pin.opacity {
                pin.opacity = next;
                unsafe {
                    SetLayeredWindowAttributes(hwnd, 0, next, LWA_ALPHA);
                }
            }
            return;
        }
        // 滚轮：以光标为中心缩放钉图
        let old_scale = pin.scale;
        let notches = ((delta.abs() / 120).max(1)).min(6);
        let factor = 1.1f32.powi(notches);
        let new_scale = if delta > 0 {
            (old_scale * factor).min(8.0)
        } else {
            (old_scale / factor).max(0.1)
        };
        if (new_scale - old_scale).abs() < 1e-4 {
            return;
        }
        let rel_x = (pt.x as f32 - pin.img_pos.0 as f32) / (pin.image.w as f32 * old_scale);
        let rel_y = (pt.y as f32 - pin.img_pos.1 as f32) / (pin.image.h as f32 * old_scale);
        pin.scale = new_scale;
        let (dw, dh) = pin_disp(pin);
        let nx = pt.x - (rel_x * dw as f32).round() as i32;
        let ny = pt.y - (rel_y * dh as f32).round() as i32;
        pin.img_pos = (nx, ny);
        pin_sync_window(pin);
        invalidate(hwnd);
    }

    fn pin_on_char(&mut self, hwnd: HWND, code: u32) -> bool {
        let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == hwnd) else {
            return false;
        };
        let Some(oi) = pin.text_edit else {
            return false;
        };
        let Some(obj) = pin.objects.get_mut(oi) else {
            return false;
        };
        let mut changed = false;
        if let AnnoKind::Text { text, .. } = &mut obj.kind {
            match code {
                8 => {
                    text.pop();
                    changed = true;
                }
                13 => {
                    text.push('\n');
                    changed = true;
                }
                27 => {}
                c if c < 32 => {}
                c => {
                    if let Some(ch) = char::from_u32(c) {
                        text.push(ch);
                        changed = true;
                    }
                }
            }
        }
        if changed {
            pin.comp_dirty = true;
        }
        changed
    }

    fn pin_toolbar_click(&mut self, hwnd: HWND, act: TbAction) {
        match act {
            TbAction::Tool(t) => {
                self.pin_commit_text(hwnd, true);
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == hwnd) {
                    pin.tool = if pin.tool == t { Tool::Pointer } else { t };
                    pin.selected = None;
                    pin.drag_obj = None;
                    invalidate(hwnd);
                }
            }
            TbAction::Confirm => self.pin_command(hwnd, PinCmd::Copy),
            TbAction::Download => self.pin_command(hwnd, PinCmd::SaveAs),
            TbAction::Close => unsafe {
                DestroyWindow(hwnd);
            },
            TbAction::Qr => {
                let img = match self.pins.iter_mut().find(|p| p.hwnd == hwnd) {
                    Some(p) => p.current(),
                    None => return,
                };
                if let Some(text) = crate::qr::decode(&img) {
                    if copy_text_to_clipboard(&text) {
                        crate::engine_log("pin qr text copied".to_string());
                    }
                }
            }
            _ => {}
        }
    }

    fn on_pin_menu_msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let _ = wp;
        match msg {
            WM_MOUSEACTIVATE => 3,
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                self.paint_pin_menu(hwnd);
                0
            }
            WM_MOUSEMOVE => {
                let (x, y) = (lxor(lp), lyor(lp));
                if let Some(m) = self.pin_menu.as_mut() {
                    if m.hwnd == hwnd {
                        let hov = m
                            .items
                            .iter()
                            .position(|it| it.cmd.is_some() && it.rect.contains(x, y));
                        if hov != m.hover {
                            m.hover = hov;
                            invalidate(hwnd);
                        }
                    }
                }
                0
            }
            WM_LBUTTONUP => {
                let (x, y) = (lxor(lp), lyor(lp));
                let mut cmd = None;
                let mut owner = ptr::null_mut();
                if let Some(m) = self.pin_menu.as_ref() {
                    if m.hwnd == hwnd {
                        owner = m.owner;
                        cmd = m
                            .items
                            .iter()
                            .find(|it| it.cmd.is_some() && it.rect.contains(x, y))
                            .and_then(|it| it.cmd);
                    }
                }
                self.close_pin_menu();
                if let Some(cmd) = cmd {
                    if !owner.is_null() {
                        self.pin_command(owner, cmd);
                    }
                }
                0
            }
            WM_RBUTTONUP => {
                self.close_pin_menu();
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }

    fn paint_pin_menu(&self, hwnd: HWND) {
        let Some(m) = self.pin_menu.as_ref() else {
            return;
        };
        if m.hwnd != hwnd {
            return;
        }
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let bounds = Rect::from_ltrb(0, 0, rc.right, rc.bottom);
            let accent = self.accent | 0xFF00_0000;
            crate::gdi::round_rect(
                hdc,
                bounds,
                10,
                Some(rgb(0x161C28)),
                Some((rgb(0x2F3C54), 1)),
            );
            for (i, item) in m.items.iter().enumerate() {
                match item.cmd {
                    None => {
                        crate::gdi::fill_rect(hdc, item.rect, rgb(0x2A3549));
                    }
                    Some(cmd) => {
                        let (label, key, check) = pin_cmd_meta(cmd, m);
                        let r = item.rect;
                        if m.hover == Some(i) {
                            crate::gdi::round_rect(
                                hdc,
                                Rect::new(r.x + 2, r.y, r.w - 4, r.h),
                                6,
                                Some(crate::gdi::mix(rgb(0x161C28), accent, 0.24)),
                                None,
                            );
                        }
                        if let Some(on) = check {
                            let cx = Rect::new(r.x + 12, r.y + (r.h - 16) / 2, 16, 16);
                            if on {
                                crate::gdi::round_rect(hdc, cx, 4, Some(accent), None);
                                crate::gdi::draw_line(
                                    hdc,
                                    cx.x + 3,
                                    cx.y + 8,
                                    cx.x + 7,
                                    cx.y + 12,
                                    2,
                                    rgb(0x0B0E14),
                                );
                                crate::gdi::draw_line(
                                    hdc,
                                    cx.x + 7,
                                    cx.y + 12,
                                    cx.x + 13,
                                    cx.y + 4,
                                    2,
                                    rgb(0x0B0E14),
                                );
                            } else {
                                crate::gdi::round_rect(
                                    hdc,
                                    cx,
                                    4,
                                    Some(rgb(0x1D2534)),
                                    Some((rgb(0x4A5A78), 1)),
                                );
                            }
                        }
                        let tx = r.x + if check.is_some() { 36 } else { 12 };
                        let ty = r.y + (r.h - 17) / 2;
                        crate::gdi::text_at(hdc, tx, ty, label, 13, rgb(0xE8EBF2), 500);
                        if !key.is_empty() {
                            let (kw, _) = crate::gdi::measure_text(hdc, key, 11, 500);
                            crate::gdi::text_at(
                                hdc,
                                r.right() - 12 - kw,
                                ty + 2,
                                key,
                                11,
                                rgb(0x8E9BB3),
                                500,
                            );
                        }
                    }
                }
            }
            EndPaint(hwnd, &ps);
        }
    }

    fn on_pin_msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_MOUSEACTIVATE => MA_ACTIVATE as LRESULT,
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                self.paint_pin(hwnd);
                0
            }
            WM_SETFOCUS => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == hwnd) {
                    if !pin.focused {
                        pin.focused = true;
                        invalidate(hwnd);
                    }
                }
                self.sync_pin_ime_position(hwnd);
                0
            }
            WM_KILLFOCUS => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == hwnd) {
                    if pin.focused {
                        pin.focused = false;
                        pin.drag = None;
                        pin.drag_obj = None;
                        invalidate(hwnd);
                    }
                }
                0
            }
            WM_LBUTTONDOWN => {
                let (x, y) = (lxor(lp), lyor(lp));
                self.close_pin_menu();
                self.pin_lbutton_down(hwnd, x, y);
                self.sync_pin_ime_position(hwnd);
                0
            }
            WM_MOUSEMOVE => {
                let (x, y) = (lxor(lp), lyor(lp));
                self.pin_mouse_move(hwnd, x, y);
                0
            }
            WM_LBUTTONUP => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == hwnd) {
                    pin.drag = None;
                    if pin.drag_obj.take().is_some() {
                        pin.comp_dirty = true;
                    }
                }
                unsafe {
                    ReleaseCapture();
                }
                invalidate(hwnd);
                0
            }
            WM_MOUSEWHEEL => {
                let delta = ((wp >> 16) & 0xffff) as i16 as i32;
                self.pin_wheel(hwnd, delta);
                0
            }
            WM_KEYDOWN => {
                let vk = wp as u32;
                let editing_text = self
                    .pins
                    .iter()
                    .any(|p| p.hwnd == hwnd && p.text_edit.is_some());
                if editing_text {
                    if vk == 0x1B {
                        self.pin_commit_text(hwnd, false);
                    }
                    self.sync_pin_ime_position(hwnd);
                    return 0;
                }
                let ctrl = (unsafe { GetKeyState(0x11) } as u16 & 0x8000) != 0;
                match vk {
                    0x1B => unsafe {
                        DestroyWindow(hwnd);
                    },
                    0x20 => self.pin_toggle_toolbar(hwnd),
                    0x43 if ctrl => self.pin_command(hwnd, PinCmd::Copy),
                    _ => {}
                }
                0
            }
            WM_CHAR => {
                let code = wp as u32;
                if self.pin_on_char(hwnd, code) {
                    invalidate(hwnd);
                }
                self.sync_pin_ime_position(hwnd);
                0
            }
            WM_IME_STARTCOMPOSITION | WM_IME_COMPOSITION => {
                self.sync_pin_ime_position(hwnd);
                unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
            }
            WM_RBUTTONUP => {
                self.close_pin_menu();
                let mut pt = POINT { x: 0, y: 0 };
                unsafe {
                    GetCursorPos(&mut pt);
                }
                self.open_pin_menu(hwnd, (pt.x, pt.y));
                0
            }
            WM_DESTROY => {
                if self.pin_menu.as_ref().is_some_and(|m| m.owner == hwnd) {
                    self.close_pin_menu();
                }
                if !self.shutting_down {
                    self.pins.retain(|p| p.hwnd != hwnd);
                }
                0
            }
            WM_SETCURSOR => {
                let cross = self
                    .pins
                    .iter()
                    .find(|p| p.hwnd == hwnd)
                    .map(|p| p.tool != Tool::Pointer)
                    .unwrap_or(false);
                unsafe {
                    let cur =
                        LoadCursorW(ptr::null_mut(), if cross { IDC_CROSS } else { IDC_HAND });
                    if !cur.is_null() {
                        SetCursor(cur);
                    }
                }
                1
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }

    fn paint_pin(&mut self, hwnd: HWND) {
        let Some(idx) = self.pin_index(hwnd) else {
            return;
        };
        self.pins[idx].ensure_comp();
        let pin = &self.pins[idx];
        let g = pin_geometry(pin);
        if g.win.w <= 0 || g.win.h <= 0 {
            return;
        }
        // 双缓冲离屏绘制后一次性 BitBlt 到窗口，避免缩放/重绘时逐块刷新造成闪烁
        let Some(buf) = Dib::new(g.win.w, g.win.h) else {
            return;
        };
        let hdc = buf.hdc;
        let accent = pin.accent | 0xFF00_0000;
        crate::gdi::fill_rect(hdc, Rect::new(0, 0, g.win.w, g.win.h), rgb(0x0B0E14));
        let img = pin.comp.as_ref().unwrap_or(&pin.image);
        crate::gdi::stretch_dib(
            hdc, g.img_x, g.img_y, g.disp_w, g.disp_h, img, 0, 0, img.w, img.h,
        );
        // 边框：聚焦时主题色，未聚焦时灰色；显示与否及粗细由右键菜单与设置控制
        if g.bw > 0 {
            let b = g.bw;
            let w = g.win.w;
            let h = g.win.h;
            let bc = if pin.focused { accent } else { rgb(0x9AA0A6) };
            crate::gdi::fill_rect(hdc, Rect::new(0, 0, w, b), bc);
            crate::gdi::fill_rect(hdc, Rect::new(0, h - b, w, b), bc);
            crate::gdi::fill_rect(hdc, Rect::new(0, b, b, (h - 2 * b).max(0)), bc);
            crate::gdi::fill_rect(hdc, Rect::new(w - b, b, b, (h - 2 * b).max(0)), bc);
        }
        // 文字编辑光标（支持多行，光标位于最后一行末尾）
        if let Some(oi) = pin.text_edit {
            if let Some(obj) = pin.objects.get(oi) {
                if let AnnoKind::Text { pos, text, size } = &obj.kind {
                    let sc = pin.scale;
                    let tx = g.img_x + (pos.0 as f32 * sc).round() as i32;
                    let ty = g.img_y + (pos.1 as f32 * sc).round() as i32;
                    let (cx_off, cy_off) = text_caret_offset(text, *size);
                    let cx = tx + (cx_off as f32 * sc).round() as i32 + 1;
                    let cy = ty + (cy_off as f32 * sc).round() as i32;
                    let ch = ((*size as f32 * 1.35 * sc).round() as i32).max(8);
                    crate::gdi::fill_rect(hdc, Rect::new(cx, cy, 2, ch), accent);
                    if text.is_empty() {
                        let fs = ((*size as f32 * sc).round() as i32).max(8);
                        crate::gdi::text_at(hdc, tx, ty, "输入文字…", fs, rgb(0x9AA6BB), 500);
                    }
                }
            }
        }
        // 钉图工具栏
        if let Some((bar, items)) = pin_toolbar_layout(pin, &g) {
            crate::gdi::round_rect(hdc, bar.offset(0, 3), 11, Some(rgb(0x05070C)), None);
            crate::gdi::round_rect(hdc, bar, 9, Some(rgb(0x161C28)), Some((rgb(0x2F3C54), 1)));
            let actions = pin_toolbar_actions();
            for (i, (act, icon, _)) in actions.iter().enumerate() {
                let r = items[i];
                let active =
                    matches!(act, TbAction::Tool(t) if *t == pin.tool && *t != Tool::Pointer);
                let hov = pin.hover_tb == Some(i);
                if active {
                    crate::gdi::round_rect(hdc, r, 7, Some(accent), None);
                    draw_icon(hdc, r.x + r.w / 2, r.y + r.h / 2, *icon, rgb(0x0B0E14));
                } else if hov {
                    crate::gdi::round_rect(hdc, r, 7, Some(rgb(0x2C374D)), None);
                    draw_icon(hdc, r.x + r.w / 2, r.y + r.h / 2, *icon, rgb(0xFFFFFF));
                } else {
                    draw_icon(hdc, r.x + r.w / 2, r.y + r.h / 2, *icon, rgb(0xD5DBE7));
                }
            }
        }
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let real = BeginPaint(hwnd, &mut ps);
            crate::gdi::blit_dib(real, 0, 0, g.win.w, g.win.h, &buf, 0, 0);
            EndPaint(hwnd, &ps);
        }
    }

    fn do_qr(&mut self) {
        let Some(img) = self.current_image() else {
            return;
        };
        let text = crate::qr::decode(&img);
        if let Some(s) = self.session.as_mut() {
            s.dialog = Some(Dialog::Qr {
                text,
                copied: false,
            });
        }
        invalidate(self.overlay);
    }

    fn do_download(&mut self) {
        // 长截图：保存前先同步抓取一次当前画面，确保滚动最后一帧不会因轮询间隔被漏掉
        let in_long = self
            .session
            .as_ref()
            .is_some_and(|s| matches!(&s.mode, Mode::Editing(edit) if edit.long.is_some()));
        if in_long {
            self.settle_long_stitch();
        }
        let Some(img) = self.current_image() else {
            return;
        };
        let (format, quality) = self
            .session
            .as_ref()
            .map(|s| (s.settings.save_format, s.settings.save_quality))
            .unwrap_or((SaveFormat::Jpg, 80));
        self.begin_save(PendingKind::Image {
            img,
            format,
            quality,
        });
    }

    fn begin_save(&mut self, kind: PendingKind) {
        self.pending = Some(PendingSave { kind });
        if let Some(s) = self.session.as_mut() {
            s.picking = true;
        }
        if !self.overlay.is_null() {
            unsafe {
                ShowWindow(self.overlay, SW_HIDE);
            }
        }
        self.update_long_hook();
        let ctrl = self.ctrl as isize;
        std::thread::spawn(move || {
            let res = picker::pick_folder(ptr::null_mut());
            let boxed = Box::into_raw(Box::new(res));
            unsafe {
                PostMessageW(ctrl as HWND, WM_APP_FOLDER_DONE, 0, boxed as isize);
            }
        });
    }

    fn on_folder_result(&mut self, res: Option<String>) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        if let Some(s) = self.session.as_mut() {
            s.picking = false;
        }
        let dir = match res {
            Some(d) => PathBuf::from(d),
            None => match &pending.kind {
                PendingKind::Image { .. } => {
                    // 用户取消下载：回到编辑状态
                    self.restore_overlay();
                    return;
                }
                _ => default_output_dir(),
            },
        };
        let _ = std::fs::create_dir_all(&dir);
        let ts = timestamp_name();
        let result: Result<PathBuf, String> = match pending.kind {
            PendingKind::Image {
                img,
                format,
                quality,
            } => {
                let p = dir.join(format!("{ts}.{}", format.ext()));
                let saved = img.save_image(&p, format, quality);
                if saved.is_ok() && self.shared.settings().backup_shot {
                    backup_image(BACKUP_CAPTURE_DIR, &img, format, quality);
                }
                saved
                    .map(|_| p.clone())
                    .map_err(|e| format!("保存 {} 失败：{e}", format.label()))
            }
            PendingKind::Gif(bytes) => {
                let p = dir.join(format!("{ts}.gif"));
                std::fs::write(&p, bytes)
                    .map(|_| p.clone())
                    .map_err(|e| format!("保存 GIF 失败：{e}"))
            }
            PendingKind::Video(src) => {
                let p = dir.join(format!("{ts}.mp4"));
                let r = std::fs::copy(&src, &p)
                    .map(|_| p.clone())
                    .map_err(|e| format!("保存视频失败：{e}"));
                let _ = std::fs::remove_file(&src);
                r
            }
        };
        match result {
            Ok(path) => {
                crate::engine_log(format!("saved {}", path.display()));
                self.close_overlay();
            }
            Err(e) => {
                self.show_message("保存失败", &e);
            }
        }
    }

    // ── 录制 ──

    fn selected_screen_region(&self) -> Option<(i32, i32, i32, i32)> {
        let s = self.session.as_ref()?;
        let edit = s.editing()?;
        if let Some(long) = &edit.long {
            return Some(long.region);
        }
        let sel = Rect::new(edit.origin.0, edit.origin.1, edit.base.w, edit.base.h);
        let vis = sel.intersect(&Rect::new(0, 0, s.screen.w, s.screen.h));
        if vis.w < 4 || vis.h < 4 {
            return None;
        }
        Some((s.screen.x + vis.x, s.screen.y + vis.y, vis.w, vis.h))
    }

    fn start_gif_recording(&mut self) {
        let Some(Dialog::Gif(dlg)) = self.session.as_ref().and_then(|s| s.dialog.clone()) else {
            return;
        };
        let Some((sx, sy, w, h)) = self.selected_screen_region() else {
            self.show_message("录制 GIF", "当前选区无法录制，请重新框选。");
            return;
        };
        let mut settings = self.shared.settings();
        settings.gif_fps = dlg.fps.clamp(5, 30);
        settings.gif_quality = dlg.quality;
        self.shared.update_settings(settings.clone());
        let recorder = match GifRecorder::new(sx, sy, w, h, settings.gif_fps, settings.gif_quality)
        {
            Ok(r) => r,
            Err(e) => {
                self.show_message("录制 GIF 失败", &e);
                return;
            }
        };
        if let Some(s) = self.session.as_mut() {
            s.dialog = None;
            s.dialog_bg = None;
            s.settings = settings.clone();
            s.num_edit = None;
        }
        let region = Rect::new(sx, sy, w, h);
        self.rec = Some(RecState {
            kind: RecKind::Gif(recorder),
            started_ms: now_ms(),
            bar: ptr::null_mut(),
            border: ptr::null_mut(),
            border_bars: [Rect::default(); 4],
            hotkey: false,
        });
        self.shared.set_recording(true);
        if !self.overlay.is_null() {
            unsafe {
                ShowWindow(self.overlay, SW_HIDE);
            }
        }
        self.create_rec_bar(region, true);
        self.create_rec_border(region, settings.border_width as i32);
        unsafe {
            let interval = (1000 / settings.gif_fps.max(1)).max(33);
            SetTimer(self.ctrl, T_GIF, interval, None);
            SetTimer(self.ctrl, T_RECUI, 250, None);
        }
        crate::engine_log(format!(
            "gif recording started {}x{} @{}",
            w, h, settings.gif_fps
        ));
    }

    fn start_video_recording(&mut self) {
        let Some(Dialog::Video(dlg)) = self.session.as_ref().and_then(|s| s.dialog.clone()) else {
            return;
        };
        let Some((sx, sy, w, h)) = self.selected_screen_region() else {
            self.show_message("录制视频", "当前选区无法录制，请重新框选。");
            return;
        };
        let mut settings = self.shared.settings();
        settings.video_fps = dlg.fps.clamp(5, 60);
        settings.video_quality = dlg.quality;
        settings.record_system_audio = dlg.sys_audio;
        settings.record_mic = dlg.mic;
        settings.show_video_toolbar = dlg.show_toolbar;
        self.shared.update_settings(settings.clone());
        let cache_dir = wanx_core::Config::tool_cache_dir(crate::TOOL_ID);
        let recorder = match VideoRecorder::start(
            sx,
            sy,
            w,
            h,
            settings.video_fps,
            settings.video_quality,
            settings.record_system_audio,
            settings.record_mic,
            &cache_dir,
        ) {
            Ok(r) => r,
            Err(e) => {
                self.show_message("录制视频失败", &e);
                return;
            }
        };
        if let Some(s) = self.session.as_mut() {
            s.dialog = None;
            s.dialog_bg = None;
            s.settings = settings.clone();
            s.num_edit = None;
        }
        let region = Rect::new(sx, sy, w, h);
        let show_toolbar = settings.show_video_toolbar;
        self.rec = Some(RecState {
            kind: RecKind::Video(recorder),
            started_ms: now_ms(),
            bar: ptr::null_mut(),
            border: ptr::null_mut(),
            border_bars: [Rect::default(); 4],
            hotkey: false,
        });
        self.shared.set_recording(true);
        if !self.overlay.is_null() {
            unsafe {
                ShowWindow(self.overlay, SW_HIDE);
            }
        }
        self.create_rec_border(region, settings.border_width as i32);
        if show_toolbar {
            self.create_rec_bar(region, false);
        }
        // 注册全局停止热键 F9（无论是否显示工具栏都可用）
        let registered = if !self.overlay.is_null() {
            unsafe { RegisterHotKey(self.overlay, HOTKEY_STOP, 0, VK_F9) != 0 }
        } else {
            false
        };
        if let Some(rec) = self.rec.as_mut() {
            rec.hotkey = registered;
        }
        unsafe {
            SetTimer(self.ctrl, T_RECUI, 250, None);
        }
        crate::engine_log(format!(
            "video recording started {}x{} @{} toolbar={}",
            w, h, settings.video_fps, show_toolbar
        ));
    }

    fn create_rec_bar(&mut self, region: Rect, gif: bool) {
        let _ = gif;
        let monitor = crate::gdi::monitor_rect_at(region.x + region.w / 2, region.y + region.h / 2);
        let mut x = region.x + (region.w - RECBAR_W) / 2;
        x = x.clamp(
            monitor.x + 6,
            (monitor.right() - RECBAR_W - 6).max(monitor.x + 6),
        );
        let mut y = region.bottom() + 10;
        if y + RECBAR_H > monitor.bottom() - 6 {
            y = region.y - RECBAR_H - 10;
        }
        if y < monitor.y + 6 {
            y = monitor.y + 6;
        }
        let class = wide(RECBAR_CLASS);
        let title = wide("WanxTools Recording");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                x,
                y,
                RECBAR_W,
                RECBAR_H,
                ptr::null_mut(),
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        };
        if hwnd.is_null() {
            return;
        }
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, self.self_ptr());
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                x,
                y,
                RECBAR_W,
                RECBAR_H,
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            );
        }
        if let Some(rec) = self.rec.as_mut() {
            rec.bar = hwnd;
        }
    }

    /// 创建始终显示在录制区域边沿的矩形边框（点击穿透，不参与录制画面）。
    /// 贴边或全屏录制时边框改画在屏幕内侧，并用 WDA_EXCLUDEFROMCAPTURE 排除出录制画面。
    fn create_rec_border(&mut self, region: Rect, border_w: i32) {
        let bounds = crate::gdi::region_monitor_bounds(region);
        let Some(geom) = rec_border_view(region, border_w, bounds) else {
            return;
        };
        let view = geom.view;
        let x = view.x;
        let y = view.y;
        let w = view.w;
        let h = view.h;
        let class = wide(RECBORDER_CLASS);
        let title = wide("WanxTools Rec Border");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                x,
                y,
                w,
                h,
                ptr::null_mut(),
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        };
        if hwnd.is_null() {
            return;
        }
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, self.self_ptr());
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            SetLayeredWindowAttributes(hwnd, KEY_COLOR, 255, LWA_COLORKEY);
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                x,
                y,
                w,
                h,
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            );
        }
        if let Some(rec) = self.rec.as_mut() {
            rec.border = hwnd;
            rec.border_bars = geom.bars;
        }
    }

    fn paint_rec_border(&self, hwnd: HWND) {
        let bars = self
            .rec
            .as_ref()
            .map(|r| r.border_bars)
            .unwrap_or([Rect::default(); 4]);
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let mut wr: RECT = std::mem::zeroed();
            GetWindowRect(hwnd, &mut wr);
            let w = rc.right;
            let h = rc.bottom;
            let accent = self.accent | 0xFF00_0000;
            crate::gdi::fill_rect(hdc, Rect::new(0, 0, w, h), rgb(0xFF00FF));
            for bar in bars {
                if bar.w <= 0 || bar.h <= 0 {
                    continue;
                }
                let r = Rect::new(bar.x - wr.left, bar.y - wr.top, bar.w, bar.h);
                crate::gdi::fill_rect(hdc, r, accent);
            }
            EndPaint(hwnd, &ps);
        }
    }

    fn on_recborder_msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_MOUSEACTIVATE => 3,
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                self.paint_rec_border(hwnd);
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }

    fn stop_recording(&mut self, confirm: bool) {
        let Some(mut rec) = self.rec.take() else {
            return;
        };
        unsafe {
            KillTimer(self.ctrl, T_GIF);
            KillTimer(self.ctrl, T_RECUI);
            if rec.hotkey && !self.overlay.is_null() {
                UnregisterHotKey(self.overlay, HOTKEY_STOP);
                rec.hotkey = false;
            }
            if !rec.bar.is_null() {
                DestroyWindow(rec.bar);
                rec.bar = ptr::null_mut();
            }
            if !rec.border.is_null() {
                DestroyWindow(rec.border);
                rec.border = ptr::null_mut();
            }
        }
        self.shared.set_recording(false);
        if !confirm {
            match rec.kind {
                RecKind::Gif(g) => {
                    let _ = g.finish();
                }
                RecKind::Video(v) => v.cancel(),
            }
            self.restore_overlay();
            return;
        }
        match rec.kind {
            RecKind::Gif(g) => match g.finish() {
                Ok(bytes) => {
                    if self.shared.settings().backup_gif {
                        backup_gif(&bytes);
                    }
                    crate::engine_log(format!("gif recording finished ({} bytes)", bytes.len()));
                    self.begin_save(PendingKind::Gif(bytes));
                }
                Err(e) => self.show_message("录制 GIF 失败", &e),
            },
            RecKind::Video(v) => match v.stop() {
                Ok(path) => {
                    if self.shared.settings().backup_video {
                        backup_video(&path);
                    }
                    crate::engine_log(format!("video recording finished {}", path.display()));
                    self.begin_save(PendingKind::Video(path));
                }
                Err(e) => self.show_message("录制视频失败", &e),
            },
        }
    }

    fn stop_recording_with_error(&mut self, err: String) {
        let Some(mut rec) = self.rec.take() else {
            return;
        };
        unsafe {
            KillTimer(self.ctrl, T_GIF);
            KillTimer(self.ctrl, T_RECUI);
            if rec.hotkey && !self.overlay.is_null() {
                UnregisterHotKey(self.overlay, HOTKEY_STOP);
            }
            if !rec.bar.is_null() {
                DestroyWindow(rec.bar);
                rec.bar = ptr::null_mut();
            }
            if !rec.border.is_null() {
                DestroyWindow(rec.border);
                rec.border = ptr::null_mut();
            }
        }
        self.shared.set_recording(false);
        match rec.kind {
            RecKind::Gif(g) => {
                let _ = g.finish();
            }
            RecKind::Video(v) => v.cancel(),
        }
        self.show_message("录制失败", &err);
    }

    fn paint_recbar(&self, hwnd: HWND) {
        let Some(rec) = self.rec.as_ref() else {
            return;
        };
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let bounds = Rect::new(0, 0, RECBAR_W, RECBAR_H);
            let bg = rgb(0x151a24);
            crate::gdi::round_rect(
                hdc,
                bounds,
                8,
                Some(bg),
                Some((self.accent | 0xFF00_0000, 1)),
            );
            // 录制红点
            let dot = Rect::new(14, RECBAR_H / 2 - 5, 10, 10);
            crate::gdi::fill_ellipse(hdc, dot, rgb(0xf87171));
            let secs = rec.elapsed_ms() / 1000;
            let label = if rec.is_video() {
                format!("录制视频 {:02}:{:02}", secs / 60, secs % 60)
            } else {
                format!("录制 GIF {:02}:{:02}", secs / 60, secs % 60)
            };
            crate::gdi::text_at(hdc, 30, RECBAR_H / 2 - 10, &label, 13, rgb(0xe6e8ee), 600);
            // 停止按钮
            let stop_rect = rect_stop();
            crate::gdi::round_rect(hdc, stop_rect, 6, Some(self.accent | 0xFF00_0000), None);
            crate::gdi::text_in_rect(hdc, stop_rect, "停止", 12, rgb(0x0f1115), 600, 1, 1, false);
            let cancel_rect = rect_cancel();
            crate::gdi::round_rect(
                hdc,
                cancel_rect,
                6,
                Some(rgb(0x232a3a)),
                Some((rgb(0x33405a), 1)),
            );
            crate::gdi::text_in_rect(
                hdc,
                cancel_rect,
                "取消",
                12,
                rgb(0xc3c9d6),
                500,
                1,
                1,
                false,
            );
            EndPaint(hwnd, &ps);
        }
    }

    fn on_recbar_msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_MOUSEACTIVATE => 3,
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                self.paint_recbar(hwnd);
                0
            }
            WM_LBUTTONDOWN => {
                let x = lxor(lp);
                let y = lyor(lp);
                if rect_stop().contains(x, y) {
                    unsafe {
                        PostMessageW(self.ctrl, WM_APP_STOP_REC, 0, 0);
                    }
                } else if rect_cancel().contains(x, y) {
                    unsafe {
                        PostMessageW(self.ctrl, WM_APP_CANCEL_REC, 0, 0);
                    }
                }
                0
            }
            WM_SETCURSOR => {
                unsafe {
                    let cur = LoadCursorW(ptr::null_mut(), IDC_HAND);
                    if !cur.is_null() {
                        SetCursor(cur);
                    }
                }
                1
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }

    /// 同步长截图模式的窗口透明区域：仅保留选区外框与预览面板可见/可交互，
    /// 其余区域透明（直接显示并滚动下方窗口），避免抓取时隐藏整层造成闪烁。
    fn sync_long_region(&mut self, hwnd: HWND) {
        if hwnd.is_null() {
            return;
        }
        self.update_long_hook();
        let desired = match self.session.as_ref() {
            Some(s) => match &s.mode {
                Mode::Editing(edit) if edit.long.is_some() => {
                    let sel = Rect::new(edit.origin.0, edit.origin.1, edit.base.w, edit.base.h);
                    let (panel, _, _, _) = paint::long_preview_layout(s.screen.w, s.screen.h, sel);
                    Some((
                        sel.x, sel.y, sel.w, sel.h, panel.x, panel.y, panel.w, panel.h,
                    ))
                }
                _ => None,
            },
            None => None,
        };
        if desired == self.long_rgn_key {
            return;
        }
        unsafe {
            if let Some((sx, sy, sw_, sh_, px, py, pw, ph)) = desired {
                let bw = self
                    .session
                    .as_ref()
                    .map(|s| s.settings.border_width.clamp(1, 8) as i32)
                    .unwrap_or(2);
                let outer = CreateRectRgn(sx - bw, sy - bw, sx + sw_ + bw, sy + sh_ + bw);
                let inner = CreateRectRgn(sx, sy, sx + sw_, sy + sh_);
                let rgn = CreateRectRgn(0, 0, 0, 0);
                CombineRgn(rgn, outer, inner, RGN_DIFF);
                DeleteObject(outer);
                DeleteObject(inner);
                let panel_rgn = CreateRoundRectRgn(px, py, px + pw + 1, py + ph + 6, 24, 24);
                CombineRgn(rgn, rgn, panel_rgn, RGN_OR);
                DeleteObject(panel_rgn);
                SetWindowRgn(hwnd, rgn, 0);
                if !self.long_poll_on {
                    SetTimer(self.ctrl, T_LONG_POLL, T_LONG_POLL_MS, None);
                    self.long_poll_on = true;
                }
            } else {
                SetWindowRgn(hwnd, ptr::null_mut(), 0);
                if self.long_poll_on {
                    KillTimer(self.ctrl, T_LONG_POLL);
                    self.long_poll_on = false;
                }
            }
        }
        self.long_rgn_key = desired;
    }

    /// 长截图模式轮询：抓取选区实时画面，滚动后检测位移并追加拼接。
    /// 不再临时隐藏覆盖层，选区内部透明直接透出下方窗口，滚动画面平滑无闪烁。
    /// 返回是否成功追加了新内容。
    fn poll_long_stitch(&mut self) -> bool {
        let overlay = self.overlay;
        let Some(s) = self.session.as_mut() else {
            return false;
        };
        let Mode::Editing(edit) = &mut s.mode else {
            return false;
        };
        let Some(long) = edit.long.as_mut() else {
            return false;
        };
        let LongState {
            region,
            last_frame,
            stitched,
            baselined,
        } = long;
        let (sx, sy, w, h) = *region;
        if w <= 0 || h <= 0 {
            return false;
        }
        let Some(frame) = capture_region(sx, sy, w, h) else {
            return false;
        };
        // 第一帧用实际抓取画面建立基准，避免进入长截图时窗口激活状态/高亮变化被误判为滚动
        if !*baselined {
            *baselined = true;
            *last_frame = frame.clone();
            *stitched = frame;
            invalidate(overlay);
            return false;
        }
        let res = crate::stitch::stitch_append(stitched, last_frame, &frame);
        let changed = match res {
            Some(dy) if dy > 0 => {
                *last_frame = frame;
                true
            }
            _ => false,
        };
        if changed {
            invalidate(overlay);
        }
        changed
    }

    /// 停止长截图滚轮钩子并恢复系统定时器精度。
    fn stop_long_hook(&mut self) {
        if !self.long_hook.is_null() {
            unsafe {
                UnhookWindowsHookEx(self.long_hook);
            }
            self.long_hook = ptr::null_mut();
        }
        if self.long_highres {
            unsafe {
                timeEndPeriod(1);
            }
            self.long_highres = false;
        }
        LONG_WHEEL_QUEUE.store(0, Ordering::Relaxed);
        self.long_inflight = false;
        LONG_HOOK_L.store(0, Ordering::Relaxed);
        LONG_HOOK_T.store(0, Ordering::Relaxed);
        LONG_HOOK_R.store(0, Ordering::Relaxed);
        LONG_HOOK_B.store(0, Ordering::Relaxed);
    }

    /// 根据当前状态启用/停用长截图滚轮钩子，并把拦截区域同步为选区屏幕坐标。
    fn update_long_hook(&mut self) {
        let region = match self.session.as_ref() {
            Some(s) if !s.picking => match &s.mode {
                Mode::Editing(edit) => edit.long.as_ref().map(|l| l.region),
                _ => None,
            },
            _ => None,
        };
        let Some((sx, sy, w, h)) = region else {
            self.stop_long_hook();
            return;
        };
        if w <= 0 || h <= 0 {
            self.stop_long_hook();
            return;
        }
        LONG_HOOK_L.store(sx, Ordering::Relaxed);
        LONG_HOOK_T.store(sy, Ordering::Relaxed);
        LONG_HOOK_R.store(sx + w, Ordering::Relaxed);
        LONG_HOOK_B.store(sy + h, Ordering::Relaxed);
        if self.long_hook.is_null() {
            let hmod = unsafe { GetModuleHandleW(ptr::null()) };
            let hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(long_mouse_hook), hmod, 0) };
            self.long_hook = hook;
        }
        if !self.long_highres {
            unsafe {
                timeBeginPeriod(1);
            }
            self.long_highres = true;
        }
    }

    /// 完成长截图前等待滚动稳定：按队列逐格转发剩余滚轮并持续抓取，
    /// 直到所有排队滚动都完成拼接且画面不再变化（最多约 2.5s），确保最后一屏不漏截。
    fn settle_long_stitch(&mut self) {
        let start = Instant::now();
        let mut idle = 0;
        while start.elapsed() < Duration::from_millis(2500) {
            let changed = self.step_long_scroll();
            let pending = LONG_WHEEL_QUEUE.load(Ordering::Relaxed);
            if pending == 0 && !self.long_inflight && !changed {
                idle += 1;
                if idle >= 2 {
                    break;
                }
            } else {
                idle = 0;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    }

    /// 长截图滚动步进：抓取并拼接当前选区画面，同时把排队的滚轮按格转发给目标窗口，
    /// 上一格滚动被画面捕获后才转发下一格，避免快速滚轮造成大跳帧漏截。
    fn step_long_scroll(&mut self) -> bool {
        let changed = self.poll_long_stitch();
        let now = now_ms();
        if changed {
            self.long_inflight = false;
        }
        if self.long_inflight && now.saturating_sub(self.long_inflight_at) > 400 {
            // 目标窗口长时间未响应这次滚动（通常已滚到底部）：丢弃剩余排队滚动
            LONG_WHEEL_QUEUE.store(0, Ordering::Relaxed);
            self.long_inflight = false;
        }
        let pending = LONG_WHEEL_QUEUE.load(Ordering::Relaxed);
        if pending > 0 && !self.long_inflight {
            let region = self.session.as_ref().and_then(|s| match &s.mode {
                Mode::Editing(edit) => edit.long.as_ref().map(|l| l.region),
                _ => None,
            });
            if let Some((sx, sy, w, h)) = region {
                if w > 0 && h > 0 {
                    forward_wheel(sx + w / 2, sy + h / 2, -120);
                    LONG_WHEEL_QUEUE.fetch_sub(1, Ordering::Relaxed);
                    self.long_inflight = true;
                    self.long_inflight_at = now;
                }
            }
        }
        changed
    }

    fn shutdown(&mut self) {
        self.shutting_down = true;
        if self.rec.is_some() {
            let _ = self.stop_recording(false);
            // stop_recording(false) 恢复 overlay，随后统一清理
        }
        unsafe {
            KillTimer(self.ctrl, T_LONG_POLL);
            KillTimer(self.ctrl, T_GIF);
            KillTimer(self.ctrl, T_RECUI);
            KillTimer(self.ctrl, T_FLASH);
        }
        self.stop_long_hook();
        self.long_poll_on = false;
        self.long_rgn_key = None;
        if !self.overlay.is_null() {
            unsafe {
                DestroyWindow(self.overlay);
            }
            self.overlay = ptr::null_mut();
        }
        self.session = None;
        let pins: Vec<Pin> = self.pins.drain(..).collect();
        for p in pins {
            unsafe {
                DestroyWindow(p.hwnd);
            }
        }
    }
}

fn image_or(img: &ImageBuf) -> ImageBuf {
    img.clone()
}

fn rect_stop() -> Rect {
    Rect::new(172, 9, 60, 28)
}

fn rect_cancel() -> Rect {
    Rect::new(236, 9, 56, 28)
}

fn lxor(lp: LPARAM) -> i32 {
    (lp & 0xffff) as i16 as i32
}

fn lyor(lp: LPARAM) -> i32 {
    (((lp >> 16) & 0xffff) as i16) as i32
}

/// 依据遮罩透明度（保留的亮度百分比）从原始截图生成暗化背景。
fn dim_pixels(dim: &mut Dib, shot: &ImageBuf, transparency: u32) {
    let b = transparency.clamp(20, 100);
    let lut: [u32; 256] = std::array::from_fn(|i| ((i as u32 * b + 50) / 100).min(255));
    let px = dim.px_mut();
    for (dst, &src) in px.iter_mut().zip(shot.px.iter()) {
        let r = lut[((src >> 16) & 0xff) as usize];
        let g = lut[((src >> 8) & 0xff) as usize];
        let bl = lut[(src & 0xff) as usize];
        *dst = 0xFF00_0000 | (r << 16) | (g << 8) | bl;
    }
    dim.flush();
}

fn backup_dir(category: &str) -> PathBuf {
    wanx_core::Config::runtime_dir()
        .join("data")
        .join(BACKUP_FEATURE_DIR)
        .join(category)
}

fn unique_backup_path(dir: &std::path::Path, ext: &str) -> PathBuf {
    let stem = timestamp_name();
    let mut path = dir.join(format!("{stem}.{ext}"));
    let mut n = 1;
    while path.exists() {
        path = dir.join(format!("{stem}_{n}.{ext}"));
        n += 1;
    }
    path
}

fn backup_image(category: &str, img: &ImageBuf, format: SaveFormat, quality: u32) {
    let dir = backup_dir(category);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        crate::engine_log(format!("backup dir failed {}: {e}", dir.display()));
        return;
    }
    let path = unique_backup_path(&dir, format.ext());
    match img.save_image(&path, format, quality) {
        Ok(()) => crate::engine_log(format!("backup image saved {}", path.display())),
        Err(e) => crate::engine_log(format!("backup image failed: {e}")),
    }
}

fn backup_gif(bytes: &[u8]) {
    let dir = backup_dir(BACKUP_GIF_DIR);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        crate::engine_log(format!("backup dir failed {}: {e}", dir.display()));
        return;
    }
    let path = unique_backup_path(&dir, "gif");
    match std::fs::write(&path, bytes) {
        Ok(()) => crate::engine_log(format!("backup gif saved {}", path.display())),
        Err(e) => crate::engine_log(format!("backup gif failed: {e}")),
    }
}

fn backup_video(src: &std::path::Path) {
    let dir = backup_dir(BACKUP_VIDEO_DIR);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        crate::engine_log(format!("backup dir failed {}: {e}", dir.display()));
        return;
    }
    let path = unique_backup_path(&dir, "mp4");
    match std::fs::copy(src, &path) {
        Ok(_) => crate::engine_log(format!("backup video saved {}", path.display())),
        Err(e) => crate::engine_log(format!("backup video failed: {e}")),
    }
}

fn default_output_dir() -> PathBuf {
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let p = PathBuf::from(profile).join("Pictures");
        if std::fs::create_dir_all(&p).is_ok() {
            return p;
        }
    }
    let p = wanx_core::Config::tool_cache_dir(crate::TOOL_ID);
    let _ = std::fs::create_dir_all(&p);
    p
}

// ───────────────────────────── 窗口过程 ─────────────────────────────

unsafe extern "system" fn ctrl_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Engine;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let eng = &mut *ptr;
        eng.on_ctrl_msg(hwnd, msg, wp, lp)
    }
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Engine;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let eng = &mut *ptr;
        eng.on_overlay_msg(hwnd, msg, wp, lp)
    }
}

unsafe extern "system" fn recbar_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Engine;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let eng = &mut *ptr;
        eng.on_recbar_msg(hwnd, msg, wp, lp)
    }
}

unsafe extern "system" fn recborder_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Engine;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let eng = &mut *ptr;
        eng.on_recborder_msg(hwnd, msg, wp, lp)
    }
}

unsafe extern "system" fn pin_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Engine;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let eng = &mut *ptr;
        eng.on_pin_msg(hwnd, msg, wp, lp)
    }
}

unsafe extern "system" fn pinmenu_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Engine;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let eng = &mut *ptr;
        eng.on_pin_menu_msg(hwnd, msg, wp, lp)
    }
}

fn register_class(
    name: &str,
    proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
    style: u32,
) {
    let class = wide(name);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style,
        lpfnWndProc: Some(proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: unsafe { GetModuleHandleW(ptr::null()) },
        hIcon: ptr::null_mut(),
        hCursor: ptr::null_mut(),
        hbrBackground: ptr::null_mut(),
        lpszMenuName: ptr::null(),
        lpszClassName: class.as_ptr(),
        hIconSm: ptr::null_mut(),
    };
    unsafe {
        RegisterClassExW(&wc);
    }
}

/// 启动截图引擎线程（创建控制器窗口并运行消息循环）。
pub(crate) fn spawn_engine(shared: Arc<Shared>) -> Result<std::thread::JoinHandle<()>, String> {
    let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), String>>(1);
    let join = std::thread::Builder::new()
        .name("wanx-shot".into())
        .spawn(move || {
            register_class(CTRL_CLASS, ctrl_proc, 0);
            register_class(OVERLAY_CLASS, overlay_proc, CS_DBLCLKS);
            register_class(RECBAR_CLASS, recbar_proc, CS_DBLCLKS);
            register_class(RECBORDER_CLASS, recborder_proc, CS_DBLCLKS);
            register_class(PIN_CLASS, pin_proc, CS_DBLCLKS);
            register_class(PINMENU_CLASS, pinmenu_proc, 0);
            let class = wide(CTRL_CLASS);
            let title = wide("WanxTools Shot Engine");
            let ctrl = unsafe {
                CreateWindowExW(
                    0,
                    class.as_ptr(),
                    title.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    GetModuleHandleW(ptr::null()),
                    ptr::null(),
                )
            };
            if ctrl.is_null() {
                let _ = init_tx.send(Err("无法创建截图控制器窗口".to_string()));
                return;
            }
            let engine = Box::into_raw(Box::new(Engine::new(shared.clone(), ctrl)));
            unsafe {
                SetWindowLongPtrW(ctrl, GWLP_USERDATA, engine as isize);
            }
            shared
                .ctrl_hwnd
                .store(ctrl as isize, std::sync::atomic::Ordering::Release);
            crate::set_fast_ctrl(ctrl as isize);
            let _ = init_tx.send(Ok(())).ok();
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            shared
                .ctrl_hwnd
                .store(0, std::sync::atomic::Ordering::Release);
            crate::set_fast_ctrl(0);
            let boxed = unsafe { Box::from_raw(engine) };
            drop(boxed);
        })
        .map_err(|e| format!("无法启动截图线程：{e}"))?;
    match init_rx.recv() {
        Ok(Ok(())) => Ok(join),
        Ok(Err(e)) => {
            let _ = join.join();
            Err(e)
        }
        Err(_) => {
            let _ = join.join();
            Err("截图线程异常退出".into())
        }
    }
}

// ───────────────────────────── 同步滚动转发（长截图） ─────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_rect_translates_and_clamps_to_screen() {
        let orig = Rect::new(100, 80, 200, 150);
        assert_eq!(
            move_rect(orig, 30, -20, 1000, 800),
            Rect::new(130, 60, 200, 150)
        );
        // 不能移出屏幕左/上边
        assert_eq!(
            move_rect(orig, -500, -500, 1000, 800),
            Rect::new(0, 0, 200, 150)
        );
        // 不能移出屏幕右/下边
        assert_eq!(
            move_rect(orig, 5000, 5000, 1000, 800),
            Rect::new(800, 650, 200, 150)
        );
        // 选区与屏幕等大时位置固定
        let full = Rect::new(0, 0, 1000, 800);
        assert_eq!(move_rect(full, 50, 50, 1000, 800), full);
    }

    #[test]
    fn rec_border_stays_inside_monitor_bounds() {
        let bounds = Rect::new(0, 0, 1920, 1080);
        let assert_inside = |g: &RecBorderGeom| {
            for b in std::iter::once(g.view).chain(g.bars) {
                assert!(
                    b.x >= bounds.x
                        && b.y >= bounds.y
                        && b.right() <= bounds.right()
                        && b.bottom() <= bounds.bottom(),
                    "bar {:?} outside {:?}",
                    b,
                    bounds
                );
            }
        };
        // 全屏录制：四条边都画在屏幕内侧，完整可见且不超出屏幕
        let full = rec_border_view(bounds, 2, bounds).unwrap();
        assert_inside(&full);
        assert_eq!(full.view, bounds);
        assert_eq!(
            full.bars,
            [
                Rect::new(0, 0, 1920, 2),
                Rect::new(0, 1078, 1920, 2),
                Rect::new(0, 0, 2, 1080),
                Rect::new(1918, 0, 2, 1080),
            ]
        );
        // 选区贴左上角：上/左两条边改画在屏幕内侧，右/下仍在外侧
        let tl = rec_border_view(Rect::new(0, 0, 600, 400), 2, bounds).unwrap();
        assert_inside(&tl);
        assert_eq!(tl.view, Rect::new(0, 0, 602, 402));
        assert_eq!(
            tl.bars,
            [
                Rect::new(0, 0, 602, 2),
                Rect::new(0, 400, 602, 2),
                Rect::new(0, 0, 2, 402),
                Rect::new(600, 0, 2, 402),
            ]
        );
        // 选区贴右下角：右/下改画在屏幕内侧，左/上仍在外侧
        let br = rec_border_view(Rect::new(1320, 680, 600, 400), 2, bounds).unwrap();
        assert_inside(&br);
        assert_eq!(br.view, Rect::new(1318, 678, 602, 402));
        assert_eq!(
            br.bars,
            [
                Rect::new(1318, 678, 602, 2),
                Rect::new(1318, 1078, 602, 2),
                Rect::new(1318, 678, 2, 402),
                Rect::new(1918, 678, 2, 402),
            ]
        );
        // 内部选区：四条边都在录制区域外侧，窗口包含在屏幕内
        let inner = rec_border_view(Rect::new(100, 100, 500, 300), 3, bounds).unwrap();
        assert_inside(&inner);
        assert_eq!(inner.view, Rect::new(97, 97, 506, 306));
        assert_eq!(
            inner.bars,
            [
                Rect::new(97, 97, 506, 3),
                Rect::new(97, 400, 506, 3),
                Rect::new(97, 97, 3, 306),
                Rect::new(600, 97, 3, 306),
            ]
        );
        // 极小区域时边框厚度自动收窄，左右/上下边不越出屏幕
        let tiny = rec_border_view(Rect::new(0, 0, 4, 4), 8, bounds).unwrap();
        assert_inside(&tiny);
        assert_eq!(tiny.view, Rect::new(0, 0, 6, 6));
        assert_eq!(
            tiny.bars,
            [
                Rect::new(0, 0, 6, 2),
                Rect::new(0, 4, 6, 2),
                Rect::new(0, 0, 2, 6),
                Rect::new(4, 0, 2, 6),
            ]
        );
    }
}
