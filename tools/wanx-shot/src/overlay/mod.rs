//! 截图覆盖层引擎：覆盖层窗口（选区 / 标注 / 工具栏 / 弹窗）、钉图窗口、录制工具栏与录制控制。

mod annotation;
mod paint;
mod translate_panel;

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
    Shared, WM_APP_ANNOT_SAVE_DONE, WM_APP_ANNOT_TEXT_COMMIT, WM_APP_FOLDER_DONE, WM_APP_PIN_FILE,
    WM_APP_PIN_FOLDER_DONE, WM_APP_PIN_LAST, WM_APP_SETTINGS, WM_APP_SHUTDOWN, WM_APP_STOP_REC,
    WM_APP_TRANSLATE_CLOSE, WM_APP_TRANSLATE_DONE, WM_APP_TRIGGER,
};
use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, AtomicIsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CombineRgn, CreateRectRgn, DeleteObject, EndPaint, GetMonitorInfoW, InvalidateRect,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MapWindowPoints, MonitorFromPoint, PAINTSTRUCT,
    RGN_DIFF, RGN_OR, ScreenToClient, SetWindowRgn,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::Input::Ime::{
    CANDIDATEFORM, CFS_CANDIDATEPOS, CFS_FORCE_POSITION, CFS_POINT, COMPOSITIONFORM, ImmGetContext,
    ImmReleaseContext, ImmSetCandidateWindow, ImmSetCompositionWindow,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetKeyState, RegisterHotKey, ReleaseCapture, SetCapture, SetFocus, UnregisterHotKey,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, CallNextHookEx,
    ChildWindowFromPointEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GW_HWNDNEXT, GWL_EXSTYLE, GWLP_USERDATA, GetClassNameW, GetClientRect, GetCursorPos,
    GetForegroundWindow, GetMessageW, GetTopWindow, GetWindow, GetWindowLongPtrW, GetWindowLongW,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, HHOOK,
    HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_IBEAM, IDC_SIZEALL,
    IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, IsIconic, IsWindow, IsWindowVisible, KillTimer,
    LWA_ALPHA, LWA_COLORKEY, LoadCursorW, MA_ACTIVATE, MSG, MSLLHOOKSTRUCT, PostMessageW,
    PostQuitMessage, RegisterClassExW, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetCursor, SetCursorPos,
    SetForegroundWindow, SetLayeredWindowAttributes, SetPropW, SetTimer, SetWindowDisplayAffinity,
    SetWindowLongPtrW, SetWindowPos, SetWindowsHookExW, ShowWindow, TranslateMessage,
    UnhookWindowsHookEx, WDA_EXCLUDEFROMCAPTURE, WH_MOUSE_LL, WM_APP, WM_CAPTURECHANGED, WM_CHAR,
    WM_CONTEXTMENU, WM_DESTROY, WM_ERASEBKGND, WM_HOTKEY, WM_IME_COMPOSITION,
    WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SETFOCUS, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSEXW,
    WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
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
/// 独立悬浮的贴图工具栏窗口类（显示在贴图正下方）。
pub(crate) const PINTOOL_CLASS: &str = "WanxShotPinTool";
pub(crate) const PINMENU_CLASS: &str = "WanxShotPinMenu";

/// 备份根目录：`<运行目录>/data/screenshot`。
const BACKUP_FEATURE_DIR: &str = "screenshot";
/// 备份分类（英文名）：截图。
const BACKUP_CAPTURE_DIR: &str = "capture";
/// 备份分类（英文名）：钉图（贴图）图片。
const BACKUP_PIN_DIR: &str = "pin";
/// 贴图历史目录（用于「上一个贴图」快捷键）：记录每次贴图的图片，保留最近若干张。
const PIN_HISTORY_DIR: &str = "pin-history";
/// 贴图历史最多保留的文件数。
const PIN_HISTORY_MAX: usize = 50;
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
/// 后台 OCR 完成：`wparam` = 钉图窗口句柄，`lparam` = `Box<Result<OcrDoc, String>>`。
const WM_APP_OCR_DONE: u32 = WM_APP + 0x322;
/// 后台贴图翻译完成：`wparam` = 钉图窗口句柄，`lparam` = `Box<PinTranslateDone>`。
const WM_APP_PIN_TRANSLATE_DONE: u32 = WM_APP + 0x323;
/// 截图工具栏 OCR 完成：`lparam` = `Box<Result<OcrDoc, String>>`。
const WM_APP_SHOT_OCR_DONE: u32 = WM_APP + 0x324;
/// 后台读取文件贴图 / 上一个贴图图片完成：`wparam` 0=文件贴图 1=上一个贴图，
/// `lparam` = `Box<Option<ImageBuf>>`。
const WM_APP_PIN_IMAGE_DONE: u32 = WM_APP + 0x325;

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
    More,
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
    (TbAction::Pin, Icon::Pin, "贴图"),
    (TbAction::Gif, Icon::Gif, "录制 GIF"),
    (TbAction::Video, Icon::Video, "录制视频"),
    (TbAction::Qr, Icon::Qr, "识别二维码"),
    (TbAction::Download, Icon::Download, "保存"),
    (TbAction::Close, Icon::Close, "关闭"),
    (TbAction::Confirm, Icon::Confirm, "确定"),
    (TbAction::More, Icon::More, "更多"),
];

#[derive(Clone, Copy, Default)]
pub(crate) struct ToolbarLayout {
    pub bar: Rect,
    pub items: [Rect; 18],
    pub valid: bool,
}

/// 普通模式工具栏显示全部 18 个动作（末尾为「更多」二级扩展菜单）。
pub(crate) const TB_ALL: [usize; 18] =
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17];
/// 截图翻译模式工具栏仅显示：保存、取消（关闭）、确定。
pub(crate) const TB_TRANSLATE: [usize; 3] = [14, 15, 16];

pub(crate) fn toolbar_indices(translate: bool) -> &'static [usize] {
    if translate { &TB_TRANSLATE } else { &TB_ALL }
}

/// 工具栏动作标签；翻译模式下「关闭」显示为「取消」。
pub(crate) fn toolbar_label<'a>(action: TbAction, translate: bool, default: &'a str) -> &'a str {
    if translate {
        match action {
            TbAction::Close => return "取消",
            TbAction::Confirm => return "确定",
            _ => {}
        }
    }
    default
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
    Qr {
        text: Option<String>,
        copied: bool,
    },
    /// 截图工具栏 OCR 结果：`text` 为 `None` 表示正在识别。
    Ocr {
        text: Option<String>,
        copied: bool,
    },
    Message {
        title: String,
        text: String,
    },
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
    /// 横向长截图：沿水平方向检测滚动并拼接右侧新增列；false 为竖向拼接底部新增行。
    pub horizontal: bool,
    /// 最近一次抓取的整帧（长截图模式叠层内显示实时滚动画面）。
    pub last_frame: ImageBuf,
    /// 已拼接的长图。
    pub stitched: ImageBuf,
    /// 是否已用实时画面建立基准帧（进入长截图后的第一帧）。
    pub baselined: bool,
    /// 上一次成功追加的滚动位移（用于周期内容歧义时选择最接近的候选）。
    pub last_dy: i32,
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

/// 单次编辑历史快照：标注对象列表与序号计数。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct EditSnapshot {
    objects: Vec<Anno>,
    next_number: u32,
}

/// 撤销 / 重做历史栈，生命周期随宿主（截图编辑会话 / 贴图窗口）释放。
#[derive(Default)]
pub(crate) struct EditHistory {
    undo: Vec<EditSnapshot>,
    redo: Vec<EditSnapshot>,
    /// 当前操作开始前的快照：操作结束 `commit` 时若与当前状态不同才入栈，
    /// 因此点击空白、未移动的拖动等无实际变化的操作不会污染历史或清空重做栈。
    pending: Option<EditSnapshot>,
}

const HISTORY_LIMIT: usize = 100;

impl EditHistory {
    /// 记录一次操作开始前的状态（操作结束时需调用 `commit`）。
    fn record(&mut self, before: EditSnapshot) {
        // 异常中断（未正常 commit 的旧操作）先按已结束结算，避免丢失。
        if let Some(prev) = self.pending.take() {
            if prev != before {
                self.push_undo(prev);
                self.redo = Vec::new();
            }
        }
        self.pending = Some(before);
    }

    /// 操作结束：有实际变化则入撤销栈并清空重做栈；无变化则丢弃本次记录。
    fn commit(&mut self, current: &EditSnapshot) {
        if let Some(prev) = self.pending.take() {
            if prev != *current {
                self.push_undo(prev);
                self.redo = Vec::new();
            }
        }
    }

    fn push_undo(&mut self, snap: EditSnapshot) {
        if self.undo.len() >= HISTORY_LIMIT {
            self.undo.remove(0);
        }
        self.undo.push(snap);
    }

    fn undo(&mut self, current: EditSnapshot) -> Option<EditSnapshot> {
        self.pending = None;
        let prev = self.undo.pop()?;
        self.redo.push(current);
        Some(prev)
    }

    fn redo(&mut self, current: EditSnapshot) -> Option<EditSnapshot> {
        self.pending = None;
        let next = self.redo.pop()?;
        self.undo.push(current);
        Some(next)
    }

    /// 截图选区位置 / 尺寸变化时，所有历史快照中的标注对象同步平移，
    /// 保持与当前底图坐标系一致（撤销 / 重做及转贴图后都不会错位）。
    fn translate_all(&mut self, dx: i32, dy: i32) {
        if dx == 0 && dy == 0 {
            return;
        }
        let snaps = self
            .undo
            .iter_mut()
            .chain(self.redo.iter_mut())
            .chain(self.pending.iter_mut());
        for snap in snaps {
            for obj in &mut snap.objects {
                obj.translate(dx, dy);
            }
        }
    }

    /// 清除并释放全部历史快照（释放 Vec 底层内存）。
    fn clear(&mut self) {
        self.undo = Vec::new();
        self.redo = Vec::new();
        self.pending = None;
    }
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
    /// 刚完成框选且未进行绘制/切换工具等其他操作（用手柄调整截图大小不计入）：允许直接拖动截图区域改变位置。
    pub movable: bool,
    /// 正在整体拖动截图区域调整位置。
    pub frame_move: Option<FrameMove>,
    /// 绘图撤销 / 重做历史（截图编辑结束后清除并释放）。
    pub history: EditHistory,
}

impl Edit {
    fn snapshot(&self) -> EditSnapshot {
        EditSnapshot {
            objects: self.objects.clone(),
            next_number: self.next_number,
        }
    }

    fn restore(&mut self, snap: EditSnapshot) {
        self.objects = snap.objects;
        self.next_number = snap.next_number;
        self.comp_dirty = true;
        self.selected = None;
        self.text_edit = None;
        self.drag = None;
        self.movable = false;
        self.frame_resize = None;
        self.frame_move = None;
    }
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
    /// 放大镜离屏位图缓存（整个截图会话内复用，避免每次鼠标移动都分配/销毁 DIB）。
    pub mag_dib: Option<Dib>,
    pub pending_action: Option<Action>,
    pub long_finish: Rect,
    pub long_cancel: Rect,
    pub picking: bool,
    pub surrogate: Option<u16>,
    /// 截图翻译模式：工具栏仅显示 保存 / 取消 / 确定，确定后贴图并原位显示译文。
    pub translate: bool,
    /// 快速贴图模式：框选 / 单击窗口完成后直接贴图，跳过工具栏标注步骤。
    pub quick_pin: bool,
    /// 长截图按钮下拉菜单是否展开（竖向 / 横向长截图）。
    pub long_menu: bool,
    /// 工具栏末尾「更多」二级扩展菜单（OCR / 翻译）是否展开。
    pub more_menu: bool,
}

impl Session {
    fn editing(&self) -> Option<&Edit> {
        match &self.mode {
            Mode::Editing(e) => Some(e),
            _ => None,
        }
    }

