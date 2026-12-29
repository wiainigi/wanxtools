//! 翻译工具面板（Alt + A）：可拖动 / 缩放的独立窗口，内置极轻汉英双向词典，
//! 未命中时回退本地离线翻译模型（与截图翻译共享模型与下载状态）。

use super::{Rect, wide};
use crate::dict::{self, Dictionary, Entry};
use crate::gdi::{self, Dib, rgb};
use crate::settings::ShotSettings;
use crate::theme::ShotPalette;
use crate::translate::{self, Lang};
use crate::tts;
use std::ffi::c_void;
use std::ptr;
use std::sync::OnceLock;
use std::sync::atomic::AtomicIsize;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateSolidBrush, DeleteObject, EndPaint, HDC, InvalidateRect,
    PAINTSTRUCT, ScreenToClient, SetBkColor, SetTextColor,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos,
    GetParent, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, GWLP_USERDATA,
    GWLP_WNDPROC, HWND_TOPMOST, IDC_ARROW, IDC_HAND, IDC_SIZENWSE, IDC_SIZEALL, KillTimer,
    LoadCursorW, PostMessageW, SendMessageW, SetCursor, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOREDRAW, SWP_NOZORDER, SWP_NOSIZE, SWP_SHOWWINDOW, WM_CHAR, WM_COMMAND, WM_CTLCOLOREDIT,
    WM_DESTROY,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    WM_SETCURSOR, WM_SIZE, WM_TIMER, ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_MULTILINE, ES_WANTRETURN,
    WS_CHILD, WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

pub(crate) const TRANSLATE_PANEL_CLASS: &str = "WanxTranslatePanel";
const EDIT_CLASS: &str = "Edit";

const MIN_W: i32 = 380;
const MIN_H: i32 = 300;
const TITLE_H: i32 = 42;
const TABS_Y: i32 = 48;
const TABS_H: i32 = 32;
const INPUT_Y: i32 = 86;
const INPUT_H: i32 = 78;
const STATUS_H: i32 = 28;
const GRIP: i32 = 16;

/// 结果区字号（较上一版整体放大 2 号）与行距 / 条目间距（增大行距）。
const RESULT_FONT: i32 = 16;
const RESULT_IPA_FONT: i32 = 15;
const RESULT_LINE_H: i32 = 28;
const RESULT_ENTRY_GAP: i32 = 14;
const FALLBACK_FONT: i32 = 17;
const FALLBACK_LINE_H: i32 = 30;
const ICON_BOX: i32 = 26;
/// 近似单词小卡片：每行 3 个、最多 2 行（最多 6 个）。
const SIMILAR_TITLE_FONT: i32 = 12;
const SIMILAR_FONT: i32 = 12;
const SIMILAR_COLS: usize = 3;
const SIMILAR_MAX: usize = 6;
const SIMILAR_ROW_H: i32 = 22;
const SIMILAR_PAD: i32 = 10;

const ID_EDIT: usize = 1;
const T_DEBOUNCE: usize = 11;
const T_DOWNLOAD: usize = 12;
const T_COPY: usize = 13;
/// 用户停止输入 500ms 后再发起查询（词典与离线模型共用节流）。
const DEBOUNCE_MS: u32 = 500;
const COPY_FLASH_MS: u32 = 1200;

const EDIT_STYLE: u32 = WS_CHILD
    | WS_VISIBLE
    | ES_MULTILINE as u32
    | ES_AUTOVSCROLL as u32
    | ES_AUTOHSCROLL as u32
    | ES_WANTRETURN as u32;

fn dict() -> &'static Dictionary {
    static DICT: OnceLock<Dictionary> = OnceLock::new();
    DICT.get_or_init(Dictionary::embedded)
}

/// 右下角缩放手柄：与待办记事子胶囊编辑窗口右下角角标一致——2px 描边的「⌟」形角标，
/// 距右/下边缘 2px，长度为 8px，颜色使用面板弱化灰（非主题色）。
fn draw_resize_grip(hdc: HDC, w: i32, h: i32, p: &ShotPalette) {
    let right = w - 2; // 距右边缘 2px
    let bottom = h - 2; // 距下边缘 2px
    let arm = 8;
    let t = 2;
    gdi::fill_rect(hdc, Rect::new(right - arm, bottom - t, arm, t), p.grip);
    gdi::fill_rect(hdc, Rect::new(right - t, bottom - arm, t, arm), p.grip);
    // 外侧圆角：切掉最外角 1px，使角标呈圆润的 L 形
    gdi::fill_rect(hdc, Rect::new(right - 1, bottom - 1, 1, 1), p.window_bg);
}

