//! 屏幕标注（Alt + Q）：全屏透明穿透层上的实际像素绘制（非对象绘制），
//! 局部橡皮擦、白板图层、清屏、保存与可拖动标注工具栏。

use super::paint::{self, DrawBarLayout, DrawHit};
use super::{NumEdit, NumField, ToolbarLayout, wide};
use crate::annot::{Icon, Tool, draw_icon, text_size_for_width};
use crate::gdi::{self, Dib, ImageBuf, Rect as GRect};
use crate::picker;
use crate::settings::{DrawStyle, LineStyle, ShotSettings};
use crate::theme::ShotPalette;
use std::ffi::c_void;
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, AtomicIsize, Ordering};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BLENDFUNCTION, BeginPaint, EndPaint, HDC, InvalidateRect, PAINTSTRUCT, ScreenToClient,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, GWLP_USERDATA, GetClientRect, GetCursorPos,
    GetWindowLongPtrW, GetWindowRect, HHOOK, HWND_TOPMOST, IDC_HAND, IDC_SIZEALL, LWA_COLORKEY,
    LoadCursorW, MSLLHOOKSTRUCT, SW_HIDE, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetCursor, SetLayeredWindowAttributes,
    SetWindowLongPtrW, SetWindowPos, SetWindowsHookExW, ShowWindow, UPDATELAYEREDWINDOWINFO,
    UnhookWindowsHookEx, UpdateLayeredWindowIndirect, WH_MOUSE_LL, WM_CHAR, WM_CLOSE, WM_DESTROY,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    WM_SETCURSOR, WM_SIZE, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

/// WM_MOUSELEAVE（windows-sys 0.61 放在 Win32::UI::Controls，这里直接使用常量值）。
const WM_MOUSELEAVE: u32 = 0x02A3;

pub(crate) const ANNOT_CLASS: &str = "WanxAnnotOverlay";
pub(crate) const ANNOT_TOOLBAR_CLASS: &str = "WanxAnnotToolbar";
pub(crate) const ANNOT_TIP_CLASS: &str = "WanxAnnotTip";

const TB_H: i32 = 50;
/// 一级工具栏宽度（16 个工具项：鼠标 / 画笔 / 矩形 / 圆形 / 直线 / 荧光笔 / 箭头 / 马赛克 /
/// 文字 / 序号 / 橡皮擦 / 白板 / 黑板 / 清屏 / 保存 / 关闭）。
const TB_W: i32 = 624;
/// 单个工具项（按钮）边长；左侧拖动区域与首个工具项（鼠标）保持同宽同高。
const ITEM_SIZE: i32 = 34;
/// 悬停名称浮窗尺寸（与截图工具栏的悬停提示保持一致：高 32、左右内边距 11）。
const TIP_H: i32 = 32;
const TIP_SHADOW: i32 = 3;
const TIP_PAD_X: i32 = 22;
const GRIP_W: i32 = 38;
/// 拖动把手图标（3×3 点阵）的边长；图标居中绘制在 34×34 的拖动区域内。
const GRIP_SPAN: i32 = 10;
/// 鼠标滚轮消息（由低层鼠标钩子投递到工具栏窗口：wp=滚轮增量，lp=客户区坐标）。
const WM_APP_ANNOT_WHEEL: u32 = 0x8000 + 0x32A;

/// 当前标注工具栏窗口句柄（供低层鼠标钩子判断滚轮是否落在数值控件上）。
static ANNOT_TB_HWND: AtomicIsize = AtomicIsize::new(0);
/// 二级设置栏中可滚轮调节的数值控件屏幕矩形：`[width_x, width_y, width_w, width_h,
/// opacity_x, opacity_y, opacity_w, opacity_h]`，宽高为 0 表示未展开。
static ANNOT_WHEEL_RECTS: [AtomicI32; 8] = [const { AtomicI32::new(0) }; 8];
const CANCEL_COLOR: u32 = 0x00FF_00FF;
/// 画布透明底色：alpha 必须 >= 1。分层窗口对 alpha=0 的像素按形状穿透处理
/// （即使清除了 WS_EX_TRANSPARENT，鼠标也会落到下层窗口），因此用 1/255 的
/// 近透明黑作为“透明且可命中”的底色；视觉上不可察觉，导出保存时统一转为不透明。
const ANNOT_BG: u32 = 0x0100_0000;
/// 覆盖层窗口在显示器底部留出的空隙（像素）：窗口高度少 1px，避免窗口矩形被
/// 系统判定为覆盖整个显示器的“全屏应用”，从而在打开标注时自动进入勿扰模式。
const OVERLAY_BOTTOM_GAP: i32 = 1;

/// 覆盖层窗口的实际尺寸（宽 = 显示器宽，高 = 显示器高 - 1px）。
#[inline]
fn overlay_window_size(screen: GRect) -> (i32, i32) {
    (screen.w.max(1), (screen.h - OVERLAY_BOTTOM_GAP).max(1))
}

#[inline]
fn union_rect(a: GRect, b: GRect) -> GRect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = a.right().max(b.right());
    let y1 = a.bottom().max(b.bottom());
    GRect::new(x0, y0, x1 - x0, y1 - y0)
}

/// 带独立 alpha 的像素混合（分层窗口按每像素 alpha 呈现透明绘制）。
#[inline]
fn blend_annot_pixel(dst: &mut u32, color: u32, alpha: f32) {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let da = ((*dst >> 24) & 0xff) as f32 / 255.0;
    let out_a = da + (1.0 - da) * a;
    if out_a <= 0.0 {
        *dst = ANNOT_BG;
        return;
    }
    let (dr, dg, db) = gdi::channels(*dst);
    let (sr, sg, sb) = gdi::channels(color);
    let r = (dr as f32 * da * (1.0 - a) + sr as f32 * a) / out_a;
    let g = (dg as f32 * da * (1.0 - a) + sg as f32 * a) / out_a;
    let b = (db as f32 * da * (1.0 - a) + sb as f32 * a) / out_a;
    *dst = (((out_a * 255.0).round() as u32) << 24)
        | ((r.round().clamp(0.0, 255.0) as u32) << 16)
        | ((g.round().clamp(0.0, 255.0) as u32) << 8)
        | (b.round().clamp(0.0, 255.0) as u32);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum AnnotAction {
    Tool(Tool),
    Penetrate,
    Whiteboard,
    Blackboard,
    Clear,
    Save,
    Close,
}

pub(crate) const ANNOT_ACTIONS: &[(AnnotAction, Icon, &str)] = &[
    (AnnotAction::Penetrate, Icon::Cursor, "鼠标"),
    (AnnotAction::Tool(Tool::Brush), Icon::Brush, "画笔"),
    (AnnotAction::Tool(Tool::Rect), Icon::Rect, "绘制矩形"),
    (AnnotAction::Tool(Tool::Ellipse), Icon::Ellipse, "绘制圆形"),
    (AnnotAction::Tool(Tool::Line), Icon::Line, "绘制直线"),
    (
        AnnotAction::Tool(Tool::Highlighter),
        Icon::Highlighter,
        "荧光笔",
    ),
    (AnnotAction::Tool(Tool::Arrow), Icon::Arrow, "绘制箭头"),
    (AnnotAction::Tool(Tool::Mosaic), Icon::Mosaic, "马赛克"),
    (AnnotAction::Tool(Tool::Text), Icon::Text, "绘制文字"),
    (AnnotAction::Tool(Tool::Number), Icon::Number, "绘制序号"),
    (AnnotAction::Tool(Tool::Eraser), Icon::Eraser, "橡皮擦"),
    (AnnotAction::Whiteboard, Icon::Whiteboard, "白板"),
    (AnnotAction::Blackboard, Icon::Blackboard, "黑板"),
    (AnnotAction::Clear, Icon::Clear, "清屏"),
    (AnnotAction::Save, Icon::Download, "保存"),
    (AnnotAction::Close, Icon::Close, "关闭"),
];

/// 低层鼠标钩子：鼠标位于二级设置栏的数值控件上时，截获滚轮并投递到工具栏窗口，
/// 避免标注工具栏（WS_EX_NOACTIVATE、无焦点）收不到 WM_MOUSEWHEEL 而滚动到下层窗口。
unsafe extern "system" fn annot_mouse_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && wp as u32 == WM_MOUSEWHEEL {
        let tb = ANNOT_TB_HWND.load(Ordering::Relaxed) as HWND;
        if !tb.is_null() {
            let info = unsafe { &*(lp as *const MSLLHOOKSTRUCT) };
            let delta = (info.mouseData >> 16) as u16 as i16 as i32;
            let px = info.pt.x;
            let py = info.pt.y;
            let mut hit = false;
            for i in 0..2 {
                let x = ANNOT_WHEEL_RECTS[i * 4].load(Ordering::Relaxed);
                let y = ANNOT_WHEEL_RECTS[i * 4 + 1].load(Ordering::Relaxed);
                let w = ANNOT_WHEEL_RECTS[i * 4 + 2].load(Ordering::Relaxed);
                let h = ANNOT_WHEEL_RECTS[i * 4 + 3].load(Ordering::Relaxed);
                if w > 0 && h > 0 && px >= x && px < x + w && py >= y && py < y + h {
                    hit = true;
                    break;
                }
            }
            if hit && delta != 0 {
                let mut rc: RECT = unsafe { std::mem::zeroed() };
                if unsafe { GetWindowRect(tb, &mut rc) } != 0 {
                    let lx = (px - rc.left) as u32 & 0xffff;
                    let ly = (py - rc.top) as u32 & 0xffff;
                    let lparam = ((ly << 16) | lx) as isize;
                    unsafe {
                        windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                            tb,
                            WM_APP_ANNOT_WHEEL,
                            delta as isize as WPARAM,
                            lparam,
                        );
                    }
                    return 1;
                }
            }
        }
    }
    unsafe { CallNextHookEx(ptr::null_mut(), code, wp, lp) }
}

pub(crate) struct Annotation {
    pub hwnd: HWND,
    pub tb_hwnd: HWND,
    pub screen: GRect,
    pub canvas: Dib,
    /// 会话开始（覆盖层显示前）捕获的屏幕底图：马赛克笔从底图取像素，
    /// 否则透明标注层上没有可打码的底层画面。
    pub backdrop: Option<ImageBuf>,
    pub tb_pos: (i32, i32),
    pub tool: Tool,
    pub penetrate: bool,
    pub whiteboard: bool,
    /// 白板 / 黑板底色：0xFFFFFFFF 白板，0xFF000000 黑板。
    pub wb_color: u32,
    pub next_number: u32,
    pub drawing: bool,
    pub start: (i32, i32),
    pub last: (i32, i32),
    pub snapshot: Option<Vec<u32>>,
    pub prev_preview: Option<GRect>,
    /// 文字工具正在编辑的位置（屏幕坐标）。
    pub text_pos: Option<(i32, i32)>,
    /// 正在输入的文字内容（直接绘制在画布上实时预览）。
    pub text_buf: String,
    /// 文字输入时的高位代理（UTF-16 代理对拆分到连续两次 WM_CHAR）。
    pub text_surrogate: Option<u16>,
    /// 上一次文字预览占据的画布区域，用于恢复快照后重绘。
    pub text_dirty: Option<GRect>,
    pub tb_drag: Option<(i32, i32)>,
    pub tb_hover: Option<usize>,
    pub draw_hover: Option<DrawHit>,
    pub num_edit: Option<NumEdit>,
    pub draw_bar: DrawBarLayout,
    pub accent: u32,
    /// 当前主题色板（深色 / 浅色），随创建标注会话时的主题确定。
    pub palette: ShotPalette,
    /// 悬停名称浮窗（独立分层小窗口，显示当前悬停工具的名称）。
    pub tip_hwnd: HWND,
    pub tip_label: String,
    pub tip_pos: (i32, i32),
    pub tip_size: (i32, i32),
    /// 低层鼠标滚轮钩子（非激活窗口收不到 WM_MOUSEWHEEL 时用于截获数值控件上的滚轮）。
    pub wheel_hook: HHOOK,
    /// 自由笔画（画笔 / 荧光笔）的覆盖率蒙版：整笔共用，重叠段不会叠加变深。
    pub stroke_mask: Vec<u8>,
    pub shared: Arc<crate::Shared>,
}