    /// 弹窗所属显示器在覆盖层内的局部矩形：按当前选区中心所在显示器计算，
    /// 保证多显示器时识别结果 / 提示弹窗显示在内容所在屏幕；无选区时为整个虚拟屏。
    fn dialog_area(&self) -> Rect {
        match &self.mode {
            Mode::Editing(e) => paint::monitor_area(
                self.screen,
                e.origin.0 + e.base.w / 2,
                e.origin.1 + e.base.h / 2,
            ),
            _ => self.screen,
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

    /// 取走贴图转场所需的编辑内容：底图、标注对象、序号与历史记录（直接移出避免大图复制）。
    fn take_pin_state(&mut self) -> Option<(ImageBuf, Vec<Anno>, u32, EditHistory)> {
        let edit = self.editing_mut()?;
        if let Some(long) = &mut edit.long {
            let img = std::mem::take(&mut long.stitched);
            return Some((img, Vec::new(), 1, EditHistory::default()));
        }
        let base = std::mem::take(&mut edit.base);
        let objects = std::mem::take(&mut edit.objects);
        let next_number = edit.next_number;
        let history = std::mem::take(&mut edit.history);
        edit.comp = None;
        edit.comp_dirty = true;
        Some((base, objects, next_number, history))
    }

    /// 撤销上一次绘图编辑（文字编辑中先提交当前文字）。
    fn history_undo(&mut self) {
        self.commit_text_edit(true);
        let Some(edit) = self.editing_mut() else {
            return;
        };
        if edit.long.is_some() {
            return;
        }
        let cur = edit.snapshot();
        if let Some(prev) = edit.history.undo(cur) {
            edit.restore(prev);
        }
    }

    /// 重做上一次被撤销的绘图编辑。
    fn history_redo(&mut self) {
        self.commit_text_edit(true);
        let Some(edit) = self.editing_mut() else {
            return;
        };
        if edit.long.is_some() {
            return;
        }
        let cur = edit.snapshot();
        if let Some(next) = edit.history.redo(cur) {
            edit.restore(next);
        }
    }

    /// 提交当前文字编辑：`commit=false` 或空白文本时删除对象。
    fn commit_text_edit(&mut self, commit: bool) {
        let Some(edit) = self.editing_mut() else {
            return;
        };
        let Some(index) = edit.text_edit.take() else {
            return;
        };
        if index < edit.objects.len() {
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
        let cur = edit.snapshot();
        edit.history.commit(&cur);
    }

    fn frame_handle_at(&self, x: i32, y: i32) -> Option<usize> {
        frame_handle_hit(self, x, y)
    }

    /// 工具栏布局（工具栏与选区相关；绘制时也会刷新）。
    fn toolbar_at(&self, x: i32, y: i32) -> Option<(usize, TbAction)> {
        if !self.toolbar.valid {
            return None;
        }
        for &i in toolbar_indices(self.translate) {
            let r = self.toolbar.items[i];
            if r.w > 0 && r.contains(x, y) {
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
                if let Some(drag) = edit.drag.take() {
                    let (ix, iy) = (x - edit.origin.0, y - edit.origin.1);
                    match drag {
                        ObjDrag::Creating { index } => {
                            if let Some(obj) = edit.objects.get_mut(index) {
                                match &mut obj.kind {
                                    AnnoKind::Rect { p0, p1 } | AnnoKind::Ellipse { p0, p1 } => {
                                        let mut nx = ix;
                                        let mut ny = iy;
                                        if shift_down() {
                                            let (dx, dy) = (ix - p0.0, iy - p0.1);
                                            let size = dx.abs().max(dy.abs());
                                            nx = p0.0 + if dx < 0 { -size } else { size };
                                            ny = p0.1 + if dy < 0 { -size } else { size };
                                        }
                                        *p1 = (nx, ny);
                                    }
                                    AnnoKind::Line { p1, .. } | AnnoKind::Arrow { p1, .. } => {
                                        *p1 = (ix, iy);
                                    }
                                    _ => {}
                                }
                            }
                            edit.drag = Some(ObjDrag::Creating { index });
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
                            edit.drag = Some(ObjDrag::Freehand { index });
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
                                edit.drag = Some(ObjDrag::Move {
                                    index,
                                    last: (ix, iy),
                                });
                                edit.comp_dirty = true;
                                need_repaint = true;
                            } else {
                                edit.drag = Some(ObjDrag::Move { index, last });
                            }
                        }
                        ObjDrag::Resize {
                            index,
                            handle,
                            old_bounds,
                            orig,
                        } => {
                            // `old_bounds` 与标注对象坐标均为截图内部坐标（不含选区原点），
                            // 鼠标坐标也必须先换算回同一坐标系，否则对象框会整体错开选区原点。
                            let new_bounds = resized_object_bounds(old_bounds, handle, ix, iy);
                            let mut next = orig.clone();
                            next.remap(old_bounds, new_bounds);
                            if let Some(obj) = edit.objects.get_mut(index) {
                                *obj = next;
                            }
                            edit.drag = Some(ObjDrag::Resize {
                                index,
                                handle,
                                old_bounds,
                                orig,
                            });
                            edit.comp_dirty = true;
                            need_repaint = true;
                        }
                        ObjDrag::Erase => {
                            let (ix, iy) = (x - edit.origin.0, y - edit.origin.1);
                            if erase_at(edit, ix, iy) {
                                edit.comp_dirty = true;
                                need_repaint = true;
                            }
                            edit.drag = Some(ObjDrag::Erase);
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
            let area = self.dialog_area();
            let hit = paint::dialog_hit(area, dialog, x, y);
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
        // 长截图 / 更多二级菜单展开时优先处理菜单项
        if matches!(&self.mode, Mode::Editing(e) if e.long.is_none()) {
            let area = paint::monitor_area(
                self.screen,
                self.toolbar.bar.x + self.toolbar.bar.w / 2,
                self.toolbar.bar.y + self.toolbar.bar.h / 2,
            );
            if self.long_menu {
                let (items, _) = paint::long_menu_geom(&self.toolbar, area);
                if items[0].contains(x, y) {
                    self.long_menu = false;
                    self.start_long_shot(false);
                    return None;
                }
                if items[1].contains(x, y) {
                    self.long_menu = false;
                    self.start_long_shot(true);
                    return None;
                }
                self.long_menu = false;
            }
            if self.more_menu {
                let (items, _) = paint::more_menu_geom(&self.toolbar, area);
                if items[0].contains(x, y) {
                    self.more_menu = false;
                    return Some(Action::Ocr);
                }
                if items[1].contains(x, y) {
                    self.more_menu = false;
                    return Some(Action::Translate);
                }
                self.more_menu = false;
            }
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
                // 手柄调整截图大小不计入「其他操作」：释放后仍可直接拖动截图区域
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
        // 刚完成框选且未进行其他操作（手柄调整截图大小不计入）：按住截图区域内部可直接整体拖动改变位置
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
            let before = edit.snapshot();
            edit.history.record(before);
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
                            let before = edit.snapshot();
                            edit.history.record(before);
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
                let before = edit.snapshot();
                edit.history.record(before);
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
        // 绘制工具创建对象前记录历史（覆盖新对象、序号、文字等）
        let before = edit.snapshot();
        edit.history.record(before);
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
                let cur = edit.snapshot();
                edit.history.commit(&cur);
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
                        // 截图翻译 / 快速贴图：框选或单击窗口完成即刻转为贴图（翻译会继续原位翻译）
                        if self.translate || self.quick_pin {
                            return Some(Action::Pin);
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
                        edit.history.translate_all(dx, dy);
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
                        edit.history.translate_all(dx, dy);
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
                    let cur = edit.snapshot();
                    edit.history.commit(&cur);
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
                        if edit.text_edit != Some(index) {
                            let before = edit.snapshot();
                            edit.history.record(before);
                        }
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
                        Dialog::Qr { .. } | Dialog::Ocr { .. } => {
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
        // Ctrl+Z 撤销 / Ctrl+Y（或 Ctrl+Shift+Z）重做绘图编辑
        if vk == 0x5A || vk == 0x59 {
            let ctrl = (unsafe { GetKeyState(0x11) } as u16 & 0x8000) != 0;
            if ctrl {
                let shift = (unsafe { GetKeyState(0x10) } as u16 & 0x8000) != 0;
                if vk == 0x5A && !shift {
                    self.history_undo();
                } else {
                    self.history_redo();
                }
                return None;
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
                        let cur = edit.snapshot();
                        edit.history.commit(&cur);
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
                            let before = edit.snapshot();
                            edit.history.record(before);
                            edit.objects.remove(index);
                            edit.comp_dirty = true;
                            let cur = edit.snapshot();
                            edit.history.commit(&cur);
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
                        if index < edit.objects.len() {
                            let before = edit.snapshot();
                            edit.history.record(before);
                            if let Some(obj) = edit.objects.get_mut(index) {
                                obj.translate(dx, dy);
                            }
                            edit.comp_dirty = true;
                            let cur = edit.snapshot();
                            edit.history.commit(&cur);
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
            (Dialog::Ocr { text, .. }, DlgHit::CopyText) => {
                if let Some(t) = text {
                    copy_text_to_clipboard(t);
                    self.dialog = Some(Dialog::Ocr {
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
                self.long_menu = !self.long_menu;
                self.more_menu = false;
                None
            }
            TbAction::More => {
                self.more_menu = !self.more_menu;
                self.long_menu = false;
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

impl Session {
    /// 进入长截图模式：根据方向截取选区作为基准帧并初始化长截图状态。
    fn start_long_shot(&mut self, horizontal: bool) {
        self.long_menu = false;
        self.more_menu = false;
        let Mode::Editing(edit) = &mut self.mode else {
            return;
        };
        if edit.long.is_some() {
            return;
        }
        let sel = Rect::new(edit.origin.0, edit.origin.1, edit.base.w, edit.base.h);
        let vis = sel.intersect(&Rect::new(0, 0, self.screen.w, self.screen.h));
        if vis.w < 4 || vis.h < 4 {
            return;
        }
        let sx = self.screen.x + vis.x;
        let sy = self.screen.y + vis.y;
        // 初始帧取自选区纯净截图（不含选区边框/标注），避免边框像素干扰滚动位移匹配
        let frame = edit
            .base
            .crop(vis.x - edit.origin.0, vis.y - edit.origin.1, vis.w, vis.h);
        edit.long = Some(LongState {
            region: (sx, sy, vis.w, vis.h),
            horizontal,
            last_frame: frame.clone(),
            stitched: frame,
            baselined: false,
            last_dy: 0,
        });
        edit.selected = None;
        edit.tool = Tool::Pointer;
        edit.text_edit = None;
        edit.drag = None;
        edit.frame_resize = None;
        edit.frame_move = None;
        edit.movable = false;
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
    Ocr,
    Translate,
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

/// 当前是否按住 Shift（左右任一）。
fn shift_down() -> bool {
    unsafe { (GetKeyState(0x10) as u16 & 0x8000) != 0 }
}

pub(crate) fn invalidate(hwnd: HWND) {
    if !hwnd.is_null() {
        unsafe {
            InvalidateRect(hwnd, ptr::null(), 0);
        }
    }
}

pub(crate) fn force_foreground(hwnd: HWND) {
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

/// 拖动标注对象的缩放手柄后的新包围盒。`old_bounds` 与 `(x, y)` 均使用截图内部坐标
/// （相对截图底图左上角），保证手柄跟随鼠标且不发生坐标偏移。
fn resized_object_bounds(old_bounds: Rect, handle: usize, x: i32, y: i32) -> Rect {
    let mut l = old_bounds.x;
    let mut t = old_bounds.y;
    let mut r = old_bounds.right();
    let mut b = old_bounds.bottom();
    match handle {
        0 => {
            l = x;
            t = y;
        }
        1 => t = y,
        2 => {
            r = x;
            t = y;
        }
        3 => r = x,
        4 => {
            r = x;
            b = y;
        }
        5 => b = y,
        6 => {
            l = x;
            b = y;
        }
        7 => l = x,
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
    Rect::from_ltrb(l.min(r), t.min(b), l.max(r), t.max(b))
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
            session.dialog_area(),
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

/// 与目标 ASCII 字符串逐 UTF-16 单元比较（窗口类名均为 ASCII）。
fn utf16_eq(buf: &[u16], target: &str) -> bool {
    let mut enc = target.encode_utf16();
    for &c in buf {
        match enc.next() {
            Some(t) if t == c => {}
            _ => return false,
        }
    }
    enc.next().is_none()
}

fn utf16_starts_with(buf: &[u16], prefix: &str) -> bool {
    let mut enc = prefix.encode_utf16();
    for &c in buf {
        match enc.next() {
            Some(t) if t == c => {}
            Some(_) => return false,
            None => return true,
        }
    }
    false
}

/// 判定应跳过的外壳 / 本工具窗口；直接在栈缓冲上比较类名，避免逐窗口堆分配。
fn skip_window(hwnd: HWND) -> bool {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 0 {
        return false;
    }
    let cls = &buf[..n as usize];
    utf16_starts_with(cls, "WanxShot")
        || utf16_eq(cls, "Progman")
        || utf16_eq(cls, "WorkerW")
        || utf16_eq(cls, "Shell_TrayWnd")
        || utf16_eq(cls, "Shell_SecondaryTrayWnd")
        || utf16_eq(cls, "Windows.UI.Core.CoreWindow")
        || utf16_eq(cls, "ApplicationFrameWindow_HandShadow")
        || utf16_eq(cls, "DV2ControlHost")
        || utf16_eq(cls, "MsgrIMEWindowClass")
        || utf16_eq(cls, "SysShadow")
        || utf16_eq(cls, "Windows.Infrastructure.WindowManagementHost")
        || utf16_eq(cls, "WanxMouseOverlayWindow")
}

/// 命中窗口缓存：鼠标在同一窗口内连续移动时，跳过整棵顶层窗口枚举。
struct HoverHit {
    at: Instant,
    hwnd: HWND,
    window_rect: Rect,
    local: Rect,
    title: String,
}

thread_local! {
    static HOVER_CACHE: RefCell<Option<HoverHit>> = const { RefCell::new(None) };
}

/// 查找屏幕坐标点下最顶层的普通窗口（跳过桌面 / 任务栏 / 本工具窗口），返回局部坐标矩形与标题。
fn window_at(sx: i32, sy: i32, screen: Rect) -> Option<(Rect, String)> {
    // 快速路径：仍命中上次窗口（窗口未销毁 / 未隐藏 / 未最小化 / 未遮挡且边界未变）时直接返回，
    // 并按固定周期重新全量枚举一次以跟上 Z 序变化。
    let cached = HOVER_CACHE.with(|cell| {
        let cache = cell.borrow();
        let hit = cache.as_ref()?;
        if hit.at.elapsed() > Duration::from_millis(500) || !hit.window_rect.contains(sx, sy) {
            return None;
        }
        unsafe {
            let h = hit.hwnd;
            if IsWindow(h) == 0 || IsWindowVisible(h) == 0 || IsIconic(h) != 0 {
                return None;
            }
            if is_cloaked(h) {
                return None;
            }
            match window_bounds(h) {
                Some(b) if b == hit.window_rect => {}
                _ => return None,
            }
        }
        let local = Rect::new(
            hit.window_rect.x - screen.x,
            hit.window_rect.y - screen.y,
            hit.window_rect.w,
            hit.window_rect.h,
        );
        let local = local.intersect(&Rect::new(0, 0, screen.w, screen.h));
        if local.w < 24 || local.h < 24 {
            return None;
        }
        Some((local, hit.title.clone()))
    });
    if cached.is_some() {
        return cached;
    }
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
                                HOVER_CACHE.with(|cell| {
                                    *cell.borrow_mut() = Some(HoverHit {
                                        at: Instant::now(),
                                        hwnd: h,
                                        window_rect: b,
                                        local,
                                        title: title.clone(),
                                    });
                                });
                                return Some((local, title));
                            }
                        }
                    }
                }
            }
            h = GetWindow(h, GW_HWNDNEXT);
        }
    }
    HOVER_CACHE.with(|cell| {
        *cell.borrow_mut() = None;
    });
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
/// 当前长截图是否为横向模式（钩子线程读取）。
static LONG_HORIZONTAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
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
    if code >= 0 {
        let msg = wp as u32;
        if msg == WM_MOUSEWHEEL || msg == WM_MOUSEHWHEEL {
            let info = unsafe { &*(lp as *const MSLLHOOKSTRUCT) };
            if info.pt.x >= LONG_HOOK_L.load(Ordering::Relaxed)
                && info.pt.x < LONG_HOOK_R.load(Ordering::Relaxed)
                && info.pt.y >= LONG_HOOK_T.load(Ordering::Relaxed)
                && info.pt.y < LONG_HOOK_B.load(Ordering::Relaxed)
            {
                let delta = (((info.mouseData >> 16) & 0xffff) as i16) as i32;
                let horizontal = LONG_HORIZONTAL.load(Ordering::Relaxed);
                let want = if horizontal {
                    // 横向模式：向下滚轮或向右倾斜滚轮都驱动横向拼接
                    (msg == WM_MOUSEWHEEL && delta < 0) || (msg == WM_MOUSEHWHEEL && delta > 0)
                } else {
                    msg == WM_MOUSEWHEEL && delta < 0
                };
                if want {
                    enqueue_long_wheel(((delta.abs()) / 120).clamp(1, 8));
                    return 1;
                }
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

/// 向目标窗口转发横向滚轮（正向为向右滚动）。
fn forward_hwheel(sx: i32, sy: i32, delta: i32) {
    if let Some(target) = find_target_at(sx, sy) {
        let wp = ((delta as i32 & 0xffff) as usize) << 16;
        let lp = (((sy & 0xffff) as usize) << 16) | ((sx & 0xffff) as usize);
        unsafe {
            PostMessageW(target, WM_MOUSEHWHEEL, wp, lp as isize);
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
    Ocr,
    Translate,
    Toolbar,
    Border,
    Topmost,
    Penetrate,
    FlipH,
    FlipV,
    Rotate90,
    Rotate180,
    Rotate270,
    ResetFlip,
    ResetRotate,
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
    ocr_on: bool,
    translate_on: bool,
    penetrate_on: bool,
    flip_h_on: bool,
    flip_v_on: bool,
    rotation: u16,
}

#[derive(Clone, Copy)]
enum PinDrag {
    Creating(usize),
    Freehand(usize),
    Erase,
}

/// OCR 文本层中的位置：行、词及词内字符边界（0..=字符数）。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct TextPos {
    line: usize,
    word: usize,
    ch: usize,
}

/// OCR 文本选择：锚点与焦点（无序，比较时归一化）。
#[derive(Clone, Copy, Debug)]
struct OcrSelect {
    anchor: TextPos,
    focus: TextPos,
}

struct Pin {
    hwnd: HWND,
    /// 独立悬浮工具栏窗口（默认隐藏，按空格切换显示，位于贴图下方）。
    tb_hwnd: HWND,
    /// 底图（创建后只读；以 Arc 承载便于 OCR / 翻译后台线程零拷贝共享）。
    image: Arc<ImageBuf>,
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
    /// 标注合成缓存（复用同一离屏 DIB，编辑文字 / 拖动时仅重绘不重建内存）。
    comp: Option<Dib>,
    comp_dirty: bool,
    drag_obj: Option<PinDrag>,
    selected: Option<usize>,
    text_edit: Option<usize>,
    next_number: u32,
    hover_tb: Option<usize>,
    /// 贴图工具栏选中绘制工具时显示的二级设置栏（与截图工具栏共享样式配置）。
    draw_bar: paint::DrawBarLayout,
    draw_hover: Option<paint::DrawHit>,
    num_edit: Option<NumEdit>,
    /// 系统 OCR 识别结果（贴图创建后后台自动执行）。
    ocr: Option<crate::ocr::OcrDoc>,
    /// 是否启用 OCR 文字选择（右键菜单可切换；不改动图像显示）。
    ocr_visible: bool,
    /// 当前 OCR 文本选区。
    ocr_sel: Option<OcrSelect>,
    /// 正在拖拽选择 OCR 文字。
    ocr_dragging: bool,
    /// 截图翻译结果（按原文位置排版后的译文块，坐标为原图像素）。
    translated: Option<Vec<TranslatedBlock>>,
    /// 是否显示原位译文（右键菜单可切换原文 / 译文）。
    show_translate: bool,
    /// 译文文本层：由原位译文行合成的 OCR 结构，使翻译后画面上的 OCR 识别的是译文而非原图。
    translate_ocr: Option<crate::ocr::OcrDoc>,
    /// 截图翻译时离线模型尚未下载：贴图中央仅显示「未下载翻译模型，请到设置中下载」提示。
    translate_hint: bool,
    /// 截图翻译贴图的备份文件名主干：原贴图已保存为 `<stem>-s`，翻译完成后另存 `<stem>-t`。
    backup_stem: Option<String>,
    /// 绘图撤销 / 重做历史（截图转贴图时接手原会话历史；贴图关闭后清除并释放）。
    history: EditHistory,
    /// 鼠标穿透：开启后点击/滚轮穿透贴图落到下层窗口（右键菜单可从贴图工具栏打开关闭）。
    penetrate: bool,
    /// 水平翻转 / 垂直翻转 / 顺时针旋转（0/90/180/270）。
    flip_h: bool,
    flip_v: bool,
    rotation: u16,
    /// 旋转/翻转后的离屏像素缓存（与 comp/image 同分辨率，方向按变换结果）。
    xf: Option<Dib>,
}

impl Pin {
    fn has_transform(&self) -> bool {
        self.flip_h || self.flip_v || self.rotation % 360 != 0
    }

    /// 变换后的图像像素尺寸（未缩放）。
    fn transformed_dims(&self, w: i32, h: i32) -> (i32, i32) {
        if self.rotation % 180 == 90 {
            (h, w)
        } else {
            (w, h)
        }
    }

    /// 原图像素坐标 → 变换后显示像素坐标（未缩放）。
    fn map_img_to_disp(&self, x: i32, y: i32) -> (i32, i32) {
        let (w, h) = (self.image.w, self.image.h);
        let bx = if self.flip_h { w - 1 - x } else { x };
        let by = if self.flip_v { h - 1 - y } else { y };
        match self.rotation % 360 {
            90 => (h - 1 - by, bx),
            180 => (w - 1 - bx, h - 1 - by),
            270 => (by, w - 1 - bx),
            _ => (bx, by),
        }
    }

    /// 变换后显示像素坐标（未缩放）→ 原图像素坐标。
    fn map_disp_to_img(&self, dx: i32, dy: i32) -> (i32, i32) {
        let (w, h) = (self.image.w, self.image.h);
        let (bx, by) = match self.rotation % 360 {
            90 => (dy, h - 1 - dx),
            180 => (w - 1 - dx, h - 1 - dy),
            270 => (w - 1 - dy, dx),
            _ => (dx, dy),
        };
        let x = if self.flip_h { w - 1 - bx } else { bx };
        let y = if self.flip_v { h - 1 - by } else { by };
        (x, y)
    }

    fn map_img_rect_to_disp(&self, r: Rect) -> Rect {
        let pts = [
            self.map_img_to_disp(r.x, r.y),
            self.map_img_to_disp(r.right(), r.y),
            self.map_img_to_disp(r.right(), r.bottom()),
            self.map_img_to_disp(r.x, r.bottom()),
        ];
        let x0 = pts.iter().map(|p| p.0).min().unwrap_or(0);
        let x1 = pts.iter().map(|p| p.0).max().unwrap_or(x0);
        let y0 = pts.iter().map(|p| p.1).min().unwrap_or(0);
        let y1 = pts.iter().map(|p| p.1).max().unwrap_or(y0);
        Rect::new(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
    }

    /// 窗口内局部像素（以缩放后的显示图左上角为原点）→ 原图像素坐标。
    fn disp_px_to_img(&self, px_in_img: f32, py_in_img: f32) -> (i32, i32) {
        let sc = self.scale.max(0.01);
        let dx = (px_in_img / sc).floor() as i32;
        let dy = (py_in_img / sc).floor() as i32;
        let (w, h) = self.transformed_dims(self.image.w, self.image.h);
        self.map_disp_to_img(dx.clamp(0, w - 1), dy.clamp(0, h - 1))
    }

    /// 构建/复用旋转翻转后的离屏像素缓存。
    fn ensure_xf(&mut self) {
        self.ensure_comp();
        if !self.has_transform() {
            self.xf = None;
            return;
        }
        let (w, h) = (self.image.w, self.image.h);
        let (dw, dh) = self.transformed_dims(w, h);
        if let Some(d) = &self.xf {
            if d.w == dw && d.h == dh {
                return;
            }
        }
        let Some(mut out) = Dib::new_uninit(dw, dh) else {
            return;
        };
        {
            let src: &[u32] = match &self.comp {
                Some(c) if c.w == w && c.h == h => c.px(),
                _ => &self.image.px,
            };
            let dst = out.px_mut();
            for dy in 0..dh {
                for dx in 0..dw {
                    let (bx, by) = match self.rotation % 360 {
                        90 => (dy, h - 1 - dx),
                        180 => (w - 1 - dx, h - 1 - dy),
                        270 => (w - 1 - dy, dx),
                        _ => (dx, dy),
                    };
                    let sx = if self.flip_h { w - 1 - bx } else { bx };
                    let sy = if self.flip_v { h - 1 - by } else { by };
                    let sx = sx.clamp(0, w - 1) as usize;
                    let sy = sy.clamp(0, h - 1) as usize;
                    dst[(dy * dw + dx) as usize] = src[sy * w as usize + sx];
                }
            }
        }
        self.xf = Some(out);
    }

    /// 当前可见图像（含标注与旋转/翻转效果），用于保存与复制。
    fn render_image(&mut self) -> ImageBuf {
        self.ensure_xf();
        if self.has_transform() {
            if let Some(x) = &self.xf {
                return x.to_image();
            }
        }
        self.ensure_comp();
        match &self.comp {
            Some(c) => c.to_image(),
            None => (*self.image).clone(),
        }
    }

    fn snapshot(&self) -> EditSnapshot {
        EditSnapshot {
            objects: self.objects.clone(),
            next_number: self.next_number,
        }
    }

    fn restore(&mut self, snap: EditSnapshot) {
        self.objects = snap.objects;
        self.next_number = snap.next_number;
        self.comp_dirty = true;
        self.selected = None;
        self.text_edit = None;
        self.drag_obj = None;
        self.ocr_sel = None;
        self.ocr_dragging = false;
    }

    fn ensure_comp(&mut self) {
        if self.comp_dirty {
            if self.objects.is_empty() {
                self.comp = None;
            } else {
                let reused = match self.comp.as_mut() {
                    Some(dib)
                        if dib.w == self.image.w
                            && dib.h == self.image.h
                            && !self.objects.is_empty() =>
                    {
                        crate::annot::compose_into(dib, &self.image, &self.objects);
                        true
                    }
                    _ => false,
                };
                if !reused {
                    self.comp = compose(&self.image, &self.objects);
                }
            }
            self.comp_dirty = false;
            self.xf = None;
        }
    }

    fn save_current(
        &mut self,
        path: &std::path::Path,
        format: SaveFormat,
        quality: u32,
    ) -> Result<(), String> {
        let img = self.render_image();
        img.save_image(path, format, quality)
    }

    fn copy_current_to_clipboard(&mut self) -> Option<(i32, i32)> {
        let img = self.render_image();
        if img.copy_to_clipboard() {
            Some((img.w, img.h))
        } else {
            None
        }
    }

    fn qr_current(&mut self) -> Option<String> {
        self.ensure_comp();
        match &self.comp {
            Some(c) => {
                let img = c.to_image();
                crate::qr::decode(&img)
            }
            None => crate::qr::decode(&self.image),
        }
    }
}

/// 排版后的一行中文译文（原图像素坐标）：`x,y` 为文字左上角，`w,h` 为实测文字尺寸，`fs` 为字号。
#[derive(Clone, Debug)]
struct TranslatedLine {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    fs: i32,
    text: String,
}

/// 一个原文段落（单行或按位置合并出的多行）的译文排版块：
/// `cover` 为覆盖原文的背景区域，`lines` 为按原文位置重新断行后的中文行，
/// `sources` 为被替换的原 OCR 行下标。
#[derive(Clone, Debug)]
struct TranslatedBlock {
    cover_x: i32,
    cover_y: i32,
    cover_w: i32,
    cover_h: i32,
    bg: u32,
    fg: u32,
    lines: Vec<TranslatedLine>,
    sources: Vec<usize>,
}

/// 贴图翻译后台任务结果：同时携带 OCR 结果与排版后的译文块。
struct PinTranslateDone {
    ocr: crate::ocr::OcrDoc,
    blocks: Vec<TranslatedBlock>,
}

/// 把 OCR 行内各词按 `space_before` 拼成整行文本。
fn ocr_line_text(line: &crate::ocr::OcrLine) -> String {
    let mut buf = String::new();
    for (wi, w) in line.words.iter().enumerate() {
        if !buf.is_empty() && line.space_before.get(wi).copied().unwrap_or(false) {
            buf.push(' ');
        }
        buf.push_str(&w.text);
    }
    buf
}

/// 在原行包围盒外侧采样背景色，并按亮度选择对比度足够的前景色。
fn sample_line_colors(img: &ImageBuf, x0: i32, y0: i32, x1: i32, y1: i32) -> (u32, u32) {
    let mut sum = (0u64, 0u64, 0u64);
    let mut count = 0u64;
    let mut push = |x: i32, y: i32| {
        if x < 0 || y < 0 || x >= img.w || y >= img.h {
            return;
        }
        let c = img.get(x, y);
        let (r, g, b) = crate::gdi::channels(c);
        sum.0 += r as u64;
        sum.1 += g as u64;
        sum.2 += b as u64;
        count += 1;
    };
    for d in 2..=5 {
        let ya = y0 - d;
        let yb = y1 + d;
        let mut x = (x0 - d).max(0);
        let xend = (x1 + d).min(img.w - 1);
        while x <= xend {
            push(x, ya);
            push(x, yb);
            x += 1;
        }
        let xa = x0 - d;
        let xb = x1 + d;
        let mut y = y0.max(0);
        let yend = (y1.min(img.h - 1)).max(-1);
        while y <= yend {
            push(xa, y);
            push(xb, y);
            y += 1;
        }
    }
    if count == 0 {
        return (rgb(0x1E2430), rgb(0xF5F8FC));
    }
    let r = (sum.0 / count) as u8;
    let g = (sum.1 / count) as u8;
    let b = (sum.2 / count) as u8;
    let bg = rgb(((r as u32) << 16) | ((g as u32) << 8) | b as u32);
    let lum = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
    let fg = if lum > 140.0 {
        rgb(0x1D2129)
    } else {
        rgb(0xF5F8FC)
    };
    (bg, fg)
}

/// 单个段落最多合并的 OCR 行数，避免整页文字被并成一块。
const MAX_PARAGRAPH_LINES: usize = 8;

/// OCR 行按空间位置归并出的段落（成员为 `ocr.lines` 下标，从上到下）。
struct OcrParagraph {
    lines: Vec<usize>,
}

fn ocr_line_bounds(line: &crate::ocr::OcrLine) -> Option<(i32, i32, i32, i32)> {
    let (x0, y0, x1, y1) = line.bounds();
    if x1 > x0 && y1 > y0 {
        Some((x0, y0, x1, y1))
    } else {
        None
    }
}

fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0x20000..=0x2FFFF
    )
}

fn is_fullwidth_punct(c: char) -> bool {
    matches!(
        c,
        '，' | '。'
            | '、'
            | '；'
            | '：'
            | '！'
            | '？'
            | '（'
            | '）'
            | '《'
            | '》'
            | '【'
            | '】'
            | '「'
            | '」'
            | '『'
            | '』'
            | '“'
            | '”'
            | '‘'
            | '’'
            | '…'
            | '—'
            | '～'
            | '·'
    )
}

fn is_closing_punct(c: char) -> bool {
    matches!(
        c,
        '，' | '。'
            | '、'
            | '；'
            | '：'
            | '！'
            | '？'
            | '）'
            | '》'
            | '】'
            | '」'
            | '』'
            | '”'
            | '’'
            | '…'
            | '—'
            | '～'
            | '·'
            | ','
            | '.'
            | ';'
            | ':'
            | '!'
            | '?'
            | ')'
            | ']'
            | '}'
    )
}

fn is_opening_punct(c: char) -> bool {
    matches!(
        c,
        '（' | '《' | '【' | '「' | '『' | '“' | '‘' | '(' | '[' | '{'
    )
}

/// 判断该 OCR 行是否像新段落的开始（项目符号、短横线、有序编号）。
fn starts_new_paragraph(text: &str) -> bool {
    let t = text.trim_start();
    let Some(first) = t.chars().next() else {
        return false;
    };
    if matches!(
        first,
        '•' | '·'
            | '●'
            | '◦'
            | '▪'
            | '■'
            | '□'
            | '◆'
            | '◇'
            | '➤'
            | '✓'
            | '✔'
            | '★'
            | '☆'
            | '*'
    ) {
        return true;
    }
    if first == '-' {
        let mut it = t.chars();
        it.next();
        return it.next().is_none_or(|c| c.is_whitespace());
    }
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if (1..=3).contains(&digits) {
        let mut it = t.chars().skip(digits);
        match it.next() {
            Some('.') | Some(')') | Some('、') => {
                return it.next().is_none_or(|c| c.is_whitespace() || c == '、');
            }
            _ => {}
        }
    }
    false
}

/// OCR 识别完成后按原位文字位置把相邻行归并成段落：
/// 垂直行距接近、高度一致、同一列且左缘基本对齐的连续行视为同一段落。
fn group_ocr_paragraphs(ocr: &crate::ocr::OcrDoc, texts: &[String]) -> Vec<OcrParagraph> {
    let mut candidates: Vec<usize> = Vec::new();
    for (i, line) in ocr.lines.iter().enumerate() {
        if ocr_line_bounds(line).is_some() {
            candidates.push(i);
        }
    }
    candidates.sort_by_key(|&i| {
        let (x0, y0, x1, y1) = ocr_line_bounds(&ocr.lines[i]).unwrap();
        (y0, x0, x1, y1)
    });
    let mut paras: Vec<OcrParagraph> = Vec::new();
    for &idx in &candidates {
        let (x0, y0, x1, y1) = ocr_line_bounds(&ocr.lines[idx]).unwrap();
        let cur_h = (y1 - y0).max(1);
        let cur_text = texts.get(idx).map(|t| t.as_str()).unwrap_or("");
        let mut best: Option<(i32, usize)> = None;
        if !starts_new_paragraph(cur_text) {
            for (pi, p) in paras.iter().enumerate() {
                if p.lines.len() >= MAX_PARAGRAPH_LINES {
                    continue;
                }
                let last = *p.lines.last().unwrap();
                let Some((px0, py0, px1, py1)) = ocr_line_bounds(&ocr.lines[last]) else {
                    continue;
                };
                let ph = (py1 - py0).max(1);
                let avg_h = (ph + cur_h) as f32 * 0.5;
                // 字号/字高相近
                let ratio = cur_h as f32 / ph as f32;
                if !(0.72..=1.39).contains(&ratio) {
                    continue;
                }
                // 位于上一行正下方且行距接近正文行距
                let vgap = y0 - py1;
                let top_delta = y0 - py0;
                if vgap < -(avg_h * 0.25) as i32 || vgap > (avg_h * 0.7).round() as i32 {
                    continue;
                }
                if top_delta < (avg_h * 0.35) as i32 || top_delta > (avg_h * 2.0) as i32 {
                    continue;
                }
                // 水平方向重叠且左缘对齐（同一列，避免跨栏误并）
                let overlap = x1.min(px1) - x0.max(px0);
                let min_w = (x1 - x0).min(px1 - px0).max(1);
                if (overlap as f32) < (min_w as f32) * 0.5 {
                    continue;
                }
                if (x0 - px0).abs() > (avg_h * 1.4) as i32 {
                    continue;
                }
                if best.is_none_or(|(g, _)| vgap < g) {
                    best = Some((vgap, pi));
                }
            }
        }
        if let Some((_, pi)) = best {
            paras[pi].lines.push(idx);
        } else {
            paras.push(OcrParagraph { lines: vec![idx] });
        }
    }
    paras
}

/// 拼接段落各行为整段文本：行尾连字符断词直接合并，其余以单空格连接（中日韩之间不补空格）。
fn join_paragraph_text(parts: &[String]) -> String {
    let mut out = String::new();
    for raw in parts {
        let part = raw.trim();
        if part.is_empty() {
            continue;
        }
        if !out.is_empty() {
            let prev = out.chars().last().unwrap();
            let prev_before = out.chars().rev().nth(1);
            let next = part.chars().next().unwrap();
            if prev == '-'
                && prev_before.is_some_and(|c| c.is_ascii_alphanumeric())
                && next.is_ascii_alphanumeric()
            {
                out.pop();
            } else if !(is_cjk(prev) && is_cjk(next)) {
                out.push(' ');
            }
        }
        out.push_str(part);
    }
    out
}

/// 规范化译文文本：压缩空白、去除中文之间与全角标点旁的空格，
/// 并把中文语境中的半角标点转为全角（保留数字/英文/URL 中的半角点）。
fn normalize_translation_text(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = collapsed.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    for (i, &c) in chars.iter().enumerate() {
        let prev_kept = out.iter().rev().copied().find(|ch| *ch != ' ');
        let next = chars[i + 1..].iter().copied().find(|ch| *ch != ' ');
        if c == ' ' {
            let prev_cjk = prev_kept.is_some_and(is_cjk);
            let next_ascii_punct = matches!(next, Some(',' | '?' | '!' | ':' | ';' | '.'));
            let drop_space = match (prev_kept, next) {
                (None, _) | (_, None) => true,
                (Some(p), Some(n)) => {
                    (is_cjk(p) && is_cjk(n))
                        || is_fullwidth_punct(p)
                        || is_fullwidth_punct(n)
                        || (prev_cjk && next_ascii_punct)
                }
            };
            if !drop_space && out.last() != Some(&' ') {
                out.push(' ');
            }
            continue;
        }
        let prev_cjk = prev_kept.is_some_and(is_cjk);
        let next_cjk = next.is_some_and(is_cjk);
        let mapped = match c {
            ',' | '?' | '!' | ';' if prev_cjk || next_cjk => Some(match c {
                ',' => '，',
                '?' => '？',
                '!' => '！',
                _ => '；',
            }),
            ':' if prev_cjk || next_cjk => Some('：'),
            '.' if prev_cjk
                && next != Some('.')
                && !next.is_some_and(|n| n.is_ascii_alphanumeric()) =>
            {
                Some('。')
            }
            _ => None,
        };
        out.push(mapped.unwrap_or(c));
    }
    while out.last() == Some(&' ') {
        out.pop();
    }
    out.into_iter().collect()
}

/// 折行分词：连续 ASCII 词作为整体，CJK/全角字符逐字成词，空白记为单个空格。
fn wrap_tokens(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut latin = String::new();
    for c in text.chars() {
        if c.is_whitespace() {
            if !latin.is_empty() {
                out.push(std::mem::take(&mut latin));
            }
            if !out.last().is_some_and(|t| t == " ") {
                out.push(" ".to_string());
            }
        } else if c.is_ascii() {
            latin.push(c);
        } else {
            if !latin.is_empty() {
                out.push(std::mem::take(&mut latin));
            }
            out.push(c.to_string());
        }
    }
    if !latin.is_empty() {
        out.push(latin);
    }
    out
}

fn measure_w(hdc: *mut c_void, text: &str, fs: i32, weight: i32) -> i32 {
    crate::gdi::measure_text(hdc, text, fs, weight).0
}

/// 按最大宽度为译文断行：中文逐字可断、英文单词整体不拆；
/// 逗号/句号等闭合标点不置行首（允许轻微悬挂），开括号/开引号不留行尾。
fn wrap_translated_text(
    hdc: *mut c_void,
    text: &str,
    fs: i32,
    max_w: i32,
    weight: i32,
) -> Vec<String> {
    let text = normalize_translation_text(text);
    if text.is_empty() {
        return Vec::new();
    }
    let max_w = max_w.max(1);
    let tokens = wrap_tokens(&text);
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for tok in tokens {
        if tok == " " {
            if !cur.is_empty() && !cur.ends_with(' ') {
                cur.push(' ');
            }
            continue;
        }
        let cand = format!("{cur}{tok}");
        if measure_w(hdc, cand.trim_end(), fs, weight) <= max_w {
            cur = cand;
            continue;
        }
        if cur.trim().is_empty() {
            // 单个词宽于整行：按字符硬切
            let mut piece = String::new();
            for c in tok.chars() {
                let mut test = piece.clone();
                test.push(c);
                if measure_w(hdc, &test, fs, weight) > max_w && !piece.is_empty() {
                    lines.push(std::mem::take(&mut piece));
                }
                piece.push(c);
            }
            cur = piece;
            continue;
        }
        if tok.chars().count() == 1 && tok.chars().next().is_some_and(is_closing_punct) {
            // 标点不落行首，悬挂在上一行末尾
            cur = cand;
            continue;
        }
        // 行尾开括号/开引号随内容一起移到下一行
        let mut carry = String::new();
        loop {
            let trimmed = cur.trim_end();
            let Some(last) = trimmed.chars().last() else {
                break;
            };
            if !is_opening_punct(last) {
                break;
            }
            let new_len = trimmed.len() - last.len_utf8();
            carry.insert(0, last);
            cur.truncate(new_len);
            while cur.ends_with(' ') {
                cur.pop();
            }
        }
        let line = cur.trim().to_string();
        if !line.is_empty() {
            lines.push(line);
        }
        cur = format!("{carry}{tok}");
    }
    let last = cur.trim().to_string();
    if !last.is_empty() {
        lines.push(last);
    }
    lines
}

/// 按原文段落的位置与尺寸优化中文排版并生成译文块：
/// - 以原文行高推算统一字号，按段落宽度重新断行；
/// - 多行段落左对齐到原文左缘，各中文行落在对应原行的垂直位置；
/// - 单行标签在原文框内水平/垂直居中；放不下时逐级缩小字号，尽量不超出原段落区域。
fn layout_translated_block(
    hdc: *mut c_void,
    image: &ImageBuf,
    ocr: &crate::ocr::OcrDoc,
    para: &OcrParagraph,
    translation: &str,
) -> Option<TranslatedBlock> {
    let text = normalize_translation_text(translation);
    if text.is_empty() {
        return None;
    }
    let mut members: Vec<(i32, i32, i32, i32)> = para
        .lines
        .iter()
        .filter_map(|&i| ocr.lines.get(i).and_then(ocr_line_bounds))
        .collect();
    if members.is_empty() {
        return None;
    }
    members.sort_by_key(|m| (m.1, m.0, m.2, m.3));
    let k = members.len();
    let single = k == 1;
    let bx0 = members.iter().map(|m| m.0).min().unwrap();
    let by0 = members.iter().map(|m| m.1).min().unwrap();
    let bx1 = members.iter().map(|m| m.2).max().unwrap();
    let by1 = members.iter().map(|m| m.3).max().unwrap();
    let bw = bx1 - bx0;
    let bh = by1 - by0;
    if bw <= 0 || bh <= 0 {
        return None;
    }
    let mut hs: Vec<i32> = members.iter().map(|m| (m.3 - m.1).max(1)).collect();
    hs.sort_unstable();
    let med_h = hs[hs.len() / 2];
    let max_h = *hs.last().unwrap();
    let base_fs = ((med_h as f32) * 0.78).round().clamp(10.0, 96.0) as i32;
    let weight = 600;

    // 先在原文行高对应字号下断行；行数或高度放不下时逐级缩小字号。
    let mut fs = base_fs;
    let wrapped: Vec<String> = loop {
        let wrapped = wrap_translated_text(hdc, &text, fs, bw, weight);
        if wrapped.is_empty() {
            return None;
        }
        let th = crate::gdi::measure_text(hdc, &wrapped[0], fs, weight).1;
        let tol = ((fs as f32) * 0.65).round() as i32;
        let width_ok = wrapped
            .iter()
            .all(|l| measure_w(hdc, l, fs, weight) <= bw + tol);
        let lines_ok = if single {
            wrapped.len() == 1
        } else {
            wrapped.len() <= k
        };
        let height_ok = th <= max_h + 2;
        if (lines_ok && height_ok && width_ok) || fs <= 8 {
            break wrapped;
        }
        fs -= 1;
    };
    let dims: Vec<(i32, i32)> = wrapped
        .iter()
        .map(|l| crate::gdi::measure_text(hdc, l, fs, weight))
        .collect();
    let (bg, fg) = sample_line_colors(image, bx0, by0, bx1, by1);
    let n = wrapped.len();
    let mut out: Vec<TranslatedLine> = Vec::with_capacity(n);

    if single && n == 1 {
        // 单行标签：保持原框内居中
        let (x0, y0, x1, y1) = members[0];
        let (tw, th) = dims[0];
        let tx = x0 + ((x1 - x0 - tw) / 2).max(0);
        let ty = y0 + ((y1 - y0 - th) / 2).max(0);
        out.push(TranslatedLine {
            x: tx,
            y: ty,
            w: tw.max(1),
            h: th.max(1),
            fs,
            text: wrapped[0].clone(),
        });
    } else if n <= k {
        // 段落：左对齐原文左缘，第 i 行落在第 i 个原行的垂直位置
        for (i, (line, (tw, th))) in wrapped.iter().zip(dims.iter()).enumerate() {
            let (x0, y0, _x1, y1) = if single { members[0] } else { members[i] };
            let slot_h = (y1 - y0).max(1);
            let tx = if single { x0 } else { bx0 };
            let ty = y0 + ((slot_h - *th) / 2).max(0);
            out.push(TranslatedLine {
                x: tx,
                y: ty,
                w: (*tw).max(1),
                h: (*th).max(1),
                fs,
                text: line.clone(),
            });
        }
    } else {
        // 罕见回退：字号已缩到最小仍多于原文行数，按紧排行距向下排并扩展覆盖区
        let pitch = dims[0].1.max(1) + 1;
        for (i, (line, (tw, th))) in wrapped.iter().zip(dims.iter()).enumerate() {
            out.push(TranslatedLine {
                x: bx0,
                y: by0 + i as i32 * pitch,
                w: (*tw).max(1),
                h: (*th).max(1),
                fs,
                text: line.clone(),
            });
        }
    }

    // 覆盖区域：原文段落并集（略微外扩盖住抗锯齿边缘），并纳入排版后文字的越界部分
    let mut cx0 = bx0 - 2;
    let mut cy0 = by0 - 1;
    let mut cx1 = bx1 + 2;
    let mut cy1 = by1 + 1;
    for l in &out {
        cx0 = cx0.min(l.x - 1);
        cy0 = cy0.min(l.y - 1);
        cx1 = cx1.max(l.x + l.w + 1);
        cy1 = cy1.max(l.y + l.h + 1);
    }
    cx0 = cx0.clamp(0, image.w);
    cy0 = cy0.clamp(0, image.h);
    cx1 = cx1.clamp(cx0, image.w);
    cy1 = cy1.clamp(cy0, image.h);
    if cx1 <= cx0 || cy1 <= cy0 {
        return None;
    }
    Some(TranslatedBlock {
        cover_x: cx0,
        cover_y: cy0,
        cover_w: cx1 - cx0,
        cover_h: cy1 - cy0,
        bg,
        fg,
        lines: out,
        sources: para.lines.clone(),
    })
}

/// 将译文块绘制到 DC：`scale` 为贴图缩放比，`(img_x, img_y)` 为图像在 DC 中的左上角。
fn paint_translated_blocks(
    hdc: *mut c_void,
    blocks: &[TranslatedBlock],
    scale: f32,
    img_x: i32,
    img_y: i32,
) {
    let sc = scale.max(0.01);
    for b in blocks {
        let cover = Rect::new(
            img_x + (b.cover_x as f32 * sc).round() as i32,
            img_y + (b.cover_y as f32 * sc).round() as i32,
            ((b.cover_w as f32 * sc).round() as i32).max(1),
            ((b.cover_h as f32 * sc).round() as i32).max(1),
        );
        crate::gdi::fill_rect(hdc, cover, b.bg);
        for l in &b.lines {
            let x = img_x + (l.x as f32 * sc).round() as i32;
            let y = img_y + (l.y as f32 * sc).round() as i32;
            let fs = ((l.fs as f32 * sc).round() as i32).clamp(6, 400);
            crate::gdi::text_at(hdc, x, y, &l.text, fs, b.fg, 600);
        }
    }
}

/// 在原文字位置绘制译文（排版在 OCR 完成后已按原文位置优化）。
fn paint_pin_translation(hdc: *mut c_void, pin: &Pin, g: &PinGeom) {
    if !pin.show_translate || pin.has_transform() {
        return;
    }
    let Some(blocks) = pin.translated.as_ref() else {
        return;
    };
    paint_translated_blocks(hdc, blocks, pin.scale, g.img_x, g.img_y);
}

/// 离屏渲染翻译后的贴图（原图像素 + 原位译文覆盖，1:1 比例，无边框/选区），
/// 用于截图翻译备份 `<stem>-t` 文件。
fn render_translated_pin_image(pin: &Pin) -> Option<ImageBuf> {
    if pin.image.w <= 0 || pin.image.h <= 0 {
        return None;
    }
    let dib = match &pin.comp {
        Some(comp) => {
            let out = Dib::new_uninit(comp.w, comp.h)?;
            crate::gdi::blit_between(&out, 0, 0, comp, 0, 0, comp.w, comp.h);
            out
        }
        None => Dib::from_image(&pin.image)?,
    };
    if let Some(blocks) = pin.translated.as_ref() {
        if !blocks.is_empty() {
            paint_translated_blocks(dib.hdc, blocks, 1.0, 0, 0);
        }
    }
    Some(dib.to_image())
}

/// 截图翻译贴图未下载模型时：仅在被贴图中央居中显示下载提示。
fn paint_pin_translate_hint(hdc: *mut c_void, pin: &Pin, g: &PinGeom) {
    if !pin.translate_hint || g.disp_w <= 0 || g.disp_h <= 0 {
        return;
    }
    let msg = "未下载翻译模型，请到设置中下载";
    let mut fs = ((g.disp_h as f32 * 0.1).round() as i32).clamp(12, 20);
    let (tw, th) = loop {
        let (tw, th) = crate::gdi::measure_text(hdc, msg, fs, 600);
        if (tw <= g.disp_w - 16 && th <= g.disp_h - 10) || fs <= 10 {
            break (tw, th);
        }
        fs -= 1;
    };
    let pw = (tw + 24).min(g.disp_w);
    let ph = (th + 16).min(g.disp_h);
    let px = g.img_x + (g.disp_w - pw) / 2;
    let py = g.img_y + (g.disp_h - ph) / 2;
    crate::gdi::round_rect(
        hdc,
        Rect::new(px, py, pw, ph),
        6,
        Some(rgb(0x161C28)),
        Some((rgb(0x3A4A66), 1)),
    );
    crate::gdi::text_at(
        hdc,
        px + ((pw - tw) / 2).max(0),
        py + ((ph - th) / 2).max(0),
        msg,
        fs,
        rgb(0xF5F8FC),
        600,
    );
}

/// 把排版后的一行译文转成 OCR 行：直接使用排版阶段实测的文本位置与尺寸。
fn translated_ocr_line(l: &TranslatedLine) -> Option<crate::ocr::OcrLine> {
    let text = l.text.trim();
    if text.is_empty() || l.w <= 0 || l.h <= 0 {
        return None;
    }
    Some(crate::ocr::OcrLine {
        words: vec![crate::ocr::OcrWord {
            text: text.to_string(),
            x: l.x,
            y: l.y,
            w: l.w,
            h: l.h,
        }],
        space_before: vec![false],
    })
}

/// 合成「翻译后画面」的 OCR 文本层：被翻译段落覆盖的原 OCR 行替换为排版后的中文行，
/// 未被翻译（保持原样显示）的行沿用原 OCR 词语与位置，等价于识别翻译后渲染出的图片。
fn build_translate_ocr(
    orig: &crate::ocr::OcrDoc,
    blocks: &[TranslatedBlock],
) -> crate::ocr::OcrDoc {
    let mut doc = crate::ocr::OcrDoc::default();
    let mut replaced: Vec<Option<usize>> = vec![None; orig.lines.len()];
    for (bi, b) in blocks.iter().enumerate() {
        for &li in &b.sources {
            if li < orig.lines.len() {
                replaced[li] = Some(bi);
            }
        }
    }
    let mut emitted = vec![false; blocks.len()];
    for (li, line) in orig.lines.iter().enumerate() {
        match replaced[li] {
            Some(bi) => {
                if !emitted[bi] {
                    emitted[bi] = true;
                    for tl in &blocks[bi].lines {
                        if let Some(ol) = translated_ocr_line(tl) {
                            doc.lines.push(ol);
                        }
                    }
                }
            }
            None => {
                if !line.words.is_empty() {
                    doc.lines.push(line.clone());
                }
            }
        }
    }
    doc
}

/// 当前显示画面状态对应的 OCR 文本层：显示译文时使用译文文本层（识别翻译后的画面），
/// 显示原图时使用原图 OCR 结果。
fn active_ocr_doc<'a>(
    ocr: &'a Option<crate::ocr::OcrDoc>,
    translate_ocr: &'a Option<crate::ocr::OcrDoc>,
    show_translate: bool,
) -> Option<&'a crate::ocr::OcrDoc> {
    if show_translate {
        if let Some(doc) = translate_ocr.as_ref() {
            if !doc.is_empty() {
                return Some(doc);
            }
        }
    }
    ocr.as_ref()
}

fn pin_active_ocr(pin: &Pin) -> Option<&crate::ocr::OcrDoc> {
    active_ocr_doc(&pin.ocr, &pin.translate_ocr, pin.show_translate)
}

/// OCR 文字选择可用：指针工具、未叠加标注、菜单开启且当前画面有非空识别结果。
/// 标注与文字选择互斥，避免选区高亮盖住用户刚画的标注。
fn pin_ocr_active(pin: &Pin) -> bool {
    pin.tool == Tool::Pointer
        && pin.objects.is_empty()
        && pin.ocr_visible
        && pin_active_ocr(pin).is_some_and(|d| !d.is_empty())
}

fn ocr_sel_ordered(sel: OcrSelect) -> (TextPos, TextPos) {
    if sel.anchor <= sel.focus {
        (sel.anchor, sel.focus)
    } else {
        (sel.focus, sel.anchor)
    }
}

fn ocr_line_bounds_f(line: &crate::ocr::OcrLine) -> (f32, f32, f32, f32) {
    let (x0, y0, x1, y1) = line.bounds();
    (x0 as f32, y0 as f32, x1 as f32, y1 as f32)
}

/// 行内按横坐标定位字符边界（词间取最近词边界，词内按字符等分）。
fn ocr_line_pos(li: usize, line: &crate::ocr::OcrLine, x: f32) -> TextPos {
    let mut best = TextPos {
        line: li,
        word: 0,
        ch: 0,
    };
    let mut best_dist = f32::INFINITY;
    for (wi, w) in line.words.iter().enumerate() {
        let n = w.text.chars().count();
        if n == 0 {
            continue;
        }
        let wx0 = w.x as f32;
        let wx1 = wx0 + w.w.max(1) as f32;
        if x >= wx0 && x <= wx1 {
            let frac = (x - wx0) / (wx1 - wx0);
            let ch = ((frac * n as f32).round() as usize).min(n);
            return TextPos {
                line: li,
                word: wi,
                ch,
            };
        }
        let (d, pos) = if x < wx0 {
            (
                wx0 - x,
                TextPos {
                    line: li,
                    word: wi,
                    ch: 0,
                },
            )
        } else {
            (
                x - wx1,
                TextPos {
                    line: li,
                    word: wi,
                    ch: n,
                },
            )
        };
        if d < best_dist {
            best_dist = d;
            best = pos;
        }
    }
    best
}

/// 严格命中：光标落在某行文字附近才命中（用于开始选择与 I 型光标）。
fn ocr_hit_strict(doc: &crate::ocr::OcrDoc, ix: f32, iy: f32) -> Option<TextPos> {
    let mut best: Option<(f32, usize)> = None;
    for (li, line) in doc.lines.iter().enumerate() {
        if line.words.is_empty() {
            continue;
        }
        let (x0, y0, x1, y1) = ocr_line_bounds_f(line);
        let lh = (y1 - y0).max(1.0);
        if iy < y0 - lh * 0.40 || iy > y1 + lh * 0.40 {
            continue;
        }
        if ix < x0 - lh * 0.70 || ix > x1 + lh * 0.70 {
            continue;
        }
        let dy = if iy < y0 {
            y0 - iy
        } else if iy > y1 {
            iy - y1
        } else {
            0.0
        };
        if best.is_none_or(|(d, _)| dy < d) {
            best = Some((dy, li));
        }
    }
    let (_, li) = best?;
    Some(ocr_line_pos(li, &doc.lines[li], ix))
}

/// 拖拽选择中的就近定位：不要求落在文字上，按最近行与最近字符边界钳制。
fn ocr_hit_nearest(doc: &crate::ocr::OcrDoc, ix: f32, iy: f32) -> Option<TextPos> {
    let mut best: Option<(f32, usize)> = None;
    for (li, line) in doc.lines.iter().enumerate() {
        if line.words.is_empty() {
            continue;
        }
        let (x0, y0, x1, y1) = ocr_line_bounds_f(line);
        let dy = if iy < y0 {
            y0 - iy
        } else if iy > y1 {
            iy - y1
        } else {
            0.0
        };
        let dx = if ix < x0 {
            x0 - ix
        } else if ix > x1 {
            ix - x1
        } else {
            0.0
        };
        let score = dy + dx * 0.05;
        if best.is_none_or(|(s, _)| score < s) {
            best = Some((score, li));
        }
    }
    let (_, li) = best?;
    Some(ocr_line_pos(li, &doc.lines[li], ix))
}

/// 某词在选区内的字符区间 `[lo, hi)`；未选中返回 `(0, 0)`。
fn ocr_word_sel_range(
    li: usize,
    wi: usize,
    n: usize,
    sel: Option<(TextPos, TextPos)>,
) -> (usize, usize) {
    let Some((a, b)) = sel else {
        return (0, 0);
    };
    let w_start = TextPos {
        line: li,
        word: wi,
        ch: 0,
    };
    let w_end = TextPos {
        line: li,
        word: wi,
        ch: n,
    };
    if b <= w_start || a >= w_end {
        return (0, 0);
    }
    let lo = if a.line == li && a.word == wi {
        a.ch.min(n)
    } else {
        0
    };
    let hi = if b.line == li && b.word == wi {
        b.ch.min(n)
    } else {
        n
    };
    if hi > lo { (lo, hi) } else { (0, 0) }
}

/// 提取选区文本：跨行以换行连接，词间按间隙启发式补空格。
fn ocr_selected_text(doc: &crate::ocr::OcrDoc, sel: OcrSelect) -> String {
    let (a, b) = ocr_sel_ordered(sel);
    if a == b || doc.lines.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    let last_line = b.line.min(doc.lines.len() - 1);
    for li in a.line..=last_line {
        let Some(line) = doc.lines.get(li) else {
            continue;
        };
        let mut buf = String::new();
        for (wi, word) in line.words.iter().enumerate() {
            let chars: Vec<char> = word.text.chars().collect();
            let n = chars.len();
            if n == 0 {
                continue;
            }
            let w_start = TextPos {
                line: li,
                word: wi,
                ch: 0,
            };
            let w_end = TextPos {
                line: li,
                word: wi,
                ch: n,
            };
            if b <= w_start || a >= w_end {
                continue;
            }
            let lo = if a.line == li && a.word == wi {
                a.ch.min(n)
            } else {
                0
            };
            let hi = if b.line == li && b.word == wi {
                b.ch.min(n)
            } else {
                n
            };
            if lo >= hi {
                continue;
            }
            if !buf.is_empty() && line.space_before.get(wi).copied().unwrap_or(false) {
                buf.push(' ');
            }
            for c in &chars[lo..hi] {
                buf.push(*c);
            }
        }
        if !buf.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&buf);
        }
    }
    out
}

/// OCR 选区高亮：不重绘也不修改原图像素，仅在选中字符范围上叠加半透明主题色；
/// 高亮裁剪到图像显示区域内，不越出图像覆盖边框或工具栏。
fn paint_ocr_selection(buf: &mut Dib, pin: &Pin, g: &PinGeom) {
    if !pin_ocr_active(pin) {
        return;
    }
    let (Some(doc), Some(sel)) = (pin_active_ocr(pin), pin.ocr_sel) else {
        return;
    };
    let (a, b) = ocr_sel_ordered(sel);
    let sc = pin.scale.max(0.01);
    let clip = Rect::new(g.img_x, g.img_y, g.disp_w, g.disp_h);
    // 先等待上方 GDI 贴图落盘，再在像素上做半透明混合
    buf.flush();
    let (w, h) = (buf.w, buf.h);
    let px = buf.px_mut();
    for (li, line) in doc.lines.iter().enumerate() {
        for (wi, word) in line.words.iter().enumerate() {
            let n = word.text.chars().count();
            if n == 0 {
                continue;
            }
            let (lo, hi) = ocr_word_sel_range(li, wi, n, Some((a, b)));
            if hi <= lo {
                continue;
            }
            let ix = word.x + ((lo as f32 / n as f32) * word.w as f32).round() as i32;
            let iw = (((hi - lo) as f32 / n as f32) * word.w as f32)
                .round()
                .max(1.0) as i32;
            let d = pin.map_img_rect_to_disp(Rect::new(ix, word.y, iw, word.h.max(1)));
            let hx0 = g.img_x + (d.x as f32 * sc).round() as i32;
            let hy0 = g.img_y + (d.y as f32 * sc).round() as i32;
            let hw = (d.w as f32 * sc).round().max(1.0) as i32;
            let hh = (d.h as f32 * sc).round().max(1.0) as i32;
            let r = Rect::new(hx0, hy0, hw, hh).intersect(&clip);
            if r.w > 0 && r.h > 0 {
                crate::gdi::blend_rect(px, w, h, r, pin.accent, 0.38);
            }
        }
    }
}

struct PinGeom {
    win: Rect,
    img_x: i32,
    img_y: i32,
    disp_w: i32,
    disp_h: i32,
    bw: i32,
}

fn pin_disp(pin: &Pin) -> (i32, i32) {
    let (iw, ih) = pin.transformed_dims(pin.image.w, pin.image.h);
    let dw = ((iw as f32) * pin.scale).round().max(8.0) as i32;
    let dh = ((ih as f32) * pin.scale).round().max(8.0) as i32;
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
    let win_w = (dw + 2 * bw).max(20);
    let img_x = (win_w - dw) / 2;
    let img_y = bw;
    let win_h = 2 * bw + dh;
    PinGeom {
        win: Rect::new(pin.img_pos.0 - bw, pin.img_pos.1 - bw, win_w, win_h),
        img_x,
        img_y,
        disp_w: dw,
        disp_h: dh,
        bw,
    }
}

/// 贴图工具栏当前是否展开绘制二级设置栏（由选中的绘制工具决定，窗口尺寸与绘制保持一致）。
fn pin_toolbar_draw_active(pin: &Pin) -> bool {
    pin.tool.key().is_some()
}

/// 贴图工具栏窗口尺寸：仅一级工具栏，或向下扩展二级设置栏并按内容所需宽度加宽。
fn pin_toolbar_window_size(pin: &Pin) -> (i32, i32) {
    if pin_toolbar_draw_active(pin) {
        let w = PIN_TOOLBAR_BAR_W.max(paint::draw_bar_window_width(pin.tool.supports_line_style()));
        (w, PIN_TOOLBAR_H + paint::DRAW_BAR_EXTRA_H)
    } else {
        (PIN_TOOLBAR_BAR_W, PIN_TOOLBAR_H)
    }
}

/// 贴图工具栏窗口的屏幕位置：优先显示在贴图下方 6px，贴底时翻到贴图上方并夹在显示器范围内。
fn pin_toolbar_geom(g: &PinGeom, size: (i32, i32)) -> Rect {
    let (win_w, win_h) = size;
    let monitor = crate::gdi::monitor_rect_at(g.win.x + g.win.w / 2, g.win.y + g.win.h / 2);
    // 位置始终按一级工具栏尺寸计算：展开二级设置栏时窗口向右/向下扩展，
    // 不改变工具条本身的位置。
    let max_x = (monitor.right() - PIN_TOOLBAR_BAR_W - 6).max(monitor.x + 6);
    let x = (g.win.x + (g.win.w - PIN_TOOLBAR_BAR_W) / 2).clamp(monitor.x + 6, max_x);
    let max_y = (monitor.bottom() - PIN_TOOLBAR_H - 6).max(monitor.y + 6);
    let mut y = g.win.y + g.win.h + 6;
    if y > max_y {
        y = g.win.y - PIN_TOOLBAR_H - 6;
    }
    let y = y.clamp(monitor.y + 6, max_y);
    Rect::new(x, y, win_w, win_h)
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
    pin_toolbar_sync_window(pin, &g);
}

/// 工具栏是否可见：鼠标穿透时贴图本体不接收鼠标消息，工具栏必须保持可见，
/// 作为复制 / 保存 / 关闭贴图以及取消穿透的唯一操作入口。
fn pin_toolbar_visible(show_toolbar: bool, penetrate: bool) -> bool {
    show_toolbar || penetrate
}

/// 同步独立工具栏窗口的显示/隐藏与位置。
fn pin_toolbar_sync_window(pin: &Pin, g: &PinGeom) {
    if pin.tb_hwnd.is_null() {
        return;
    }
    if !pin_toolbar_visible(pin.show_toolbar, pin.penetrate) {
        unsafe {
            ShowWindow(pin.tb_hwnd, SW_HIDE);
        }
        return;
    }
    let tb = pin_toolbar_geom(g, pin_toolbar_window_size(pin));
    unsafe {
        SetWindowPos(
            pin.tb_hwnd,
            if pin.topmost {
                HWND_TOPMOST
            } else {
                ptr::null_mut()
            },
            tb.x,
            tb.y,
            tb.w,
            tb.h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

/// 切换鼠标穿透：设置 WS_EX_TRANSPARENT 让点击/滚轮落到下层窗口。
fn pin_apply_penetrate(pin: &Pin) {
    unsafe {
        let ex = GetWindowLongPtrW(pin.hwnd, GWL_EXSTYLE);
        let next = if pin.penetrate {
            ex | (WS_EX_TRANSPARENT as isize)
        } else {
            ex & !(WS_EX_TRANSPARENT as isize)
        };
        if next != ex {
            SetWindowLongPtrW(pin.hwnd, GWL_EXSTYLE, next);
            SetWindowPos(
                pin.hwnd,
                ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
            );
        }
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
    pin_toolbar_sync_window(pin, &g);
}

fn pin_toolbar_actions() -> Vec<(TbAction, Icon, &'static str)> {
    TOOLBAR_ACTIONS
        .iter()
        .filter(|(a, _, _)| {
            !matches!(
                a,
                TbAction::Pin
                    | TbAction::Gif
                    | TbAction::Video
                    | TbAction::LongShot
                    | TbAction::More
            )
        })
        .copied()
        .collect()
}

/// 工具栏窗口内各按钮的本地坐标。
fn pin_toolbar_items(bar: Rect) -> Vec<Rect> {
    let n = pin_toolbar_actions().len() as i32;
    let inner_w = n * 34 + (n - 1) * 2;
    let start = bar.x + (bar.w - inner_w) / 2;
    (0..n)
        .map(|i| Rect::new(start + i * 36, bar.y + (bar.h - 34) / 2, 34, 34))
        .collect()
}

fn pin_cmd_meta(cmd: PinCmd, m: &PinMenuState) -> (&'static str, &'static str, Option<bool>) {
    match cmd {
        PinCmd::Copy => ("复制", "Ctrl+C", None),
        PinCmd::SaveAs => ("另存为", "", None),
        PinCmd::ResetSize => ("重置大小", "", None),
        PinCmd::Ocr => ("OCR 文字选择", "", Some(m.ocr_on)),
        PinCmd::Translate => ("显示译文", "", Some(m.translate_on)),
        PinCmd::Toolbar => ("工具栏", "Space", Some(m.toolbar_on)),
        PinCmd::Border => ("边框", "", Some(m.border_on)),
        PinCmd::Topmost => ("置顶显示", "", Some(m.topmost_on)),
        PinCmd::Penetrate => ("鼠标穿透", "", Some(m.penetrate_on)),
        PinCmd::FlipH => ("水平翻转", "", Some(m.flip_h_on)),
        PinCmd::FlipV => ("垂直翻转", "", Some(m.flip_v_on)),
        PinCmd::Rotate90 => ("旋转 90°", "", Some(m.rotation == 90)),
        PinCmd::Rotate180 => ("旋转 180°", "", Some(m.rotation == 180)),
        PinCmd::Rotate270 => ("旋转 270°", "", Some(m.rotation == 270)),
        PinCmd::ResetFlip => ("重置翻转", "", None),
        PinCmd::ResetRotate => ("重置旋转", "", None),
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
    translate_panel: Option<translate_panel::TranslatePanel>,
    annotation: Option<annotation::Annotation>,
    accent: u32,
    shutting_down: bool,
    /// 右键退出进行中：等到右键抬起再关闭，并吞掉本次右键避免传递给下层窗口。
    right_exit: bool,
    /// 长截图模式窗口透明区域缓存（选区与预览图 / 两个按钮几何），变化时重建窗口区域。
    long_rgn_key: Option<[i32; 16]>,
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
            translate_panel: None,
            annotation: None,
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

    /// 估算截图引擎当前常驻内存（截图会话缓冲、贴图、录制缓冲等），字节。
    fn memory_estimate_bytes(&self) -> u64 {
        fn dib_bytes(d: &Dib) -> u64 {
            (d.w.max(0) as u64)
                .saturating_mul(d.h.max(0) as u64)
                .saturating_mul(4)
        }
        fn image_bytes(img: &ImageBuf) -> u64 {
            img.px.capacity() as u64 * std::mem::size_of::<u32>() as u64
        }
        // 线程、隐藏消息窗口与基础状态开销。
        let mut bytes: u64 = 1024 * 1024;
        if let Some(ann) = &self.annotation {
            bytes += dib_bytes(&ann.canvas)
                + ann.snapshot.as_ref().map_or(0, |v| v.capacity() as u64 * 4);
        }
        if let Some(s) = &self.session {
            bytes += image_bytes(&s.shot)
                + dib_bytes(&s.shot_dib)
                + dib_bytes(&s.dim_dib)
                + dib_bytes(&s.back);
            if let Some(d) = &s.dialog_bg {
                bytes += dib_bytes(d);
            }
            if let Some(d) = &s.mag_dib {
                bytes += dib_bytes(d);
            }
            if let Mode::Editing(edit) = &s.mode {
                bytes += image_bytes(&edit.base);
                if let Some(c) = &edit.comp {
                    bytes += dib_bytes(c);
                }
                bytes += edit.objects.capacity() as u64 * 96;
            }
        }
        for p in &self.pins {
            bytes += image_bytes(&p.image);
            if let Some(c) = &p.comp {
                bytes += dib_bytes(c);
            }
            if let Some(x) = &p.xf {
                bytes += dib_bytes(x);
            }
            bytes += p.objects.capacity() as u64 * 96;
            if let Some(t) = &p.translated {
                bytes += t.len() as u64 * 128;
            }
        }
        if let Some(rec) = &self.rec {
            match &rec.kind {
                RecKind::Gif(g) => bytes += g.memory_estimate_bytes() as u64,
                RecKind::Video(_) => bytes += 2 * 1024 * 1024,
            }
        }
        bytes
    }

    // ── 抓取生命周期 ──

    fn start_capture(&mut self, translate: bool, quick_pin: bool) {
        if self.shutting_down
            || self.session.is_some()
            || self.rec.is_some()
            || self.pending.is_some()
        {
            return;
        }
        let settings = self.shared.settings();
        if !translate && !quick_pin && !settings.capture_enabled {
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
            mag_dib: None,
            pending_action: None,
            long_finish: Rect::default(),
            long_cancel: Rect::default(),
            picking: false,
            surrogate: None,
            translate,
            quick_pin,
            long_menu: false,
            more_menu: false,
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
            // 在显示窗口前标记为非全屏窗口，避免 Shell 将覆盖层判定为全屏应用而自动开启“请勿打扰”
            let non_rude = wide("NonRudeHWND");
            SetPropW(
                hwnd,
                non_rude.as_ptr(),
                1 as windows_sys::Win32::Foundation::HANDLE,
            );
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
        if let Some(s) = self.session.as_mut() {
            if let Mode::Editing(edit) = &mut s.mode {
                edit.history.clear();
            }
        }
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
            if !pin.tb_hwnd.is_null() {
                invalidate(pin.tb_hwnd);
            }
        }
        // 已打开的标注工具栏 / 翻译面板跟随主题切换深浅配色。
        if let Some(ann) = self.annotation.as_mut() {
            ann.refresh_theme(&self.shared);
        }
        if let Some(panel) = self.translate_panel.as_mut() {
            panel.refresh_theme(&self.shared);
        }
    }

    // ── 消息处理 ──

    // ── 翻译工具面板 / 屏幕标注 ──

    fn toggle_translate_panel(&mut self) {
        if let Some(hwnd) = self.translate_panel.as_ref().map(|p| p.hwnd) {
            // 保留状态直到 WM_DESTROY 回调完成（负责保存面板几何），销毁后再清除。
            unsafe { DestroyWindow(hwnd) };
            self.translate_panel = None;
            return;
        }
        let eng_ptr = self as *mut Engine as *mut c_void;
        self.translate_panel = translate_panel::TranslatePanel::create(eng_ptr, &self.shared);
    }

    fn toggle_annotation(&mut self) {
        if let Some(hwnd) = self.annotation.as_ref().map(|a| a.hwnd) {
            // 先保留状态再销毁：WM_DESTROY 需要经由 engine 清理工具栏、保存标注备份并持久化位置，
            // 提前 take() 会导致工具栏窗口泄漏成无响应孤儿窗口。
            unsafe { DestroyWindow(hwnd) };
            self.annotation = None;
            return;
        }
        let eng_ptr = self as *mut Engine as *mut c_void;
        self.annotation = annotation::Annotation::create(eng_ptr, &self.shared);
    }

    fn on_translate_panel_msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let res = if let Some(panel) = self.translate_panel.as_mut() {
            if panel.hwnd == hwnd {
                panel.on_msg(hwnd, msg, wp, lp, &self.shared)
            } else {
                None
            }
        } else {
            None
        };
        match res {
            Some(r) => r,
            None => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }

    fn on_annotation_msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let res = if let Some(ann) = self.annotation.as_mut() {
            if ann.hwnd == hwnd {
                ann.on_overlay_msg(hwnd, msg, wp, lp, &self.shared)
            } else {
                None
            }
        } else {
            None
        };
        match res {
            Some(r) => r,
            None => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }

    fn on_annot_toolbar_msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if let Some(ann) = self.annotation.as_mut() {
            if ann.tb_hwnd == hwnd {
                if let Some(res) = ann.on_toolbar_msg(hwnd, msg, wp, lp, &self.shared) {
                    return res;
                }
            }
        }
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    fn on_annot_tip_msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if let Some(ann) = self.annotation.as_mut() {
            if ann.tip_hwnd == hwnd {
                if let Some(res) = ann.on_tip_msg(hwnd, msg, wp, lp) {
                    return res;
                }
            }
        }
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    fn on_ctrl_msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_APP_TRIGGER => {
                match wp {
                    1 => self.start_capture(true, false),
                    2 => self.start_capture(false, true),
                    3 => self.toggle_annotation(),
                    4 => self.toggle_translate_panel(),
                    _ => self.start_capture(false, false),
                }
                0
            }
            WM_APP_TRANSLATE_DONE => {
                let boxed = lp as *mut (u64, Result<Vec<String>, String>);
                if !boxed.is_null() {
                    let (seq, res) = unsafe { *Box::from_raw(boxed) };
                    if let Some(panel) = self.translate_panel.as_mut() {
                        panel.on_fallback_done(seq, res);
                    }
                }
                0
            }
            WM_APP_ANNOT_TEXT_COMMIT => {
                if let Some(ann) = self.annotation.as_mut() {
                    ann.commit_text(wp as u32 == 0x0D, &self.shared);
                }
                0
            }
            WM_APP_ANNOT_SAVE_DONE => 0,
            WM_APP_TRANSLATE_CLOSE => {
                let target = self.translate_panel.as_ref().map(|p| p.hwnd);
                if target == Some(wp as HWND) {
                    unsafe { DestroyWindow(wp as HWND) };
                    self.translate_panel = None;
                }
                0
            }
            WM_APP_PIN_FILE => {
                self.start_pin_image_job(false);
                0
            }
            WM_APP_PIN_LAST => {
                self.start_pin_image_job(true);
                0
            }
            WM_APP_PIN_IMAGE_DONE => {
                let kind = wp;
                let boxed = lp as *mut Option<ImageBuf>;
                if !boxed.is_null() {
                    let res = unsafe { *Box::from_raw(boxed) };
                    if let Some(img) = res {
                        self.pin_image_at_cursor(img, kind == 0);
                    }
                }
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
                            let ext = settings.save_format.ext();
                            dir.push(format!("{}.{ext}", timestamp_name()));
                            match pin.save_current(
                                &dir,
                                settings.save_format,
                                settings.save_quality,
                            ) {
                                Ok(()) => crate::engine_log(format!("pin saved {}", dir.display())),
                                Err(e) => crate::engine_log(format!("pin save failed: {e}")),
                            }
                        }
                    }
                }
                0
            }
            WM_APP_OCR_DONE => {
                let pin_hwnd = wp as HWND;
                let boxed = lp as *mut Result<crate::ocr::OcrDoc, String>;
                if !boxed.is_null() {
                    let res = unsafe { *Box::from_raw(boxed) };
                    match res {
                        Ok(doc) => {
                            let lines = doc.lines.len();
                            let chars: usize = doc
                                .lines
                                .iter()
                                .flat_map(|l| l.words.iter())
                                .map(|w| w.text.chars().count())
                                .sum();
                            if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) {
                                crate::engine_log(format!(
                                    "pin ocr done: {lines} lines {chars} chars"
                                ));
                                pin.ocr = Some(doc);
                                pin.ocr_sel = None;
                                pin.ocr_dragging = false;
                                let h = pin.hwnd;
                                invalidate(h);
                            }
                        }
                        Err(e) => crate::engine_log(format!("pin ocr failed: {e}")),
                    }
                }
                0
            }
            WM_APP_PIN_TRANSLATE_DONE => {
                let pin_hwnd = wp as HWND;
                let boxed = lp as *mut PinTranslateDone;
                if !boxed.is_null() {
                    let res = unsafe { *Box::from_raw(boxed) };
                    if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) {
                        crate::engine_log(format!(
                            "pin translate done: {} lines / {} blocks",
                            res.ocr.lines.len(),
                            res.blocks.len()
                        ));
                        let tr_doc = build_translate_ocr(&res.ocr, &res.blocks);
                        pin.ocr = Some(res.ocr);
                        pin.ocr_sel = None;
                        pin.ocr_dragging = false;
                        pin.translate_ocr = Some(tr_doc);
                        pin.translated = Some(res.blocks);
                        pin.show_translate = true;
                        // 备份翻译贴图：与既有的原贴图备份（`-s`）同主干，保存为 `<stem>-t`
                        if let Some(stem) = pin.backup_stem.clone() {
                            let settings = self.shared.settings();
                            if settings.backup_shot {
                                if let Some(timg) = render_translated_pin_image(pin) {
                                    backup_image_named(
                                        BACKUP_PIN_DIR,
                                        &stem,
                                        "-t",
                                        &timg,
                                        settings.save_format,
                                        settings.save_quality,
                                    );
                                }
                            }
                        }
                        let h = pin.hwnd;
                        invalidate(h);
                    }
                }
                0
            }
            WM_APP_SHOT_OCR_DONE => {
                let boxed = lp as *mut Result<crate::ocr::OcrDoc, String>;
                if !boxed.is_null() {
                    let res = unsafe { *Box::from_raw(boxed) };
                    if let Some(s) = self.session.as_mut() {
                        match res {
                            Ok(doc) => {
                                let text: String = doc
                                    .lines
                                    .iter()
                                    .map(ocr_line_text)
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                s.dialog = Some(Dialog::Ocr {
                                    text: Some(text),
                                    copied: false,
                                });
                            }
                            Err(e) => {
                                s.dialog = Some(Dialog::Message {
                                    title: "OCR 识别失败".into(),
                                    text: e,
                                });
                            }
                        }
                        s.dialog_bg = None;
                    }
                    invalidate(self.overlay);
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
            Action::Confirm => {
                if self.session.as_ref().is_some_and(|s| s.translate) {
                    // 截图翻译：点击「确定」立即转为贴图并开始原位翻译，不再二次确认。
                    self.do_pin(true);
                } else {
                    self.confirm_copy();
                }
            }
            Action::StartGif => self.start_gif_recording(),
            Action::StartVideo => self.start_video_recording(),
            Action::Pin => {
                let translate = self.session.as_ref().is_some_and(|s| s.translate);
                self.do_pin(translate);
            }
            Action::Download => self.do_download(),
            Action::Qr => self.do_qr(),
            Action::Ocr => self.do_shot_ocr(),
            Action::Translate => self.do_pin(true),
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

    /// 对当前选区合成图执行 OCR，结果通过 `WM_APP_SHOT_OCR_DONE` 回到覆盖层弹窗展示。
    fn do_shot_ocr(&mut self) {
        let Some(img) = self.current_image() else {
            return;
        };
        if let Some(s) = self.session.as_mut() {
            s.dialog = Some(Dialog::Ocr {
                text: None,
                copied: false,
            });
            s.dialog_bg = None;
        }
        invalidate(self.overlay);
        let ctrl = self.ctrl as isize;
        let spawned = std::thread::Builder::new()
            .name("wanx-shot-ocr".into())
            .spawn(move || {
                let res = crate::ocr::recognize(&img);
                let boxed = Box::into_raw(Box::new(res));
                unsafe {
                    PostMessageW(ctrl as HWND, WM_APP_SHOT_OCR_DONE, 0, boxed as isize);
                }
            });
        if let Err(e) = spawned {
            crate::engine_log(format!("shot ocr thread spawn failed: {e}"));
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

    fn do_pin(&mut self, translate: bool) {
        let Some((origin_x, origin_y, screen)) = self
            .session
            .as_ref()
            .and_then(|s| s.editing().map(|e| (e.origin.0, e.origin.1, s.screen)))
        else {
            return;
        };
        // 取走当前编辑底图与标注对象、序号及历史记录：贴图窗口接手历史，
        // 之后在贴图上仍可撤销 / 重做截图编辑阶段的绘图，关闭贴图时统一释放。
        let Some((base, objects, next_number, history)) =
            self.session.as_mut().and_then(|s| s.take_pin_state())
        else {
            return;
        };
        let sx = screen.x + origin_x;
        let sy = screen.y + origin_y;
        let settings = self.shared.settings();
        // 一次合成同时供贴图缓存、备份与 OCR 使用，避免重复整图绘制与复制映射。
        let composed = if objects.is_empty() {
            None
        } else {
            compose(&base, &objects)
        };
        let mut backup_stem: Option<String> = None;
        if settings.backup_shot {
            let backup_owned;
            let img: &ImageBuf = if let Some(c) = &composed {
                backup_owned = c.to_image();
                &backup_owned
            } else {
                &base
            };
            if translate {
                // 截图翻译贴图：原贴图保存为 `<stem>-s`，翻译完成后另存译文贴图 `<stem>-t`
                let dir = backup_dir(BACKUP_PIN_DIR);
                let stem = reserve_backup_stem(&dir, settings.save_format.ext());
                backup_image_named(
                    BACKUP_PIN_DIR,
                    &stem,
                    "-s",
                    img,
                    settings.save_format,
                    settings.save_quality,
                );
                backup_stem = Some(stem);
            } else {
                backup_image(
                    BACKUP_PIN_DIR,
                    img,
                    settings.save_format,
                    settings.save_quality,
                );
            }
        }
        let pin_ok = self.create_pin(
            base,
            composed,
            sx,
            sy,
            1.0,
            translate,
            backup_stem,
            objects,
            next_number,
            true,
            history,
        );
        self.close_overlay();
        // 贴图弹出后默认把焦点交给新贴图，便于直接使用贴图快捷键/工具栏。
        if pin_ok {
            if let Some(pin) = self.pins.last() {
                force_foreground(pin.hwnd);
            }
        }
    }

    /// 后台读取文件贴图（资源管理器选中图片）或上一个贴图（贴图历史最新图片）。
    fn start_pin_image_job(&mut self, last: bool) {
        if self.shutting_down {
            return;
        }
        let ctrl = self.ctrl as isize;
        let spawned = std::thread::Builder::new()
            .name("wanx-shot-pin-image".into())
            .spawn(move || {
                let img = if last {
                    load_latest_pin_history()
                } else {
                    // 按选中顺序尝试所有图片候选：首个图片可能损坏或无法解码，不应直接放弃；
                    // 解码本身按文件内容嗅探真实格式，兼容扩展名与实际编码不一致的图片。
                    crate::explorer::selected_file_paths()
                        .into_iter()
                        .filter(|p| p.is_file() && crate::explorer::is_image_path(p))
                        .find_map(|p| match ImageBuf::from_file(&p) {
                            Ok(img) => Some(img),
                            Err(e) => {
                                crate::engine_log(format!("pin image skip {}: {e}", p.display()));
                                None
                            }
                        })
                };
                let boxed = Box::into_raw(Box::new(img));
                unsafe {
                    PostMessageW(
                        ctrl as HWND,
                        WM_APP_PIN_IMAGE_DONE,
                        last as usize,
                        boxed as isize,
                    );
                }
            });
        if let Err(e) = spawned {
            crate::engine_log(format!("pin image job spawn failed: {e}"));
        }
    }

    /// 文件贴图 / 上一个贴图：等比缩小适配当前显示器工作区（小图不放大）并居中。
    fn pin_image_at_cursor(&mut self, image: ImageBuf, record_history: bool) {
        if image.w <= 0 || image.h <= 0 {
            return;
        }
        let border_w = self.shared.settings().border_width.clamp(1, 8) as i32;
        let (x, y, scale) = fit_pin_to_work_area(image.w, image.h, border_w);
        let ok = self.create_pin(
            image,
            None,
            x,
            y,
            scale,
            false,
            None,
            Vec::new(),
            1,
            record_history,
            EditHistory::default(),
        );
        if ok {
            // 文件贴图 / 上一个贴图弹出后默认让贴图窗口获得焦点，便于直接使用贴图快捷键。
            if let Some(pin) = self.pins.last() {
                force_foreground(pin.hwnd);
            }
        }
        crate::engine_log(format!("pin image at ({x},{y}) scale={scale} ok={ok}"));
    }

    #[allow(clippy::too_many_arguments)]
    fn create_pin(
        &mut self,
        image: ImageBuf,
        composed: Option<Dib>,
        x: i32,
        y: i32,
        scale: f32,
        translate: bool,
        backup_stem: Option<String>,
        objects: Vec<Anno>,
        next_number: u32,
        record_history: bool,
        history: EditHistory,
    ) -> bool {
        if image.w <= 0 || image.h <= 0 || image.w > 12000 || image.h > 12000 {
            return false;
        }
        if record_history {
            // 记录贴图历史：有标注合成图时保存合成结果，否则直接保存底图。
            match &composed {
                Some(c) => record_pin_history(&c.to_image()),
                None => record_pin_history(&image),
            }
        }
        let settings = self.shared.settings();
        let border_w = settings.border_width.clamp(1, 8) as i32;
        let ready = crate::translate::model_ready();
        let has_objects = !objects.is_empty();
        let image = Arc::new(image);
        // 贴图显示沿用原截图叠加标注后的画面；OCR 仅对实际需要识别的贴图准备画面，
        // 无标注时直接共享底图 Arc，避免额外整图复制。
        let need_ocr = !translate || ready;
        let ocr_image = if need_ocr {
            Some(match &composed {
                Some(c) => Arc::new(c.to_image()),
                None => image.clone(),
            })
        } else {
            None
        };
        let comp_dirty = has_objects && composed.is_none();
        let mut pin = Pin {
            hwnd: ptr::null_mut(),
            tb_hwnd: ptr::null_mut(),
            image,
            accent: self.accent,
            drag: None,
            img_pos: (x, y),
            scale,
            opacity: 255,
            focused: false,
            topmost: true,
            border_w,
            show_border: true,
            show_toolbar: false,
            tool: Tool::Pointer,
            objects,
            comp: composed,
            comp_dirty,
            drag_obj: None,
            selected: None,
            text_edit: None,
            next_number,
            hover_tb: None,
            draw_bar: paint::DrawBarLayout::default(),
            draw_hover: None,
            num_edit: None,
            ocr: None,
            ocr_visible: !translate || ready,
            ocr_sel: None,
            ocr_dragging: false,
            translated: None,
            show_translate: translate && ready,
            translate_ocr: None,
            translate_hint: translate && !ready,
            backup_stem,
            history,
            penetrate: false,
            flip_h: false,
            flip_v: false,
            rotation: 0,
            xf: None,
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
        // 独立悬浮工具栏窗口：初始隐藏，按空格切换显示在贴图下方
        let tb_class = wide(PINTOOL_CLASS);
        let tb_title = wide("WanxTools Pin Toolbar");
        let tb_hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
                tb_class.as_ptr(),
                tb_title.as_ptr(),
                WS_POPUP,
                0,
                0,
                PIN_TOOLBAR_BAR_W,
                PIN_TOOLBAR_H,
                ptr::null_mut(),
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        };
        if !tb_hwnd.is_null() {
            pin.tb_hwnd = tb_hwnd;
            unsafe {
                SetWindowLongPtrW(tb_hwnd, GWLP_USERDATA, self.self_ptr());
                SetLayeredWindowAttributes(tb_hwnd, KEY_COLOR, 255, LWA_COLORKEY);
                let _ = SetWindowDisplayAffinity(tb_hwnd, WDA_EXCLUDEFROMCAPTURE);
            }
        }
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
        if let Some(ocr_image) = ocr_image {
            if translate {
                self.spawn_pin_translate(hwnd, ocr_image);
            } else {
                self.spawn_pin_ocr(hwnd, ocr_image);
            }
        }
        true
    }

    /// 贴图后后台识别文字，结果通过 WM_APP_OCR_DONE 回到 UI 线程写入对应钉图。
    fn spawn_pin_ocr(&self, pin_hwnd: HWND, image: Arc<ImageBuf>) {
        let ctrl = self.ctrl as isize;
        let target = pin_hwnd as isize;
        let spawned = std::thread::Builder::new()
            .name("wanx-ocr".into())
            .spawn(move || {
                let res = crate::ocr::recognize(&image);
                let boxed = Box::into_raw(Box::new(res));
                unsafe {
                    PostMessageW(
                        ctrl as HWND,
                        WM_APP_OCR_DONE,
                        target as WPARAM,
                        boxed as isize,
                    );
                }
            });
        if let Err(e) = spawned {
            crate::engine_log(format!("pin ocr thread spawn failed: {e}"));
        }
    }

    /// 截图翻译贴图：后台 OCR 并逐行英译中，完成后通过 WM_APP_PIN_TRANSLATE_DONE 回写原位译文。
    fn spawn_pin_translate(&self, pin_hwnd: HWND, image: Arc<ImageBuf>) {
        let ctrl = self.ctrl as isize;
        let target = pin_hwnd as isize;
        let spawned = std::thread::Builder::new()
            .name("wanx-pin-translate".into())
            .spawn(move || {
                let ocr = match crate::ocr::recognize(&image) {
                    Ok(doc) => doc,
                    Err(e) => {
                        crate::engine_log(format!("pin translate ocr failed: {e}"));
                        crate::ocr::OcrDoc::default()
                    }
                };
                let texts: Vec<String> = ocr.lines.iter().map(ocr_line_text).collect();
                // 1) OCR 完成后先按原位文字位置把相邻行归并成段落
                let paras = group_ocr_paragraphs(&ocr, &texts);
                let para_texts: Vec<String> = paras
                    .iter()
                    .map(|p| {
                        let parts: Vec<String> =
                            p.lines.iter().map(|&i| texts[i].clone()).collect();
                        join_paragraph_text(&parts)
                    })
                    .collect();
                // 2) 整段送入翻译保留上下文，再按原段落位置重新排版中文
                let blocks: Vec<TranslatedBlock> = if para_texts.is_empty() {
                    Vec::new()
                } else {
                    match crate::translate::translate_lines(&para_texts) {
                        Ok(out) if out.len() == paras.len() => {
                            let measure = crate::gdi::Dib::new(8, 8);
                            let hdc = measure
                                .as_ref()
                                .map(|d| d.hdc)
                                .unwrap_or(std::ptr::null_mut());
                            let mut blocks = Vec::new();
                            if hdc.is_null() {
                                crate::engine_log("pin translate layout: no measure dc");
                            } else {
                                for ((para, orig), tr) in
                                    paras.iter().zip(para_texts.iter()).zip(out.iter())
                                {
                                    if tr.trim().is_empty() || tr.trim() == orig.trim() {
                                        continue;
                                    }
                                    if let Some(b) =
                                        layout_translated_block(hdc, image.as_ref(), &ocr, para, tr)
                                    {
                                        blocks.push(b);
                                    }
                                }
                            }
                            blocks
                        }
                        Ok(_) => Vec::new(),
                        Err(e) => {
                            crate::engine_log(format!("pin translate failed: {e}"));
                            Vec::new()
                        }
                    }
                };
                let done = Box::into_raw(Box::new(PinTranslateDone { ocr, blocks }));
                unsafe {
                    PostMessageW(
                        ctrl as HWND,
                        WM_APP_PIN_TRANSLATE_DONE,
                        target as WPARAM,
                        done as isize,
                    );
                }
            });
        if let Err(e) = spawned {
            crate::engine_log(format!("pin translate thread spawn failed: {e}"));
        }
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
        let Some(p) = self.pins.iter().find(|p| p.hwnd == pin_hwnd) else {
            return;
        };
        let (toolbar_on, border_on, topmost_on, ocr_on, translate_on, has_translate) = (
            p.show_toolbar,
            p.show_border,
            p.topmost,
            p.ocr_visible,
            p.show_translate,
            p.translated.is_some(),
        );
        let (penetrate_on, flip_h_on, flip_v_on, rotation) =
            (p.penetrate, p.flip_h, p.flip_v, p.rotation);
        let mut defs = vec![PinCmd::Copy, PinCmd::SaveAs, PinCmd::ResetSize, PinCmd::Ocr];
        if has_translate {
            defs.push(PinCmd::Translate);
        }
        defs.extend([
            PinCmd::Toolbar,
            PinCmd::Border,
            PinCmd::Topmost,
            PinCmd::Penetrate,
            PinCmd::FlipH,
            PinCmd::FlipV,
            PinCmd::Rotate90,
            PinCmd::Rotate180,
            PinCmd::Rotate270,
            PinCmd::ResetFlip,
            PinCmd::ResetRotate,
            PinCmd::Close,
        ]);
        let mut items: Vec<PinMenuItem> = Vec::new();
        let mut y = PIN_MENU_PAD;
        let sep_after = [
            defs.len().saturating_sub(11),
            defs.len().saturating_sub(7),
            defs.len().saturating_sub(1),
        ];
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
            if sep_after.contains(&(i + 1)) && i + 1 < defs.len() {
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
            ocr_on,
            translate_on,
            penetrate_on,
            flip_h_on,
            flip_v_on,
            rotation,
        });
    }

    fn pin_command(&mut self, pin_hwnd: HWND, cmd: PinCmd) {
        match cmd {
            PinCmd::Copy => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) {
                    if let Some((w, h)) = pin.copy_current_to_clipboard() {
                        crate::engine_log(format!("pin copied {w}x{h} to clipboard"));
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
            PinCmd::Ocr => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) {
                    pin.ocr_visible = !pin.ocr_visible;
                    pin.ocr_sel = None;
                    pin.ocr_dragging = false;
                    invalidate(pin.hwnd);
                }
            }
            PinCmd::Translate => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) {
                    pin.show_translate = !pin.show_translate;
                    pin.ocr_sel = None;
                    pin.ocr_dragging = false;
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
            PinCmd::Penetrate => {
                self.pin_commit_text(pin_hwnd, true);
                let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) else {
                    return;
                };
                pin.penetrate = !pin.penetrate;
                pin.drag = None;
                pin.ocr_dragging = false;
                if pin.drag_obj.take().is_some() {
                    pin.comp_dirty = true;
                    let cur = pin.snapshot();
                    pin.history.commit(&cur);
                }
                // 穿透后贴图窗口不再接收鼠标消息，强制保留独立工具栏：
                // 可复制 / 保存 / 关闭，右键菜单可取消鼠标穿透。
                pin.show_toolbar = pin_toolbar_visible(pin.show_toolbar, pin.penetrate);
                pin_apply_penetrate(pin);
                let g = pin_geometry(pin);
                pin_toolbar_sync_window(pin, &g);
                unsafe {
                    if GetCapture() == pin_hwnd {
                        ReleaseCapture();
                    }
                }
                let tb = pin.tb_hwnd;
                invalidate(pin_hwnd);
                if !tb.is_null() {
                    invalidate(tb);
                }
            }
            PinCmd::FlipH => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) {
                    pin.flip_h = !pin.flip_h;
                    pin.xf = None;
                    invalidate(pin.hwnd);
                }
            }
            PinCmd::FlipV => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) {
                    pin.flip_v = !pin.flip_v;
                    pin.xf = None;
                    invalidate(pin.hwnd);
                }
            }
            PinCmd::Rotate90 | PinCmd::Rotate180 | PinCmd::Rotate270 => {
                let deg = match cmd {
                    PinCmd::Rotate90 => 90,
                    PinCmd::Rotate180 => 180,
                    _ => 270,
                };
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) {
                    pin.rotation = deg;
                    pin.xf = None;
                    pin_sync_window(pin);
                    invalidate(pin.hwnd);
                }
            }
            PinCmd::ResetFlip => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) {
                    pin.flip_h = false;
                    pin.flip_v = false;
                    pin.xf = None;
                    invalidate(pin.hwnd);
                }
            }
            PinCmd::ResetRotate => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) {
                    pin.rotation = 0;
                    pin.xf = None;
                    pin_sync_window(pin);
                    invalidate(pin.hwnd);
                }
            }
            PinCmd::Close => unsafe {
                DestroyWindow(pin_hwnd);
            },
        }
    }

    fn pin_history_undo(&mut self, hwnd: HWND) {
        let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == hwnd) else {
            return;
        };
        let cur = pin.snapshot();
        if let Some(prev) = pin.history.undo(cur) {
            pin.restore(prev);
        }
    }

    fn pin_history_redo(&mut self, hwnd: HWND) {
        let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == hwnd) else {
            return;
        };
        let cur = pin.snapshot();
        if let Some(next) = pin.history.redo(cur) {
            pin.restore(next);
        }
    }

    fn pin_toggle_toolbar(&mut self, pin_hwnd: HWND) {
        if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) {
            // 鼠标穿透时工具栏是唯一可操作入口，不允许隐藏。
            pin.show_toolbar = pin_toolbar_visible(!pin.show_toolbar, pin.penetrate);
            pin.hover_tb = None;
            let g = pin_geometry(pin);
            pin_toolbar_sync_window(pin, &g);
            if !pin.tb_hwnd.is_null() {
                invalidate(pin.tb_hwnd);
            }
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
        let cur = pin.snapshot();
        pin.history.commit(&cur);
        invalidate(hwnd);
    }

    fn pin_lbutton_down(&mut self, hwnd: HWND, x: i32, y: i32) {
        if self.pin_index(hwnd).is_none() {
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
        // OCR 文字层：按住文字开始拖选（优先于拖动窗口）；点击图像空白则清除旧选区并照常拖动
        if in_img && tool == Tool::Pointer && pin_ocr_active(&self.pins[idx]) {
            let (ox, oy) = self.pins[idx].disp_px_to_img(ix as f32, iy as f32);
            let hit = pin_active_ocr(&self.pins[idx])
                .and_then(|doc| ocr_hit_strict(doc, ox as f32, oy as f32));
            if let Some(pos) = hit {
                let pin = &mut self.pins[idx];
                pin.ocr_sel = Some(OcrSelect {
                    anchor: pos,
                    focus: pos,
                });
                pin.ocr_dragging = true;
                pin.selected = None;
                unsafe {
                    SetCapture(hwnd);
                }
                invalidate(hwnd);
                return;
            }
            if self.pins[idx].ocr_sel.take().is_some() {
                invalidate(hwnd);
            }
        }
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
        let (px, py) = self.pins[idx].disp_px_to_img(ix as f32, iy as f32);
        let pin = &mut self.pins[idx];
        // 贴图标注绘制 / 擦除前记录历史
        let before = pin.snapshot();
        pin.history.record(before);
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
                let cur = pin.snapshot();
                pin.history.commit(&cur);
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
            // 画笔仅用于屏幕标注工具栏，贴图工具栏未提供该入口
            Tool::Brush => {}
            Tool::Pointer => {}
        }
        invalidate(hwnd);
    }

    fn pin_mouse_move(&mut self, hwnd: HWND, x: i32, y: i32) {
        let Some(idx) = self.pin_index(hwnd) else {
            return;
        };
        if self.pins[idx].ocr_dragging {
            let pin = &mut self.pins[idx];
            let g = pin_geometry(pin);
            let (ox, oy) = pin.disp_px_to_img((x - g.img_x) as f32, (y - g.img_y) as f32);
            let mut changed = false;
            let doc = active_ocr_doc(&pin.ocr, &pin.translate_ocr, pin.show_translate);
            if let (Some(sel), Some(doc)) = (pin.ocr_sel.as_mut(), doc) {
                if let Some(pos) = ocr_hit_nearest(doc, ox as f32, oy as f32) {
                    if sel.focus != pos {
                        sel.focus = pos;
                        changed = true;
                    }
                }
            }
            if changed {
                invalidate(hwnd);
            }
            return;
        }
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
        let Some(drag) = pin.drag_obj else {
            return;
        };
        let (px, py) = pin.disp_px_to_img((x - g.img_x) as f32, (y - g.img_y) as f32);
        let mut changed = false;
        match drag {
            PinDrag::Creating(oi) => {
                if let Some(obj) = pin.objects.get_mut(oi) {
                    match &mut obj.kind {
                        AnnoKind::Rect { p0, p1 } | AnnoKind::Ellipse { p0, p1 } => {
                            let mut nx = px;
                            let mut ny = py;
                            if shift_down() {
                                let (dx, dy) = (px - p0.0, py - p0.1);
                                let size = dx.abs().max(dy.abs());
                                nx = p0.0 + if dx < 0 { -size } else { size };
                                ny = p0.1 + if dy < 0 { -size } else { size };
                            }
                            *p1 = (nx, ny);
                            changed = true;
                        }
                        AnnoKind::Line { p1, .. } | AnnoKind::Arrow { p1, .. } => {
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
                    // 穿透状态下点击工具按钮意味着要操作贴图，自动退出穿透恢复鼠标交互。
                    if pin.penetrate {
                        pin.penetrate = false;
                        pin_apply_penetrate(pin);
                    }
                    pin.tool = if pin.tool == t { Tool::Pointer } else { t };
                    pin.selected = None;
                    pin.drag_obj = None;
                    pin.ocr_sel = None;
                    pin.ocr_dragging = false;
                    pin.num_edit = None;
                    pin.draw_hover = None;
                    let g = pin_geometry(pin);
                    pin_toolbar_sync_window(pin, &g);
                    invalidate(hwnd);
                    if !pin.tb_hwnd.is_null() {
                        invalidate(pin.tb_hwnd);
                    }
                }
            }
            TbAction::Confirm => self.pin_command(hwnd, PinCmd::Copy),
            TbAction::Download => self.pin_command(hwnd, PinCmd::SaveAs),
            TbAction::Close => unsafe {
                DestroyWindow(hwnd);
            },
            TbAction::Qr => {
                let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == hwnd) else {
                    return;
                };
                if let Some(text) = pin.qr_current() {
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
                        if pin.drag_obj.take().is_some() {
                            pin.comp_dirty = true;
                            let cur = pin.snapshot();
                            pin.history.commit(&cur);
                        }
                        pin.ocr_dragging = false;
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
                let mut copy_text: Option<String> = None;
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == hwnd) {
                    if pin.ocr_dragging {
                        // 结束拖选：非空选区直接复制到剪贴板
                        pin.ocr_dragging = false;
                        let doc = active_ocr_doc(&pin.ocr, &pin.translate_ocr, pin.show_translate);
                        if let (Some(sel), Some(doc)) = (pin.ocr_sel, doc) {
                            let text = ocr_selected_text(doc, sel);
                            if !text.is_empty() {
                                copy_text = Some(text);
                            }
                        }
                    } else {
                        pin.drag = None;
                        if pin.drag_obj.take().is_some() {
                            pin.comp_dirty = true;
                            let cur = pin.snapshot();
                            pin.history.commit(&cur);
                        }
                    }
                }
                if let Some(text) = copy_text {
                    let n = text.chars().count();
                    if copy_text_to_clipboard(&text) {
                        crate::engine_log(format!("pin ocr copied {n} chars"));
                    }
                }
                unsafe {
                    ReleaseCapture();
                }
                invalidate(hwnd);
                0
            }
            WM_CAPTURECHANGED => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == hwnd) {
                    pin.drag = None;
                    if pin.drag_obj.take().is_some() {
                        pin.comp_dirty = true;
                        let cur = pin.snapshot();
                        pin.history.commit(&cur);
                    }
                    pin.ocr_dragging = false;
                }
                0
            }
            WM_MOUSEWHEEL => {
                let delta = ((wp >> 16) & 0xffff) as i16 as i32;
                self.pin_wheel(hwnd, delta);
                0
            }
            WM_KEYDOWN => {
                let vk = wp as u32;
                let ctrl = (unsafe { GetKeyState(0x11) } as u16 & 0x8000) != 0;
                if ctrl && (vk == 0x5A || vk == 0x59) {
                    // 文字编辑中先提交当前文字，再执行撤销 / 重做
                    self.pin_commit_text(hwnd, true);
                    let shift = (unsafe { GetKeyState(0x10) } as u16 & 0x8000) != 0;
                    if vk == 0x5A && !shift {
                        self.pin_history_undo(hwnd);
                    } else {
                        self.pin_history_redo(hwnd);
                    }
                    invalidate(hwnd);
                    return 0;
                }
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
                match vk {
                    0x1B => {
                        let mut cleared = false;
                        if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == hwnd) {
                            if pin.ocr_dragging || pin.ocr_sel.is_some() {
                                pin.ocr_dragging = false;
                                pin.ocr_sel = None;
                                cleared = true;
                                invalidate(hwnd);
                            }
                        }
                        if !cleared {
                            unsafe {
                                DestroyWindow(hwnd);
                            }
                        }
                    }
                    0x20 => self.pin_toggle_toolbar(hwnd),
                    0x43 if ctrl => {
                        let selected = self.pins.iter().find(|p| p.hwnd == hwnd).and_then(|p| {
                            if !pin_ocr_active(p) {
                                return None;
                            }
                            let sel = p.ocr_sel?;
                            let doc = pin_active_ocr(p)?;
                            let text = ocr_selected_text(doc, sel);
                            if text.is_empty() { None } else { Some(text) }
                        });
                        if let Some(text) = selected {
                            let n = text.chars().count();
                            if copy_text_to_clipboard(&text) {
                                crate::engine_log(format!("pin ocr copied {n} chars"));
                            }
                        } else {
                            self.pin_command(hwnd, PinCmd::Copy);
                        }
                    }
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
                if let Some(p) = self.pins.iter_mut().find(|p| p.hwnd == hwnd) {
                    if !p.tb_hwnd.is_null() {
                        let tb = p.tb_hwnd;
                        p.tb_hwnd = ptr::null_mut();
                        unsafe {
                            DestroyWindow(tb);
                        }
                    }
                }
                if !self.shutting_down {
                    // 关闭贴图：清除并释放该贴图的编辑历史，再从列表移除（drop 其余内容）
                    for p in self.pins.iter_mut().filter(|p| p.hwnd == hwnd) {
                        p.history.clear();
                    }
                    self.pins.retain(|p| p.hwnd != hwnd);
                }
                0
            }
            WM_SETCURSOR => {
                let Some(pin) = self.pins.iter().find(|p| p.hwnd == hwnd) else {
                    return 1;
                };
                let cross = pin.tool != Tool::Pointer;
                let mut over_ocr = pin.ocr_dragging;
                if !over_ocr && !cross && pin_ocr_active(pin) {
                    let mut pt = POINT { x: 0, y: 0 };
                    unsafe {
                        GetCursorPos(&mut pt);
                        ScreenToClient(hwnd, &mut pt);
                    }
                    let g = pin_geometry(pin);
                    let (ox, oy) =
                        pin.disp_px_to_img((pt.x - g.img_x) as f32, (pt.y - g.img_y) as f32);
                    over_ocr = pin_active_ocr(pin)
                        .is_some_and(|doc| ocr_hit_strict(doc, ox as f32, oy as f32).is_some());
                }
                let cursor = if over_ocr {
                    IDC_IBEAM
                } else if cross {
                    IDC_CROSS
                } else {
                    IDC_HAND
                };
                unsafe {
                    let cur = LoadCursorW(ptr::null_mut(), cursor);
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
        self.pins[idx].ensure_xf();
        let pin = &self.pins[idx];
        let g = pin_geometry(pin);
        if g.win.w <= 0 || g.win.h <= 0 {
            return;
        }
        // 双缓冲离屏绘制后一次性 BitBlt 到窗口，避免缩放/重绘时逐块刷新造成闪烁
        let Some(mut buf) = Dib::new(g.win.w, g.win.h) else {
            return;
        };
        let hdc = buf.hdc;
        let accent = pin.accent | 0xFF00_0000;
        crate::gdi::fill_rect(hdc, Rect::new(0, 0, g.win.w, g.win.h), rgb(0x0B0E14));
        if pin.has_transform() {
            if let Some(x) = &pin.xf {
                crate::gdi::stretch_dib_pixels(
                    hdc,
                    g.img_x,
                    g.img_y,
                    g.disp_w,
                    g.disp_h,
                    x.px().as_ptr() as *const std::ffi::c_void,
                    x.w,
                    x.h,
                    0,
                    0,
                    x.w,
                    x.h,
                );
            }
        } else {
            match &pin.comp {
                Some(c) => crate::gdi::stretch_dib_pixels(
                    hdc,
                    g.img_x,
                    g.img_y,
                    g.disp_w,
                    g.disp_h,
                    c.px().as_ptr() as *const std::ffi::c_void,
                    c.w,
                    c.h,
                    0,
                    0,
                    c.w,
                    c.h,
                ),
                None => crate::gdi::stretch_dib(
                    hdc,
                    g.img_x,
                    g.img_y,
                    g.disp_w,
                    g.disp_h,
                    &pin.image,
                    0,
                    0,
                    pin.image.w,
                    pin.image.h,
                ),
            }
        }
        // 截图翻译贴图：在原文位置原位绘制译文（可在右键菜单切换回原文）
        paint_pin_translation(hdc, pin, &g);
        // 未下载翻译模型：贴图中央仅显示下载提示
        paint_pin_translate_hint(hdc, pin, &g);
        // OCR 选区高亮：原图像素保持不变，仅在拖选时叠加半透明主题色
        paint_ocr_selection(&mut buf, pin, &g);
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
        // 钉图工具栏由独立悬浮窗口绘制（贴图下方），贴图窗口内不再绘制
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let real = BeginPaint(hwnd, &mut ps);
            crate::gdi::blit_dib(real, 0, 0, g.win.w, g.win.h, &buf, 0, 0);
            EndPaint(hwnd, &ps);
        }
    }

    /// 贴图工具栏窗口本地布局：主工具栏 + 可选的绘制二级设置栏（显示在主工具栏下方）。
    fn pin_toolbar_layout(&self, pin: &Pin) -> (Rect, Rect, paint::DrawBarLayout) {
        let (win_w, win_h) = pin_toolbar_window_size(pin);
        let win = Rect::new(0, 0, win_w, win_h);
        // 一级工具栏靠左，二级设置栏与之一并左对齐（窗口向右加宽）。
        let bar = Rect::new(0, 0, PIN_TOOLBAR_BAR_W, PIN_TOOLBAR_H);
        let dl = match pin.tool.key() {
            Some(_) => {
                let tb = ToolbarLayout {
                    bar,
                    items: [Rect::default(); 18],
                    valid: true,
                };
                paint::draw_bar_layout_at(win, &tb, true, pin.tool.supports_line_style(), false)
            }
            None => paint::DrawBarLayout::default(),
        };
        (win, bar, dl)
    }

    /// 绘制独立悬浮的贴图工具栏窗口（本地坐标 0,0 为窗口左上角）。
    fn paint_pin_toolbar(&mut self, hwnd: HWND) {
        let Some(pin) = self.pins.iter().find(|p| p.tb_hwnd == hwnd) else {
            return;
        };
        let (win, bar, dl) = self.pin_toolbar_layout(pin);
        let items = pin_toolbar_items(bar);
        let actions = pin_toolbar_actions();
        let accent = pin.accent | 0xFF00_0000;
        let style = pin
            .tool
            .key()
            .map(|k| self.shared.settings().draw_style(k, accent))
            .unwrap_or_default();
        let hover = pin.draw_hover.clone();
        let num_edit = pin.num_edit.clone();
        let pin_idx = self.pins.iter().position(|p| p.tb_hwnd == hwnd);
        let p = self.shared.palette();
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            crate::gdi::fill_rect(hdc, win, rgb(0xFF00FF));
            crate::gdi::round_rect(hdc, bar, 9, Some(p.panel), Some((p.border, 1)));
            let on_accent = crate::theme::ShotPalette::on_accent(accent);
            for (i, (act, icon, _)) in actions.iter().enumerate() {
                let r = items[i];
                let active =
                    matches!(act, TbAction::Tool(t) if *t == pin.tool && *t != Tool::Pointer);
                let hov = pin.hover_tb == Some(i);
                if active {
                    crate::gdi::round_rect(hdc, r, 7, Some(accent), None);
                    draw_icon(hdc, r.x + r.w / 2, r.y + r.h / 2, *icon, on_accent);
                } else if hov {
                    crate::gdi::round_rect(hdc, r, 7, Some(p.chip_hover), None);
                    draw_icon(hdc, r.x + r.w / 2, r.y + r.h / 2, *icon, p.text);
                } else {
                    draw_icon(hdc, r.x + r.w / 2, r.y + r.h / 2, *icon, p.icon);
                }
            }
            paint::draw_draw_bar(
                hdc,
                &dl,
                &style,
                num_edit.as_ref(),
                hover.as_ref(),
                accent,
                &p,
            );
            EndPaint(hwnd, &ps);
        }
        if let Some(idx) = pin_idx {
            self.pins[idx].draw_bar = dl;
        }
    }

    fn pin_toolbar_hover(&mut self, hwnd: HWND, x: i32, y: i32) {
        let Some(pin) = self.pins.iter().find(|p| p.tb_hwnd == hwnd) else {
            return;
        };
        let (_, bar, dl) = self.pin_toolbar_layout(pin);
        let items = pin_toolbar_items(bar);
        let hov = items.iter().position(|r| r.contains(x, y));
        let dh = paint::draw_hit(&dl, x, y);
        let Some(pin) = self.pins.iter_mut().find(|p| p.tb_hwnd == hwnd) else {
            return;
        };
        if pin.hover_tb != hov || pin.draw_hover != dh {
            pin.hover_tb = hov;
            pin.draw_hover = dh;
            invalidate(hwnd);
        }
    }

    fn pin_toolbar_click_at(&mut self, hwnd: HWND, x: i32, y: i32) {
        let Some(pin) = self.pins.iter().find(|p| p.tb_hwnd == hwnd) else {
            return;
        };
        let (_, bar, dl) = self.pin_toolbar_layout(pin);
        let items = pin_toolbar_items(bar);
        let actions = pin_toolbar_actions();
        let pin_hwnd = pin.hwnd;
        if let Some(hit) = paint::draw_hit(&dl, x, y) {
            self.pin_handle_draw_hit(hwnd, pin_hwnd, hit);
            return;
        }
        if let Some(i) = items.iter().position(|r| r.contains(x, y)) {
            self.pin_toolbar_click(pin_hwnd, actions[i].0);
        }
    }

    /// 贴图工具栏绘制设置栏点击（与截图工具栏共享样式配置，无需另建配置）。
    fn pin_handle_draw_hit(&mut self, tb_hwnd: HWND, pin_hwnd: HWND, hit: paint::DrawHit) {
        use paint::DrawHit as H;
        let Some(key) = self
            .pins
            .iter()
            .find(|p| p.hwnd == pin_hwnd)
            .and_then(|p| p.tool.key())
        else {
            return;
        };
        let mut settings = self.shared.settings();
        let accent = self.accent;
        let mut style = settings.draw_style(key, accent);
        match hit {
            H::WidthDec => style.width = (style.width - 1.0).clamp(1.0, 60.0),
            H::WidthInc => style.width = (style.width + 1.0).clamp(1.0, 60.0),
            H::OpacityDec => style.opacity = style.opacity.saturating_sub(5),
            H::OpacityInc => style.opacity = (style.opacity + 5).min(100),
            H::Style(s) => style.style = s,
            H::Color(c) => style.color = c,
            H::WidthInput => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) {
                    pin.num_edit = Some(NumEdit {
                        field: NumField::Width,
                        text: format!("{}", style.width.round().max(1.0) as i32),
                        fresh: true,
                    });
                }
                unsafe {
                    SetFocus(tb_hwnd);
                }
                invalidate(tb_hwnd);
                return;
            }
            H::OpacityInput => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) {
                    pin.num_edit = Some(NumEdit {
                        field: NumField::Opacity,
                        text: format!("{}", style.opacity.min(100)),
                        fresh: true,
                    });
                }
                unsafe {
                    SetFocus(tb_hwnd);
                }
                invalidate(tb_hwnd);
                return;
            }
            H::Custom => {
                let initial = style.color;
                if let Some(color) = crate::gdi::choose_color(tb_hwnd, initial) {
                    style.color = color;
                } else {
                    return;
                }
            }
        }
        settings.set_draw_style(key, style, accent);
        self.shared.update_settings(settings.clone());
        if let Some(s) = self.session.as_mut() {
            s.settings = settings;
        }
        invalidate(tb_hwnd);
    }

    /// 提交贴图二级设置栏中的手动数值输入。
    fn pin_commit_num_edit(&mut self, tb_hwnd: HWND, pin_hwnd: HWND) {
        let Some((key, edit)) = self
            .pins
            .iter()
            .find(|p| p.hwnd == pin_hwnd)
            .and_then(|p| p.tool.key().map(|k| (k, p.num_edit.clone())))
        else {
            return;
        };
        let Some(edit) = edit else {
            return;
        };
        if let Ok(v) = edit.text.parse::<f32>() {
            let mut settings = self.shared.settings();
            let mut style = settings.draw_style(key, self.accent);
            match edit.field {
                NumField::Width => style.width = v.clamp(1.0, 60.0),
                NumField::Opacity => style.opacity = v.clamp(0.0, 100.0) as u32,
            }
            settings.set_draw_style(key, style, self.accent);
            self.shared.update_settings(settings.clone());
            if let Some(s) = self.session.as_mut() {
                s.settings = settings;
            }
        }
        if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd) {
            pin.num_edit = None;
        }
        invalidate(tb_hwnd);
    }

    fn pin_toolbar_on_char(&mut self, hwnd: HWND, code: u32) {
        let Some(pin) = self.pins.iter_mut().find(|p| p.tb_hwnd == hwnd) else {
            return;
        };
        if let Some(edit) = pin.num_edit.as_mut() {
            match code {
                8 => {
                    edit.text.pop();
                }
                27 => {
                    pin.num_edit = None;
                }
                c if c < 32 => {}
                c => {
                    if let Some(ch) = char::from_u32(c) {
                        if ch.is_ascii_digit() || ch == '.' {
                            if edit.fresh {
                                edit.text.clear();
                                edit.fresh = false;
                            }
                            if edit.text.len() < 4 {
                                edit.text.push(ch);
                            }
                        }
                    }
                }
            }
            invalidate(hwnd);
        }
    }

    fn on_pintool_msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let _ = wp;
        match msg {
            WM_MOUSEACTIVATE => 3,
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                self.paint_pin_toolbar(hwnd);
                0
            }
            WM_MOUSEMOVE => {
                self.pin_toolbar_hover(hwnd, lxor(lp), lyor(lp));
                0
            }
            WM_LBUTTONDOWN => {
                self.pin_toolbar_click_at(hwnd, lxor(lp), lyor(lp));
                0
            }
            WM_KEYDOWN => {
                let vk = wp as u32;
                if vk == 0x1B || vk == 0x0D {
                    let owner = self.pins.iter().find(|p| p.tb_hwnd == hwnd).map(|p| p.hwnd);
                    if let Some(pin_hwnd) = owner {
                        if vk == 0x0D {
                            self.pin_commit_num_edit(hwnd, pin_hwnd);
                        } else if let Some(pin) = self.pins.iter_mut().find(|p| p.hwnd == pin_hwnd)
                        {
                            pin.num_edit = None;
                            invalidate(hwnd);
                        }
                    }
                }
                0
            }
            WM_CHAR => {
                self.pin_toolbar_on_char(hwnd, wp as u32);
                0
            }
            WM_RBUTTONUP => {
                let owner = self.pins.iter().find(|p| p.tb_hwnd == hwnd).map(|p| p.hwnd);
                if let Some(pin_hwnd) = owner {
                    let mut pt = POINT { x: 0, y: 0 };
                    unsafe {
                        GetCursorPos(&mut pt);
                    }
                    self.close_pin_menu();
                    self.open_pin_menu(pin_hwnd, (pt.x, pt.y));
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
                    let area = paint::monitor_area(s.screen, sel.x + sel.w / 2, sel.y + sel.h / 2);
                    match &edit.long {
                        Some(long) => {
                            let (preview, finish, cancel) = paint::long_preview_layout(
                                area,
                                sel,
                                long.stitched.w,
                                long.stitched.h,
                            );
                            Some([
                                sel.x, sel.y, sel.w, sel.h, preview.x, preview.y, preview.w,
                                preview.h, finish.x, finish.y, finish.w, finish.h, cancel.x,
                                cancel.y, cancel.w, cancel.h,
                            ])
                        }
                        None => None,
                    }
                }
                _ => None,
            },
            None => None,
        };
        if desired == self.long_rgn_key {
            return;
        }
        unsafe {
            if let Some(k) = desired {
                let (sx, sy, sw_, sh_) = (k[0], k[1], k[2], k[3]);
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
                // 预览图（含随截图长度变化的边框外扩）与「取消 / 完成」按钮按各自矩形并入可见区域。
                for i in 0..3 {
                    let (mut rx, mut ry, mut rw, mut rh) =
                        (k[4 + i * 4], k[5 + i * 4], k[6 + i * 4], k[7 + i * 4]);
                    if i == 0 && rw > 0 && rh > 0 {
                        let b = paint::LONG_PREVIEW_BORDER;
                        rx -= b;
                        ry -= b;
                        rw += b * 2;
                        rh += b * 2;
                    }
                    if rw > 0 && rh > 0 {
                        let sub = CreateRectRgn(rx, ry, rx + rw, ry + rh);
                        CombineRgn(rgn, rgn, sub, RGN_OR);
                        DeleteObject(sub);
                    }
                }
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
        let horizontal = long.horizontal;
        let LongState {
            region,
            last_frame,
            stitched,
            baselined,
            last_dy,
            ..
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
            *last_dy = 0;
            invalidate(overlay);
            return false;
        }
        let res = if horizontal {
            crate::stitch::stitch_append_h(stitched, last_frame, &frame, *last_dy)
        } else {
            crate::stitch::stitch_append(stitched, last_frame, &frame, *last_dy)
        };
        let changed = match res {
            Some(d) if d > 0 => {
                *last_frame = frame;
                *last_dy = d;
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
                Mode::Editing(edit) => edit.long.as_ref().map(|l| (l.region, l.horizontal)),
                _ => None,
            },
            _ => None,
        };
        let Some(((sx, sy, w, h), horizontal)) = region else {
            self.stop_long_hook();
            return;
        };
        LONG_HORIZONTAL.store(horizontal, Ordering::Relaxed);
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
                Mode::Editing(edit) => edit.long.as_ref().map(|l| (l.region, l.horizontal)),
                _ => None,
            });
            if let Some(((sx, sy, w, h), horizontal)) = region {
                if w > 0 && h > 0 {
                    if horizontal {
                        forward_hwheel(sx + w / 2, sy + h / 2, 120);
                    } else {
                        forward_wheel(sx + w / 2, sy + h / 2, -120);
                    }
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
        if let Some(s) = self.session.as_mut() {
            if let Mode::Editing(edit) = &mut s.mode {
                edit.history.clear();
            }
        }
        if !self.overlay.is_null() {
            unsafe {
                DestroyWindow(self.overlay);
            }
            self.overlay = ptr::null_mut();
        }
        self.session = None;
        if let Some(panel) = self.translate_panel.take() {
            unsafe { DestroyWindow(panel.hwnd) };
        }
        if let Some(ann) = self.annotation.take() {
            unsafe {
                if !ann.tb_hwnd.is_null() {
                    DestroyWindow(ann.tb_hwnd);
                }
                if !ann.tip_hwnd.is_null() {
                    DestroyWindow(ann.tip_hwnd);
                }
                DestroyWindow(ann.hwnd);
            }
        }
        let mut pins: Vec<Pin> = self.pins.drain(..).collect();
        for p in pins.iter_mut() {
            p.history.clear();
            unsafe {
                DestroyWindow(p.hwnd);
                if !p.tb_hwnd.is_null() {
                    DestroyWindow(p.tb_hwnd);
                    p.tb_hwnd = ptr::null_mut();
                }
            }
        }
    }
}

fn rect_stop() -> Rect {
    Rect::new(172, 9, 60, 28)
}

fn rect_cancel() -> Rect {
    Rect::new(236, 9, 56, 28)
}

/// 引擎控制器窗口句柄（供翻译面板 / 标注后台线程回传结果）。
static CTRL_HWND: AtomicIsize = AtomicIsize::new(0);

pub(crate) fn engine_ctrl_hwnd() -> HWND {
    CTRL_HWND.load(Ordering::Acquire) as HWND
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

/// 为成对备份（`<stem>-s` 原贴图 / `<stem>-t` 译文贴图）预留一个不与已有文件冲突的主干名。
fn reserve_backup_stem(dir: &std::path::Path, ext: &str) -> String {
    let base = timestamp_name();
    let mut stem = base.clone();
    let mut n = 1;
    while dir.join(format!("{stem}-s.{ext}")).exists()
        || dir.join(format!("{stem}-t.{ext}")).exists()
    {
        stem = format!("{base}_{n}");
        n += 1;
    }
    stem
}

/// 以固定主干 + 后缀保存备份图像：`<stem><suffix>.<ext>`。
fn backup_image_named(
    category: &str,
    stem: &str,
    suffix: &str,
    img: &ImageBuf,
    format: SaveFormat,
    quality: u32,
) {
    let dir = backup_dir(category);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        crate::engine_log(format!("backup dir failed {}: {e}", dir.display()));
        return;
    }
    let path = dir.join(format!("{stem}{suffix}.{}", format.ext()));
    match img.save_image(&path, format, quality) {
        Ok(()) => crate::engine_log(format!("backup image saved {}", path.display())),
        Err(e) => crate::engine_log(format!("backup image failed: {e}")),
    }
}

fn pin_history_dir() -> PathBuf {
    backup_dir(PIN_HISTORY_DIR)
}

fn pin_history_files(dir: &std::path::Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("png"))
        })
        .collect();
    files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    files
}