static EDIT_OLD_PROC: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn panel_edit_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    if msg == WM_KEYDOWN && wp as u32 == 0x1B {
        let parent = unsafe { GetParent(hwnd) };
        // 输入框按 Esc 时与面板一致：请求引擎线程异步销毁面板，避免在窗口过程中同步销毁导致重入。
        let ctrl = super::engine_ctrl_hwnd();
        if !ctrl.is_null() {
            unsafe {
                PostMessageW(ctrl, crate::WM_APP_TRANSLATE_CLOSE, parent as usize, 0);
            }
        }
        return 0;
    }
    let old = EDIT_OLD_PROC.load(std::sync::atomic::Ordering::Relaxed);
    if old != 0 {
        type WndProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;
        let proc: WndProc = unsafe { std::mem::transmute(old as usize) };
        unsafe { CallWindowProcW(Some(proc), hwnd, msg, wp, lp) }
    } else {
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hit {
    Close,
    Auto,
    ZhEn,
    EnZh,
    /// 结果条目的喇叭图标（索引对应 `speak_hits`）。
    Speak(usize),
    /// 结果单词后的复制图标（索引对应 `copy_hits`）。
    Copy(usize),
    Download,
    Resize,
}

#[derive(Clone)]
pub(crate) struct PanelLayout {
    pub close: Rect,
    pub auto_tab: Rect,
    pub zh_en_tab: Rect,
    pub en_zh_tab: Rect,
    pub input: Rect,
    pub result: Rect,
    pub download: Option<Rect>,
    pub grip: Rect,
}

#[derive(Debug)]
pub(crate) enum ResultState {
    Empty,
    /// 输入已变化，等待节流定时器（500ms）到点后查询。
    Pending { lang: Lang },
    Dict { lang: Lang, entries: Vec<Entry> },
    Fallback { lang: Lang, text: String },
    Busy { lang: Lang },
    MissingModel { lang: Lang },
    Error(String),
}

pub(crate) struct TranslatePanel {
    pub hwnd: HWND,
    pub edit_hwnd: HWND,
    /// 屏幕坐标窗口矩形；拖动 / 缩放后写回设置。
    pub geom: Rect,
    pub auto_dir: bool,
    pub dir: Lang,
    pub result: ResultState,
    pub scroll: i32,
    pub hover: Option<Hit>,
    pub drag_off: Option<(i32, i32)>,
    pub resize_from: Option<(i32, i32, i32, i32)>,
    pub accent: u32,
    /// 当前主题色板（深色 / 浅色），随创建面板时的主题确定。
    pub palette: ShotPalette,
    pub seq: u64,
    pub edit_brush: HDC,
    pub poll_download: bool,
    pub input_text: String,
    /// 绘制时记录的喇叭图标命中区域与对应朗读文本（词典条目 / 模型翻译全文）。
    pub speak_hits: Vec<(Rect, String)>,
    /// 绘制时记录的复制图标命中区域与对应复制文本。
    pub copy_hits: Vec<(Rect, String)>,
    /// 当前结果对应的近似单词（仅单个单词且命中词典时非空）。
    pub similar: Vec<String>,
    /// 刚复制成功时的提示文本（短暂显示后由定时器清除）。
    pub copied: Option<String>,
    /// 离屏双缓冲画布（拖动/缩放重绘时整帧拷贝，避免闪烁）。
    back: Option<Dib>,
}

impl TranslatePanel {
    pub(crate) fn create(engine: *mut c_void, shared: &crate::Shared) -> Option<Self> {
        let accent = shared.accent() | 0xFF00_0000;
        let palette = shared.palette();
        let settings: ShotSettings = shared.settings();
        let vs = gdi::virtual_screen();
        let mut geom = settings
            .translate_panel_geom
            .map(|(x, y, w, h)| Rect::new(x, y, w.max(MIN_W), h.max(MIN_H)))
            .unwrap_or_else(|| {
                let w = 460;
                let h = 420;
                Rect::new(vs.x + (vs.w - w) / 2, vs.y + (vs.h - h) / 2, w, h)
            });
        geom.x = geom.x.clamp(vs.x, vs.right() - 120);
        geom.y = geom.y.clamp(vs.y, vs.bottom() - 120);
        let class = wide(TRANSLATE_PANEL_CLASS);
        let title = wide("WanxTools Translate");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class.as_ptr(),
                title.as_ptr(),
                // WS_CLIPCHILDREN：父窗口绘制时跳过 Edit 子控件区域，否则双缓冲贴图会覆盖输入框。
                WS_POPUP | WS_CLIPCHILDREN,
                geom.x,
                geom.y,
                geom.w,
                geom.h,
                ptr::null_mut(),
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        };
        if hwnd.is_null() {
            return None;
        }
        let edit_class = wide(EDIT_CLASS);
        let edit_hwnd = unsafe {
            CreateWindowExW(
                0,
                edit_class.as_ptr(),
                ptr::null(),
                EDIT_STYLE,
                0,
                0,
                10,
                10,
                hwnd,
                ID_EDIT as isize as *mut c_void,
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        };
        let panel = Self {
            hwnd,
            edit_hwnd,
            geom,
            auto_dir: true,
            dir: Lang::ZhEn,
            result: ResultState::Empty,
            scroll: 0,
            hover: None,
            drag_off: None,
            resize_from: None,
            accent,
            palette,
            seq: 0,
            edit_brush: unsafe { CreateSolidBrush(gdi::colorref(palette.edit_bg)) },
            poll_download: false,
            input_text: String::new(),
            speak_hits: Vec::new(),
            copy_hits: Vec::new(),
            similar: Vec::new(),
            copied: None,
            back: None,
        };
        panel.layout_children();
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, engine as isize);
            if !edit_hwnd.is_null() {
                let old = SetWindowLongPtrW(
                    edit_hwnd,
                    GWLP_WNDPROC,
                    panel_edit_proc as *const () as isize,
                );
                EDIT_OLD_PROC.store(old as isize, std::sync::atomic::Ordering::Relaxed);
                let font = gdi::make_font(16, 400);
                SendMessageW(edit_hwnd, 0x0031, font as usize, 0); // WM_SETFONT
            }
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                geom.x,
                geom.y,
                geom.w,
                geom.h,
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            );
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            if !edit_hwnd.is_null() {
                SetFocus(edit_hwnd);
            }
        }
        Some(panel)
    }

    fn layout(&self, w: i32, h: i32) -> PanelLayout {
        let close = Rect::new(w - 38, 6, 32, 30);
        let auto_tab = Rect::new(12, TABS_Y, 78, TABS_H);
        let zh_en_tab = Rect::new(96, TABS_Y, 96, TABS_H);
        let en_zh_tab = Rect::new(198, TABS_Y, 96, TABS_H);
        let input = Rect::new(12, INPUT_Y, w - 24, INPUT_H);
        let result = Rect::new(
            12,
            INPUT_Y + INPUT_H + 8,
            w - 24,
            (h - STATUS_H - INPUT_Y - INPUT_H - 14).max(40),
        );
        let download = match &self.result {
            ResultState::MissingModel { .. } => Some(Rect::new(w - 96, h - STATUS_H - 2, 84, 24)),
            _ => None,
        };
        let grip = Rect::new(w - GRIP, h - GRIP, GRIP, GRIP);
        PanelLayout {
            close,
            auto_tab,
            zh_en_tab,
            en_zh_tab,
            input,
            result,
            download,
            grip,
        }
    }

    fn layout_children(&self) {
        if self.edit_hwnd.is_null() {
            return;
        }
        let l = self.layout(self.geom.w, self.geom.h);
        let r = l.input;
        unsafe {
            SetWindowPos(
                self.edit_hwnd,
                ptr::null_mut(),
                r.x + 10,
                r.y + 10,
                (r.w - 20).max(20),
                (r.h - 20).max(20),
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
    }

    fn hit(&self, x: i32, y: i32) -> Option<Hit> {
        let l = self.layout(self.geom.w, self.geom.h);
        if l.grip.contains(x, y) {
            return Some(Hit::Resize);
        }
        if l.close.contains(x, y) {
            return Some(Hit::Close);
        }
        if l.auto_tab.contains(x, y) {
            return Some(Hit::Auto);
        }
        if l.zh_en_tab.contains(x, y) {
            return Some(Hit::ZhEn);
        }
        if l.en_zh_tab.contains(x, y) {
            return Some(Hit::EnZh);
        }
        if l.download.is_some_and(|r| r.contains(x, y)) {
            return Some(Hit::Download);
        }
        if let Some(i) = self.speak_hits.iter().position(|(r, _)| r.contains(x, y)) {
            return Some(Hit::Speak(i));
        }
        if let Some(i) = self.copy_hits.iter().position(|(r, _)| r.contains(x, y)) {
            return Some(Hit::Copy(i));
        }
        None
    }

    fn edit_text(&self) -> String {
        if self.edit_hwnd.is_null() {
            return String::new();
        }
        unsafe {
            let n = GetWindowTextLengthW(self.edit_hwnd);
            if n <= 0 {
                return String::new();
            }
            let mut buf = vec![0u16; (n as usize) + 1];
            let got = GetWindowTextW(self.edit_hwnd, buf.as_mut_ptr(), buf.len() as i32);
            String::from_utf16_lossy(&buf[..got as usize])
        }
    }

    /// 输入变化：不立即查询，而是重置 500ms 节流定时器，待用户停止输入后再查词典 / 模型。
    pub(crate) fn on_input_change(&mut self, hwnd: HWND) {
        self.input_text = self.edit_text();
        let trimmed = self.input_text.trim();
        // 输入已变化：让仍在进行的旧模型推理结果失效，并清空上一次的绘制命中区。
        self.seq += 1;
        self.speak_hits.clear();
        self.copy_hits.clear();
        self.similar.clear();
        self.copied = None;
        if trimmed.is_empty() {
            unsafe {
                KillTimer(hwnd, T_DEBOUNCE);
                KillTimer(hwnd, T_COPY);
            }
            self.result = ResultState::Empty;
            self.scroll = 0;
            unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
            return;
        }
        let dir = self.effective_dir(trimmed);
        self.dir = dir;
        self.result = ResultState::Pending { lang: dir };
        self.scroll = 0;
        unsafe {
            KillTimer(hwnd, T_DEBOUNCE);
            SetTimer(hwnd, T_DEBOUNCE, DEBOUNCE_MS, None);
            InvalidateRect(hwnd, ptr::null(), 0);
        }
    }

    /// 节流定时器到点后执行实际查询：优先内置词典；覆盖不足时启动离线模型推理。
    pub(crate) fn run_query(&mut self, hwnd: HWND) {
        unsafe { KillTimer(hwnd, T_DEBOUNCE) };
        let text = self.edit_text();
        let trimmed = text.trim().to_string();
        self.speak_hits.clear();
        self.copy_hits.clear();
        self.similar.clear();
        if trimmed.is_empty() {
            self.result = ResultState::Empty;
            self.scroll = 0;
            unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
            return;
        }
        let dir = self.effective_dir(&trimmed);
        self.dir = dir;
        let d = dict();
        let entries = match dir {
            Lang::ZhEn => d.lookup_zh(&trimmed),
            Lang::EnZh => d.lookup_en(&trimmed),
        };
        let covered = match (&entries, dir) {
            (Some(es), Lang::ZhEn) => {
                let joined: String = es.iter().map(|e| e.zh.as_str()).collect::<Vec<_>>().join(" ");
                trimmed
                    .chars()
                    .filter(|c| dict::is_cjk(*c))
                    .all(|c| joined.contains(c))
            }
            (Some(es), Lang::EnZh) => {
                let joined: String = es
                    .iter()
                    .map(|e| e.en.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_ascii_lowercase();
                trimmed
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '\'' && c != '-')
                    .filter(|w| !w.is_empty())
                    .all(|w| joined.contains(w))
            }
            _ => false,
        };
        if covered {
            let entries = entries.unwrap_or_default();
            self.similar = self.compute_similar(&trimmed, dir, &entries);
            self.result = ResultState::Dict {
                lang: dir,
                entries,
            };
            self.scroll = 0;
            unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
            return;
        }
        if translate::installed_for(dir) {
            self.result = ResultState::Busy { lang: dir };
            self.scroll = 0;
            self.start_fallback(hwnd);
        } else {
            self.result = ResultState::MissingModel { lang: dir };
            self.scroll = 0;
            unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
        }
    }

    /// 仅当输入为单个单词时计算“近似单词”（每行 3 个、最多 2 行，即最多 6 个）。
    fn compute_similar(&self, input: &str, dir: Lang, entries: &[Entry]) -> Vec<String> {
        let s = input.trim();
        if s.is_empty() {
            return Vec::new();
        }
        let d = dict();
        match dir {
            Lang::EnZh => {
                let single_word = !s.contains(char::is_whitespace)
                    && s.chars()
                        .all(|c| c.is_ascii_alphabetic() || c == '\'' || c == '-');
                if !single_word {
                    return Vec::new();
                }
                let exclude: Vec<String> = entries.iter().map(|e| e.en.clone()).collect();
                d.similar_en(s, &exclude, SIMILAR_MAX)
            }
            Lang::ZhEn => {
                let single_word = s.chars().all(dict::is_cjk) && s.chars().count() <= 4;
                if !single_word {
                    return Vec::new();
                }
                let exclude: Vec<String> = entries.iter().map(|e| e.zh.clone()).collect();
                d.similar_zh(s, &exclude, SIMILAR_MAX)
            }
        }
    }

    fn effective_dir(&self, text: &str) -> Lang {
        if !self.auto_dir {
            return self.dir;
        }
        if text.chars().any(dict::is_cjk) {
            Lang::ZhEn
        } else {
            Lang::EnZh
        }
    }

    /// 防抖定时器到期后启动后台模型推理。
    pub(crate) fn start_fallback(&mut self, hwnd: HWND) {
        unsafe { KillTimer(hwnd, T_DEBOUNCE) };
        let text = self.edit_text();
        let trimmed = text.trim().to_string();
        if trimmed.is_empty() {
            self.result = ResultState::Empty;
            unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
            return;
        }
        let lang = self.effective_dir(&trimmed);
        self.dir = lang;
        if !translate::installed_for(lang) {
            self.result = ResultState::MissingModel { lang };
            unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
            return;
        }
        self.seq += 1;
        let seq = self.seq;
        self.result = ResultState::Busy { lang };
        self.speak_hits.clear();
        unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
        let ctrl = super::engine_ctrl_hwnd() as isize;
        let panel_hwnd = hwnd as isize;
        let lines: Vec<String> = trimmed.lines().map(|s| s.to_string()).collect();
        std::thread::Builder::new()
            .name("wanx-translate-panel".into())
            .spawn(move || {
                let res = translate::translate_lines_lang(&lines, lang);
                let boxed = Box::into_raw(Box::new((seq, res)));
                if ctrl != 0 {
                    unsafe {
                        PostMessageW(
                            ctrl as HWND,
                            crate::WM_APP_TRANSLATE_DONE,
                            panel_hwnd as usize,
                            boxed as isize,
                        );
                    }
                } else {
                    unsafe {
                        drop(Box::from_raw(boxed));
                    }
                }
            })
            .ok();
    }

    pub(crate) fn on_fallback_done(&mut self, seq: u64, res: Result<Vec<String>, String>) {
        if seq != self.seq {
            return;
        }
        match res {
            Ok(lines) => {
                self.result = ResultState::Fallback {
                    lang: self.dir,
                    text: lines.join("\n"),
                };
            }
            Err(e) => self.result = ResultState::Error(e),
        }
        self.scroll = 0;
        self.speak_hits.clear();
        self.copy_hits.clear();
        self.similar.clear();
        self.copied = None;
        unsafe { InvalidateRect(self.hwnd, ptr::null(), 0) };
    }

    /// 主题切换（深色 / 浅色）时刷新面板配色并重建输入框画刷。
    pub(crate) fn refresh_theme(&mut self, shared: &crate::Shared) {
        let palette = shared.palette();
        if palette == self.palette {
            return;
        }
        self.palette = palette;
        if !self.edit_brush.is_null() {
            unsafe { DeleteObject(self.edit_brush as *mut c_void) };
        }
        self.edit_brush = unsafe { CreateSolidBrush(gdi::colorref(palette.edit_bg)) };
        unsafe { InvalidateRect(self.hwnd, ptr::null(), 0) };
    }

    /// 整帧绘制到离屏画布后一次 BitBlt 到窗口，避免拖动/缩放重绘时出现逐块刷新闪烁。
    pub(crate) fn paint(&mut self, hdc: HDC, w: i32, h: i32) {
        if w <= 0 || h <= 0 {
            return;
        }
        let back = match self.back.take() {
            Some(d) if d.w == w && d.h == h => d,
            _ => match Dib::new(w, h) {
                Some(d) => d,
                None => return,
            },
        };
        self.paint_content(back.hdc, w, h);
        gdi::blit_dib(hdc, 0, 0, w, h, &back, 0, 0);
        self.back = Some(back);
    }

    fn paint_content(&mut self, hdc: HDC, w: i32, h: i32) {
        let l = self.layout(w, h);
        let p = self.palette;
        gdi::fill_rect(hdc, Rect::new(0, 0, w, h), p.window_bg);
        gdi::round_rect(
            hdc,
            Rect::new(0, 0, w, h),
            10,
            Some(p.window_bg),
            Some((p.border, 1)),
        );
        gdi::text_at(hdc, 14, 9, "翻译工具", 16, p.text, 600);
        self.chip(hdc, l.close, "×", Hit::Close, 17, 600);
        self.chip(hdc, l.auto_tab, "自动", Hit::Auto, 13, 500);
        self.chip(hdc, l.zh_en_tab, "中 → 英", Hit::ZhEn, 13, 500);
        self.chip(hdc, l.en_zh_tab, "英 → 中", Hit::EnZh, 13, 500);
        gdi::round_rect(hdc, l.input, 8, Some(p.edit_bg), Some((p.border, 1)));
        gdi::round_rect(hdc, l.result, 8, Some(p.card()), Some((p.border, 1)));
        self.paint_result(hdc, l.result, w, h);
        let sy = h - STATUS_H;
        let status = match &self.result {
            ResultState::Empty => {
                "输入中文查英译（音标 + 喇叭朗读）或英文查汉译（拼音）；未收录自动回退离线模型".to_string()
            }
            ResultState::Pending { lang } => match lang {
                Lang::ZhEn => "等待输入完成，约 500ms 后查询 zh-en…".to_string(),
                Lang::EnZh => "等待输入完成，约 500ms 后查询 en-zh…".to_string(),
            },
            ResultState::Dict { .. } => {
                "内置轻量词典命中 · 点喇叭朗读，点复制图标复制单词".to_string()
            }
            ResultState::Busy { lang } => match lang {
                Lang::ZhEn => "内置词典未覆盖，正在本地模型推理 zh-en…".to_string(),
                Lang::EnZh => "内置词典未覆盖，正在本地模型推理 en-zh…".to_string(),
            },
            ResultState::Fallback { lang, .. } => {
                let _ = lang;
                "本地离线模型结果（数据不出本机）".to_string()
            }
            ResultState::MissingModel { lang } => match lang {
                Lang::ZhEn => format!(
                    "未下载 zh-en 模型（约 {} MB），可点右侧下载或到设置页下载",
                    translate::model_size_mb(Lang::ZhEn)
                ),
                Lang::EnZh => format!(
                    "未下载 en-zh 模型（约 {} MB），可点右侧下载或到设置页下载",
                    translate::model_size_mb(Lang::EnZh)
                ),
            },
            ResultState::Error(e) => format!("回退翻译失败：{e}"),
        };
        let (status, status_color) = match &self.copied {
            Some(c) => (format!("已复制到剪贴板：{c}"), self.accent),
            None => (status, p.text_dim),
        };
        gdi::text_in_rect(
            hdc,
            Rect::new(8, sy, w - 16, STATUS_H),
            &status,
            12,
            status_color,
            400,
            0,
            1,
            true,
        );
        if let Some(r) = l.download {
            let st = translate::model_status_for(self.dir);
            let can_dl = !matches!(st, translate::ModelStatus::Downloading { .. })
                && !translate::installed_for(self.dir);
            if can_dl {
                self.chip(hdc, r, "下载模型", Hit::Download, 12, 600);
            }
        }
        draw_resize_grip(hdc, w, h, &p);
    }

    fn chip(&self, hdc: HDC, r: Rect, label: &str, hit: Hit, size: i32, weight: i32) {
        let p = self.palette;
        let hov = self.hover == Some(hit);
        let selected = match (hit, self.auto_dir, self.dir) {
            (Hit::Auto, true, _) => true,
            (Hit::ZhEn, false, Lang::ZhEn) => true,
            (Hit::EnZh, false, Lang::EnZh) => true,
            _ => false,
        };
        let fill = if selected {
            self.accent
        } else if hov {
            p.chip_hover
        } else {
            p.chip
        };
        let fg = if selected {
            ShotPalette::on_accent(self.accent)
        } else {
            p.text
        };
        gdi::round_rect(hdc, r, 6, Some(fill), Some((p.border, 1)));
        gdi::text_in_rect(hdc, r, label, size, fg, weight, 1, 1, false);
    }

    /// 按像素宽度自动换行（优先在空格处断英文单词），返回各行文本。
    fn wrap_lines(hdc: HDC, text: &str, size: i32, weight: i32, max_w: i32) -> Vec<String> {
        let max_w = max_w.max(40);
        let mut out = Vec::new();
        for para in text.split('\n') {
            if para.is_empty() {
                out.push(String::new());
                continue;
            }
            let mut line = String::new();
            let mut line_w = 0;
            for ch in para.chars() {
                let mut buf = [0u8; 4];
                let s = ch.encode_utf8(&mut buf);
                let (cw, _) = gdi::measure_text(hdc, s, size, weight);
                if line_w + cw > max_w && !line.is_empty() {
                    if ch.is_whitespace() {
                        out.push(std::mem::take(&mut line));
                        line_w = 0;
                        continue;
                    }
                    if let Some(sp) = line.rfind(' ') {
                        if sp > 0 {
                            let rest = line[sp + 1..].to_string();
                            out.push(line[..sp].to_string());
                            line = rest;
                            line_w = gdi::measure_text(hdc, &line, size, weight).0;
                        } else {
                            out.push(std::mem::take(&mut line));
                            line_w = 0;
                        }
                    } else {
                        out.push(std::mem::take(&mut line));
                        line_w = 0;
                    }
                }
                line.push(ch);
                line_w += cw;
            }
            out.push(line);
        }
        if out.is_empty() {
            out.push(String::new());
        }
        out
    }

    /// 喇叭图标（矢量绘制，不依赖字体/emoji）。
    fn draw_speaker(hdc: HDC, r: Rect, color: u32) {
        let cx = r.x + r.w / 2;
        let cy = r.y + r.h / 2;
        let bx = cx - 9;
        gdi::fill_rect(hdc, Rect::new(bx, cy - 3, 4, 7), color);
        let pts = [
            POINT { x: bx + 3, y: cy - 3 },
            POINT { x: bx + 10, y: cy - 8 },
            POINT { x: bx + 10, y: cy + 8 },
            POINT { x: bx + 3, y: cy + 3 },
        ];
        gdi::fill_polygon(hdc, &pts, color);
        // 两道向外扩散的声波弧线
        for radius in [5i32, 9] {
            let mut prev: Option<(i32, i32)> = None;
            for i in 0..=8 {
                let t = i as f32 / 8.0;
                let ang = -std::f32::consts::FRAC_PI_4 + std::f32::consts::FRAC_PI_2 * t;
                let px = bx + 12 + (ang.cos() * radius as f32).round() as i32;
                let py = cy + (ang.sin() * radius as f32).round() as i32;
                if let Some((qx, qy)) = prev {
                    gdi::draw_line(hdc, qx, qy, px, py, 1, color);
                }
                prev = Some((px, py));
            }
        }
    }

    /// 复制图标（矢量绘制：两张叠放的纸张，前面一张填充卡片底色遮住后面重叠部分）。
    fn draw_copy_icon(hdc: HDC, r: Rect, color: u32, bg: u32) {
        let cx = r.x + r.w / 2;
        let cy = r.y + r.h / 2;
        let back = Rect::new(cx - 9, cy - 9, 11, 13);
        gdi::stroke_rect(hdc, back, 1, color);
        let front = Rect::new(cx - 3, cy - 4, 11, 13);
        gdi::fill_rect(hdc, front, bg);
        gdi::stroke_rect(hdc, front, 2, color);
        gdi::fill_rect(hdc, Rect::new(front.x + 3, front.y + 5, 5, 1), color);
        gdi::fill_rect(hdc, Rect::new(front.x + 3, front.y + 8, 4, 1), color);
    }

    /// 绘制“近似单词”小卡片：每行 3 个、最多 2 行（最多 6 个），不足 6 个按实际数量排布；
    /// 返回卡片底部 Y 坐标。
    fn paint_similar_card(&self, hdc: HDC, x: i32, y: i32, max_w: i32) -> i32 {
        let p = self.palette;
        let n = self.similar.len().min(SIMILAR_MAX);
        if n == 0 {
            return y;
        }
        let rows = ((n + SIMILAR_COLS - 1) / SIMILAR_COLS) as i32;
        let title_h = 18;
        let card_w = max_w.max(120);
        let card_h = SIMILAR_PAD + title_h + rows * SIMILAR_ROW_H + SIMILAR_PAD - 2;
        let card = Rect::new(x, y, card_w, card_h);
        gdi::round_rect(hdc, card, 8, Some(p.chip), Some((p.chip_border, 1)));
        gdi::text_at(
            hdc,
            card.x + SIMILAR_PAD,
            card.y + SIMILAR_PAD - 2,
            "近似单词",
            SIMILAR_TITLE_FONT,
            p.text_dim,
            600,
        );
        let grid_x = card.x + SIMILAR_PAD;
        let grid_y = card.y + SIMILAR_PAD + title_h;
        let col_w = ((card_w - SIMILAR_PAD * 2) / SIMILAR_COLS as i32).max(40);
        for (i, word) in self.similar.iter().take(n).enumerate() {
            let col = (i % SIMILAR_COLS) as i32;
            let row = (i / SIMILAR_COLS) as i32;
            let cell = Rect::new(
                grid_x + col * col_w,
                grid_y + row * SIMILAR_ROW_H,
                col_w - 6,
                SIMILAR_ROW_H,
            );
            gdi::text_in_rect(hdc, cell, word, SIMILAR_FONT, p.text, 500, 0, 1, true);
        }
        card.bottom()
    }

    fn paint_result(&mut self, hdc: HDC, area: Rect, w: i32, h: i32) {
        let x = area.x + 12;
        let mut y = area.y + 10 - self.scroll;
        let max_w = area.w - 24;
        let p = self.palette;
        let hover = self.hover;
        let accent = self.accent;
        self.speak_hits.clear();
        self.copy_hits.clear();
        match &self.result {
            ResultState::Empty => {
                gdi::text_at(hdc, x, y + 8, "请输入要翻译的内容", 15, p.text_dim, 400);
                gdi::text_at(
                    hdc,
                    x,
                    y + 38,
                    "中 → 英：中文 / 单词 / 音标，点音标后的喇叭朗读",
                    14,
                    p.text_dim,
                    400,
                );
                gdi::text_at(
                    hdc,
                    x,
                    y + 64,
                    "英 → 中：中文 / 单词 / 拼音；未收录时显示模型翻译全文",
                    14,
                    p.text_dim,
                    400,
                );
            }
            ResultState::Pending { .. } => {
                gdi::text_at(hdc, x, y + 8, "正在查询…", 15, p.text_dim, 400);
            }
            ResultState::Dict { lang: Lang::ZhEn, entries } => {
                // 中文第一行、单词第二行、音标第三行；单词后复制图标，音标后喇叭图标。
                let mut speak_idx = 0usize;
                let mut copy_idx = 0usize;
                for e in entries.iter().take(80) {
                    for line in Self::wrap_lines(hdc, &e.zh, RESULT_FONT, 600, max_w) {
                        gdi::text_at(hdc, x, y, &line, RESULT_FONT, p.text, 600);
                        y += RESULT_LINE_H;
                    }
                    let mut en_lines = Self::wrap_lines(hdc, &e.en, RESULT_FONT, 600, max_w);
                    let last_line = en_lines.pop().unwrap_or_default();
                    for line in &en_lines {
                        gdi::text_at(hdc, x, y, line, RESULT_FONT, accent, 600);
                        y += RESULT_LINE_H;
                    }
                    gdi::text_at(hdc, x, y, &last_line, RESULT_FONT, accent, 600);
                    let (lw, _) = gdi::measure_text(hdc, &last_line, RESULT_FONT, 600);
                    let icon = if x + lw + 6 + ICON_BOX + 4 <= area.right() - 4 {
                        Rect::new(x + lw + 6, y - 4, ICON_BOX, ICON_BOX)
                    } else {
                        let r = Rect::new(x, y + RESULT_LINE_H - 4, ICON_BOX, ICON_BOX);
                        y += RESULT_LINE_H;
                        r
                    };
                    let hot = hover == Some(Hit::Copy(copy_idx));
                    if hot {
                        gdi::round_rect(hdc, icon, 5, Some(p.chip), Some((p.border, 1)));
                    }
                    Self::draw_copy_icon(hdc, icon, if hot { accent } else { p.text }, p.card());
                    self.copy_hits.push((icon, e.en.clone()));
                    copy_idx += 1;
                    y += RESULT_LINE_H;

                    let ipa = if e.ipa.is_empty() {
                        String::new()
                    } else {
                        format!("/{}/", e.ipa)
                    };
                    let mut ix = x;
                    if !ipa.is_empty() {
                        ix += gdi::text_at(hdc, ix, y + 2, &ipa, RESULT_IPA_FONT, p.text_dim, 400);
                        ix += 6;
                    }
                    let sp = Rect::new(ix, y - 2, ICON_BOX, ICON_BOX);
                    let hot = hover == Some(Hit::Speak(speak_idx));
                    if hot {
                        gdi::round_rect(hdc, sp, 5, Some(p.chip), Some((p.border, 1)));
                    }
                    Self::draw_speaker(hdc, sp, if hot { accent } else { p.text });
                    self.speak_hits.push((sp, e.en.clone()));
                    speak_idx += 1;
                    y += RESULT_LINE_H + RESULT_ENTRY_GAP;
                    if y > area.bottom() + 60 {
                        break;
                    }
                }
                if !self.similar.is_empty() && y <= area.bottom() + 60 {
                    y = self.paint_similar_card(hdc, x, y, max_w) + 12;
                }
            }
            ResultState::Dict { lang: Lang::EnZh, entries } => {
                // 英译汉同样按 中文 / 单词 / 拼音 三行展示；中文（译文）后放置复制图标。
                let mut copy_idx = 0usize;
                for e in entries.iter().take(80) {
                    let mut zh_lines = Self::wrap_lines(hdc, &e.zh, RESULT_FONT, 600, max_w);
                    let last_line = zh_lines.pop().unwrap_or_default();
                    for line in &zh_lines {
                        gdi::text_at(hdc, x, y, line, RESULT_FONT, p.text, 600);
                        y += RESULT_LINE_H;
                    }
                    gdi::text_at(hdc, x, y, &last_line, RESULT_FONT, p.text, 600);
                    let (lw, _) = gdi::measure_text(hdc, &last_line, RESULT_FONT, 600);
                    let icon = if x + lw + 6 + ICON_BOX + 4 <= area.right() - 4 {
                        Rect::new(x + lw + 6, y - 4, ICON_BOX, ICON_BOX)
                    } else {
                        let r = Rect::new(x, y + RESULT_LINE_H - 4, ICON_BOX, ICON_BOX);
                        y += RESULT_LINE_H;
                        r
                    };
                    let hot = hover == Some(Hit::Copy(copy_idx));
                    if hot {
                        gdi::round_rect(hdc, icon, 5, Some(p.chip), Some((p.border, 1)));
                    }
                    Self::draw_copy_icon(hdc, icon, if hot { accent } else { p.text }, p.card());
                    self.copy_hits.push((icon, e.zh.clone()));
                    copy_idx += 1;
                    y += RESULT_LINE_H;

                    for line in Self::wrap_lines(hdc, &e.en, RESULT_FONT, 500, max_w) {
                        gdi::text_at(hdc, x, y, &line, RESULT_FONT, accent, 500);
                        y += RESULT_LINE_H;
                    }
                    let py = dict::to_pinyin_display(&e.zh);
                    if !py.trim().is_empty() {
                        for line in Self::wrap_lines(hdc, &format!("[{py}]"), RESULT_IPA_FONT, 400, max_w) {
                            gdi::text_at(hdc, x, y, &line, RESULT_IPA_FONT, p.text_dim, 400);
                            y += 24;
                        }
                    }
                    y += RESULT_ENTRY_GAP;
                    if y > area.bottom() + 60 {
                        break;
                    }
                }
                if !self.similar.is_empty() && y <= area.bottom() + 60 {
                    y = self.paint_similar_card(hdc, x, y, max_w) + 12;
                }
            }
            ResultState::Fallback { text, .. } => {
                // 词典未命中：直接展示模型翻译全文，并在结果末尾放置喇叭与复制图标。
                let lines = Self::wrap_lines(hdc, text, FALLBACK_FONT, 500, max_w);
                for (i, line) in lines.iter().enumerate() {
                    gdi::text_at(
                        hdc,
                        x,
                        y + i as i32 * FALLBACK_LINE_H,
                        line,
                        FALLBACK_FONT,
                        p.text,
                        500,
                    );
                }
                let mut end_y = y + lines.len() as i32 * FALLBACK_LINE_H;
                let has_en = text.chars().any(|c| c.is_ascii_alphabetic());
                if has_en {
                    let last = lines.last().map(|s| s.as_str()).unwrap_or("");
                    let (lw, _) = gdi::measure_text(hdc, last, FALLBACK_FONT, 500);
                    let (bx, by, wrapped) = if x + lw + 6 + ICON_BOX * 2 + 8 <= area.right() - 8 {
                        (x + lw + 6, end_y - FALLBACK_LINE_H, false)
                    } else {
                        (x, end_y, true)
                    };
                    let sp = Rect::new(bx, by - 2, ICON_BOX, ICON_BOX);
                    let hot = hover == Some(Hit::Speak(0));
                    if hot {
                        gdi::round_rect(hdc, sp, 5, Some(p.chip), Some((p.border, 1)));
                    }
                    Self::draw_speaker(hdc, sp, if hot { accent } else { p.text });
                    self.speak_hits.push((sp, text.clone()));
                    let cp = Rect::new(bx + ICON_BOX + 4, by - 2, ICON_BOX, ICON_BOX);
                    let hot_c = hover == Some(Hit::Copy(0));
                    if hot_c {
                        gdi::round_rect(hdc, cp, 5, Some(p.chip), Some((p.border, 1)));
                    }
                    Self::draw_copy_icon(hdc, cp, if hot_c { accent } else { p.text }, p.card());
                    self.copy_hits.push((cp, text.clone()));
                    if wrapped {
                        end_y += ICON_BOX + 6;
                    }
                }
                y = end_y + 12;
            }
            ResultState::Busy { .. } => {
                gdi::text_at(hdc, x, y + 8, "正在本地模型中翻译，请稍候…", 15, p.text_dim, 400);
            }
            ResultState::MissingModel { lang } => {
                let s = match lang {
                    Lang::ZhEn => "内置词典未覆盖该内容。请先下载 zh-en 离线翻译模型。",
                    Lang::EnZh => "内置词典未覆盖该内容。请先下载 en-zh 离线翻译模型。",
                };
                gdi::text_block(hdc, Rect::new(x, y + 8, max_w, 80), s, 15, p.text_dim, 400);
                let st = translate::model_status_for(*lang);
                if let translate::ModelStatus::Downloading { done, total } = &st {
                    let line = format!(
                        "下载中 {}%（{:.1} / {:.1} MB）",
                        st.percent(),
                        *done as f64 / 1_048_576.0,
                        *total as f64 / 1_048_576.0
                    );
                    gdi::text_at(hdc, x, y + 54, &line, 14, accent, 500);
                }
            }
            ResultState::Error(e) => {
                gdi::text_block(hdc, Rect::new(x, y + 8, max_w, 120), e, 15, rgb(0xF8_71_71), 400);
            }
        }
        let max_scroll = (y - area.bottom() + 12).max(0);
        self.scroll = self.scroll.min(max_scroll);
        let _ = (w, h);
    }

    pub(crate) fn on_click(&mut self, hwnd: HWND, x: i32, y: i32) {
        let Some(hit) = self.hit(x, y) else {
            unsafe { SetFocus(self.edit_hwnd) };
            return;
        };
        match hit {
            Hit::Close => {
                self.request_close(hwnd);
            }
            Hit::Auto => {
                self.auto_dir = true;
                self.on_input_change(hwnd);
            }
            Hit::ZhEn => {
                self.auto_dir = false;
                self.dir = Lang::ZhEn;
                self.on_input_change(hwnd);
            }
            Hit::EnZh => {
                self.auto_dir = false;
                self.dir = Lang::EnZh;
                self.on_input_change(hwnd);
            }
            Hit::Speak(idx) => {
                if let Some((_, text)) = self.speak_hits.get(idx) {
                    let _ = tts::speak_english(text);
                }
            }
            Hit::Copy(idx) => {
                if let Some((_, text)) = self.copy_hits.get(idx) {
                    let text = text.clone();
                    if gdi::copy_text_to_clipboard(&text) {
                        wanx_core::suppress_clipboard_capture(800);
                        self.copied = Some(text);
                        unsafe {
                            KillTimer(hwnd, T_COPY);
                            SetTimer(hwnd, T_COPY, COPY_FLASH_MS, None);
                        }
                    }
                }
            }
            Hit::Download => {
                if !translate::start_download_for(self.dir) {
                    return;
                }
                self.poll_download = true;
                unsafe { SetTimer(hwnd, T_DOWNLOAD, 300, None) };
            }
            Hit::Resize => {
                self.resize_from = Some((self.geom.w, self.geom.h, x, y));
                self.hover = None;
                unsafe {
                    SetCapture(hwnd);
                    self.apply_cursor(hwnd);
                }
            }
        }
        unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
    }

    /// 请求引擎线程关闭面板：不能在面板自身窗口过程内同步销毁窗口并释放面板状态
    /// （会触发重入与释放后使用），改为投递关闭消息由引擎统一销毁并清理。
    fn request_close(&self, hwnd: HWND) {
        let ctrl = super::engine_ctrl_hwnd() as isize;
        if ctrl == 0 {
            return;
        }
        unsafe {
            PostMessageW(
                ctrl as HWND,
                crate::WM_APP_TRANSLATE_CLOSE,
                hwnd as usize,
                0,
            );
        }
    }

    /// 当前光标在窗口客户区内的位置。
    fn cursor_client_pos(&self, hwnd: HWND) -> Option<(i32, i32)> {
        let mut pt = POINT { x: 0, y: 0 };
        unsafe {
            if GetCursorPos(&mut pt) == 0 {
                return None;
            }
            ScreenToClient(hwnd, &mut pt);
        }
        Some((pt.x, pt.y))
    }

    /// 按当前交互状态与光标所在位置设置鼠标图标：
    /// 拖动标题栏为四向移动，缩放与右下角角标为斜向缩放，按钮区为手型，其余为箭头。
    fn apply_cursor(&self, hwnd: HWND) {
        let kind = if self.resize_from.is_some() {
            IDC_SIZENWSE
        } else if self.drag_off.is_some() {
            IDC_SIZEALL
        } else {
            let pos = self.cursor_client_pos(hwnd);
            match pos.and_then(|(x, y)| self.hit(x, y)) {
                Some(Hit::Resize) => IDC_SIZENWSE,
                Some(
                    Hit::Close
                    | Hit::Auto
                    | Hit::ZhEn
                    | Hit::EnZh
                    | Hit::Speak(_)
                    | Hit::Copy(_)
                    | Hit::Download,
                ) => IDC_HAND,
                None => match pos {
                    Some((x, y)) if y < TITLE_H && x < self.geom.w - 40 => IDC_SIZEALL,
                    _ => IDC_ARROW,
                },
            }
        };
        unsafe {
            let cur = LoadCursorW(ptr::null_mut(), kind);
            if !cur.is_null() {
                SetCursor(cur);
            }
        }
    }

    pub(crate) fn on_mouse_move(&mut self, hwnd: HWND, x: i32, y: i32) {
        if let Some((ow, oh, sx, sy)) = self.resize_from {
            let nw = (ow + x - sx).max(MIN_W);
            let nh = (oh + y - sy).max(MIN_H);
            if nw == self.geom.w && nh == self.geom.h {
                return;
            }
            self.geom.w = nw;
            self.geom.h = nh;
            self.layout_children();
            unsafe {
                SetWindowPos(
                    hwnd,
                    ptr::null_mut(),
                    0,
                    0,
                    nw,
                    nh,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOMOVE,
                );
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            return;
        }
        if let Some((ox, oy)) = self.drag_off {
            // WM_MOUSEMOVE 的坐标是客户区坐标，需换算到屏幕坐标后再减去按下时的偏移，
            // 否则窗口会被移动到错误位置并随鼠标抖动/来回跳动。
            let mut pt = POINT { x, y };
            unsafe { ClientToScreen(hwnd, &mut pt) };
            let nx = pt.x - ox;
            let ny = pt.y - oy;
            if nx == self.geom.x && ny == self.geom.y {
                return;
            }
            self.geom.x = nx;
            self.geom.y = ny;
            unsafe {
                // 拖动期间窗口内容不变，跳过每次移动的系统重绘，避免闪烁。
                SetWindowPos(
                    hwnd,
                    ptr::null_mut(),
                    self.geom.x,
                    self.geom.y,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE | SWP_NOREDRAW,
                );
            }
            return;
        }
        let h = self.hit(x, y);
        if h != self.hover {
            self.hover = h;
            self.apply_cursor(hwnd);
            unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
        }
    }

    pub(crate) fn on_mouse_up(&mut self, hwnd: HWND, shared: &crate::Shared) {
        let was_drag = self.drag_off.take().is_some();
        let was_resize = self.resize_from.take().is_some();
        if was_drag || was_resize {
            let mut settings = shared.settings();
            settings.translate_panel_geom = Some((
                self.geom.x,
                self.geom.y,
                self.geom.w,
                self.geom.h,
            ));
            shared.update_settings(settings);
        }
        unsafe { ReleaseCapture() };
        if let Some((x, y)) = self.cursor_client_pos(hwnd) {
            self.hover = self.hit(x, y);
        }
        self.apply_cursor(hwnd);
    }

    pub(crate) fn on_timer(&mut self, hwnd: HWND, id: usize) {
        match id {
            T_DEBOUNCE => {
                self.run_query(hwnd);
            }
            T_DOWNLOAD => {
                let busy = matches!(
                    translate::model_status_for(self.dir),
                    translate::ModelStatus::Downloading { .. }
                );
                unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
                if !busy {
                    self.poll_download = false;
                    unsafe { KillTimer(hwnd, T_DOWNLOAD) };
                    self.on_input_change(hwnd);
                }
            }
            T_COPY => {
                unsafe { KillTimer(hwnd, T_COPY) };
                self.copied = None;
                unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
            }
            _ => {}
        }
    }

    /// 处理面板窗口消息；返回 Some(LRESULT) 表示已处理。
    pub(crate) fn on_msg(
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
                let mut ps: PAINTSTRUCT = unsafe { std::mem::zeroed() };
                let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
                let mut rc: RECT = unsafe { std::mem::zeroed() };
                unsafe { GetClientRect(hwnd, &mut rc) };
                self.paint(hdc, rc.right, rc.bottom);
                unsafe { EndPaint(hwnd, &ps) };
                Some(0)
            }
            WM_SIZE => {
                self.layout_children();
                unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
                Some(0)
            }
            WM_COMMAND => {
                let code = (wp >> 16) & 0xffff;
                if (wp & 0xffff) as usize == ID_EDIT && code == 0x0300 {
                    self.on_input_change(hwnd);
                }
                Some(0)
            }
            WM_CTLCOLOREDIT => {
                // wParam 为父窗口绘图 HDC，lParam 为子控件句柄；必须给 HDC 设置文本/背景色，
                // 否则文本行按默认白底黑字绘制。
                let hdc = wp as HDC;
                let p = self.palette;
                unsafe {
                    SetBkColor(hdc, gdi::colorref(p.edit_bg));
                    SetTextColor(hdc, gdi::colorref(p.text));
                }
                Some(self.edit_brush as LRESULT)
            }
            WM_LBUTTONDOWN => {
                let (x, y) = (super::lxor(lp), super::lyor(lp));
                if self.hit(x, y).is_some() {
                    self.on_click(hwnd, x, y);
                } else if y < TITLE_H && x < self.geom.w - 40 {
                    let mut pt = POINT { x: 0, y: 0 };
                    unsafe { GetCursorPos(&mut pt) };
                    self.drag_off = Some((pt.x - self.geom.x, pt.y - self.geom.y));
                    self.hover = None;
                    unsafe {
                        SetCapture(hwnd);
                        self.apply_cursor(hwnd);
                    }
                } else {
                    unsafe { SetFocus(self.edit_hwnd) };
                }
                Some(0)
            }
            WM_MOUSEMOVE => {
                self.on_mouse_move(hwnd, super::lxor(lp), super::lyor(lp));
                Some(0)
            }
            WM_LBUTTONUP => {
                self.on_mouse_up(hwnd, shared);
                unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
                Some(0)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wp >> 16) & 0xffff) as i16 as i32;
                self.scroll = (self.scroll - delta / 24).max(0);
                unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
                Some(0)
            }
            WM_KEYDOWN => {
                if wp as u32 == 0x1B {
                    self.request_close(hwnd);
                }
                Some(0)
            }
            WM_CHAR => Some(0),
            WM_SETCURSOR => {
                self.apply_cursor(hwnd);
                Some(1)
            }
            WM_TIMER => {
                self.on_timer(hwnd, wp as usize);
                Some(0)
            }
            WM_DESTROY => {
                unsafe {
                    KillTimer(hwnd, T_DEBOUNCE);
                    KillTimer(hwnd, T_DOWNLOAD);
                    KillTimer(hwnd, T_COPY);
                    if !self.edit_brush.is_null() {
                        DeleteObject(self.edit_brush as *mut c_void);
                    }
                }
                let mut settings = shared.settings();
                settings.translate_panel_geom =
                    Some((self.geom.x, self.geom.y, self.geom.w, self.geom.h));
                shared.update_settings(settings);
                self.edit_hwnd = ptr::null_mut();
                Some(0)
            }
            _ => None,
        }
    }
}