impl Annotation {
    pub(crate) fn create(engine: *mut c_void, shared: &Arc<crate::Shared>) -> Option<Self> {
        // 多屏适配：仅对呼出时的当前显示器生效，画布 / 覆盖层 / 底图均限制在该显示器内。
        let screen = gdi::cursor_monitor_rect();
        // 窗口底部比显示器少 1px，避免被判定为全屏应用（否则会触发系统勿扰模式）；
        // 画布与底图仍保持完整显示器尺寸，坐标换算也统一使用 `screen`。
        let (win_w, win_h) = overlay_window_size(screen);
        // 标注画布初始化为近透明黑（alpha=1）：既不会把整屏遮黑，又能让分层窗口命中鼠标。
        // alpha=0 的区域会被 Windows 当作穿透区域，点击会落到下层窗口而无法标注。
        let mut canvas = Dib::new_uninit(screen.w, screen.h)?;
        canvas.px_mut().fill(ANNOT_BG);
        let accent = shared.accent() | 0xFF00_0000;
        let palette = shared.palette();
        let settings: ShotSettings = shared.settings();
        let class = wide(ANNOT_CLASS);
        let title = wide("WanxTools Annotation");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOACTIVATE,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                screen.x,
                screen.y,
                win_w,
                win_h,
                ptr::null_mut(),
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        };
        if hwnd.is_null() {
            return None;
        }
        let tb_class = wide(ANNOT_TOOLBAR_CLASS);
        let tb_title = wide("WanxTools Annotation Toolbar");
        let tb_hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
                tb_class.as_ptr(),
                tb_title.as_ptr(),
                WS_POPUP,
                0,
                0,
                TB_W,
                TB_H,
                ptr::null_mut(),
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        };
        let tip_class = wide(ANNOT_TIP_CLASS);
        let tip_title = wide("WanxTools Annotation Tooltip");
        let tip_hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT,
                tip_class.as_ptr(),
                tip_title.as_ptr(),
                WS_POPUP,
                0,
                0,
                60,
                TIP_H + TIP_SHADOW,
                ptr::null_mut(),
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        };
        // 在覆盖层显示之前抓取当前显示器底图：马赛克笔据此计算色块，保存时与标注内容合成。
        let backdrop = gdi::capture_region(screen.x, screen.y, screen.w, screen.h);
        let mut tb_pos = settings
            .annot_bar_pos
            .unwrap_or((screen.x + (screen.w - TB_W) / 2, screen.y + 24));
        tb_pos.0 = tb_pos.0.clamp(screen.x + 6, screen.right() - TB_W - 6);
        tb_pos.1 = tb_pos.1.clamp(screen.y + 6, screen.bottom() - TB_H - 6);
        let ann = Self {
            hwnd,
            tb_hwnd,
            screen,
            canvas,
            backdrop,
            tb_pos,
            tool: Tool::Pointer,
            penetrate: true,
            whiteboard: false,
            wb_color: 0xFFFF_FFFF,
            next_number: 1,
            drawing: false,
            start: (0, 0),
            last: (0, 0),
            snapshot: None,
            prev_preview: None,
            text_pos: None,
            text_buf: String::new(),
            text_surrogate: None,
            text_dirty: None,
            tb_drag: None,
            tb_hover: None,
            draw_hover: None,
            num_edit: None,
            draw_bar: DrawBarLayout::default(),
            accent,
            palette,
            tip_hwnd,
            tip_label: String::new(),
            tip_pos: (0, 0),
            tip_size: (0, 0),
            wheel_hook: ptr::null_mut(),
            stroke_mask: Vec::new(),
            shared: shared.clone(),
        };
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, engine as isize);
            if !tb_hwnd.is_null() {
                SetWindowLongPtrW(tb_hwnd, GWLP_USERDATA, engine as isize);
                SetLayeredWindowAttributes(tb_hwnd, CANCEL_COLOR, 255, LWA_COLORKEY);
            }
            if !tip_hwnd.is_null() {
                SetWindowLongPtrW(tip_hwnd, GWLP_USERDATA, engine as isize);
                SetLayeredWindowAttributes(tip_hwnd, CANCEL_COLOR, 255, LWA_COLORKEY);
            }
            // 先显示全屏绘制层，再由 sync_toolbar 把工具栏提到最上层：
            // 工具栏必须位于绘制层之上，否则选择绘制工具后绘制层会拦截工具栏点击。
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                screen.x,
                screen.y,
                win_w,
                win_h,
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            );
        }
        let mut ann = ann;
        ann.present();
        ann.sync_toolbar();
        ANNOT_TB_HWND.store(tb_hwnd as isize, Ordering::Relaxed);
        ann.wheel_hook = unsafe {
            SetWindowsHookExW(
                WH_MOUSE_LL,
                Some(annot_mouse_hook),
                GetModuleHandleW(ptr::null()),
                0,
            )
        };
        Some(ann)
    }

    /// 把整幅画布提交到分层窗口（每次调用都会提交全屏位图）。
    pub(crate) fn present(&self) {
        self.present_dirty(None);
    }

    /// 只提交 `dirty` 区域（画布坐标），用于拖拽预览时避免每次鼠标移动都上传整屏位图。
    fn present_dirty(&self, dirty: Option<GRect>) {
        let dst = POINT {
            x: self.screen.x,
            y: self.screen.y,
        };
        let (win_w, win_h) = overlay_window_size(self.screen);
        let sz = SIZE {
            cx: win_w,
            cy: win_h,
        };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: 0,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: 1, // AC_SRC_ALPHA
        };
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let prc_dirty = match dirty {
            Some(g) => {
                rc = RECT {
                    left: g.x.clamp(0, win_w),
                    top: g.y.clamp(0, win_h),
                    right: g.right().clamp(0, win_w),
                    bottom: g.bottom().clamp(0, win_h),
                };
                if rc.right <= rc.left || rc.bottom <= rc.top {
                    return;
                }
                &rc as *const RECT
            }
            None => ptr::null(),
        };
        let info = UPDATELAYEREDWINDOWINFO {
            cbSize: std::mem::size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
            hdcDst: ptr::null_mut(),
            pptDst: &dst,
            psize: &sz,
            hdcSrc: self.canvas.hdc,
            pptSrc: &src,
            crKey: 0,
            pblend: &blend,
            dwFlags: 0x0000_0002, // ULW_ALPHA
            prcDirty: prc_dirty,
        };
        unsafe {
            UpdateLayeredWindowIndirect(self.hwnd, &info);
        }
    }

    fn reset_canvas(&mut self) {
        let fill = if self.whiteboard {
            self.wb_color
        } else {
            ANNOT_BG
        };
        self.canvas.px_mut().fill(fill);
        self.present();
    }

    pub(crate) fn clear(&mut self) {
        let shared = self.shared.clone();
        self.commit_text(true, &shared);
        self.snapshot = None;
        self.prev_preview = None;
        self.drawing = false;
        self.reset_canvas();
    }

    fn apply_penetrate(&mut self) {
        let want = self.penetrate || (self.tool == Tool::Pointer && !self.whiteboard);
        unsafe {
            let ex = GetWindowLongPtrW(
                self.hwnd,
                windows_sys::Win32::UI::WindowsAndMessaging::GWL_EXSTYLE,
            );
            let next = if want {
                ex | (WS_EX_TRANSPARENT as isize)
            } else {
                ex & !(WS_EX_TRANSPARENT as isize)
            };
            if next != ex {
                SetWindowLongPtrW(
                    self.hwnd,
                    windows_sys::Win32::UI::WindowsAndMessaging::GWL_EXSTYLE,
                    next,
                );
                SetWindowPos(
                    self.hwnd,
                    ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED,
                );
            }
        }
    }

    fn style(&self, shared: &crate::Shared) -> DrawStyle {
        let key = self.tool.annot_key().unwrap_or("rect");
        shared.settings().draw_style(key, self.accent & 0x00FF_FFFF)
    }

    fn local(&self, x: i32, y: i32) -> (i32, i32) {
        (x - self.screen.x, y - self.screen.y)
    }

    /// 工具栏（窗口坐标）在画布局部坐标中的矩形：绘制时需避开该区域，
    /// 避免笔画叠加到一级工具栏 / 二级设置栏控件上。
    fn toolbar_local_rect(&self) -> GRect {
        let g = self.toolbar_geom();
        GRect::new(g.x - self.screen.x, g.y - self.screen.y, g.w, g.h)
    }

    fn toolbar_draw_active(&self) -> bool {
        self.tool.annot_key().is_some()
    }

    /// 二级设置栏显示项：`(线条样式, 透明度, 颜色)`；橡皮擦只保留擦除粗细。
    fn draw_bar_flags(&self) -> (bool, bool, bool) {
        let show_styles = self.tool.supports_line_style();
        let show_extra = self.tool != Tool::Eraser;
        (show_styles, show_extra, show_extra)
    }

    /// 工具栏窗口尺寸：未选绘制工具时仅一级工具栏；选中后向下扩展二级设置栏，宽度按内容自适应。
    fn toolbar_size(&self) -> (i32, i32) {
        if self.toolbar_draw_active() {
            let (show_styles, show_opacity, show_colors) = self.draw_bar_flags();
            let w = TB_W.max(paint::draw_bar_window_width_opts(
                show_styles,
                show_opacity,
                show_colors,
            ));
            (w, TB_H + paint::DRAW_BAR_EXTRA_H)
        } else {
            (TB_W, TB_H)
        }
    }

    fn toolbar_geom(&self) -> GRect {
        let (w, h) = self.toolbar_size();
        GRect::new(self.tb_pos.0, self.tb_pos.1, w, h)
    }

    fn sync_toolbar(&mut self) {
        if self.tb_hwnd.is_null() {
            return;
        }
        // 工具栏位置只受一级工具栏自身尺寸约束：展开二级设置栏时窗口向下/向右扩展，
        // 不能反向移动工具条本身的位置。
        self.tb_pos.0 = self.tb_pos.0.clamp(
            self.screen.x + 6,
            (self.screen.right() - TB_W - 6).max(self.screen.x + 6),
        );
        self.tb_pos.1 = self.tb_pos.1.clamp(
            self.screen.y + 6,
            (self.screen.bottom() - TB_H - 6).max(self.screen.y + 6),
        );
        let g = self.toolbar_geom();
        unsafe {
            SetWindowPos(
                self.tb_hwnd,
                HWND_TOPMOST,
                g.x,
                g.y,
                g.w,
                g.h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        self.update_wheel_rects();
    }

    /// 同步二级设置栏数值控件（粗细 / 透明度）的屏幕矩形，供鼠标滚轮钩子判断命中。
    fn update_wheel_rects(&self) {
        let dl = &self.draw_bar;
        let store = |slot: usize, r: GRect| {
            let vals = [self.tb_pos.0 + r.x, self.tb_pos.1 + r.y, r.w, r.h];
            for (i, v) in vals.into_iter().enumerate() {
                ANNOT_WHEEL_RECTS[slot * 4 + i].store(v, Ordering::Relaxed);
            }
        };
        let zero = |slot: usize| {
            for i in 0..4 {
                ANNOT_WHEEL_RECTS[slot * 4 + i].store(0, Ordering::Relaxed);
            }
        };
        if dl.valid {
            store(
                0,
                GRect::new(
                    dl.width_dec.x,
                    dl.width_dec.y,
                    dl.width_inc.right() - dl.width_dec.x,
                    dl.width_dec.h,
                ),
            );
            if dl.show_opacity {
                store(
                    1,
                    GRect::new(
                        dl.opacity_dec.x,
                        dl.opacity_dec.y,
                        dl.opacity_inc.right() - dl.opacity_dec.x,
                        dl.opacity_dec.h,
                    ),
                );
            } else {
                zero(1);
            }
        } else {
            zero(0);
            zero(1);
        }
    }

    fn refresh_tip(&mut self) {
        if self.tip_hwnd.is_null() {
            return;
        }
        let Some(i) = self.tb_hover else {
            self.hide_tip();
            return;
        };
        let label = ANNOT_ACTIONS[i].2;
        let items = self.toolbar_items();
        let Some(item) = items.get(i).copied() else {
            self.hide_tip();
            return;
        };
        let (tw, _) = gdi::measure_text(self.canvas.hdc, label, 15, 600);
        let w = tw + TIP_PAD_X;
        let win_h = TIP_H + TIP_SHADOW;
        let mut x = self.tb_pos.0 + item.x + item.w / 2 - w / 2;
        x = x.clamp(
            self.screen.x + 6,
            (self.screen.right() - w - 6).max(self.screen.x + 6),
        );
        let mut y = self.tb_pos.1 - win_h - 6;
        if y < self.screen.y + 6 {
            let (_, tb_h) = self.toolbar_size();
            y = self.tb_pos.1 + tb_h + 8;
        }
        y = y.clamp(
            self.screen.y + 6,
            (self.screen.bottom() - win_h - 6).max(self.screen.y + 6),
        );
        self.tip_label = label.to_string();
        self.tip_pos = (x, y);
        self.tip_size = (w, win_h);
        unsafe {
            SetWindowPos(
                self.tip_hwnd,
                HWND_TOPMOST,
                x,
                y,
                w,
                win_h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            InvalidateRect(self.tip_hwnd, ptr::null(), 0);
        }
    }

    fn hide_tip(&mut self) {
        if !self.tip_hwnd.is_null() {
            unsafe { ShowWindow(self.tip_hwnd, SW_HIDE) };
        }
    }

    pub(crate) fn paint_tip(&mut self, hwnd: HWND) {
        let (w, h) = self.tip_size;
        if w <= 0 || h <= 0 {
            return;
        }
        let label = self.tip_label.clone();
        let p = self.palette;
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            gdi::fill_rect(hdc, GRect::new(0, 0, w, h), CANCEL_COLOR);
            let rr = GRect::new(0, 0, w, TIP_H);
            gdi::round_rect(hdc, rr.offset(0, TIP_SHADOW), 7, Some(p.shadow), None);
            gdi::round_rect(hdc, rr, 7, Some(p.tip_bg), Some((self.accent, 1)));
            gdi::text_in_rect(hdc, rr, &label, 15, p.text, 600, 1, 1, false);
            EndPaint(hwnd, &ps);
        }
    }

    /// 保证工具栏始终位于全屏覆盖层之上，避免绘制层拦截点击或绘制内容叠加到控件上。
    fn raise_toolbar(&self) {
        if self.tb_hwnd.is_null() {
            return;
        }
        unsafe {
            SetWindowPos(
                self.tb_hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
            );
        }
    }

    /// 一级工具栏条在工具栏窗口内靠左显示（二级设置栏与之一并左对齐，窗口只向右加宽）。
    fn toolbar_bar(&self, _win_w: i32) -> GRect {
        GRect::new(0, 0, TB_W, TB_H)
    }

    /// 左侧拖动区域：与右侧「鼠标」工具项同宽同高（34×34），以增大可拖动位置；
    /// 视觉上的 3×3 点阵图标居中绘制在该区域内。
    fn toolbar_grip_rect(&self) -> GRect {
        let (win_w, _) = self.toolbar_size();
        let bar = self.toolbar_bar(win_w);
        GRect::new(
            bar.x + (GRIP_W - ITEM_SIZE) / 2,
            bar.y + (TB_H - ITEM_SIZE) / 2,
            ITEM_SIZE,
            ITEM_SIZE,
        )
    }

    /// 光标位于左侧拖动把手（或正在拖动）时应显示四向移动光标。
    fn toolbar_cursor_is_move(&self, x: i32, y: i32) -> bool {
        self.tb_drag.is_some() || self.toolbar_grip_rect().contains(x, y)
    }

    fn toolbar_items(&self) -> Vec<GRect> {
        let (win_w, _) = self.toolbar_size();
        let bar = self.toolbar_bar(win_w);
        let n = ANNOT_ACTIONS.len() as i32;
        let start = bar.x + GRIP_W + 4;
        (0..n)
            .map(|i| {
                GRect::new(
                    start + i * 36,
                    bar.y + (TB_H - ITEM_SIZE) / 2,
                    ITEM_SIZE,
                    ITEM_SIZE,
                )
            })
            .collect()
    }

    fn toolbar_layout(&self) -> (GRect, GRect, DrawBarLayout) {
        let (w, h) = self.toolbar_size();
        let win = GRect::new(0, 0, w, h);
        let bar = self.toolbar_bar(w);
        let dl = match self.tool.annot_key() {
            Some(_) => {
                let tb = ToolbarLayout {
                    bar,
                    items: [GRect::default(); 18],
                    valid: true,
                };
                let (show_styles, show_opacity, show_colors) = self.draw_bar_flags();
                paint::draw_bar_layout_at_opts(
                    win,
                    &tb,
                    true,
                    show_styles,
                    show_opacity,
                    show_colors,
                    false,
                )
            }
            None => DrawBarLayout::default(),
        };
        (win, bar, dl)
    }

    /// 主题切换（深色 / 浅色）时刷新标注工具栏与浮窗配色。
    pub(crate) fn refresh_theme(&mut self, shared: &crate::Shared) {
        let palette = shared.palette();
        if palette == self.palette {
            return;
        }
        self.palette = palette;
        unsafe {
            if !self.tb_hwnd.is_null() {
                InvalidateRect(self.tb_hwnd, ptr::null(), 0);
            }
            if !self.tip_hwnd.is_null() {
                InvalidateRect(self.tip_hwnd, ptr::null(), 0);
            }
        }
    }

    pub(crate) fn paint_toolbar(&mut self, hwnd: HWND) {
        let (_, _, dl) = self.toolbar_layout();
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            self.paint_toolbar_into(hdc);
            EndPaint(hwnd, &ps);
        }
        self.draw_bar = dl;
        self.update_wheel_rects();
    }

    /// 将一级工具栏与二级设置栏绘制到指定 HDC（本地坐标），按当前深浅主题取色。
    pub(crate) fn paint_toolbar_into(&mut self, hdc: HDC) {
        let (win, bar, dl) = self.toolbar_layout();
        let items = self.toolbar_items();
        let accent = self.accent;
        let p = self.palette;
        let style = self
            .tool
            .annot_key()
            .map(|k| self.shared.settings().draw_style(k, accent & 0x00FF_FFFF))
            .unwrap_or_default();
        let hover = self.draw_hover.clone();
        let num_edit = self.num_edit.clone();
        gdi::fill_rect(hdc, win, CANCEL_COLOR);
        gdi::round_rect(hdc, bar, 9, Some(p.panel), Some((p.border, 1)));
        // 左侧拖动区域：3×3 方形点阵（宽高 1:1）在 34×34 拖动区域正中绘制
        let grip = self.toolbar_grip_rect();
        let dot_x = grip.x + (grip.w - GRIP_SPAN) / 2;
        let dot_y = grip.y + (grip.h - GRIP_SPAN) / 2;
        for i in 0..3 {
            for j in 0..3 {
                gdi::fill_rect(hdc, GRect::new(dot_x + i * 4, dot_y + j * 4, 2, 2), p.grip);
            }
        }
        let on_accent = ShotPalette::on_accent(accent);
        for (i, (act, icon, _label)) in ANNOT_ACTIONS.iter().enumerate() {
            let r = items[i];
            let active = match act {
                AnnotAction::Tool(t) => *t == self.tool && *t != Tool::Pointer,
                AnnotAction::Penetrate => self.penetrate,
                AnnotAction::Whiteboard => self.whiteboard && self.wb_color == 0xFFFF_FFFF,
                AnnotAction::Blackboard => self.whiteboard && self.wb_color == 0xFF00_0000,
                _ => false,
            };
            let hov = self.tb_hover == Some(i);
            if active {
                gdi::round_rect(hdc, r, 7, Some(accent), None);
                draw_icon(hdc, r.x + r.w / 2, r.y + r.h / 2, *icon, on_accent);
            } else if hov {
                gdi::round_rect(hdc, r, 7, Some(p.chip_hover), None);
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
    }

    /// 拖动工具栏到屏幕坐标 `(cx, cy)` 对应的位置（按抓取偏移换算并夹紧在屏幕内）。
    fn toolbar_drag_to(&mut self, cx: i32, cy: i32) {
        let Some((ox, oy)) = self.tb_drag else {
            return;
        };
        self.tb_pos = (cx - ox, cy - oy);
        let g = self.toolbar_geom();
        self.tb_pos.0 = self.tb_pos.0.clamp(
            self.screen.x + 6,
            (self.screen.right() - g.w - 6).max(self.screen.x + 6),
        );
        self.tb_pos.1 = self.tb_pos.1.clamp(
            self.screen.y + 6,
            (self.screen.bottom() - g.h - 6).max(self.screen.y + 6),
        );
        unsafe {
            SetWindowPos(
                self.tb_hwnd,
                ptr::null_mut(),
                self.tb_pos.0,
                self.tb_pos.1,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE,
            );
        }
        self.update_wheel_rects();
    }

    fn toolbar_hover(&mut self, hwnd: HWND, x: i32, y: i32) {
        if self.tb_drag.is_some() {
            // 抓取偏移按屏幕坐标记录（GetCursorPos - tb_pos），移动必须使用屏幕光标坐标，
            // 不能用 WM_MOUSEMOVE 的客户区坐标，否则工具栏会跳到屏幕左上角。
            let mut pt = POINT { x: 0, y: 0 };
            unsafe { GetCursorPos(&mut pt) };
            self.hide_tip();
            self.toolbar_drag_to(pt.x, pt.y);
            return;
        }
        let (_, _, dl) = self.toolbar_layout();
        let items = self.toolbar_items();
        let hov = items.iter().position(|r| r.contains(x, y));
        let dh = paint::draw_hit(&dl, x, y);
        if self.tb_hover != hov || self.draw_hover != dh {
            self.tb_hover = hov;
            self.draw_hover = dh;
            self.refresh_tip();
            unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
        }
    }

    fn toolbar_leave(&mut self, hwnd: HWND) {
        if self.tb_hover.take().is_some() || self.draw_hover.take().is_some() {
            self.hide_tip();
            unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
        } else {
            self.hide_tip();
        }
    }

    pub(crate) fn toolbar_click(&mut self, hwnd: HWND, x: i32, y: i32, shared: &crate::Shared) {
        let (_, _bar, dl) = self.toolbar_layout();
        if let Some(hit) = paint::draw_hit(&dl, x, y) {
            self.handle_draw_hit(hwnd, hit, shared);
            return;
        }
        let items = self.toolbar_items();
        if let Some(i) = items.iter().position(|r| r.contains(x, y)) {
            self.action(hwnd, ANNOT_ACTIONS[i].0, shared);
        } else if self.toolbar_grip_rect().contains(x, y) {
            let mut pt = POINT { x: 0, y: 0 };
            unsafe { GetCursorPos(&mut pt) };
            self.tb_drag = Some((pt.x - self.tb_pos.0, pt.y - self.tb_pos.1));
            self.hide_tip();
            unsafe { SetCapture(hwnd) };
        }
    }

    /// 鼠标滚轮调节二级设置栏数值：粗细按 1/档、透明度按 5%/档；
    /// 仅当光标位于对应数值控件（减 / 数值框 / 加）上时生效。
    pub(crate) fn toolbar_wheel(
        &mut self,
        hwnd: HWND,
        x: i32,
        y: i32,
        delta: i32,
        shared: &crate::Shared,
    ) -> bool {
        let Some(key) = self.tool.annot_key() else {
            return false;
        };
        let (_, _, dl) = self.toolbar_layout();
        let Some(hit) = paint::draw_hit(&dl, x, y) else {
            return false;
        };
        if delta == 0 {
            return false;
        }
        let steps = if delta > 0 {
            (delta + 119) / 120
        } else {
            -((-delta + 119) / 120)
        };
        let accent = self.accent & 0x00FF_FFFF;
        let mut settings = shared.settings();
        let mut style = settings.draw_style(key, accent);
        let before = style;
        match hit {
            DrawHit::WidthDec | DrawHit::WidthInput | DrawHit::WidthInc => {
                style.width = (style.width + steps as f32).clamp(1.0, 60.0);
                if let Some(edit) = self
                    .num_edit
                    .as_mut()
                    .filter(|n| n.field == NumField::Width)
                {
                    edit.text = format!("{}", style.width.round().max(1.0) as i32);
                    edit.fresh = true;
                }
            }
            DrawHit::OpacityDec | DrawHit::OpacityInput | DrawHit::OpacityInc => {
                let next = (style.opacity as i32 + steps * 5).clamp(0, 100) as u32;
                style.opacity = next;
                if let Some(edit) = self
                    .num_edit
                    .as_mut()
                    .filter(|n| n.field == NumField::Opacity)
                {
                    edit.text = format!("{next}");
                    edit.fresh = true;
                }
            }
            _ => return false,
        }
        if style != before {
            settings.set_draw_style(key, style, accent);
            shared.update_settings(settings);
        }
        unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
        true
    }

    fn action(&mut self, hwnd: HWND, act: AnnotAction, shared: &crate::Shared) {
        match act {
            AnnotAction::Tool(t) => {
                // 切换工具时把正在输入的文字提交到画布（与截图工具一致）。
                self.commit_text(true, shared);
                // 再次点击当前绘制工具回到普通鼠标（穿透）状态。
                let next = if self.tool == t { Tool::Pointer } else { t };
                self.tool = next;
                self.num_edit = None;
                self.draw_hover = None;
                if next == Tool::Pointer {
                    self.drawing = false;
                    self.prev_preview = None;
                    self.snapshot = None;
                    self.penetrate = true;
                    unsafe { ReleaseCapture() };
                } else {
                    self.penetrate = false;
                }
                self.apply_penetrate();
                self.sync_toolbar();
                unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
            }
            AnnotAction::Penetrate => {
                self.commit_text(true, shared);
                self.tool = Tool::Pointer;
                self.penetrate = true;
                self.apply_penetrate();
                self.sync_toolbar();
                unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
            }
            AnnotAction::Whiteboard => self.toggle_whiteboard(hwnd, shared, 0xFFFF_FFFF),
            AnnotAction::Blackboard => self.toggle_whiteboard(hwnd, shared, 0xFF00_0000),
            AnnotAction::Clear => self.clear(),
            AnnotAction::Save => self.save(hwnd, shared),
            // 交给引擎线程在自身消息循环中执行销毁与状态清理：不能在工具栏/覆盖层
            // 的窗口过程内同步销毁窗口并释放自身状态（会触发重入与释放后使用）。
            AnnotAction::Close => {
                self.commit_text(true, shared);
                unsafe {
                    let ctrl = super::engine_ctrl_hwnd() as isize;
                    if ctrl != 0 {
                        windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                            ctrl as HWND,
                            crate::WM_APP_TRIGGER,
                            3,
                            0,
                        );
                    }
                }
            }
        }
    }

    /// 切换白板 / 黑板：再次点击同一种板关闭；点击另一种板直接切换底色。
    fn toggle_whiteboard(&mut self, hwnd: HWND, shared: &crate::Shared, color: u32) {
        self.commit_text(true, shared);
        if self.whiteboard && self.wb_color == color {
            self.whiteboard = false;
            self.penetrate = self.tool == Tool::Pointer;
        } else {
            self.whiteboard = true;
            self.wb_color = color;
            self.penetrate = false;
        }
        self.apply_penetrate();
        self.reset_canvas();
        unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
    }

    pub(crate) fn persist_tb_pos(&self, shared: &crate::Shared) {
        let mut settings = shared.settings();
        settings.annot_bar_pos = Some(self.tb_pos);
        shared.update_settings(settings);
    }

    /// 将当前标注画布与屏幕底图合成为不透明图像：透明像素保留当前屏幕显示，
    /// 标注像素按 alpha 叠加其上（白板 / 黑板模式则保留白板底色与标注内容）。
    fn flattened_image(&self) -> ImageBuf {
        let w = self.canvas.w;
        let h = self.canvas.h;
        self.canvas.flush();
        let src = self.canvas.px();
        let mut out = match self.backdrop.as_ref().filter(|b| b.w == w && b.h == h) {
            Some(b) => ImageBuf {
                w,
                h,
                px: b
                    .px
                    .iter()
                    .map(|p| (p & 0x00FF_FFFF) | 0xFF00_0000)
                    .collect(),
            },
            None => ImageBuf {
                w,
                h,
                px: vec![0xFF00_0000; (w as usize) * (h as usize)],
            },
        };
        for (dst, &p) in out.px.iter_mut().zip(src.iter()) {
            if p == ANNOT_BG {
                continue;
            }
            let a = (p >> 24) & 0xff;
            let (sr, sg, sb) = gdi::channels(p);
            if a >= 0xFF {
                *dst = 0xFF00_0000 | (p & 0x00FF_FFFF);
            } else if a == 0 {
                // GDI 直接绘制到画布的像素（如序号文字）alpha 可能为 0，按不透明内容保留。
                *dst = 0xFF00_0000 | (p & 0x00FF_FFFF);
            } else {
                let fa = a as f32 / 255.0;
                let (dr, dg, db) = gdi::channels(*dst);
                let r = (sr as f32 * fa + dr as f32 * (1.0 - fa)).round() as u32;
                let g = (sg as f32 * fa + dg as f32 * (1.0 - fa)).round() as u32;
                let b = (sb as f32 * fa + db as f32 * (1.0 - fa)).round() as u32;
                *dst = 0xFF00_0000
                    | (r.clamp(0, 255) << 16)
                    | (g.clamp(0, 255) << 8)
                    | b.clamp(0, 255);
            }
        }
        out
    }

    fn save(&self, hwnd: HWND, shared: &crate::Shared) {
        let img = self.flattened_image();
        let settings = shared.settings();
        let (format, quality) = (settings.save_format, settings.save_quality);
        let ctrl = super::engine_ctrl_hwnd() as isize;
        let owner = hwnd as isize;
        std::thread::spawn(move || {
            let dir = picker::pick_folder(owner as HWND);
            if let Some(dir) = dir {
                let name = format!("{}.{}", gdi::timestamp_name(), format.ext());
                let path = std::path::Path::new(&dir).join(name);
                if let Err(e) = img.save_image(&path, format, quality) {
                    crate::engine_log(format!("annot save failed: {e}"));
                }
            }
            if ctrl != 0 {
                unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                        ctrl as HWND,
                        crate::WM_APP_ANNOT_SAVE_DONE,
                        0,
                        0,
                    );
                }
            }
        });
    }

    pub(crate) fn save_backup(&self, shared: &crate::Shared) {
        let settings = shared.settings();
        if !settings.backup_annot {
            return;
        }
        let img = self.flattened_image();
        super::backup_image(
            "annotation",
            &img,
            settings.save_format,
            settings.save_quality,
        );
    }

    fn handle_draw_hit(&mut self, hwnd: HWND, hit: DrawHit, shared: &crate::Shared) {
        let Some(key) = self.tool.annot_key() else {
            return;
        };
        let mut settings = shared.settings();
        let accent = self.accent & 0x00FF_FFFF;
        let mut style = settings.draw_style(key, accent);
        match hit {
            DrawHit::WidthDec => style.width = (style.width - 1.0).clamp(1.0, 60.0),
            DrawHit::WidthInc => style.width = (style.width + 1.0).clamp(1.0, 60.0),
            DrawHit::OpacityDec => style.opacity = style.opacity.saturating_sub(5),
            DrawHit::OpacityInc => style.opacity = (style.opacity + 5).min(100),
            DrawHit::Style(s) => style.style = s,
            DrawHit::Color(c) => style.color = c,
            DrawHit::WidthInput => {
                self.num_edit = Some(NumEdit {
                    field: NumField::Width,
                    text: format!("{}", style.width.round().max(1.0) as i32),
                    fresh: true,
                });
                unsafe { SetFocus(hwnd) };
                unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
                return;
            }
            DrawHit::OpacityInput => {
                self.num_edit = Some(NumEdit {
                    field: NumField::Opacity,
                    text: format!("{}", style.opacity.min(100)),
                    fresh: true,
                });
                unsafe { SetFocus(hwnd) };
                unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
                return;
            }
            DrawHit::Custom => {
                if let Some(color) = gdi::choose_color(hwnd, style.color) {
                    style.color = color;
                } else {
                    return;
                }
            }
        }
        settings.set_draw_style(key, style, accent);
        shared.update_settings(settings);
        unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
    }

    pub(crate) fn toolbar_on_char(&mut self, hwnd: HWND, code: u32, shared: &crate::Shared) {
        let Some(edit) = self.num_edit.as_mut() else {
            return;
        };
        match code {
            8 => {
                edit.text.pop();
            }
            13 => {
                let Some(key) = self.tool.annot_key() else {
                    return;
                };
                let Some(edit) = self.num_edit.clone() else {
                    return;
                };
                if let Ok(v) = edit.text.parse::<f32>() {
                    let mut settings = shared.settings();
                    let mut st = settings.draw_style(key, self.accent & 0x00FF_FFFF);
                    match edit.field {
                        NumField::Width => st.width = v.clamp(1.0, 60.0),
                        NumField::Opacity => st.opacity = v.clamp(0.0, 100.0) as u32,
                    }
                    settings.set_draw_style(key, st, self.accent & 0x00FF_FFFF);
                    shared.update_settings(settings);
                }
                self.num_edit = None;
            }
            27 => self.num_edit = None,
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
        unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
    }

    // ─────────────────────── 屏幕绘制（实际像素） ───────────────────────

    fn restore_prev_preview(&mut self) {
        if let Some(prev) = self.prev_preview.take() {
            if let Some(snapshot) = &self.snapshot {
                let w = self.canvas.w;
                let x0 = prev.x.max(0);
                let y0 = prev.y.max(0);
                let x1 = prev.right().min(w);
                let y1 = prev.bottom().min(self.canvas.h);
                if x1 > x0 && y1 > y0 {
                    self.canvas.flush();
                    let dst = self.canvas.px_mut();
                    for y in y0..y1 {
                        let row = (y as usize) * (w as usize);
                        dst[row + x0 as usize..row + x1 as usize]
                            .copy_from_slice(&snapshot[row + x0 as usize..row + x1 as usize]);
                    }
                }
            }
        }
    }

    fn blend_disk(&mut self, x: i32, y: i32, radius: i32, color: u32, alpha: f32) {
        if radius <= 0 || alpha <= 0.0 {
            return;
        }
        let occ = self.toolbar_local_rect();
        self.canvas.flush();
        let w = self.canvas.w;
        let h = self.canvas.h;
        let px = self.canvas.px_mut();
        let r2 = (radius * radius) as f32;
        for dy in -radius..=radius {
            let yy = y + dy;
            if yy < 0 || yy >= h {
                continue;
            }
            for dx in -radius..=radius {
                let xx = x + dx;
                if xx < 0 || xx >= w || occ.contains(xx, yy) {
                    continue;
                }
                let d2 = (dx * dx + dy * dy) as f32;
                if d2 > r2 {
                    continue;
                }
                let edge = if radius > 2 {
                    ((r2 - d2).sqrt() / radius as f32).min(1.0)
                } else {
                    1.0
                };
                let idx = (yy as usize) * (w as usize) + (xx as usize);
                blend_annot_pixel(&mut px[idx], color, alpha * edge);
            }
        }
    }

    fn blend_line(
        &mut self,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        width: f32,
        color: u32,
        alpha: f32,
        style: LineStyle,
    ) {
        let radius = (width / 2.0).round().max(1.0) as i32;
        let dx = x1 - x0;
        let dy = y1 - y0;
        let steps = dx.abs().max(dy.abs()).max(1);
        let dash = match style {
            LineStyle::Solid => 0,
            LineStyle::Double => 0,
            LineStyle::Dashed => 18,
            LineStyle::DoubleDashed => 12,
            LineStyle::Wavy => 0,
        };
        for i in 0..=steps {
            if dash > 0 {
                let phase = i % (dash * 2);
                if phase >= dash {
                    continue;
                }
            }
            let x = x0 + ((dx as f32) * (i as f32 / steps as f32)).round() as i32;
            let y = y0 + ((dy as f32) * (i as f32 / steps as f32)).round() as i32;
            self.blend_disk(x, y, radius, color, alpha);
        }
    }

    fn blend_rect(&mut self, p0: (i32, i32), p1: (i32, i32), st: &DrawStyle, alpha: f32) {
        let (x0, y0) = self.local(p0.0, p0.1);
        let (x1, y1) = self.local(p1.0, p1.1);
        let c = st.color & 0x00FF_FFFF;
        let w = st.width;
        self.blend_line(x0, y0, x1, y0, w, c, alpha, st.style);
        self.blend_line(x1, y0, x1, y1, w, c, alpha, st.style);
        self.blend_line(x1, y1, x0, y1, w, c, alpha, st.style);
        self.blend_line(x0, y1, x0, y0, w, c, alpha, st.style);
    }

    fn blend_ellipse(&mut self, p0: (i32, i32), p1: (i32, i32), st: &DrawStyle, alpha: f32) {
        let (a, b) = self.local(p0.0, p0.1);
        let (c, d) = self.local(p1.0, p1.1);
        let x0 = a.min(c);
        let y0 = b.min(d);
        let x1 = a.max(c);
        let y1 = b.max(d);
        let rx = ((x1 - x0) / 2).max(1);
        let ry = ((y1 - y0) / 2).max(1);
        let cx = x0 + rx;
        let cy = y0 + ry;
        let steps = (2 * (rx + ry)).max(24);
        let color = st.color & 0x00FF_FFFF;
        let mut prev: Option<(i32, i32)> = None;
        for i in 0..=steps {
            let ang = std::f32::consts::TAU * (i as f32) / (steps as f32);
            let x = cx + (ang.cos() * rx as f32).round() as i32;
            let y = cy + (ang.sin() * ry as f32).round() as i32;
            if let Some((px, py)) = prev {
                self.blend_line(px, py, x, y, st.width, color, alpha, st.style);
            }
            prev = Some((x, y));
        }
    }

    fn blend_arrow(&mut self, p0: (i32, i32), p1: (i32, i32), st: &DrawStyle, alpha: f32) {
        let (x0, y0) = self.local(p0.0, p0.1);
        let (x1, y1) = self.local(p1.0, p1.1);
        let c = st.color & 0x00FF_FFFF;
        self.blend_line(x0, y0, x1, y1, st.width, c, alpha, st.style);
        let ang = ((y1 - y0) as f32).atan2((x1 - x0) as f32);
        let head = (st.width * 3.5).max(14.0);
        for off in [0.55, -0.55] {
            let a = ang + std::f32::consts::PI + off;
            let hx = x1 + (a.cos() * head).round() as i32;
            let hy = y1 + (a.sin() * head).round() as i32;
            self.blend_line(x1, y1, hx, hy, st.width, c, alpha, LineStyle::Solid);
        }
    }

    /// 自由笔画（画笔 / 荧光笔）的笔刷半径（画布像素）。
    fn stroke_radius(&self, st: &DrawStyle) -> f32 {
        match self.tool {
            Tool::Highlighter => (st.width.max(10.0) * 0.5).max(5.0),
            _ => (st.width * 0.5).max(1.0),
        }
    }

    /// 自由笔画的颜色混合强度（荧光笔保持半透明叠加色）。
    fn stroke_alpha(&self, st: &DrawStyle) -> f32 {
        match self.tool {
            Tool::Highlighter => (st.opacity as f32 / 100.0 * 0.32).clamp(0.05, 0.6),
            _ => st.opacity as f32 / 100.0,
        }
    }

    fn uses_stroke_mask(&self) -> bool {
        matches!(self.tool, Tool::Brush | Tool::Highlighter)
    }

    /// 开始一笔蒙版式自由笔画：清空整笔覆盖率蒙版并落笔首个点。
    fn begin_masked_stroke(&mut self, p: (i32, i32), st: &DrawStyle) {
        let len = (self.canvas.w as usize) * (self.canvas.h as usize);
        if self.stroke_mask.len() != len {
            self.stroke_mask = vec![0u8; len];
        } else {
            self.stroke_mask.fill(0);
        }
        self.stamp_mask_segment(p, p, st);
    }

    /// 把一段笔迹（圆头笔刷沿线段扫过）写入覆盖率蒙版：同一像素取最大覆盖率，
    /// 重叠 / 回折不会叠加，避免荧光笔出现深浅不一的大片色块。
    fn stamp_mask_segment(&mut self, a: (i32, i32), b: (i32, i32), st: &DrawStyle) {
        let (ax, ay) = self.local(a.0, a.1);
        let (bx, by) = self.local(b.0, b.1);
        let rad = self.stroke_radius(st);
        let ir = rad.ceil() as i32;
        let occ = self.toolbar_local_rect();
        let w = self.canvas.w;
        let h = self.canvas.h;
        let dx = (bx - ax) as f32;
        let dy = (by - ay) as f32;
        let len = (dx * dx + dy * dy).sqrt();
        let step = (rad * 0.25).max(0.75);
        let n = if len < 0.01 {
            0
        } else {
            (len / step).ceil() as i32
        };
        let mask = &mut self.stroke_mask;
        let mut stamp = |cx: f32, cy: f32| {
            let x0 = ((cx.floor() as i32) - ir).max(0);
            let x1 = ((cx.ceil() as i32) + ir).min(w - 1);
            let y0 = ((cy.floor() as i32) - ir).max(0);
            let y1 = ((cy.ceil() as i32) + ir).min(h - 1);
            for py in y0..=y1 {
                let row = (py as usize) * (w as usize);
                for px in x0..=x1 {
                    if occ.contains(px, py) {
                        continue;
                    }
                    let ddx = px as f32 + 0.5 - cx;
                    let ddy = py as f32 + 0.5 - cy;
                    let d = (ddx * ddx + ddy * ddy).sqrt();
                    let c = (rad + 0.5 - d).clamp(0.0, 1.0);
                    if c > 0.0 {
                        let v = (c * 255.0).round() as u8;
                        let idx = row + px as usize;
                        if v > mask[idx] {
                            mask[idx] = v;
                        }
                    }
                }
            }
        };
        if n == 0 {
            stamp(ax as f32, ay as f32);
        } else {
            for k in 0..=n {
                let f = k as f32 / n as f32;
                stamp(ax as f32 + dx * f, ay as f32 + dy * f);
            }
        }
    }

    /// 用快照 + 当前整笔蒙版重绘 `dirty` 区域：区域内每像素 = 落笔前画面 + 蒙版覆盖率混合，
    /// 因此同一笔内任意重叠段颜色一致，且只提交变化区域。
    fn composite_mask(&mut self, dirty: GRect, st: &DrawStyle) {
        let Some(snap) = self.snapshot.as_ref() else {
            return;
        };
        let w = self.canvas.w;
        let h = self.canvas.h;
        let x0 = dirty.x.max(0);
        let y0 = dirty.y.max(0);
        let x1 = dirty.right().min(w);
        let y1 = dirty.bottom().min(h);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let color = st.color & 0x00FF_FFFF;
        let alpha = self.stroke_alpha(st);
        let occ = self.toolbar_local_rect();
        self.canvas.flush();
        let mask = &self.stroke_mask;
        let px = self.canvas.px_mut();
        for y in y0..y1 {
            let row = (y as usize) * (w as usize);
            for x in x0..x1 {
                let idx = row + x as usize;
                px[idx] = snap[idx];
                if occ.contains(x, y) {
                    continue;
                }
                let cov = mask[idx];
                if cov != 0 {
                    let a = alpha * (cov as f32 / 255.0);
                    blend_annot_pixel(&mut px[idx], color, a);
                }
            }
        }
    }

    fn blend_mosaic(&mut self, p0: (i32, i32), p1: (i32, i32)) {
        let (x0, y0) = self.local(p0.0, p0.1);
        let (x1, y1) = self.local(p1.0, p1.1);
        const CELL: i32 = 10;
        let radius = 12;
        let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
        let occ = self.toolbar_local_rect();
        let w = self.canvas.w;
        let h = self.canvas.h;
        // 标注层本身是透明的，马赛克必须从会话开始前抓取的屏幕底图取像素，
        // 再把块平均色以不透明像素写入标注层覆盖原画面。
        let Some(backdrop) = self.backdrop.as_ref() else {
            return;
        };
        if backdrop.w != w || backdrop.h != h {
            return;
        }
        let mut blocks: std::collections::HashSet<(i32, i32)> = std::collections::HashSet::new();
        for i in 0..=steps {
            let cx = x0 + (((x1 - x0) as f32) * (i as f32 / steps as f32)).round() as i32;
            let cy = y0 + (((y1 - y0) as f32) * (i as f32 / steps as f32)).round() as i32;
            let bx0 = (cx - radius) / CELL;
            let bx1 = (cx + radius) / CELL;
            let by0 = (cy - radius) / CELL;
            let by1 = (cy + radius) / CELL;
            for by in by0..=by1 {
                for bx in bx0..=bx1 {
                    let sx0 = bx * CELL;
                    let sy0 = by * CELL;
                    if sx0 < 0 || sy0 < 0 || sx0 + CELL > w || sy0 + CELL > h {
                        continue;
                    }
                    // 笔刷范围内的块（按块中心到落笔点的距离判定）
                    let ccx = sx0 as f32 + CELL as f32 * 0.5 - cx as f32;
                    let ccy = sy0 as f32 + CELL as f32 * 0.5 - cy as f32;
                    if ccx * ccx + ccy * ccy > (radius as f32 + CELL as f32 * 0.5).powi(2) {
                        continue;
                    }
                    if sx0 + CELL > occ.x
                        && sx0 < occ.right()
                        && sy0 + CELL > occ.y
                        && sy0 < occ.bottom()
                    {
                        continue;
                    }
                    blocks.insert((bx, by));
                }
            }
        }
        if blocks.is_empty() {
            return;
        }
        self.canvas.flush();
        let bw = w as usize;
        let src = &backdrop.px;
        let dst = self.canvas.px_mut();
        for (bx, by) in blocks {
            let sx0 = bx * CELL;
            let sy0 = by * CELL;
            let mut r: u64 = 0;
            let mut g: u64 = 0;
            let mut b: u64 = 0;
            for yy in sy0..sy0 + CELL {
                let row = (yy as usize) * bw;
                for xx in sx0..sx0 + CELL {
                    let p = src[row + xx as usize];
                    let (cr, cg, cb) = gdi::channels(p);
                    r += cr as u64;
                    g += cg as u64;
                    b += cb as u64;
                }
            }
            let n = (CELL * CELL) as u64;
            let avg =
                0xFF00_0000 | (((r / n) as u32) << 16) | (((g / n) as u32) << 8) | ((b / n) as u32);
            for yy in sy0..sy0 + CELL {
                let row = (yy as usize) * bw;
                for xx in sx0..sx0 + CELL {
                    dst[row + xx as usize] = avg;
                }
            }
        }
    }

    fn blend_eraser(&mut self, p0: (i32, i32), p1: (i32, i32), width: f32) {
        let (x0, y0) = self.local(p0.0, p0.1);
        let (x1, y1) = self.local(p1.0, p1.1);
        let radius = (width.max(6.0) / 2.0).round().max(3.0) as i32;
        let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
        let fill = if self.whiteboard {
            self.wb_color
        } else {
            ANNOT_BG
        };
        let occ = self.toolbar_local_rect();
        self.canvas.flush();
        let w = self.canvas.w;
        let h = self.canvas.h;
        let px = self.canvas.px_mut();
        let r2 = (radius * radius) as f32;
        for i in 0..=steps {
            let x = x0 + (((x1 - x0) as f32) * (i as f32 / steps as f32)).round() as i32;
            let y = y0 + (((y1 - y0) as f32) * (i as f32 / steps as f32)).round() as i32;
            for dy in -radius..=radius {
                let yy = y + dy;
                if yy < 0 || yy >= h {
                    continue;
                }
                for dx in -radius..=radius {
                    let xx = x + dx;
                    if xx < 0 || xx >= w || (dx * dx + dy * dy) as f32 > r2 || occ.contains(xx, yy)
                    {
                        continue;
                    }
                    px[(yy as usize) * (w as usize) + (xx as usize)] = fill;
                }
            }
        }
    }

    /// 把多行文字（可带末尾光标）以像素混合方式绘制到画布，返回受影响的画布区域。
    /// 使用与文字颜色对比的纯色键底图（黑色文字用白底、浅色文字用黑底），
    /// 通过色差计算抗锯齿覆盖率，黑色 / 白色文字同样可正常绘制。
    fn paint_text(
        &mut self,
        screen_pos: (i32, i32),
        text: &str,
        st: &DrawStyle,
        cursor: bool,
    ) -> Option<GRect> {
        if text.is_empty() && !cursor {
            return None;
        }
        let size = text_size_for_width(st.width);
        let color = st.color & 0x00FF_FFFF;
        let (x, y) = self.local(screen_pos.0, screen_pos.1);
        let line_h = ((size as f32) * 1.35).round() as i32;
        let lines: Vec<&str> = text.split('\n').collect();
        let mut maxw = 0;
        for l in &lines {
            let (w, _) = gdi::measure_text(self.canvas.hdc, l, size, 600);
            maxw = maxw.max(w);
        }
        let cursor_w = (size / 8).max(2);
        let tw = (maxw + cursor_w + 12).max(16);
        let th = (lines.len() as i32 * line_h + 8).max(16);
        let Some(tmp) = Dib::new(tw, th) else {
            return None;
        };
        let (cr, cg, cb) = gdi::channels(color);
        let lum = 0.299 * cr as f32 + 0.587 * cg as f32 + 0.114 * cb as f32;
        let key = if lum > 128.0 { 0x000000 } else { 0xFFFFFF };
        gdi::fill_rect(tmp.hdc, GRect::new(0, 0, tw, th), key);
        for (i, line) in lines.iter().enumerate() {
            if !line.is_empty() {
                gdi::text_at(tmp.hdc, 4, 2 + i as i32 * line_h, line, size, color, 600);
            }
        }
        if cursor {
            let last = lines.last().copied().unwrap_or("");
            let (lw, _) = gdi::measure_text(self.canvas.hdc, last, size, 600);
            let cy = 2 + (lines.len() as i32 - 1) * line_h;
            gdi::fill_rect(
                tmp.hdc,
                GRect::new(4 + lw + 2, cy, cursor_w, (line_h - 2).max(2)),
                color,
            );
        }
        let (kr, kg, kb) = gdi::channels(key);
        let denom = (cr as i32 - kr as i32)
            .abs()
            .max((cg as i32 - kg as i32).abs())
            .max((cb as i32 - kb as i32).abs())
            .max(1) as f32;
        let alpha = st.opacity as f32 / 100.0;
        let occ = self.toolbar_local_rect();
        self.canvas.flush();
        let w = self.canvas.w;
        let h = self.canvas.h;
        let dst = self.canvas.px_mut();
        tmp.flush();
        let src = tmp.px();
        for yy in 0..tmp.h {
            let dy = y - 2 + yy;
            if dy < 0 || dy >= h {
                continue;
            }
            for xx in 0..tmp.w {
                let dx = x - 4 + xx;
                if dx < 0 || dx >= w || occ.contains(dx, dy) {
                    continue;
                }
                let p = src[(yy as usize) * (tmp.w as usize) + (xx as usize)];
                let (pr, pg, pb) = gdi::channels(p);
                let cov = ((pr as i32 - kr as i32)
                    .abs()
                    .max((pg as i32 - kg as i32).abs())
                    .max((pb as i32 - kb as i32).abs()) as f32
                    / denom)
                    .clamp(0.0, 1.0);
                if cov > 0.004 {
                    blend_annot_pixel(
                        &mut dst[(dy as usize) * (w as usize) + (dx as usize)],
                        color,
                        alpha * cov,
                    );
                }
            }
        }
        Some(GRect::new(x - 4, y - 2, tw, th))
    }

    fn paint_number(&mut self, screen_pos: (i32, i32), n: u32, st: &DrawStyle) {
        let (x, y) = self.local(screen_pos.0, screen_pos.1);
        if self.toolbar_local_rect().contains(x, y) {
            return;
        }
        let r = (st.width * 2.2).round().max(12.0) as i32;
        let color = st.color & 0x00FF_FFFF;
        self.blend_disk(x, y, r, color, st.opacity as f32 / 100.0);
        let label = n.to_string();
        let size = (r as f32 * 1.1).round().max(11.0) as i32;
        let (tw, th) = gdi::measure_text(self.canvas.hdc, &label, size, 700);
        let (cr, cg, cb) = gdi::channels(color);
        let lum = 0.299 * cr as f32 + 0.587 * cg as f32 + 0.114 * cb as f32;
        let fg = if lum > 150.0 { 0x0B0E14 } else { 0xFFFFFF };
        gdi::text_at(
            self.canvas.hdc,
            x - tw / 2,
            y - th / 2,
            &label,
            size,
            fg,
            700,
        );
        self.present();
    }

    /// 根据当前工具在画布上绘制一段（全部为像素级操作，不创建绘制对象）。
    fn draw_stroke_segment(&mut self, p0: (i32, i32), p1: (i32, i32), st: &DrawStyle) {
        let alpha = st.opacity as f32 / 100.0;
        match self.tool {
            Tool::Rect => self.blend_rect(p0, p1, st, alpha),
            Tool::Ellipse => self.blend_ellipse(p0, p1, st, alpha),
            Tool::Line => {
                let (a, b) = self.local(p0.0, p0.1);
                let (c, d) = self.local(p1.0, p1.1);
                self.blend_line(
                    a,
                    b,
                    c,
                    d,
                    st.width,
                    st.color & 0x00FF_FFFF,
                    alpha,
                    st.style,
                );
            }
            Tool::Arrow => self.blend_arrow(p0, p1, st, alpha),
            // 画笔与荧光笔走蒙版式自由笔画（stamp_mask_segment / composite_mask）
            Tool::Brush | Tool::Highlighter => {}
            Tool::Mosaic => self.blend_mosaic(p0, p1),
            Tool::Eraser => self.blend_eraser(p0, p1, st.width),
            _ => {}
        }
    }

    /// 蒙版式自由笔画一段笔迹的脏区（画布坐标）：仅覆盖笔刷半径 + 抗锯齿边，
    /// 避免大粗细时每帧重传过大区域导致卡顿。
    fn stroke_bbox(&self, p0: (i32, i32), p1: (i32, i32), st: &DrawStyle) -> GRect {
        let pad = self.stroke_radius(st).ceil() as i32 + 3;
        let (x0, y0) = self.local(p0.0.min(p1.0) - pad, p0.1.min(p1.1) - pad);
        let (x1, y1) = self.local(p0.0.max(p1.0) + pad, p0.1.max(p1.1) + pad);
        GRect::new(x0, y0, x1 - x0, y1 - y0)
    }

    fn preview_bbox(&self, p0: (i32, i32), p1: (i32, i32), st: &DrawStyle) -> GRect {
        let mut pad = (st.width * 4.0).round().max(16.0) as i32;
        if self.tool == Tool::Mosaic {
            // 马赛克按 8px 网格对齐，块边缘可能超出笔刷半径约一个格子
            pad = pad.max(24);
        }
        let (x0, y0) = self.local(p0.0.min(p1.0) - pad, p0.1.min(p1.1) - pad);
        let (x1, y1) = self.local(p0.0.max(p1.0) + pad, p0.1.max(p1.1) + pad);
        GRect::new(x0, y0, x1 - x0, y1 - y0)
    }

    pub(crate) fn on_overlay_lbutton_down(
        &mut self,
        hwnd: HWND,
        x: i32,
        y: i32,
        shared: &crate::Shared,
    ) {
        if self.penetrate || self.tool == Tool::Pointer {
            return;
        }
        if self.toolbar_geom().contains(x, y) {
            return;
        }
        if self.tool != Tool::Text && self.text_pos.is_some() {
            self.commit_text(true, shared);
        }
        let st = self.style(shared);
        if self.tool == Tool::Text {
            self.start_text_edit(hwnd, x, y, shared);
            return;
        }
        if self.tool == Tool::Number {
            let n = self.next_number.max(1);
            self.next_number = n + 1;
            self.paint_number((x, y), n, &st);
            return;
        }
        self.drawing = true;
        self.start = (x, y);
        self.last = (x, y);
        self.canvas.flush();
        self.snapshot = Some(self.canvas.px().to_vec());
        self.prev_preview = None;
        let dirty = if self.uses_stroke_mask() {
            self.stroke_bbox((x, y), (x, y), &st)
        } else {
            self.preview_bbox((x, y), (x, y), &st)
        };
        if self.uses_stroke_mask() {
            self.begin_masked_stroke((x, y), &st);
            self.composite_mask(dirty, &st);
        } else {
            self.draw_stroke_segment((x, y), (x, y), &st);
        }
        self.present_dirty(Some(dirty));
        unsafe { SetCapture(hwnd) };
    }

    pub(crate) fn on_overlay_mouse_move(&mut self, x: i32, y: i32, shared: &crate::Shared) {
        if !self.drawing {
            return;
        }
        let st = self.style(shared);
        let prev = self.last;
        // 自由笔画始终沿“上一采样点 → 当前点”增量绘制，不能从起点直连当前点，
        // 否则快速移动时会在起点与光标之间扫出一大片扇形区域。
        if self.uses_stroke_mask() {
            let dirty = self.stroke_bbox(prev, (x, y), &st);
            self.stamp_mask_segment(prev, (x, y), &st);
            self.composite_mask(dirty, &st);
            self.last = (x, y);
            self.present_dirty(Some(dirty));
            return;
        }
        if matches!(self.tool, Tool::Mosaic | Tool::Eraser) {
            let dirty = self.preview_bbox(prev, (x, y), &st);
            self.draw_stroke_segment(prev, (x, y), &st);
            self.last = (x, y);
            self.present_dirty(Some(dirty));
            return;
        }
        // 形状类工具（矩形 / 圆形 / 直线 / 箭头）：先恢复上一帧预览再绘制新预览。
        // 必须在 restore_prev_preview 取走 prev_preview 之前记录旧预览区域，
        // 否则局部更新会漏掉上一帧形状的其余边，留下残影。
        let prev_dirty = self.prev_preview;
        self.restore_prev_preview();
        self.draw_stroke_segment(self.start, (x, y), &st);
        self.prev_preview = Some(self.preview_bbox(self.start, (x, y), &st));
        self.last = (x, y);
        // 仅重传本次变化的区域：旧预览区 ∪ 新预览区。
        let seg = self.preview_bbox(prev, (x, y), &st);
        let dirty = match prev_dirty {
            Some(p) => union_rect(union_rect(p, seg), self.prev_preview.unwrap_or(seg)),
            None => seg,
        };
        self.present_dirty(Some(dirty));
    }

    pub(crate) fn on_overlay_lbutton_up(&mut self) {
        if !self.drawing {
            return;
        }
        self.drawing = false;
        self.prev_preview = None;
        self.snapshot = None;
        unsafe { ReleaseCapture() };
    }

    /// 从快照恢复画布指定区域（文字预览重绘 / 取消时使用）。
    fn restore_region_from_snapshot(&mut self, r: GRect) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let w = self.canvas.w;
        let h = self.canvas.h;
        let x0 = r.x.max(0);
        let y0 = r.y.max(0);
        let x1 = r.right().min(w);
        let y1 = r.bottom().min(h);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.canvas.flush();
        let dst = self.canvas.px_mut();
        for y in y0..y1 {
            let row = (y as usize) * (w as usize);
            dst[row + x0 as usize..row + x1 as usize]
                .copy_from_slice(&snapshot[row + x0 as usize..row + x1 as usize]);
        }
    }

    /// 刷新文字实时预览：恢复上一次文字区域后按当前输入重绘（带末尾光标），
    /// 仅提交旧 / 新文字区域的并集，避免每次按键重传整屏。
    fn refresh_text_preview(&mut self, st: &DrawStyle) {
        let Some(pos) = self.text_pos else {
            return;
        };
        let old = self.text_dirty.take();
        if let Some(old) = old {
            self.restore_region_from_snapshot(old);
        }
        let buf = std::mem::take(&mut self.text_buf);
        let new_dirty = self.paint_text(pos, &buf, st, true);
        self.text_buf = buf;
        let dirty = match (old, new_dirty) {
            (Some(o), Some(n)) => Some(union_rect(o, n)),
            (Some(o), None) => Some(o),
            (None, Some(n)) => Some(n),
            (None, None) => None,
        };
        self.text_dirty = new_dirty;
        if let Some(d) = dirty {
            self.present_dirty(Some(d));
        }
    }

    /// 进入文字输入（参考截图工具：直接在当前画布上实时输入，点击其他位置 / 切换工具完成）。
    fn start_text_edit(&mut self, hwnd: HWND, x: i32, y: i32, shared: &crate::Shared) {
        if self.text_pos.is_some() {
            self.commit_text(true, shared);
        }
        self.canvas.flush();
        self.snapshot = Some(self.canvas.px().to_vec());
        self.text_pos = Some((x, y));
        self.text_buf.clear();
        self.text_surrogate = None;
        self.text_dirty = None;
        // 覆盖层为分层窗口，其子编辑控件不会显示；改为让覆盖层自身取得键盘焦点，
        // 由 WM_CHAR 直接驱动画布上的实时文字绘制。
        super::force_foreground(hwnd);
        let st = self.style(shared);
        self.refresh_text_preview(&st);
    }

    /// 处理文字输入字符：退格删除、回车换行、其余字符追加（含 UTF-16 代理对）。
    pub(crate) fn on_text_char(&mut self, code: u32, shared: &crate::Shared) {
        if self.text_pos.is_none() {
            return;
        }
        match code {
            8 => {
                self.text_buf.pop();
                self.text_surrogate = None;
            }
            13 => {
                self.text_buf.push('\n');
                self.text_surrogate = None;
            }
            c if c < 32 => return,
            c => {
                if (0xD800..=0xDBFF).contains(&c) {
                    self.text_surrogate = Some(c as u16);
                    return;
                }
                let ch = if (0xDC00..=0xDFFF).contains(&c) {
                    self.text_surrogate
                        .take()
                        .and_then(|hi| char::decode_utf16([hi, c as u16]).next())
                        .and_then(|r| r.ok())
                } else {
                    self.text_surrogate = None;
                    char::from_u32(c)
                };
                if let Some(ch) = ch {
                    self.text_buf.push(ch);
                }
            }
        }
        let st = self.style(shared);
        self.refresh_text_preview(&st);
    }

    /// 提交或取消当前文字输入：取消时恢复落笔前画面；提交时保留文字（空白文本等同取消）。
    pub(crate) fn commit_text(&mut self, commit: bool, shared: &crate::Shared) {
        let Some(pos) = self.text_pos.take() else {
            return;
        };
        let old = self.text_dirty.take();
        if let Some(old) = old {
            self.restore_region_from_snapshot(old);
        }
        let text = std::mem::take(&mut self.text_buf);
        self.text_surrogate = None;
        let mut dirty = old;
        if commit && !text.trim().is_empty() {
            let st = self.style(shared);
            if let Some(r) = self.paint_text(pos, &text, &st, false) {
                dirty = Some(match dirty {
                    Some(o) => union_rect(o, r),
                    None => r,
                });
            }
        }
        if !self.drawing {
            self.snapshot = None;
        }
        if let Some(d) = dirty {
            self.present_dirty(Some(d));
        }
    }

    pub(crate) fn on_overlay_msg(
        &mut self,
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
        shared: &crate::Shared,
    ) -> Option<LRESULT> {
        match msg {
            WM_ERASEBKGND => Some(1),
            WM_PAINT => {
                // 分层窗口内容由 UpdateLayeredWindow 提交，这里仅校验脏区。
                let mut ps: PAINTSTRUCT = unsafe { std::mem::zeroed() };
                unsafe {
                    let _ = BeginPaint(hwnd, &mut ps);
                    EndPaint(hwnd, &ps);
                }
                Some(0)
            }
            WM_LBUTTONDOWN => {
                let (x, y) = (super::lxor(lp), super::lyor(lp));
                // 每次落笔前把工具栏重新提到最上层，确保工具条始终可点击、可拖动。
                self.raise_toolbar();
                self.on_overlay_lbutton_down(hwnd, self.screen.x + x, self.screen.y + y, shared);
                Some(0)
            }
            WM_MOUSEMOVE => {
                let (x, y) = (super::lxor(lp), super::lyor(lp));
                self.on_overlay_mouse_move(self.screen.x + x, self.screen.y + y, shared);
                Some(0)
            }
            WM_LBUTTONUP => {
                self.on_overlay_lbutton_up();
                Some(0)
            }
            WM_CHAR => {
                if self.tool == Tool::Text && self.text_pos.is_some() {
                    self.on_text_char(wp as u32, shared);
                }
                Some(0)
            }
            WM_KEYDOWN => {
                if self.text_pos.is_some() && wp as u32 == 0x1B {
                    // Esc 取消当前文字输入并恢复落笔前画面
                    self.commit_text(false, shared);
                }
                Some(0)
            }
            WM_DESTROY => {
                unsafe {
                    if !self.tb_hwnd.is_null() {
                        // 异步关闭工具栏：避免在覆盖层销毁回调内重入引擎销毁工具栏窗口。
                        windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                            self.tb_hwnd,
                            WM_CLOSE,
                            0,
                            0,
                        );
                    }
                    if !self.tip_hwnd.is_null() {
                        windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                            self.tip_hwnd,
                            WM_CLOSE,
                            0,
                            0,
                        );
                    }
                    self.save_backup(shared);
                    self.persist_tb_pos(shared);
                }
                self.tb_hwnd = ptr::null_mut();
                self.tip_hwnd = ptr::null_mut();
                Some(0)
            }
            _ => None,
        }
    }

    pub(crate) fn on_toolbar_msg(
        &mut self,
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
        shared: &crate::Shared,
    ) -> Option<LRESULT> {
        match msg {
            WM_ERASEBKGND => Some(1),
            WM_PAINT => {
                self.paint_toolbar(hwnd);
                Some(0)
            }
            WM_MOUSEMOVE => {
                // 离开工具栏窗口时清除悬停态并收起名称浮窗
                unsafe {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                }
                self.toolbar_hover(hwnd, super::lxor(lp), super::lyor(lp));
                Some(0)
            }
            WM_MOUSELEAVE => {
                self.toolbar_leave(hwnd);
                Some(0)
            }
            WM_MOUSEWHEEL => {
                // 兜底：工具栏获得焦点时由系统直接投递的滚轮消息（屏幕坐标）
                let delta = ((wp >> 16) & 0xffff) as u16 as i16 as i32;
                let mut pt = POINT {
                    x: super::lxor(lp),
                    y: super::lyor(lp),
                };
                unsafe { ScreenToClient(hwnd, &mut pt) };
                self.toolbar_wheel(hwnd, pt.x, pt.y, delta, shared);
                Some(0)
            }
            WM_APP_ANNOT_WHEEL => {
                let delta = wp as isize as i32;
                self.toolbar_wheel(hwnd, super::lxor(lp), super::lyor(lp), delta, shared);
                Some(0)
            }
            WM_LBUTTONDOWN => {
                self.toolbar_click(hwnd, super::lxor(lp), super::lyor(lp), shared);
                Some(0)
            }
            WM_LBUTTONUP => {
                if self.tb_drag.take().is_some() {
                    self.persist_tb_pos(shared);
                }
                unsafe { ReleaseCapture() };
                Some(0)
            }
            WM_CHAR => {
                self.toolbar_on_char(hwnd, wp as u32, shared);
                Some(0)
            }
            WM_KEYDOWN => {
                if wp as u32 == 0x1B {
                    self.num_edit = None;
                    unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
                }
                Some(0)
            }
            WM_SETCURSOR => {
                let mut pt = POINT { x: 0, y: 0 };
                let has_pos = unsafe { GetCursorPos(&mut pt) } != 0;
                if has_pos {
                    unsafe { ScreenToClient(hwnd, &mut pt) };
                }
                let moving = has_pos && self.toolbar_cursor_is_move(pt.x, pt.y);
                unsafe {
                    let cur =
                        LoadCursorW(ptr::null_mut(), if moving { IDC_SIZEALL } else { IDC_HAND });
                    if !cur.is_null() {
                        SetCursor(cur);
                    }
                }
                Some(1)
            }
            WM_SIZE => {
                let mut rc: RECT = unsafe { std::mem::zeroed() };
                unsafe { GetClientRect(hwnd, &mut rc) };
                let _ = rc;
                Some(0)
            }
            WM_DESTROY => Some(0),
            _ => None,
        }
    }

    /// 悬停名称浮窗窗口消息（仅负责自绘；其余交给 DefWindowProc）。
    pub(crate) fn on_tip_msg(
        &mut self,
        hwnd: HWND,
        msg: u32,
        _wp: WPARAM,
        _lp: LPARAM,
    ) -> Option<LRESULT> {
        match msg {
            WM_ERASEBKGND => Some(1),
            WM_PAINT => {
                self.paint_tip(hwnd);
                Some(0)
            }
            _ => None,
        }
    }
}