/// 记录一次贴图历史（文件名按毫秒时间戳排序，保留最近 [`PIN_HISTORY_MAX`] 张）。
fn record_pin_history(img: &ImageBuf) {
    let dir = pin_history_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        crate::engine_log(format!("pin history dir failed {}: {e}", dir.display()));
        return;
    }
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let base = format!("{ms:013}");
    let mut path = dir.join(format!("{base}.png"));
    let mut n = 1;
    while path.exists() {
        path = dir.join(format!("{base}_{n:03}.png"));
        n += 1;
    }
    if let Err(e) = img.save_png_fast(&path) {
        crate::engine_log(format!("pin history save failed: {e}"));
        return;
    }
    let files = pin_history_files(&dir);
    if files.len() > PIN_HISTORY_MAX {
        for p in &files[..files.len() - PIN_HISTORY_MAX] {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// 读取贴图历史中最后一张图片。
fn load_latest_pin_history() -> Option<ImageBuf> {
    let dir = pin_history_dir();
    for path in pin_history_files(&dir).into_iter().rev() {
        match ImageBuf::from_file(&path) {
            Ok(img) => return Some(img),
            Err(e) => crate::engine_log(format!("pin history load failed {}: {e}", path.display())),
        }
    }
    None
}

/// 光标所在显示器的工作区（不含任务栏）；无法获取时退回虚拟屏幕范围。
fn cursor_work_area() -> (i32, i32, i32, i32) {
    let mut pt = POINT { x: 0, y: 0 };
    let cursor = if unsafe { GetCursorPos(&mut pt) } != 0 {
        pt
    } else {
        let screen = virtual_screen();
        POINT {
            x: screen.x + screen.w / 2,
            y: screen.y + screen.h / 2,
        }
    };
    let monitor = unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST) };
    let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if !monitor.is_null() && unsafe { GetMonitorInfoW(monitor, &mut mi) } != 0 {
        (
            mi.rcWork.left,
            mi.rcWork.top,
            mi.rcWork.right,
            mi.rcWork.bottom,
        )
    } else {
        let screen = virtual_screen();
        (screen.x, screen.y, screen.x + screen.w, screen.y + screen.h)
    }
}