pub(crate) unsafe extern "system" fn translate_panel_proc(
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
        eng.on_translate_panel_msg(hwnd, msg, wp, lp)
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64};
    use windows_sys::Win32::UI::WindowsAndMessaging::SetWindowTextW;

    unsafe extern "system" fn test_proc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        DefWindowProcW(hwnd, msg, wp, lp)
    }

    fn test_shared() -> Arc<crate::Shared> {
        Arc::new(crate::Shared {
            settings: Mutex::new(ShotSettings::default()),
            accent: AtomicU32::new(0x3B82F6),
            theme_dark: AtomicBool::new(true),
            ctrl_hwnd: AtomicIsize::new(0),
            recording: AtomicBool::new(false),
            mem_bytes: AtomicU64::new(0),
            persist: Mutex::new(None),
        })
    }

    fn set_input(panel: &TranslatePanel, text: &str) {
        unsafe { SetWindowTextW(panel.edit_hwnd, wide(text).as_ptr()) };
    }

    /// 输入变化后先进入等待态，500ms 节流定时器到点后才执行查询。
    fn query(panel: &mut TranslatePanel) {
        panel.on_input_change(panel.hwnd);
        assert!(
            matches!(panel.result, ResultState::Pending { .. }),
            "输入变化后应立即进入等待节流状态，而不是立即查询"
        );
        panel.on_timer(panel.hwnd, T_DEBOUNCE);
    }

    /// 翻译面板：双向词典命中、音标/拼音、未命中回退状态与几何记忆。
    #[test]
    fn panel_dictionary_and_fallback_status() {
        super::super::register_class(TRANSLATE_PANEL_CLASS, test_proc, 0);
        let shared = test_shared();
        let dummy = 1usize as *mut c_void;
        let mut panel = TranslatePanel::create(dummy, &shared).expect("panel create");
        assert!(panel.auto_dir);
        assert_eq!(panel.geom.w.max(MIN_W) >= MIN_W, true);

        set_input(&panel, "你好");
        query(&mut panel);
        match &panel.result {
            ResultState::Dict { lang, entries } => {
                assert_eq!(*lang, Lang::ZhEn);
                assert!(!entries.is_empty());
                assert!(entries.iter().any(|e| !e.ipa.is_empty()), "应包含英文音标");
            }
            other => panic!("期望中文词典命中，实际 {other:?}"),
        }
        let (pw, ph) = (panel.geom.w, panel.geom.h);
        let db = Dib::new(pw, ph).expect("dib");
        panel.paint(db.hdc, pw, ph);
        assert!(!panel.speak_hits.is_empty(), "汉译英结果应在音标后显示喇叭图标");
        assert!(!panel.copy_hits.is_empty(), "汉译英单词后应显示复制图标");
        assert!(
            panel.layout(pw, ph).en_zh_tab.y >= 0,
            "右上角不再保留朗读按钮，仅保留结果内喇叭图标"
        );
        let (hsr, texts) = panel.speak_hits[0].clone();
        assert!(!texts.is_empty(), "喇叭图标对应英文朗读文本");
        assert_eq!(
            panel.hit(hsr.x + hsr.w / 2, hsr.y + hsr.h / 2),
            Some(Hit::Speak(0)),
            "喇叭图标可点击命中"
        );
        let (csr, ctext) = panel.copy_hits[0].clone();
        assert!(!ctext.is_empty(), "复制图标对应英文单词");
        assert_eq!(
            panel.hit(csr.x + csr.w / 2, csr.y + csr.h / 2),
            Some(Hit::Copy(0)),
            "复制图标可点击命中"
        );
        // 点击复制图标：写入剪贴板并显示短暂反馈
        panel.on_click(panel.hwnd, csr.x + csr.w / 2, csr.y + csr.h / 2);
        assert_eq!(panel.copied.as_deref(), Some(ctext.as_str()), "复制后记录提示文本");
        // 词典未命中回退：显示模型翻译全文，并在结果末尾放置喇叭与复制图标
        panel.result = ResultState::Fallback {
            lang: Lang::ZhEn,
            text: "hello world, this is a model translation.".into(),
        };
        panel.paint(db.hdc, pw, ph);
        assert_eq!(panel.speak_hits.len(), 1, "回退译文末尾显示喇叭图标");
        assert_eq!(panel.copy_hits.len(), 1, "回退译文末尾显示复制图标");
        let (fr, ftext) = panel.speak_hits[0].clone();
        assert!(ftext.contains("model translation"), "喇叭朗读全文");
        assert_eq!(
            panel.hit(fr.x + fr.w / 2, fr.y + fr.h / 2),
            Some(Hit::Speak(0))
        );

        set_input(&panel, "hello");
        assert_eq!(panel.edit_text(), "hello", "edit text should update");
        assert!(dict().lookup_en("hello").is_some(), "dictionary should contain hello");
        query(&mut panel);
        match &panel.result {
            ResultState::Dict { lang, entries } => {
                assert_eq!(*lang, Lang::EnZh);
                assert!(!entries.is_empty());
                assert!(
                    entries.iter().any(|e| !dict::to_pinyin_display(&e.zh).trim().is_empty()),
                    "应可显示中文拼音"
                );
            }
            other => panic!("期望英文词典命中，实际 {other:?}"),
        }
        panel.paint(db.hdc, pw, ph);
        assert!(panel.speak_hits.is_empty(), "英译汉（无英文音标）不显示喇叭图标");
        assert!(!panel.copy_hits.is_empty(), "英译汉译文后显示复制图标");
        assert!(
            !panel.similar.is_empty() && panel.similar.len() <= 6,
            "单个单词查询应显示最多 6 个近似单词：{:?}",
            panel.similar
        );
        assert!(
            panel.similar.iter().all(|w| w != "hello"),
            "近似单词不包含全匹配单词本身"
        );

        // 多词短语不显示近似单词卡片
        set_input(&panel, "hello world");
        query(&mut panel);
        assert!(panel.similar.is_empty(), "短语查询不显示近似单词");

        // 词典未收录且模型未下载时显示缺失状态（不触发网络请求）
        set_input(&panel, "supercalifragilisticexpialidocious");
        query(&mut panel);
        assert!(matches!(panel.result, ResultState::MissingModel { lang: Lang::EnZh }));

        // 缩放后写回设置
        panel.geom.w = 520;
        panel.geom.h = 420;
        let mut settings = shared.settings();
        settings.translate_panel_geom = Some((panel.geom.x, panel.geom.y, panel.geom.w, panel.geom.h));
        shared.update_settings(settings);
        assert_eq!(shared.settings().translate_panel_geom.unwrap().2, 520);

        unsafe { DestroyWindow(panel.hwnd) };
    }

    /// 面板拖动/缩放光标、拖动坐标换算（连续移动不回跳）、右下角 ⌟ 形角标绘制。
    #[test]
    fn panel_drag_resize_cursor_and_grip() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetCursor, GetWindowRect, SetCursorPos,
        };
        // 与主程序保持一致的 Per-Monitor V2 DPI 感知，避免测试进程中 API 坐标虚拟化不一致。
        unsafe {
            windows_sys::Win32::UI::HiDpi::SetThreadDpiAwarenessContext(
                windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            );
        }
        super::super::register_class(TRANSLATE_PANEL_CLASS, test_proc, 0);
        let shared = test_shared();
        let dummy = 1usize as *mut c_void;
        let mut panel = TranslatePanel::create(dummy, &shared).expect("panel create");
        let hwnd = panel.hwnd;
        let cur_sizeall = unsafe { LoadCursorW(ptr::null_mut(), IDC_SIZEALL) };
        let cur_sizenwse = unsafe { LoadCursorW(ptr::null_mut(), IDC_SIZENWSE) };
        let cur_hand = unsafe { LoadCursorW(ptr::null_mut(), IDC_HAND) };

        // DPI 虚拟化下 SetCursorPos 使用逻辑坐标，按实测缩放比例换算到屏幕坐标。
        unsafe { SetCursorPos(100, 100) };
        let mut probe: POINT = unsafe { std::mem::zeroed() };
        unsafe { GetCursorPos(&mut probe) };
        let scale = if probe.x > 0 { probe.x as f64 / 100.0 } else { 1.0 };
        let place = |x: i32, y: i32| unsafe {
            SetCursorPos(
                ((x as f64) / scale).round() as i32,
                ((y as f64) / scale).round() as i32,
            )
        };

        // 拖动标题栏：进入拖动状态，光标切换为四向移动，窗口按光标位移跟随且连续移动不回跳
        let g0 = panel.geom;
        place(g0.x + 100, g0.y + 15);
        let lp = ((15isize) << 16) | 100;
        assert!(panel.on_msg(hwnd, WM_LBUTTONDOWN, 0, lp, &shared).is_some());
        assert!(panel.drag_off.is_some(), "标题栏按下应进入拖动状态");
        assert_eq!(unsafe { GetCursor() }, cur_sizeall, "拖动时鼠标图标应为四向移动");
        panel.on_mouse_move(hwnd, 120, 15); // 光标右移 20px 后的客户区坐标
        assert_eq!(panel.geom.x, g0.x + 20, "拖动后窗口 X 跟随光标");
        assert_eq!(panel.geom.y, g0.y, "未纵向移动时窗口 Y 保持");
        let mut rc: RECT = unsafe { std::mem::zeroed() };
        unsafe { GetWindowRect(hwnd, &mut rc) };
        assert_eq!(rc.left, panel.geom.x, "窗口实际位置已同步");
        // 窗口随光标移动后，同一屏幕位置对应的客户区坐标相应减小，窗口不得再次跳动
        panel.on_mouse_move(hwnd, 100, 15);
        assert_eq!(panel.geom.x, g0.x + 20, "后续移动保持稳定不回跳");
        let _ = panel.on_msg(hwnd, WM_LBUTTONUP, 0, 0, &shared);
        assert!(panel.drag_off.is_none());
        assert_eq!(
            shared.settings().translate_panel_geom.map(|g| g.0),
            Some(panel.geom.x),
            "拖动结束写回几何"
        );

        // 角标缩放：光标为斜向缩放，尺寸跟随
        let l = panel.layout(panel.geom.w, panel.geom.h);
        let gx = l.grip.x + l.grip.w / 2;
        let gy = l.grip.y + l.grip.h / 2;
        place(panel.geom.x + gx, panel.geom.y + gy);
        let lp = ((gy as isize) << 16) | gx as isize;
        let _ = panel.on_msg(hwnd, WM_LBUTTONDOWN, 0, lp, &shared);
        assert!(panel.resize_from.is_some(), "角标按下应进入缩放状态");
        assert_eq!(unsafe { GetCursor() }, cur_sizenwse, "缩放时鼠标图标应为斜向缩放");
        let (w0, h0) = (panel.geom.w, panel.geom.h);
        panel.on_mouse_move(hwnd, gx + 30, gy + 20);
        assert_eq!((panel.geom.w, panel.geom.h), (w0 + 30, h0 + 20), "缩放尺寸跟随光标");
        unsafe { GetWindowRect(hwnd, &mut rc) };
        assert_eq!((rc.left, rc.top), (panel.geom.x, panel.geom.y), "缩放不改变窗口位置");
        let _ = panel.on_msg(hwnd, WM_LBUTTONUP, 0, 0, &shared);
        assert!(panel.resize_from.is_none());

        // 悬停按钮：手型光标
        let l = panel.layout(panel.geom.w, panel.geom.h);
        let (cx, cy) = (l.close.x + l.close.w / 2, l.close.y + l.close.h / 2);
        place(panel.geom.x + cx, panel.geom.y + cy);
        panel.on_mouse_move(hwnd, cx, cy);
        assert_eq!(unsafe { GetCursor() }, cur_hand, "悬停按钮为手型光标");

        // 右下角角标：⌟ 形灰调角标（与待办编辑窗口一致）
        let (w, h) = (panel.geom.w, panel.geom.h);
        let db = Dib::new(w, h).expect("dib");
        panel.paint(db.hdc, w, h);
        db.flush();
        let px = db.px();
        let at = |x: i32, y: i32| px[(y as usize) * (w as usize) + (x as usize)];
        // GDI 绘制到 DIB 时 RGB 生效、alpha 字节不参与普通窗口呈现，比较时忽略 alpha。
        let rgb_at = |x: i32, y: i32| at(x, y) & 0x00FF_FFFF;
        let p = panel.palette;
        assert_eq!(rgb_at(w - 8, h - 3), p.grip & 0x00FF_FFFF, "角标下横边");
        assert_eq!(rgb_at(w - 3, h - 8), p.grip & 0x00FF_FFFF, "角标右竖边");
        assert_eq!(rgb_at(w - 3, h - 3), p.window_bg & 0x00FF_FFFF, "外侧圆角切角");
        assert_ne!(rgb_at(w - 8, h - 8), p.grip & 0x00FF_FFFF, "角标内部不填充");

        unsafe { DestroyWindow(panel.hwnd) };
    }

    /// 浅色主题：面板使用浅色背景与深色文字，输入框仍为浅底。
    #[test]
    fn panel_adapts_to_light_theme() {
        super::super::register_class(TRANSLATE_PANEL_CLASS, test_proc, 0);
        let shared = Arc::new(crate::Shared {
            settings: Mutex::new(ShotSettings::default()),
            accent: AtomicU32::new(0x2563EB),
            theme_dark: AtomicBool::new(false),
            ctrl_hwnd: AtomicIsize::new(0),
            recording: AtomicBool::new(false),
            mem_bytes: AtomicU64::new(0),
            persist: Mutex::new(None),
        });
        let mut panel =
            TranslatePanel::create(1usize as *mut c_void, &shared).expect("panel create");
        assert!(!panel.palette.dark, "浅色主题下面板应使用浅色色板");
        let (w, h) = (panel.geom.w, panel.geom.h);
        let db = Dib::new(w, h).expect("dib");
        panel.paint(db.hdc, w, h);
        db.flush();
        let px = db.px();
        let at = |x: i32, y: i32| px[(y as usize) * (w as usize) + (x as usize)] & 0x00FF_FFFF;
        assert_eq!(at(2, 2), panel.palette.window_bg & 0x00FF_FFFF, "窗口底色为浅色");
        let lum = |c: u32| {
            let (r, g, b) = gdi::channels(c);
            0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32
        };
        assert!(lum(at(2, 2)) > 200.0, "浅色主题窗口底色应明亮");
        let l = panel.layout(w, h);
        let input_px = at(l.input.x + l.input.w - 6, l.input.y + 4);
        assert_eq!(input_px, panel.palette.edit_bg & 0x00FF_FFFF, "输入框为浅色底");
        unsafe { DestroyWindow(panel.hwnd) };
    }
}