impl Drop for Annotation {
    fn drop(&mut self) {
        // 卸载低层滚轮钩子并清理全局句柄，避免残留钩子指向已销毁的工具栏窗口。
        if !self.wheel_hook.is_null() {
            unsafe { UnhookWindowsHookEx(self.wheel_hook) };
            self.wheel_hook = ptr::null_mut();
        }
        let tb = ANNOT_TB_HWND.load(Ordering::Relaxed);
        if tb != 0 && tb == self.tb_hwnd as isize {
            ANNOT_TB_HWND.store(0, Ordering::Relaxed);
        }
        for i in 0..8 {
            ANNOT_WHEEL_RECTS[i].store(0, Ordering::Relaxed);
        }
        // 测试或异常路径下窗口可能仍存在：同步销毁，正常关闭流程中句柄已失效时 DestroyWindow 直接返回失败。
        unsafe {
            if !self.tip_hwnd.is_null() {
                windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(self.tip_hwnd);
                self.tip_hwnd = ptr::null_mut();
            }
            if !self.tb_hwnd.is_null() {
                windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(self.tb_hwnd);
                self.tb_hwnd = ptr::null_mut();
            }
            if !self.hwnd.is_null() {
                windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(self.hwnd);
                self.hwnd = ptr::null_mut();
            }
        }
    }
}