/// 文件贴图 / 上一个贴图布局：等比缩小至完整适配光标所在显示器工作区（小图不放大），
/// 并连同边框一起在工作区内居中。返回图片左上角坐标与初始缩放比例。
fn fit_pin_to_work_area(w: i32, h: i32, bw: i32) -> (i32, i32, f32) {
    let (left, top, right, bottom) = cursor_work_area();
    let work_w = (right - left).max(1);
    let work_h = (bottom - top).max(1);
    // 预留边框占用的空间，确保贴图窗口（含边框）完整落在工作区内。
    let avail_w = (work_w - 2 * bw).max(1);
    let avail_h = (work_h - 2 * bw).max(1);
    let scale = ((avail_w as f32) / (w as f32))
        .min((avail_h as f32) / (h as f32))
        .min(1.0)
        .max(0.01);
    let dw = ((w as f32) * scale).round().max(8.0) as i32;
    let dh = ((h as f32) * scale).round().max(8.0) as i32;
    let win_w = dw + 2 * bw;
    let win_h = dh + 2 * bw;
    let x = left + (work_w - win_w) / 2 + bw;
    let y = top + (work_h - win_h) / 2 + bw;
    (x, y, scale)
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

unsafe extern "system" fn pintool_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Engine;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let eng = &mut *ptr;
        eng.on_pintool_msg(hwnd, msg, wp, lp)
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
            register_class(PINTOOL_CLASS, pintool_proc, 0);
            register_class(PINMENU_CLASS, pinmenu_proc, 0);
            register_class(
                translate_panel::TRANSLATE_PANEL_CLASS,
                translate_panel::translate_panel_proc,
                0,
            );
            register_class(
                annotation::ANNOT_CLASS,
                annotation::annotation_overlay_proc,
                0,
            );
            register_class(
                annotation::ANNOT_TOOLBAR_CLASS,
                annotation::annotation_toolbar_proc,
                0,
            );
            register_class(
                annotation::ANNOT_TIP_CLASS,
                annotation::annotation_tip_proc,
                0,
            );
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
            CTRL_HWND.store(ctrl as isize, Ordering::Release);
            crate::set_fast_ctrl(ctrl as isize);
            shared.mem_bytes.store(
                unsafe { (*engine).memory_estimate_bytes() },
                Ordering::Release,
            );
            let _ = init_tx.send(Ok(())).ok();
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                    shared
                        .mem_bytes
                        .store((*engine).memory_estimate_bytes(), Ordering::Release);
                }
            }
            shared.mem_bytes.store(0, Ordering::Release);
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

    fn history_anno(n: u32) -> Anno {
        let style = DrawStyle {
            width: 3.0,
            style: LineStyle::Solid,
            opacity: 100,
            color: 0xFF0000,
        };
        Anno::with_style(
            AnnoKind::Number {
                pos: (n as i32, 0),
                n,
            },
            &style,
            0xFF0000,
        )
    }

    #[test]
    fn edit_history_undo_redo_and_release() {
        let s0 = EditSnapshot {
            objects: Vec::new(),
            next_number: 1,
        };
        let s1 = EditSnapshot {
            objects: vec![history_anno(1)],
            next_number: 2,
        };
        let s2 = EditSnapshot {
            objects: vec![history_anno(1), history_anno(2)],
            next_number: 3,
        };
        let mut h = EditHistory::default();
        // 第一次绘制
        h.record(s0.clone());
        h.commit(&s1);
        // 无实际变化（点击未移动 / 未擦到）：不产生撤销步骤，也不清空重做栈
        h.record(s1.clone());
        h.commit(&s1);
        assert_eq!(h.undo.len(), 1);
        // 第二次绘制
        h.record(s1.clone());
        h.commit(&s2);
        assert_eq!(h.undo.len(), 2);
        assert!(h.redo.is_empty());
        // 撤销两次回到初始
        let u1 = h.undo(s2.clone()).unwrap();
        assert_eq!(u1, s1);
        let u0 = h.undo(u1.clone()).unwrap();
        assert_eq!(u0, s0);
        assert!(h.undo(u0.clone()).is_none());
        // 重做两次回到最终
        let r1 = h.redo(u0).unwrap();
        assert_eq!(r1, s1);
        let r2 = h.redo(r1).unwrap();
        assert_eq!(r2, s2);
        assert!(h.redo(r2.clone()).is_none());
        // 撤销后执行无变化操作，重做栈仍保留
        let u = h.undo(s2).unwrap();
        h.record(u.clone());
        h.commit(&u);
        assert_eq!(h.redo.len(), 1);
        // 清除后释放全部历史快照内存
        assert!(h.undo.capacity() > 0);
        h.clear();
        assert_eq!(h.undo.capacity(), 0);
        assert_eq!(h.redo.capacity(), 0);
        assert!(h.pending.is_none());
    }

    #[test]
    fn edit_history_translates_snapshots_with_frame_changes() {
        let s0 = EditSnapshot {
            objects: Vec::new(),
            next_number: 1,
        };
        let s1 = EditSnapshot {
            objects: vec![history_anno(1)],
            next_number: 2,
        };
        let s2 = EditSnapshot {
            objects: vec![history_anno(1), history_anno(2)],
            next_number: 3,
        };
        let mut h = EditHistory::default();
        h.record(s0.clone());
        h.commit(&s1);
        h.record(s1.clone());
        h.commit(&s2);
        // 选区位置 / 尺寸变化：撤销栈快照同步平移
        h.translate_all(10, -5);
        let AnnoKind::Number { pos, .. } = h.undo[1].objects[0].kind else {
            panic!("expected number");
        };
        assert_eq!(pos, (11, -5));
        // 撤销后重做栈快照也参与同步平移
        let prev = h.undo(s2).unwrap();
        let AnnoKind::Number { pos, .. } = prev.objects[0].kind else {
            panic!("expected number");
        };
        assert_eq!(pos, (11, -5));
        h.translate_all(3, 4);
        let AnnoKind::Number { pos, .. } = h.redo[0].objects[0].kind else {
            panic!("expected number");
        };
        assert_eq!(pos, (4, 4));
        h.clear();
        assert!(h.undo.capacity() == 0 && h.redo.capacity() == 0);
    }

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

    fn ocr_sample_line(
        words: &[(&str, i32, i32, i32, i32)],
        spaces: &[bool],
    ) -> crate::ocr::OcrLine {
        crate::ocr::OcrLine {
            words: words
                .iter()
                .map(|&(text, x, y, w, h)| crate::ocr::OcrWord {
                    text: text.to_string(),
                    x,
                    y,
                    w,
                    h,
                })
                .collect(),
            space_before: spaces.to_vec(),
        }
    }

    fn ocr_sample_doc() -> crate::ocr::OcrDoc {
        crate::ocr::OcrDoc {
            lines: vec![
                ocr_sample_line(
                    &[("Hello", 0, 0, 50, 20), ("World", 62, 0, 50, 20)],
                    &[false, true],
                ),
                ocr_sample_line(
                    &[("中文", 0, 40, 40, 20), ("测试", 42, 40, 40, 20)],
                    &[false, false],
                ),
            ],
        }
    }

    #[test]
    fn translated_pin_backup_renders_text_and_reserves_paired_stem() {
        // 离屏渲染的译文贴图：原图区域保持，译文行框内被背景色覆盖并绘制中文
        let mut pin = ocr_pin_for_paint(crate::ocr::OcrDoc::default(), None);
        pin.image = std::sync::Arc::new(ImageBuf {
            w: 240,
            h: 100,
            px: vec![rgb(0xFFFFFF); 240 * 100],
        });
        pin.translated = Some(vec![TranslatedBlock {
            cover_x: 18,
            cover_y: 29,
            cover_w: 184,
            cover_h: 30,
            bg: rgb(0x202020),
            fg: rgb(0xFFFFFF),
            lines: vec![TranslatedLine {
                x: 30,
                y: 32,
                w: 120,
                h: 22,
                fs: 18,
                text: "你好世界".into(),
            }],
            sources: vec![],
        }]);
        let out = render_translated_pin_image(&pin).unwrap();
        assert_eq!((out.w, out.h), (240, 100));
        // 行框外保持原图白色，行框内被译文背景色覆盖
        assert_eq!(out.px[0] & 0x00FF_FFFF, 0x00FF_FFFF);
        assert_eq!(out.px[32 * 240 + 22] & 0x00FF_FFFF, 0x0020_2020);

        // 成对备份命名：-s / -t 同主干，已有文件时自动递增避开冲突
        let dir =
            std::env::temp_dir().join(format!("wanx_shot_backup_test_{}", crate::gdi::now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let base = crate::gdi::timestamp_name();
        std::fs::write(dir.join(format!("{base}-s.png")), b"x").unwrap();
        let stem = reserve_backup_stem(&dir, "png");
        assert_ne!(stem, base);
        std::fs::write(dir.join(format!("{stem}-t.png")), b"x").unwrap();
        let stem2 = reserve_backup_stem(&dir, "png");
        assert_ne!(stem2, stem);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn translate_ocr_follows_displayed_translation_layer() {
        let orig = crate::ocr::OcrDoc {
            lines: vec![
                ocr_sample_line(&[("Hello", 10, 20, 190, 24)], &[false]),
                ocr_sample_line(&[("100", 10, 60, 30, 24)], &[false]),
            ],
        };
        let blocks = vec![TranslatedBlock {
            cover_x: 8,
            cover_y: 19,
            cover_w: 194,
            cover_h: 26,
            bg: 0,
            fg: 0,
            lines: vec![TranslatedLine {
                x: 30,
                y: 20,
                w: 150,
                h: 24,
                fs: 18,
                text: "你好世界".into(),
            }],
            sources: vec![0],
        }];
        let tr = build_translate_ocr(&orig, &blocks);
        // 已翻译段落替换为排版后的译文行，未翻译行（如纯数字）沿用原 OCR 内容
        assert_eq!(tr.lines.len(), 2);
        let w = &tr.lines[0].words[0];
        assert_eq!(w.text, "你好世界");
        assert!(w.x >= 10 && w.x + w.w <= 200);
        assert_eq!((w.y, w.h), (20, 24));
        assert_eq!(tr.lines[1].words[0].text, "100");
        // 显示译文时使用译文文本层，切回原图时使用原图 OCR
        let orig_opt = Some(orig);
        let tr_opt = Some(tr);
        let show_tr = active_ocr_doc(&orig_opt, &tr_opt, true).unwrap();
        assert_eq!(show_tr.lines[0].words[0].text, "你好世界");
        let show_orig = active_ocr_doc(&orig_opt, &tr_opt, false).unwrap();
        assert_eq!(show_orig.lines[0].words[0].text, "Hello");
        // 缺少译文文本层时回退原图 OCR
        assert_eq!(
            active_ocr_doc(&orig_opt, &None, true).unwrap().lines[0].words[0].text,
            "Hello"
        );
    }

    #[test]
    fn normalize_translation_text_fixes_chinese_punctuation_and_spacing() {
        assert_eq!(
            normalize_translation_text(" 你好 , 世界 !  "),
            "你好，世界！"
        );
        assert_eq!(
            normalize_translation_text("保存您的更改， 然后关闭窗口。"),
            "保存您的更改，然后关闭窗口。"
        );
        // 小数、英文域名与中英混排空格保持原样
        assert_eq!(
            normalize_translation_text("版本 3.14 已发布"),
            "版本 3.14 已发布"
        );
        assert_eq!(
            normalize_translation_text("open example.com now"),
            "open example.com now"
        );
        // 中文句末半角句点转全角
        assert_eq!(normalize_translation_text("你好."), "你好。");
        // 省略号不被误转为句号
        assert_eq!(normalize_translation_text("等等..."), "等等...");
    }

    #[test]
    fn group_ocr_paragraphs_merges_wrapped_lines_by_position() {
        let ocr = crate::ocr::OcrDoc {
            lines: vec![
                ocr_sample_line(&[("Save", 10, 20, 60, 20)], &[false]),
                ocr_sample_line(&[("before", 10, 44, 90, 20)], &[false]),
                ocr_sample_line(&[("Click", 10, 120, 70, 20)], &[false]),
                ocr_sample_line(
                    &[("•", 10, 144, 10, 18), ("item", 24, 144, 50, 18)],
                    &[false, true],
                ),
            ],
        };
        let texts: Vec<String> = ocr.lines.iter().map(ocr_line_text).collect();
        let paras = group_ocr_paragraphs(&ocr, &texts);
        // 前两行行距/高度/左缘一致 → 合并为一段；中间空隙大另起一段；项目符号行另起一段
        assert_eq!(paras.len(), 3);
        assert_eq!(paras[0].lines, vec![0, 1]);
        assert_eq!(paras[1].lines, vec![2]);
        assert_eq!(paras[2].lines, vec![3]);
        // 行尾连字符断词合并、常规行以空格连接
        assert_eq!(
            join_paragraph_text(&["trans-".to_string(), "lation".to_string()]),
            "translation"
        );
        assert_eq!(
            join_paragraph_text(&["Save your".to_string(), "changes.".to_string()]),
            "Save your changes."
        );
    }

    #[test]
    fn layout_translated_block_optimizes_chinese_typography() {
        let dib = Dib::new(8, 8).unwrap();
        let hdc = dib.hdc;

        // 断行：中文逐字可断，标点不落行首
        let wrapped = wrap_translated_text(hdc, "你好，欢迎使用截图翻译功能。", 20, 90, 600);
        assert!(wrapped.len() >= 2, "wrapped = {wrapped:?}");
        for line in &wrapped {
            assert!(!line.starts_with('，') && !line.starts_with('。'));
            let (tw, _) = crate::gdi::measure_text(hdc, line, 20, 600);
            assert!(tw <= 90 + 14, "line {line:?} width {tw}");
        }

        let image = ImageBuf {
            w: 400,
            h: 200,
            px: vec![rgb(0xFFFFFF); 400 * 200],
        };
        // 两行段落：按原文左缘左对齐、统一字号、行数不超过原行数
        let ocr = crate::ocr::OcrDoc {
            lines: vec![
                crate::ocr::OcrLine {
                    words: vec![
                        crate::ocr::OcrWord {
                            text: "Save".into(),
                            x: 20,
                            y: 20,
                            w: 50,
                            h: 20,
                        },
                        crate::ocr::OcrWord {
                            text: "your".into(),
                            x: 80,
                            y: 20,
                            w: 40,
                            h: 20,
                        },
                    ],
                    space_before: vec![false, true],
                },
                crate::ocr::OcrLine {
                    words: vec![crate::ocr::OcrWord {
                        text: "changes.".into(),
                        x: 20,
                        y: 44,
                        w: 90,
                        h: 20,
                    }],
                    space_before: vec![false],
                },
            ],
        };
        let para = OcrParagraph { lines: vec![0, 1] };
        let block = layout_translated_block(
            hdc,
            &image,
            &ocr,
            &para,
            "保存您的更改，然后在关闭窗口之前确认。",
        )
        .unwrap();
        assert!(!block.lines.is_empty() && block.lines.len() <= 2);
        // 左对齐到原文段落左缘（20），行高/字号统一
        for l in &block.lines {
            assert_eq!(l.x, 20);
            assert_eq!(l.fs, block.lines[0].fs);
        }
        // 覆盖区覆盖原文两行并略微外扩
        assert!(block.cover_x <= 18 && block.cover_y <= 19);
        assert!(block.cover_x + block.cover_w >= 112);
        assert!(block.cover_y + block.cover_h >= 65);

        // 单行标签：在原行框内水平/垂直居中
        let ocr1 = crate::ocr::OcrDoc {
            lines: vec![ocr_sample_line(&[("Settings", 20, 30, 160, 24)], &[false])],
        };
        let para1 = OcrParagraph { lines: vec![0] };
        let b1 = layout_translated_block(hdc, &image, &ocr1, &para1, "设置").unwrap();
        assert_eq!(b1.lines.len(), 1);
        let l = &b1.lines[0];
        assert!(l.x > 20 && l.x + l.w < 180);
        let line_center = l.x + l.w / 2;
        assert!((line_center - 100).abs() <= 2, "center = {line_center}");
        assert!(
            l.y >= 30 && l.y + l.h <= 60,
            "single line y={} h={}",
            l.y,
            l.h
        );
    }

    #[test]
    fn ocr_selection_text_handles_words_lines_and_reverse() {
        let doc = ocr_sample_doc();
        let pos = |line, word, ch| TextPos { line, word, ch };
        let sel = |anchor, focus| OcrSelect { anchor, focus };
        assert_eq!(
            ocr_selected_text(&doc, sel(pos(0, 0, 0), pos(0, 0, 5))),
            "Hello"
        );
        assert_eq!(
            ocr_selected_text(&doc, sel(pos(0, 0, 2), pos(0, 1, 3))),
            "llo Wor"
        );
        assert_eq!(
            ocr_selected_text(&doc, sel(pos(0, 0, 5), pos(0, 1, 2))),
            "Wo"
        );
        assert_eq!(
            ocr_selected_text(&doc, sel(pos(0, 0, 0), pos(1, 1, 2))),
            "Hello World\n中文测试"
        );
        // 反向拖选与空选区
        assert_eq!(
            ocr_selected_text(&doc, sel(pos(1, 1, 2), pos(0, 0, 0))),
            "Hello World\n中文测试"
        );
        assert_eq!(ocr_selected_text(&doc, sel(pos(0, 0, 2), pos(0, 0, 2))), "");
        // 跨行且从词中间开始
        assert_eq!(
            ocr_selected_text(&doc, sel(pos(0, 0, 3), pos(1, 0, 1))),
            "lo World\n中"
        );
    }

    #[test]
    fn ocr_hit_and_word_ranges_map_to_character_boundaries() {
        let doc = ocr_sample_doc();
        assert_eq!(
            ocr_hit_strict(&doc, 45.0, 10.0),
            Some(TextPos {
                line: 0,
                word: 0,
                ch: 5
            })
        );
        // 词间空隙取最近词边界（词 0 的末尾）
        assert_eq!(
            ocr_hit_strict(&doc, 55.0, 10.0),
            Some(TextPos {
                line: 0,
                word: 0,
                ch: 5
            })
        );
        // 远离所有行不命中（继续拖动窗口）
        assert_eq!(ocr_hit_strict(&doc, 45.0, 200.0), None);
        // 拖选越界时就近钳制到最后一行末尾
        assert_eq!(
            ocr_hit_nearest(&doc, 500.0, 100.0),
            Some(TextPos {
                line: 1,
                word: 1,
                ch: 2
            })
        );
        let sel = ocr_sel_ordered(OcrSelect {
            anchor: TextPos {
                line: 0,
                word: 0,
                ch: 2,
            },
            focus: TextPos {
                line: 0,
                word: 1,
                ch: 3,
            },
        });
        assert_eq!(ocr_word_sel_range(0, 0, 5, Some(sel)), (2, 5));
        assert_eq!(ocr_word_sel_range(0, 1, 5, Some(sel)), (0, 3));
        assert_eq!(ocr_word_sel_range(1, 0, 2, Some(sel)), (0, 0));
    }

    fn ocr_pin_for_paint(doc: crate::ocr::OcrDoc, sel: Option<OcrSelect>) -> Pin {
        Pin {
            hwnd: std::ptr::null_mut(),
            image: std::sync::Arc::new(ImageBuf {
                w: 240,
                h: 120,
                px: vec![rgb(0xFFFFFF); 240 * 120],
            }),
            tb_hwnd: std::ptr::null_mut(),
            accent: rgb(0x3B82F6),
            drag: None,
            img_pos: (0, 0),
            scale: 1.0,
            opacity: 255,
            focused: false,
            topmost: false,
            border_w: 1,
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
            draw_bar: paint::DrawBarLayout::default(),
            draw_hover: None,
            num_edit: None,
            ocr: Some(doc),
            ocr_visible: true,
            ocr_sel: sel,
            ocr_dragging: false,
            translated: None,
            show_translate: false,
            translate_ocr: None,
            translate_hint: false,
            backup_stem: None,
            history: EditHistory::default(),
            penetrate: false,
            flip_h: false,
            flip_v: false,
            rotation: 0,
            xf: None,
        }
    }

    #[test]
    fn paint_ocr_selection_keeps_image_and_blends_only_selected_chars() {
        let doc = crate::ocr::OcrDoc {
            lines: vec![ocr_sample_line(&[("Hello", 20, 30, 100, 30)], &[false])],
        };
        let magenta = rgb(0xFF00FF);
        let accent = rgb(0x3B82F6);
        let mut dib = Dib::new(240, 120).unwrap();
        crate::gdi::fill_rect(dib.hdc, Rect::new(0, 0, 240, 120), magenta);
        // 词框内放一块模拟原文字笔画，验证高亮不会把它覆盖掉
        crate::gdi::fill_rect(dib.hdc, Rect::new(24, 34, 6, 6), rgb(0x111111));
        dib.flush();
        // 图像显示区域只有左侧 80px 宽：选区高亮必须裁剪到该区域内
        let g = PinGeom {
            win: Rect::new(0, 0, 240, 120),
            img_x: 0,
            img_y: 0,
            disp_w: 80,
            disp_h: 120,
            bw: 0,
        };
        let before = dib.px().to_vec();
        // 未拖选时贴图像素完全不变
        let pin = ocr_pin_for_paint(doc.clone(), None);
        paint_ocr_selection(&mut dib, &pin, &g);
        assert_eq!(dib.px(), before.as_slice(), "pin image must stay unchanged");

        // 选中整个词（5 个字符）：字符 0..5 映射到 x 20..120，被裁剪到 80
        let sel = Some(OcrSelect {
            anchor: TextPos {
                line: 0,
                word: 0,
                ch: 0,
            },
            focus: TextPos {
                line: 0,
                word: 0,
                ch: 5,
            },
        });
        let pin_sel = ocr_pin_for_paint(doc, sel);
        paint_ocr_selection(&mut dib, &pin_sel, &g);
        let out = dib.to_image();
        let hl = crate::gdi::mix(magenta, accent, 0.38);
        let hl_ink = crate::gdi::mix(rgb(0x111111), accent, 0.38);
        assert_eq!(out.get(50, 40), hl, "selected empty area should be tinted");
        assert_eq!(
            out.get(26, 36),
            hl_ink,
            "original glyph must remain visible"
        );
        assert_eq!(out.get(10, 40), magenta, "outside selection untouched");
        assert_eq!(out.get(90, 40), magenta, "outside image clip untouched");
        assert_eq!(out.get(50, 70), magenta, "below word untouched");
    }

    /// 贴图工具栏：选中绘制工具后窗口按二级设置栏内容加宽并向下扩展，
    /// 设置栏显示在主工具栏下方且包含全部颜色设置项；贴底时整体翻到贴图上方。
    #[test]
    fn pin_toolbar_expands_below_primary_for_draw_bar() {
        let g = PinGeom {
            win: Rect::new(300, 200, 360, 220),
            img_x: 0,
            img_y: 0,
            disp_w: 360,
            disp_h: 220,
            bw: 0,
        };
        let primary = pin_toolbar_geom(&g, (PIN_TOOLBAR_BAR_W, PIN_TOOLBAR_H));
        assert_eq!(primary.w, PIN_TOOLBAR_BAR_W);
        assert_eq!(primary.h, PIN_TOOLBAR_H);
        assert_eq!(primary.y, g.win.bottom() + 6, "一级工具栏位于贴图下方");

        // 有线型样式的工具（矩形）与无线型样式的工具（文字）分别按所需宽度加宽
        for (show_styles, expect_w) in [(true, 676), (false, 510)] {
            let w = PIN_TOOLBAR_BAR_W.max(paint::draw_bar_window_width(show_styles));
            assert_eq!(w, expect_w);
            let tb = pin_toolbar_geom(&g, (w, PIN_TOOLBAR_H + paint::DRAW_BAR_EXTRA_H));
            assert_eq!(tb.w, expect_w);
            assert_eq!(tb.h, 50 + paint::DRAW_BAR_EXTRA_H);
            assert_eq!(tb.y, g.win.bottom() + 6);

            let win = Rect::new(0, 0, tb.w, tb.h);
            assert_eq!(
                (tb.x, tb.y),
                (primary.x, primary.y),
                "展开设置栏不改变工具条位置"
            );
            let bar = Rect::new(0, 0, PIN_TOOLBAR_BAR_W, PIN_TOOLBAR_H);
            let tl = ToolbarLayout {
                bar,
                items: [Rect::default(); 18],
                valid: true,
            };
            let dl = paint::draw_bar_layout_at(win, &tl, true, show_styles, false);
            assert!(dl.valid);
            assert!(
                dl.bar.y >= bar.bottom(),
                "二级设置栏在主工具栏下方，不遮挡一级工具栏"
            );
            assert_eq!(dl.bar.x, bar.x, "二级设置栏与一级工具栏左对齐");
            assert!(dl.bar.bottom() <= win.bottom(), "二级设置栏在窗口内");
            for (color, r) in dl.colors.iter() {
                assert!(
                    r.x >= dl.bar.x && r.right() <= dl.bar.right(),
                    "颜色项 {color:#x} 完整显示在设置栏内"
                );
                assert_eq!(
                    paint::draw_hit(&dl, r.x + 2, r.y + 2),
                    Some(paint::DrawHit::Color(*color))
                );
            }
            assert!(
                dl.custom.right() <= dl.bar.right(),
                "自定义颜色按钮完整显示"
            );
        }
    }

    #[test]
    fn object_resize_tracks_mouse_in_screenshot_coordinates() {
        // 对象包围盒位于截图内部坐标系；选区原点在 (400, 300)。
        // 拖拽信息中鼠标已换算为 (ix, iy)，不应再叠加选区原点。
        let old = Rect::new(100, 80, 120, 60);
        let origin = (400, 300);
        let screen = (origin.0 + 300, origin.1 + 180);
        let local = (screen.0 - origin.0, screen.1 - origin.1);
        let new = resized_object_bounds(old, 4, local.0, local.1);
        assert_eq!(new, Rect::from_ltrb(100, 80, 300, 180));

        // 对象端点与新手柄位置一致，不会因选区原点偏移而漂移。
        let mut obj = Anno::new(
            AnnoKind::Rect {
                p0: (100, 80),
                p1: (220, 140),
            },
            0xFFFFFF,
            3.0,
        );
        obj.remap(old, new);
        assert_eq!(
            obj.kind,
            AnnoKind::Rect {
                p0: (100, 80),
                p1: (300, 180),
            }
        );

        // 最小尺寸保护仍生效（右下角手柄拖回左上角时保持 4×4 并以鼠标位置为终点）。
        let tiny = resized_object_bounds(old, 4, 100, 80);
        assert_eq!(tiny, Rect::from_ltrb(96, 76, 100, 80));
    }

    #[test]
    fn pin_penetrate_keeps_toolbar_accessible() {
        assert!(pin_toolbar_visible(false, true), "穿透时工具栏强制可见");
        assert!(pin_toolbar_visible(true, true));
        assert!(pin_toolbar_visible(true, false));
        assert!(!pin_toolbar_visible(false, false));
    }
}