pub(crate) unsafe extern "system" fn annotation_tip_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut super::Engine;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let eng = &mut *ptr;
        eng.on_annot_tip_msg(hwnd, msg, wp, lp)
    }
}

pub(crate) unsafe extern "system" fn annotation_overlay_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut super::Engine;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let eng = &mut *ptr;
        eng.on_annotation_msg(hwnd, msg, wp, lp)
    }
}

pub(crate) unsafe extern "system" fn annotation_toolbar_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut super::Engine;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let eng = &mut *ptr;
        eng.on_annot_toolbar_msg(hwnd, msg, wp, lp)
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
    use crate::settings::ShotSettings;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64};

    unsafe extern "system" fn test_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        DefWindowProcW(hwnd, msg, wp, lp)
    }

    fn test_shared() -> Arc<crate::Shared> {
        Arc::new(crate::Shared {
            settings: Mutex::new(ShotSettings::default()),
            accent: std::sync::atomic::AtomicU32::new(0x3B82F6),
            theme_dark: AtomicBool::new(true),
            ctrl_hwnd: AtomicIsize::new(0),
            recording: AtomicBool::new(false),
            mem_bytes: AtomicU64::new(0),
            persist: Mutex::new(None),
        })
    }

    /// 实际像素绘制、局部擦除、白板与清屏的端到端 Win32 验证。
    #[test]
    fn pixel_draw_eraser_whiteboard_and_clear() {
        super::super::register_class(ANNOT_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TOOLBAR_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TIP_CLASS, test_proc, 0);
        let shared = test_shared();
        let dummy = 1usize as *mut c_void;
        let mut ann = Annotation::create(dummy, &shared).expect("annotation create");
        let mut wr: RECT = unsafe { std::mem::zeroed() };
        assert_ne!(unsafe { GetWindowRect(ann.hwnd, &mut wr) }, 0);
        assert_eq!(wr.right - wr.left, ann.screen.w, "覆盖层窗口宽度等于显示器宽度");
        assert_eq!(
            wr.bottom - wr.top,
            ann.screen.h - OVERLAY_BOTTOM_GAP,
            "覆盖层窗口底部留出 1px，避免被系统判定为全屏应用（勿扰模式）"
        );
        assert!(ann.penetrate, "默认穿透");
        assert!(!ann.toolbar_draw_active(), "默认未选绘制工具");
        ann.canvas.flush();
        assert_eq!(
            ann.canvas.px()[0],
            ANNOT_BG,
            "初始画布为近透明底色，不能遮挡整屏成黑屏"
        );
        assert!(
            ann.canvas.px().iter().all(|p| *p == ANNOT_BG),
            "初始画布全部为 alpha=1 的近透明底（不能为 0，否则分层窗口鼠标穿透）"
        );
        assert!(
            ann.canvas.px().iter().all(|p| (p >> 24) != 0xFF),
            "初始画布不能是不透明像素"
        );

        let (x, y) = (ann.screen.x + 120, ann.screen.y + 120);
        ann.tool = Tool::Rect;
        ann.penetrate = false;
        ann.apply_penetrate();
        ann.sync_toolbar();
        assert!(ann.toolbar_draw_active(), "选中绘制工具后显示二级设置栏");
        assert!(ann.toolbar_layout().2.valid, "绘制设置栏布局有效");
        let (win, bar, dl) = ann.toolbar_layout();
        assert!(dl.valid);
        assert!(
            dl.bar.y >= bar.bottom(),
            "二级设置栏必须在主工具栏下方（dl.y={} bar.bottom={}）",
            dl.bar.y,
            bar.bottom()
        );
        assert!(dl.bar.bottom() <= win.bottom(), "二级设置栏在工具栏窗口内");
        for (color, r) in dl.colors.iter() {
            assert!(
                r.x >= win.x && r.right() <= win.right(),
                "颜色项 {color:#x} 不超出窗口宽度"
            );
            assert!(
                r.y >= dl.bar.y && r.bottom() <= dl.bar.bottom(),
                "颜色项在设置栏内"
            );
            assert_eq!(
                paint::draw_hit(&dl, r.x + 2, r.y + 2),
                Some(paint::DrawHit::Color(*color)),
                "颜色项可点击命中"
            );
        }
        assert!(
            dl.custom.right() <= win.right(),
            "自定义颜色按钮不超出窗口宽度"
        );
        assert_eq!(
            paint::draw_hit(&dl, dl.custom.x + 2, dl.custom.y + 2),
            Some(paint::DrawHit::Custom)
        );
        // 文字工具不显示线型样式，窗口按无样式宽度自适应且设置栏仍在下方
        ann.tool = Tool::Text;
        let (nwin, nbar, ndl) = ann.toolbar_layout();
        assert!(ndl.valid && ndl.bar.y >= nbar.bottom());
        assert!(ndl.show_styles == false);
        for (_, r) in ndl.colors.iter() {
            assert!(r.x >= 0 && r.right() <= nwin.w, "无样式时颜色项同样不越界");
        }
        ann.tool = Tool::Rect;

        // 展开后一级工具栏仍在窗口左侧（二级设置栏与之左对齐），窗口向右加宽且不移动工具条位置
        let (ewin, ebar, _) = ann.toolbar_layout();
        assert_eq!(ewin.w, 676, "展开窗口宽 676");
        assert_eq!(ebar.x, 0, "一级工具栏靠左，二级设置栏与左边缘对齐");
        // 多屏时 screen 为当前显示器在虚拟桌面中的绝对矩形，工具条坐标同样为绝对坐标。
        let (base_x, base_y) = (ann.screen.x + 200, ann.screen.y + 100);
        ann.tb_pos = (base_x, base_y);
        ann.sync_toolbar();
        assert_eq!(ann.tb_pos, (base_x, base_y), "展开设置栏不改变工具条位置");
        ann.tb_drag = None;
        ann.toolbar_click(ann.tb_hwnd, ebar.x + 6, 25, &shared);
        let off = ann.tb_drag.expect("展开后点击居中主栏的把手区域应开始拖动");
        let down = (ann.tb_pos.0 + off.0, ann.tb_pos.1 + off.1);
        ann.toolbar_drag_to(down.0 + 120, down.1 + 80);
        assert_eq!(
            ann.tb_pos,
            (base_x + 120, base_y + 80),
            "工具栏拖动严格跟随屏幕位移 +120,+80"
        );
        ann.tb_drag = None;
        ann.toolbar_click(ann.tb_hwnd, ebar.x + GRIP_W + 1, 25, &shared);
        assert!(ann.tb_drag.is_none(), "把手右侧空隙不触发拖动");
        ann.tb_pos = (base_x, base_y);
        ann.tb_drag = None;
        unsafe { ReleaseCapture() };

        ann.on_overlay_lbutton_down(ann.hwnd, x, y, &shared);
        ann.on_overlay_mouse_move(x + 60, y + 40, &shared);
        ann.on_overlay_lbutton_up();
        let (lx, ly) = ann.local(x, y);
        let idx = (ly as usize) * (ann.canvas.w as usize) + (lx as usize);
        ann.canvas.flush();
        assert_ne!(ann.canvas.px()[idx] >> 24, 0, "矩形描边已写入像素 alpha");

        // 绘制不能叠加到工具栏区域：跨越工具栏的笔画在工具栏范围内保持近透明底
        ann.clear();
        ann.tool = Tool::Line;
        let tb = ann.toolbar_geom();
        let line_y = tb.y + 20;
        let outside = (tb.x - 80, line_y);
        let inside = (tb.x + 80, line_y);
        ann.on_overlay_lbutton_down(ann.hwnd, outside.0, outside.1, &shared);
        ann.on_overlay_mouse_move(inside.0, inside.1, &shared);
        ann.on_overlay_lbutton_up();
        let (olx, oly) = ann.local(tb.x - 40, line_y);
        let (ilx, ily) = ann.local(tb.x + 20, line_y);
        ann.canvas.flush();
        assert!(
            ann.canvas.px()[(oly as usize) * (ann.canvas.w as usize) + olx as usize] >> 24 > 1,
            "工具栏外的笔画正常绘制"
        );
        assert_eq!(
            ann.canvas.px()[(ily as usize) * (ann.canvas.w as usize) + ilx as usize],
            ANNOT_BG,
            "工具栏范围内不绘制，不叠加到绘制控件上"
        );
        // 再次点击当前绘制工具回到普通鼠标（穿透）状态
        ann.action(ann.tb_hwnd, AnnotAction::Tool(Tool::Line), &shared);
        assert_eq!(ann.tool, Tool::Pointer, "再次点击绘制工具返回指针状态");
        assert!(ann.penetrate, "返回普通鼠标状态后恢复穿透");
        assert!(!ann.toolbar_draw_active(), "取消绘制后收起二级设置栏");
        ann.tool = Tool::Rect;
        ann.penetrate = false;
        ann.apply_penetrate();
        ann.sync_toolbar();

        // 局部橡皮擦仅清除覆盖区域，不影响其他绘制像素
        ann.tool = Tool::Eraser;
        ann.on_overlay_lbutton_down(ann.hwnd, x, y, &shared);
        ann.on_overlay_mouse_move(x + 60, y, &shared);
        ann.on_overlay_lbutton_up();
        ann.canvas.flush();
        assert_eq!(
            ann.canvas.px()[idx],
            ANNOT_BG,
            "橡皮擦已局部清除像素并恢复近透明底"
        );
        assert!(
            ann.canvas.px().iter().all(|p| (p >> 24) >= 1),
            "擦除后全部像素 alpha>=1，保持分层窗口可命中"
        );

        // 白板盖住底层，绘制内容始终在白板之上
        ann.action(ann.tb_hwnd, AnnotAction::Whiteboard, &shared);
        assert!(ann.whiteboard);
        ann.canvas.flush();
        assert_eq!(ann.canvas.px()[idx], 0xFFFF_FFFF, "白板铺满不透明底色");
        ann.clear();
        ann.canvas.flush();
        assert_eq!(ann.canvas.px()[idx], 0xFFFF_FFFF, "清屏后保留白板");
        ann.action(ann.tb_hwnd, AnnotAction::Whiteboard, &shared);
        ann.canvas.flush();
        assert_eq!(ann.canvas.px()[idx], ANNOT_BG, "关闭白板恢复近透明底");

        // 黑板：点击后铺满黑色，再次点击关闭；白板与黑板可互相直接切换
        ann.action(ann.tb_hwnd, AnnotAction::Blackboard, &shared);
        assert!(ann.whiteboard);
        assert_eq!(ann.wb_color, 0xFF00_0000, "黑板底色为黑");
        ann.canvas.flush();
        assert_eq!(ann.canvas.px()[idx], 0xFF00_0000, "黑板铺满黑色底");
        ann.action(ann.tb_hwnd, AnnotAction::Whiteboard, &shared);
        ann.canvas.flush();
        assert_eq!(ann.canvas.px()[idx], 0xFFFF_FFFF, "点击白板直接切换为白底");
        ann.action(ann.tb_hwnd, AnnotAction::Blackboard, &shared);
        ann.action(ann.tb_hwnd, AnnotAction::Blackboard, &shared);
        assert!(!ann.whiteboard, "再次点击黑板关闭");
        ann.canvas.flush();
        assert_eq!(ann.canvas.px()[idx], ANNOT_BG, "关闭黑板恢复近透明底");

        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(ann.hwnd);
        }
    }

    /// 橡皮擦拥有二级设置栏（擦除大小），并支持点击 / 滚轮调节与持久化。
    #[test]
    fn annot_eraser_has_size_setting_bar() {
        super::super::register_class(ANNOT_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TOOLBAR_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TIP_CLASS, test_proc, 0);
        let shared = test_shared();
        let accent = 0x3B82F6;
        let mut ann =
            Annotation::create(1usize as *mut c_void, &shared).expect("annotation create");
        ann.action(ann.tb_hwnd, AnnotAction::Tool(Tool::Eraser), &shared);
        assert!(ann.toolbar_draw_active(), "橡皮擦展开二级设置栏");
        let (_, bar, dl) = ann.toolbar_layout();
        assert!(dl.valid, "橡皮擦二级设置栏布局有效");
        assert!(!dl.show_styles, "橡皮擦不显示线型选择");
        assert!(!dl.show_opacity, "橡皮擦不显示透明度调节");
        assert!(!dl.show_colors, "橡皮擦不显示颜色选择");
        assert_eq!(dl.opacity_dec, GRect::default(), "透明度控件不占位");
        assert_eq!(dl.opacity_inc, GRect::default(), "透明度控件不占位");
        assert_eq!(dl.custom, GRect::default(), "自定义颜色按钮不占位");
        assert!(
            dl.colors.iter().all(|(_, r)| *r == GRect::default()),
            "预设色块不占位"
        );
        let (win_w, _) = ann.toolbar_size();
        assert_eq!(
            win_w,
            TB_W.max(paint::draw_bar_window_width_opts(false, false, false)),
            "橡皮擦工具栏宽度仅按粗细设置项计算"
        );
        let (_, _, probe) = ann.toolbar_layout();
        // 粗细控件右侧的空白区域不再命中任何透明度 / 颜色设置项
        assert_eq!(
            paint::draw_hit(&probe, probe.bar.right() - 4, probe.bar.y + 8),
            None
        );
        // 工具栏左侧拖动把手为 10×10 图标区域：把手内显示移动光标，右侧 1px 处恢复手型
        let grip = ann.toolbar_grip_rect();
        assert!(
            ann.toolbar_cursor_is_move(grip.x + 4, grip.y + 4),
            "把手内为移动光标"
        );
        assert!(
            !ann.toolbar_cursor_is_move(grip.right() + 1, grip.y + 4),
            "把手外为普通点击光标"
        );
        assert!(dl.bar.y >= bar.bottom(), "二级设置栏位于一级工具栏下方");
        assert_eq!(
            shared.settings().draw_style("eraser", accent).width,
            24.0,
            "默认擦除大小 24"
        );
        let (wc_x, wc_y) = (dl.width_input.x + 8, dl.width_input.y + 8);
        assert_eq!(paint::draw_hit(&dl, wc_x, wc_y), Some(DrawHit::WidthInput));
        assert!(ann.toolbar_wheel(ann.tb_hwnd, wc_x, wc_y, 120, &shared));
        assert_eq!(
            shared.settings().draw_style("eraser", accent).width,
            25.0,
            "滚轮调节擦除大小"
        );
        ann.toolbar_click(ann.tb_hwnd, dl.width_inc.x + 4, dl.width_inc.y + 4, &shared);
        assert_eq!(
            shared.settings().draw_style("eraser", accent).width,
            26.0,
            "+ 按钮增大擦除大小"
        );
        // 擦除范围随大小变化：小尺寸只清除落点附近，大尺寸清除更宽
        let (x, y) = (ann.screen.x + 400, ann.screen.y + 400);
        let (lx, ly) = ann.local(x, y);
        let far = (ly as usize) * (ann.canvas.w as usize) + (lx + 15) as usize;
        ann.canvas.px_mut()[far] = 0xFFFF_0000;
        let mut small = shared.settings();
        let mut st = small.draw_style("eraser", accent);
        st.width = 6.0;
        small.set_draw_style("eraser", st, accent);
        shared.update_settings(small);
        ann.tool = Tool::Eraser;
        ann.penetrate = false;
        ann.on_overlay_lbutton_down(ann.hwnd, x, y, &shared);
        ann.on_overlay_lbutton_up();
        ann.canvas.flush();
        assert_ne!(
            ann.canvas.px()[far],
            ANNOT_BG,
            "小擦除范围（半径 3）不会擦到 15px 外"
        );
        let mut big = shared.settings();
        let mut st = big.draw_style("eraser", accent);
        st.width = 40.0;
        big.set_draw_style("eraser", st, accent);
        shared.update_settings(big);
        ann.on_overlay_lbutton_down(ann.hwnd, x, y, &shared);
        ann.on_overlay_lbutton_up();
        ann.canvas.flush();
        assert_eq!(
            ann.canvas.px()[far],
            ANNOT_BG,
            "大擦除范围（半径 20）覆盖 15px 外像素"
        );
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(ann.hwnd);
        }
    }

    /// 马赛克：从会话底图取像素，以不透明色块覆盖原画面（透明标注层本身无像素可打码）。
    #[test]
    fn annot_mosaic_blocks_from_backdrop() {
        super::super::register_class(ANNOT_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TOOLBAR_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TIP_CLASS, test_proc, 0);
        let shared = test_shared();
        let mut ann =
            Annotation::create(1usize as *mut c_void, &shared).expect("annotation create");
        let (w, h) = (ann.canvas.w, ann.canvas.h);
        // 底图：左半红、右半蓝，便于验证平均色块
        let mut px = vec![0xFF00_0000u32; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                px[(y as usize) * (w as usize) + x as usize] =
                    if x < w / 2 { 0xFFF0_0000 } else { 0xFF00_00F0 };
            }
        }
        ann.backdrop = Some(ImageBuf { w, h, px });
        ann.tool = Tool::Mosaic;
        ann.penetrate = false;
        ann.sync_toolbar();
        let (x, y) = (ann.screen.x + 500, ann.screen.y + 400);
        ann.on_overlay_lbutton_down(ann.hwnd, x, y, &shared);
        ann.on_overlay_mouse_move(x + 60, y, &shared);
        ann.on_overlay_lbutton_up();
        let p = canvas_pixel(&mut ann, x + 30, y);
        assert_eq!(
            p >> 24,
            0xFF,
            "马赛克块为不透明像素，可覆盖底层画面：{p:#010X}"
        );
        assert_eq!(
            p & 0x00FF_FFFF,
            0xF0_0000,
            "马赛克块颜色取自屏幕底图（红色区域平均色）：{p:#010X}"
        );
        // 轨迹外的远处像素保持近透明底
        assert_eq!(
            canvas_pixel(&mut ann, x + 300, y + 200),
            ANNOT_BG,
            "未涂抹区域保持透明"
        );
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(ann.hwnd);
        }
    }

    /// 文字工具：覆盖层直接接收 WM_CHAR，实时绘制到画布，回车换行、提交保留、取消恢复。
    #[test]
    fn annot_text_tool_draws_on_canvas() {
        super::super::register_class(ANNOT_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TOOLBAR_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TIP_CLASS, test_proc, 0);
        let shared = test_shared();
        let mut ann =
            Annotation::create(1usize as *mut c_void, &shared).expect("annotation create");
        ann.tool = Tool::Text;
        ann.penetrate = false;
        ann.sync_toolbar();
        let (x, y) = (ann.screen.x + 400, ann.screen.y + 500);
        ann.start_text_edit(ann.hwnd, x, y, &shared);
        assert!(ann.text_pos.is_some(), "进入文字输入状态");
        ann.on_text_char('H' as u32, &shared);
        ann.on_text_char('i' as u32, &shared);
        ann.on_text_char(13, &shared);
        ann.on_text_char('中' as u32, &shared);
        assert_eq!(ann.text_buf, "Hi\n中", "输入字符与回车换行");
        // 实时预览：画布文字区域存在不透明像素
        let (lx, ly) = ann.local(x, y);
        ann.canvas.flush();
        let mut painted = 0;
        for yy in (ly - 4).max(0)..(ly + 70).min(ann.canvas.h) {
            for xx in (lx - 4).max(0)..(lx + 80).min(ann.canvas.w) {
                if ann.canvas.px()[(yy as usize) * (ann.canvas.w as usize) + xx as usize] >> 24
                    > 200
                {
                    painted += 1;
                }
            }
        }
        assert!(painted > 20, "文字预览已绘制到画布：painted={painted}");
        // 退格删除一个字符后重绘
        ann.on_text_char(8, &shared);
        assert_eq!(ann.text_buf, "Hi\n", "退格删除末尾字符");
        ann.on_text_char('中' as u32, &shared);
        // 提交：文字保留在画布，退出输入状态
        ann.commit_text(true, &shared);
        assert!(ann.text_pos.is_none(), "提交后退出文字输入");
        assert!(ann.text_buf.is_empty());
        ann.canvas.flush();
        let mut after = 0;
        for yy in (ly - 4).max(0)..(ly + 70).min(ann.canvas.h) {
            for xx in (lx - 4).max(0)..(lx + 80).min(ann.canvas.w) {
                if ann.canvas.px()[(yy as usize) * (ann.canvas.w as usize) + xx as usize] >> 24
                    > 200
                {
                    after += 1;
                }
            }
        }
        assert!(after > 20, "提交后文字保留在画布：after={after}");
        // 取消：输入内容不保留，恢复进入输入前画面
        ann.canvas.flush();
        let before: Vec<u32> = ann.canvas.px().iter().copied().collect();
        ann.start_text_edit(ann.hwnd, x, y + 120, &shared);
        ann.on_text_char('Z' as u32, &shared);
        assert_eq!(ann.text_buf, "Z");
        ann.commit_text(false, &shared);
        ann.canvas.flush();
        assert_eq!(ann.canvas.px(), &before[..], "取消文字输入后画布恢复原状");
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(ann.hwnd);
        }
    }

    fn canvas_pixel(ann: &mut Annotation, sx: i32, sy: i32) -> u32 {
        let (lx, ly) = ann.local(sx, sy);
        ann.canvas.flush();
        let idx = (ly as usize) * (ann.canvas.w as usize) + (lx as usize);
        ann.canvas.px()[idx]
    }

    /// 工具栏动作表：第一项为鼠标（原穿透，箭头图标）；画笔紧随其后；白板后为黑板；
    /// 白板 / 黑板 / 清屏使用符合功能的专用图标。
    #[test]
    fn annot_actions_mouse_first_and_dedicated_icons() {
        let first = ANNOT_ACTIONS[0];
        assert_eq!(first.0, AnnotAction::Penetrate, "第一个位置为鼠标（穿透）");
        assert_eq!(first.1, Icon::Cursor, "鼠标使用箭头指针图标");
        assert_eq!(first.2, "鼠标");
        assert_eq!(
            ANNOT_ACTIONS[1].0,
            AnnotAction::Tool(Tool::Brush),
            "第二个位置为画笔"
        );
        assert_eq!(ANNOT_ACTIONS[1].1, Icon::Brush, "画笔使用画笔图标");
        assert_eq!(ANNOT_ACTIONS[1].2, "画笔");
        assert_eq!(Tool::Brush.key(), Some("brush"));
        assert!(!Tool::Brush.supports_line_style(), "画笔不显示线型选择");
        let wb = ANNOT_ACTIONS
            .iter()
            .find(|(a, _, _)| *a == AnnotAction::Whiteboard)
            .unwrap();
        assert_eq!(wb.1, Icon::Whiteboard, "白板使用白板图标而非图钉");
        assert_eq!(wb.2, "白板");
        let wb_i = ANNOT_ACTIONS
            .iter()
            .position(|(a, _, _)| *a == AnnotAction::Whiteboard)
            .unwrap();
        let bb = ANNOT_ACTIONS[wb_i + 1];
        assert_eq!(bb.0, AnnotAction::Blackboard, "白板后紧跟黑板");
        assert_eq!(bb.1, Icon::Blackboard, "黑板使用黑板图标");
        assert_eq!(bb.2, "黑板");
        let clr = ANNOT_ACTIONS
            .iter()
            .find(|(a, _, _)| *a == AnnotAction::Clear)
            .unwrap();
        assert_eq!(clr.1, Icon::Clear, "清屏使用清空（垃圾桶）图标而非更多");
        assert_eq!(clr.2, "清屏");
        // 橡皮擦在标注工具栏中拥有独立擦除大小设置（截图 / 贴图工具栏不受影响）
        assert_eq!(Tool::Eraser.annot_key(), Some("eraser"));
        assert_eq!(Tool::Eraser.key(), None);
        assert!(!Tool::Eraser.supports_line_style(), "橡皮擦不显示线型选择");
        // 全部工具项必须完整落在 TB_W 一级工具栏内（最后一个按钮右侧留边）
        super::super::register_class(ANNOT_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TOOLBAR_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TIP_CLASS, test_proc, 0);
        let shared = test_shared();
        let ann = Annotation::create(1usize as *mut c_void, &shared).expect("annotation create");
        let items = ann.toolbar_items();
        assert_eq!(items.len(), ANNOT_ACTIONS.len());
        assert!(items[0].x >= GRIP_W, "首个工具项位于把手右侧");
        assert!(
            items.last().unwrap().right() <= TB_W - 4,
            "最后一个工具项不超出工具栏宽度：{:?}",
            items.last().unwrap()
        );
    }

    /// 工具栏左侧移动标记为 1:1 方形点阵，鼠标图标为完整实心箭头指针。
    #[test]
    fn toolbar_grip_is_square_and_cursor_icon_is_filled_arrow() {
        super::super::register_class(ANNOT_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TOOLBAR_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TIP_CLASS, test_proc, 0);
        let shared = test_shared();
        let mut ann =
            Annotation::create(1usize as *mut c_void, &shared).expect("annotation create");
        let db = Dib::new(TB_W, TB_H).expect("dib");
        ann.paint_toolbar_into(db.hdc);
        db.flush();
        let px = db.px();
        let at = |x: i32, y: i32| px[(y as usize) * (TB_W as usize) + (x as usize)] & 0x00FF_FFFF;
        let grip = ann.palette.grip & 0x00FF_FFFF;
        let (mut min_x, mut max_x, mut min_y, mut max_y) = (i32::MAX, -1, i32::MAX, -1);
        for y in 0..TB_H {
            for x in 0..GRIP_W {
                if at(x, y) == grip {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
        }
        assert!(max_x >= min_x, "工具栏左侧应绘制移动标记");
        let w = max_x - min_x + 1;
        let h = max_y - min_y + 1;
        assert_eq!(w, h, "移动标记宽高应为 1:1（实际 {w}x{h}）");
        assert_eq!(w, 10, "移动标记为 3×3 点阵（10×10）");
        assert!(
            min_x + max_x + 1 == GRIP_W,
            "移动标记在把手区域内水平居中：{min_x}..{max_x}"
        );
        assert!(
            min_y + max_y + 1 == TB_H,
            "移动标记垂直居中：{min_y}..{max_y}"
        );
        // 拖动命中区域与右侧首个工具项（鼠标）长宽一致，增大可拖动位置
        let grip_rect = ann.toolbar_grip_rect();
        let item0 = ann.toolbar_items()[0];
        assert_eq!(grip_rect.w, item0.w, "拖动区域与鼠标工具等宽");
        assert_eq!(grip_rect.h, item0.h, "拖动区域与鼠标工具等高");
        assert_eq!(grip_rect.w, ITEM_SIZE);
        assert_eq!(grip_rect.h, ITEM_SIZE);
        assert!(grip_rect.right() < item0.x, "拖动区域与鼠标工具不重叠");

        // 鼠标图标：实心标准箭头，内部应有填充像素而非仅描边轮廓
        let icon_db = Dib::new(40, 40).expect("icon dib");
        let bg = 0xFF00_0000;
        let fg = 0xFFFF_FFFF;
        gdi::fill_rect(icon_db.hdc, GRect::new(0, 0, 40, 40), bg);
        draw_icon(icon_db.hdc, 20, 20, Icon::Cursor, fg);
        icon_db.flush();
        let ipx = icon_db.px();
        let iat = |x: i32, y: i32| ipx[(y as usize) * 40 + (x as usize)] & 0x00FF_FFFF;
        let white = fg & 0x00FF_FFFF;
        let black = bg & 0x00FF_FFFF;
        assert_eq!(iat(20 - 9 + 6, 20 - 9 + 6), white, "箭头主体内部应实心填充");
        assert_eq!(iat(20 - 9 + 5, 20 - 9 + 10), white, "箭头中下部应实心填充");
        // 箭头外侧仍为背景，确认形状不是整块填满的矩形
        assert_eq!(iat(20 - 9 + 1, 20 - 9 + 8), black, "箭头左侧外区域保持背景");
        assert_eq!(
            iat(20 - 9 + 15, 20 - 9 + 2),
            black,
            "箭头右上外区域保持背景"
        );
    }

    /// 画笔自由绘制：沿鼠标轨迹增量绘制，不会从起点直连各点扫出大片区域。
    #[test]
    fn brush_freehand_follows_pointer_path() {
        super::super::register_class(ANNOT_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TOOLBAR_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TIP_CLASS, test_proc, 0);
        let shared = test_shared();
        let mut ann =
            Annotation::create(1usize as *mut c_void, &shared).expect("annotation create");
        ann.tool = Tool::Brush;
        ann.penetrate = false;
        ann.sync_toolbar();
        let (x0, y0) = (ann.screen.x + 200, ann.screen.y + 220);
        let (x1, y1) = (x0 + 120, y0 + 90);
        // 轨迹：起点 → 右上角 → 右下角（L 形折线），斜线内部不应被填充
        ann.on_overlay_lbutton_down(ann.hwnd, x0, y0, &shared);
        ann.on_overlay_mouse_move(x0 + 120, y0, &shared);
        ann.on_overlay_mouse_move(x1, y1, &shared);
        ann.on_overlay_lbutton_up();
        assert!(
            canvas_pixel(&mut ann, x0 + 60, y0) >> 24 > 200,
            "水平轨迹已绘制"
        );
        assert!(
            canvas_pixel(&mut ann, x1, y0 + 45) >> 24 > 200,
            "垂直轨迹已绘制"
        );
        assert!(canvas_pixel(&mut ann, x0, y0) >> 24 > 200, "起点已绘制");
        assert_eq!(
            canvas_pixel(&mut ann, x0 + 60, y0 + 45),
            ANNOT_BG,
            "起点与光标之间的斜线区域不得被填充（禁止从起点直连当前点）"
        );
        assert_eq!(
            canvas_pixel(&mut ann, x0 + 30, y0 + 45),
            ANNOT_BG,
            "轨迹外侧保持近透明底"
        );
    }

    /// 荧光笔自由绘制：沿轨迹绘制、重叠/回折不叠加变深，也不会扫出大片扇形区域。
    #[test]
    fn highlighter_freehand_uniform_and_no_fan() {
        super::super::register_class(ANNOT_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TOOLBAR_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TIP_CLASS, test_proc, 0);
        let shared = test_shared();
        let mut ann =
            Annotation::create(1usize as *mut c_void, &shared).expect("annotation create");
        ann.tool = Tool::Highlighter;
        ann.penetrate = false;
        ann.sync_toolbar();
        let (x0, y0) = (ann.screen.x + 200, ann.screen.y + 360);
        ann.on_overlay_lbutton_down(ann.hwnd, x0, y0, &shared);
        ann.on_overlay_mouse_move(x0 + 120, y0, &shared);
        let single = canvas_pixel(&mut ann, x0 + 60, y0);
        let a_single = single >> 24;
        assert!(
            a_single > 20 && a_single < 160,
            "荧光笔为半透明叠加色：alpha={a_single}"
        );
        // 折线向下：轨迹外侧（原起点到当前点的对角线）不得被涂抹
        ann.on_overlay_mouse_move(x0 + 120, y0 + 80, &shared);
        assert_eq!(
            canvas_pixel(&mut ann, x0 + 60, y0 + 40),
            ANNOT_BG,
            "荧光笔不得从起点直连当前点填出一大片扇形区域"
        );
        assert!(
            canvas_pixel(&mut ann, x0 + 120, y0 + 40) >> 24 > 20,
            "垂直轨迹已涂抹"
        );
        // 沿原路回折：同一笔重叠区域颜色不叠加变深
        ann.on_overlay_mouse_move(x0, y0, &shared);
        ann.on_overlay_lbutton_up();
        let back = canvas_pixel(&mut ann, x0 + 60, y0);
        assert_eq!(
            back >> 24,
            a_single,
            "同一笔重叠回折不叠加：单次 alpha={a_single} 回折后 alpha={}",
            back >> 24
        );
        // 新的一笔可以再次叠涂
        ann.on_overlay_lbutton_down(ann.hwnd, x0, y0, &shared);
        ann.on_overlay_mouse_move(x0 + 120, y0, &shared);
        ann.on_overlay_lbutton_up();
        let again = canvas_pixel(&mut ann, x0 + 60, y0) >> 24;
        assert!(again > a_single, "新笔画可正常叠涂：{again} > {a_single}");
    }

    /// 二级设置栏数值支持鼠标滚轮调节：粗细 ±1/档、透明度 ±5%/档，并持久化。
    #[test]
    fn toolbar_wheel_adjusts_width_and_opacity() {
        super::super::register_class(ANNOT_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TOOLBAR_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TIP_CLASS, test_proc, 0);
        let shared = test_shared();
        let accent = 0x3B82F6;
        let mut ann =
            Annotation::create(1usize as *mut c_void, &shared).expect("annotation create");
        ann.action(ann.tb_hwnd, AnnotAction::Tool(Tool::Rect), &shared);
        let (_, _, dl) = ann.toolbar_layout();
        assert!(dl.valid);
        let wc = (
            dl.width_input.x + dl.width_input.w / 2,
            dl.width_input.y + dl.width_input.h / 2,
        );
        assert_eq!(shared.settings().draw_style("rect", accent).width, 3.0);
        assert!(ann.toolbar_wheel(ann.tb_hwnd, wc.0, wc.1, 120, &shared));
        assert_eq!(
            shared.settings().draw_style("rect", accent).width,
            4.0,
            "滚轮向上 +1"
        );
        assert!(ann.toolbar_wheel(ann.tb_hwnd, wc.0, wc.1, 240, &shared));
        assert_eq!(
            shared.settings().draw_style("rect", accent).width,
            6.0,
            "两档滚轮 +2"
        );
        assert!(ann.toolbar_wheel(ann.tb_hwnd, wc.0, wc.1, -120, &shared));
        assert_eq!(
            shared.settings().draw_style("rect", accent).width,
            5.0,
            "滚轮向下 -1"
        );
        // 减 / 加按钮上同样支持滚轮
        let dc = (dl.width_dec.x + 4, dl.width_dec.y + 4);
        assert!(ann.toolbar_wheel(ann.tb_hwnd, dc.0, dc.1, 120, &shared));
        assert_eq!(shared.settings().draw_style("rect", accent).width, 6.0);
        // 透明度：每档 5%，范围 0..=100
        let oc = (dl.opacity_input.x + 8, dl.opacity_input.y + 8);
        assert!(ann.toolbar_wheel(ann.tb_hwnd, oc.0, oc.1, -120, &shared));
        assert_eq!(shared.settings().draw_style("rect", accent).opacity, 95);
        assert!(ann.toolbar_wheel(ann.tb_hwnd, oc.0, oc.1, 240, &shared));
        assert_eq!(shared.settings().draw_style("rect", accent).opacity, 100);
        // 非数值控件（颜色块 / 栏外）不响应滚轮
        let (_, cr) = dl.colors[0];
        let before = shared.settings().draw_style("rect", accent);
        assert!(!ann.toolbar_wheel(ann.tb_hwnd, cr.x + 4, cr.y + 4, 120, &shared));
        assert_eq!(shared.settings().draw_style("rect", accent), before);
        assert!(!ann.toolbar_wheel(ann.tb_hwnd, 0, 0, 120, &shared));
        assert_eq!(shared.settings().draw_style("rect", accent), before);
    }

    /// 悬停工具按钮显示名称浮窗（样式对齐截图工具栏）：位置在工具栏上方且不越出屏幕，
    /// 离开按钮后隐藏。
    #[test]
    fn toolbar_hover_shows_name_tooltip() {
        super::super::register_class(ANNOT_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TOOLBAR_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TIP_CLASS, test_proc, 0);
        let shared = test_shared();
        let mut ann =
            Annotation::create(1usize as *mut c_void, &shared).expect("annotation create");
        ann.tb_pos = (ann.screen.x + 300, ann.screen.y + 300);
        ann.sync_toolbar();
        let items = ann.toolbar_items();
        let first = items[0];
        ann.toolbar_hover(ann.tb_hwnd, first.x + first.w / 2, first.y + first.h / 2);
        assert_eq!(ann.tb_hover, Some(0));
        assert_eq!(ann.tip_label, "鼠标", "悬停第一项显示“鼠标”");
        assert!(!ann.tip_hwnd.is_null());
        assert!(
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(ann.tip_hwnd) }
                != 0,
            "悬停时名称浮窗可见"
        );
        let (tw, th) = ann.tip_size;
        let (tx, ty) = ann.tip_pos;
        assert_eq!(th, TIP_H + TIP_SHADOW);
        assert!(
            tx >= ann.screen.x + 6 && tx + tw <= ann.screen.right() - 6,
            "浮窗水平不越界"
        );
        assert!(ty + th <= ann.tb_pos.1, "浮窗显示在工具栏上方");
        assert!(
            tw > TIP_PAD_X && tw <= TIP_PAD_X + 16 * ann.tip_label.chars().count() as i32 + 4,
            "浮窗宽度按文字宽度自适应：{tw}"
        );
        // 悬停清屏按钮显示“清屏”
        let clear_i = ANNOT_ACTIONS
            .iter()
            .position(|(a, _, _)| *a == AnnotAction::Clear)
            .unwrap();
        let cr = items[clear_i];
        ann.toolbar_hover(ann.tb_hwnd, cr.x + cr.w / 2, cr.y + cr.h / 2);
        assert_eq!(ann.tb_hover, Some(clear_i));
        assert_eq!(ann.tip_label, "清屏");
        // 移出按钮区域：浮窗隐藏
        ann.toolbar_hover(ann.tb_hwnd, 2, 2);
        assert_eq!(ann.tb_hover, None);
        assert!(
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(ann.tip_hwnd) }
                == 0,
            "离开按钮后名称浮窗隐藏"
        );
        // 工具栏贴近屏幕上沿时浮窗翻到工具栏下方，避免越出屏幕
        ann.tb_pos = (ann.screen.x + 100, ann.screen.y + 2);
        ann.sync_toolbar();
        ann.toolbar_hover(ann.tb_hwnd, first.x + first.w / 2, first.y + first.h / 2);
        assert_eq!(ann.tb_hover, Some(0));
        assert!(
            ann.tip_pos.1 >= ann.tb_pos.1 + TB_H,
            "顶部空间不足时浮窗显示在工具栏下方：tip_y={} tb_y={}",
            ann.tip_pos.1,
            ann.tb_pos.1
        );
        assert!(
            ann.tip_pos.1 + ann.tip_size.1 <= ann.screen.bottom() - 6,
            "浮窗垂直不越界"
        );
    }

    /// 浅色主题：标注工具栏（一级工具栏 + 二级设置栏）使用浅色面板与深色图标。
    #[test]
    fn annotation_toolbar_adapts_to_light_theme() {
        super::super::register_class(ANNOT_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TOOLBAR_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TIP_CLASS, test_proc, 0);
        let shared = Arc::new(crate::Shared {
            settings: Mutex::new(ShotSettings::default()),
            accent: std::sync::atomic::AtomicU32::new(0x2563EB),
            theme_dark: AtomicBool::new(false),
            ctrl_hwnd: AtomicIsize::new(0),
            recording: AtomicBool::new(false),
            mem_bytes: AtomicU64::new(0),
            persist: Mutex::new(None),
        });
        let mut ann =
            Annotation::create(1usize as *mut c_void, &shared).expect("annotation create");
        assert!(!ann.palette.dark, "浅色主题下标注工具栏应使用浅色色板");
        ann.action(ann.tb_hwnd, AnnotAction::Tool(Tool::Rect), &shared);
        let (win, bar, dl) = ann.toolbar_layout();
        assert!(dl.valid, "二级设置栏展开");
        let db = Dib::new(win.w, win.h).expect("dib");
        ann.paint_toolbar_into(db.hdc);
        db.flush();
        let at =
            |x: i32, y: i32| db.px()[(y as usize) * (win.w as usize) + (x as usize)] & 0x00FF_FFFF;
        let panel_rgb = ann.palette.panel & 0x00FF_FFFF;
        assert_eq!(
            at(bar.x + 2, bar.y + bar.h / 2),
            panel_rgb,
            "一级工具栏在浅色主题下为浅色面板"
        );
        assert_eq!(
            at(dl.bar.x + 2, dl.bar.y + dl.bar.h / 2),
            panel_rgb,
            "二级设置栏在浅色主题下为浅色面板"
        );
        let lum = |c: u32| {
            let (r, g, b) = gdi::channels(c);
            0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32
        };
        assert!(lum(panel_rgb) > 200.0, "浅色主题工具栏面板应明亮");
        // 深色主题仍保持深色面板
        let shared_dark = test_shared();
        let mut ann_dark =
            Annotation::create(1usize as *mut c_void, &shared_dark).expect("annotation create");
        assert!(ann_dark.palette.dark);
        ann_dark.action(
            ann_dark.tb_hwnd,
            AnnotAction::Tool(Tool::Rect),
            &shared_dark,
        );
        let (dwin, dbar, _) = ann_dark.toolbar_layout();
        let ddb = Dib::new(dwin.w, dwin.h).expect("dib");
        ann_dark.paint_toolbar_into(ddb.hdc);
        ddb.flush();
        let dark_panel = ddb.px()
            [(dbar.y + dbar.h / 2) as usize * dwin.w as usize + (dbar.x + 2) as usize]
            & 0x00FF_FFFF;
        assert!(lum(dark_panel) < 80.0, "深色主题工具栏面板应保持深色");
    }

    /// 保存时合成屏幕底图与标注内容：透明擦除处保留屏幕显示，半透明按 alpha 叠加，
    /// 不透明标注直接覆盖，白板/黑板等画布不透明像素照常覆盖。
    #[test]
    fn annot_flatten_keeps_screen_backdrop_and_annotation_layers() {
        super::super::register_class(ANNOT_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TOOLBAR_CLASS, test_proc, 0);
        super::super::register_class(ANNOT_TIP_CLASS, test_proc, 0);
        let shared = test_shared();
        let mut ann =
            Annotation::create(1usize as *mut c_void, &shared).expect("annotation create");
        let (w, h) = (ann.canvas.w, ann.canvas.h);
        let screen = 0xFF10_2030u32;
        ann.backdrop = Some(ImageBuf {
            w,
            h,
            px: vec![screen; (w as usize) * (h as usize)],
        });
        let idx = |x: usize, y: usize| y * (w as usize) + x;
        let p0 = idx(10, 10);
        let p1 = idx(20, 10);
        let p2 = idx(30, 10);
        ann.canvas.px_mut()[p0] = ANNOT_BG; // 擦除 / 未标注区域 → 透出屏幕
        ann.canvas.px_mut()[p1] = 0xFFFF_0000; // 不透明红色矩形
        ann.canvas.px_mut()[p2] = 0x80FF_0000; // 50% 透明红色
        ann.canvas.flush();
        let img = ann.flattened_image();
        assert_eq!(img.w, w);
        assert_eq!(img.h, h);
        assert_eq!(img.px[p0], 0xFF10_2030, "透明区域保留屏幕显示内容");
        assert_eq!(img.px[p1], 0xFFFF_0000, "不透明标注覆盖屏幕内容");
        let blended = img.px[p2];
        assert_eq!(blended >> 24, 0xFF, "合成结果完全不透明");
        let (r, g, b) = gdi::channels(blended);
        // 0.5*红 + 0.5*(0x10,0x20,0x30) ≈ (0x88, 0x10, 0x18)
        assert!((0x85..=0x8B).contains(&r), "红色通道混合结果：{r:#X}");
        assert!((0x0E..=0x12).contains(&g), "绿色通道保留底图：{g:#X}");
        assert!((0x16..=0x1A).contains(&b), "蓝色通道保留底图：{b:#X}");
        // 无底图时退回纯黑不透明背景，标注内容仍保留
        ann.backdrop = None;
        let img2 = ann.flattened_image();
        assert_eq!(img2.px[p0], 0xFF00_0000, "无屏幕底图时透明区域为纯黑");
        assert_eq!(img2.px[p1], 0xFFFF_0000, "无屏幕底图时标注仍保留");
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(ann.hwnd);
        }
    }
}
