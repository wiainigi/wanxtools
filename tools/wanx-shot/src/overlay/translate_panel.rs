//! 翻译工具面板（Alt + A）：可拖动 / 缩放的独立窗口，内置汉英双向词典，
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
    BeginPaint, ClientToScreen, CreateFontIndirectW, CreateSolidBrush, DEFAULT_GUI_FONT,
    DeleteObject, EndPaint, GetDC, GetObjectW, GetStockObject, GetTextMetricsW, HDC,
    IntersectClipRect, InvalidateRect, LOGFONTW, PAINTSTRUCT, ReleaseDC, RestoreDC, SaveDC,
    ScreenToClient, SelectObject, SetBkColor, SetTextColor, TEXTMETRICW,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{EM_GETLINECOUNT, WM_MOUSELEAVE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, ES_AUTOVSCROLL, ES_MULTILINE,
    ES_WANTRETURN, GWLP_USERDATA, GWLP_WNDPROC, GetClientRect, GetCursorPos, GetParent,
    GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, HWND_TOPMOST, IDC_ARROW, IDC_HAND,
    IDC_SIZEALL, IDC_SIZENWSE, KillTimer, LoadCursorW, PostMessageW, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOREDRAW, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
    SendMessageW, SetCursor, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_CHAR,
    WM_COMMAND, WM_CTLCOLOREDIT, WM_DESTROY, WM_DISPLAYCHANGE, WM_ERASEBKGND, WM_GETFONT,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_SETCURSOR,
    WM_SETFONT, WM_SIZE, WM_TIMER, WS_CHILD, WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP, WS_VISIBLE,
};

pub(crate) const TRANSLATE_PANEL_CLASS: &str = "WanxTranslatePanel";
const EDIT_CLASS: &str = "Edit";

const MIN_W: i32 = 380;
const MIN_H: i32 = 300;
const TITLE_H: i32 = 42;
const TABS_Y: i32 = 48;
const TABS_H: i32 = 32;
/// 相邻选项卡之间的水平间距。
const TABS_GAP: i32 = 6;
const INPUT_Y: i32 = 86;
/// 输入框上下内边距（Edit 控件与圆角背景框之间的留白）。
const INPUT_PAD_Y: i32 = 10;
/// 输入框默认 1 行，随内容增高，最多 3 行，超出后显示自绘纵向滚动条。
const INPUT_MAX_LINES: i32 = 3;
const INPUT_FALLBACK_LINE_H: i32 = 19;
const STATUS_H: i32 = 28;
const GRIP: i32 = 16;

/// 标题 / tab 选项卡 / 状态栏字号（较上一版各增加一号）。
const TITLE_FONT: i32 = 17;
const TAB_FONT: i32 = 14;
const STATUS_FONT: i32 = 13;

/// 结果区字号（较上一版整体放大 2 号）与行距 / 条目间距（增大行距）。
const RESULT_FONT: i32 = 16;
const RESULT_IPA_FONT: i32 = 15;
const RESULT_LINE_H: i32 = 28;
const RESULT_ENTRY_GAP: i32 = 14;
const FALLBACK_FONT: i32 = 17;
const FALLBACK_LINE_H: i32 = 30;
const ICON_BOX: i32 = 26;
/// 近似词卡片：标题单独一行，下方每行 3 张、最多 2 行（最多 6 张）。
/// 卡片之间保留间距，最左 / 最右卡片紧贴内容区边缘（左右不额外加外边距）。
const SIMILAR_TITLE_FONT: i32 = 12;
const SIMILAR_WORD_FONT: i32 = 14;
const SIMILAR_SUB_FONT: i32 = 12;
/// 中译英近似词卡片第二行英文的字号：在中文副文本字号基础上再大一号。
const SIMILAR_EN_FONT: i32 = 13;
const SIMILAR_MAX: usize = 6;
const SIMILAR_COLS: usize = 3;
const SIMILAR_TITLE_H: i32 = 22;
/// 近似词标题与卡片网格之间的底部间距。
const SIMILAR_TITLE_GAP: i32 = 6;
/// 卡片高度在原有 48 基础上底部增加 6px 内边距。
const SIMILAR_CARD_H: i32 = 54;
const SIMILAR_CARD_GAP: i32 = 8;
const SIMILAR_ROW_GAP: i32 = 8;
const SIMILAR_PAD: i32 = 10;
const SIMILAR_ICON: i32 = 20;

/// 自定义滚动条（与项目内既有滚动条一致：细长圆角滑块，悬停 / 拖动时加宽并高亮）。
const SB_GUTTER: i32 = 10;
const SB_THUMB_W: i32 = 5;
const SB_THUMB_W_ACTIVE: i32 = 7;
const SB_PAD: i32 = 4;
const SB_MIN_THUMB: i32 = 28;

/// 输入框使用系统默认字体；多行自动换行，滚动条由面板自绘（不使用原生滚动条）。
const ID_EDIT: usize = 1;
const T_DEBOUNCE: usize = 11;
const T_COPY: usize = 13;
/// 用户停止输入 500ms 后再发起查询（词典与离线模型共用节流）。
const DEBOUNCE_MS: u32 = 500;
const COPY_FLASH_MS: u32 = 1200;

const EM_GETFIRSTVISIBLELINE: u32 = 0x00CE;
const EM_LINESCROLL: u32 = 0x00B6;
const WM_SETFOCUS: u32 = 0x0007;
const WM_SETTEXT: u32 = 0x000C;
const WM_PASTE: u32 = 0x0302;
const WM_CUT: u32 = 0x0300;
const WM_UNDO: u32 = 0x0222;
const VK_CONTROL_KEY: i32 = 0x11;
const VK_V_KEY: u32 = 0x56;
/// 输入框：多行自动换行（不设 ES_AUTOHSCROLL），不设 WS_VSCROLL（滚动条由面板自绘）。
const EDIT_STYLE: u32 =
    WS_CHILD | WS_VISIBLE | ES_MULTILINE as u32 | ES_AUTOVSCROLL as u32 | ES_WANTRETURN as u32;

/// 未安装离线模型时的提示文案：引导用户到翻译工具设置中下载（面板内不再显示下载按钮）。
fn missing_model_text(lang: Lang) -> String {
    let name = match lang {
        Lang::ZhEn => "zh-en",
        Lang::EnZh => "en-zh",
    };
    format!(
        "内置词典未覆盖该内容。\n请前往「设置 → 查词工具」中下载 {name} 离线翻译模型（约 {} MB）。",
        translate::model_size_mb(lang)
    )
}

/// 「译中 / 译英」直接模型翻译缺少对应方向模型时的提示文案。
fn missing_model_direct_text(lang: Lang) -> String {
    let name = match lang {
        Lang::ZhEn => "zh-en",
        Lang::EnZh => "en-zh",
    };
    format!(
        "未下载 {name} 离线翻译模型，无法直接翻译。\n请前往「设置 → 查词工具」中下载 {name} 离线翻译模型（约 {} MB）。",
        translate::model_size_mb(lang)
    )
}

fn dict() -> &'static Dictionary {
    static DICT: OnceLock<Dictionary> = OnceLock::new();
    DICT.get_or_init(Dictionary::embedded)
}

/// 词典结果是否足以覆盖整段输入：中文仅在「纯中文且不超过 6 个字」的查词场景使用词典，
/// 句子 / 长段中文交给离线模型完整翻译；英文按整词覆盖判断。
fn dict_covers(text: &str, dir: Lang, entries: Option<&[Entry]>) -> bool {
    let Some(es) = entries else {
        return false;
    };
    match dir {
        Lang::ZhEn => {
            let only_cjk = text.chars().all(|c| dict::is_cjk(c) || c.is_whitespace());
            let cjk_len = text.chars().filter(|c| dict::is_cjk(*c)).count();
            if !only_cjk || cjk_len == 0 || cjk_len > 6 {
                return false;
            }
            let joined: String = es
                .iter()
                .map(|e| e.zh.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            text.chars()
                .filter(|c| dict::is_cjk(*c))
                .all(|c| joined.contains(c))
        }
        Lang::EnZh => {
            let joined: String = es
                .iter()
                .map(|e| e.en.as_str())
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_lowercase();
            // joined 已统一为小写，输入单词同样转小写后再比对，避免首字母大写（如 Why）查不到。
            text.split(|c: char| !c.is_ascii_alphanumeric() && c != '\'' && c != '-')
                .filter(|w| !w.is_empty())
                .all(|w| joined.contains(&w.to_ascii_lowercase()))
        }
    }
}

/// 译文词语网格：每个词语独立显示，一行最多三个，超出自动换行。
const MEANING_COLS: usize = 3;
/// 译文词语单元格之间的水平间距。
const MEANING_GAP_X: i32 = 12;
/// 译文词语网格的行间距。
const MEANING_ROW_GAP: i32 = 4;
/// 译文单元格内副文本（音标）的行高。
const MEANING_SUB_LINE_H: i32 = 22;
/// 译文单元格内复制 / 朗读图标尺寸，及图标左侧与文本的间距（6px）。
const MEANING_ICON: i32 = 20;
const MEANING_ICON_GAP: i32 = 6;

/// 译文网格中的单个译文项：译文词语本身与英文音标（无音标时为空）。
/// 每个译文项独立显示词语、复制按钮、音标与朗读按钮。
#[derive(Debug, Clone, PartialEq, Eq)]
struct MeaningItem {
    word: String,
    phon: String,
}

/// 汉译英词条拆出的多个英文译文项：每个英文单词 / 短语独立成项，
/// 优先查询单词音标，查不到时对整条词条回退使用词条自带音标。
fn zh_meaning_items(e: &Entry) -> Vec<MeaningItem> {
    let d = dict();
    split_translations(&e.en)
        .into_iter()
        .map(|word| {
            let ipa = d.ipa_for(&word).or_else(|| {
                if word == e.en && !e.ipa.is_empty() {
                    Some(e.ipa.clone())
                } else {
                    None
                }
            });
            let phon = ipa
                .filter(|ipa| !ipa.trim().is_empty())
                .map(|ipa| format!("/{ipa}/"))
                .unwrap_or_default();
            MeaningItem { word, phon }
        })
        .collect()
}

/// 英译汉同一英文词下的多个中文词条：每个中文词条独立成项，副文本位置显示该中文词条的
/// 中文拼音（英文单词的 IPA 音标统一显示在标题行的单词之后）。
fn en_meaning_items(group: &[&Entry]) -> Vec<MeaningItem> {
    group
        .iter()
        .map(|e| {
            // 仅含汉字的释义显示拼音；纯非中文释义不显示副文本。
            let phon = if e.zh.chars().any(dict::is_cjk) {
                dict::to_pinyin_display(&e.zh)
            } else {
                String::new()
            };
            MeaningItem {
                word: e.zh.clone(),
                phon,
            }
        })
        .collect()
}

/// 英译汉标题行英文单词的 IPA 音标（`/.../` 形式）：优先逐词音标表，查不到时回退词条自带音标；
/// 均无音标时返回空串。
fn en_word_phonetic(e: &Entry) -> String {
    let d = dict();
    let ipa = d.ipa_for(&e.en).or_else(|| {
        if !e.ipa.trim().is_empty() {
            Some(e.ipa.clone())
        } else {
            None
        }
    });
    ipa.filter(|ipa| !ipa.trim().is_empty())
        .map(|ipa| format!("/{ipa}/"))
        .unwrap_or_default()
}

/// 把一个词条里的多个译文拆分为独立词语 / 短语：词典释义以 `/`（以及 `|`、`;`）
/// 分隔多个义项，逐个拆分并去除空白；没有分隔符时保留整个释义为一个译文。
fn split_translations(text: &str) -> Vec<String> {
    let mut out: Vec<String> = text
        .split(['/', '|', ';'])
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect();
    if out.is_empty() {
        let t = text.trim();
        if !t.is_empty() {
            out.push(t.to_string());
        }
    }
    out
}

/// 默认第一个译文：同一词语对应多个英文单词 / 短语时只取第一个。
fn first_translation(text: &str) -> String {
    split_translations(text)
        .into_iter()
        .next()
        .unwrap_or_default()
}

/// 计算纵向滚动条几何：`viewport` / `max_scroll` / `progress` 使用同一单位
/// （结果区为像素，输入框为行数）。未超出滚动范围时返回 None。
fn scrollbar_geom(
    track: Rect,
    viewport: i32,
    max_scroll: i32,
    progress: i32,
    active: bool,
) -> Option<ScrollGeom> {
    if max_scroll <= 0 || viewport <= 0 || track.h <= 0 {
        return None;
    }
    let w = if active {
        SB_THUMB_W_ACTIVE
    } else {
        SB_THUMB_W
    };
    let content = (viewport + max_scroll).max(1) as f32;
    let frac = viewport as f32 / content;
    let min_thumb = SB_MIN_THUMB.min(track.h);
    let thumb_h = ((track.h as f32) * frac).round() as i32;
    let thumb_h = thumb_h.clamp(min_thumb, track.h);
    let travel = (track.h - thumb_h).max(0);
    let ratio = (progress as f32 / max_scroll as f32).clamp(0.0, 1.0);
    let thumb_y = track.y + (travel as f32 * ratio).round() as i32;
    let cx = track.x + track.w / 2;
    Some(ScrollGeom {
        track,
        thumb: Rect::new(cx - w / 2, thumb_y, w, thumb_h),
        max_scroll,
    })
}

/// 绘制与既有滚动条一致的自绘纵向滚动条：默认仅显示细圆角滑块，
/// 悬停 / 拖动时显示轨道并加宽滑块，拖动时使用强调色。
fn draw_scrollbar(
    hdc: HDC,
    geom: Option<ScrollGeom>,
    p: &ShotPalette,
    bg: u32,
    hovered: bool,
    dragging: bool,
    accent: u32,
) {
    let Some(g) = geom else {
        return;
    };
    let track_color = gdi::mix(bg, p.border, 0.36);
    let thumb_color = if dragging {
        accent
    } else if hovered {
        gdi::mix(bg, p.text_dim, 0.72)
    } else {
        gdi::mix(bg, p.text_dim, 0.46)
    };
    if hovered || dragging {
        let cx = g.track.x + g.track.w / 2;
        let track_rect = Rect::new(cx - SB_THUMB_W / 2, g.track.y, SB_THUMB_W, g.track.h);
        gdi::round_rect(
            hdc,
            track_rect,
            (SB_THUMB_W / 2).max(1),
            Some(track_color),
            None,
        );
    }
    gdi::round_rect(
        hdc,
        g.thumb,
        (g.thumb.w / 2).max(1),
        Some(thumb_color),
        None,
    );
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

/// 输入框字体：沿用系统默认 GUI 字体，仅将字符高度放大 1px；字体家族、粗细、字符集等
/// 其他属性全部保持系统默认，不做任何自定义。
fn create_input_font() -> isize {
    unsafe {
        let stock = GetStockObject(DEFAULT_GUI_FONT);
        if stock.is_null() {
            return 0;
        }
        let mut lf: LOGFONTW = std::mem::zeroed();
        if GetObjectW(
            stock,
            std::mem::size_of::<LOGFONTW>() as i32,
            &mut lf as *mut LOGFONTW as *mut c_void,
        ) == 0
        {
            return 0;
        }
        if lf.lfHeight < 0 {
            lf.lfHeight -= 1;
        } else if lf.lfHeight > 0 {
            lf.lfHeight += 1;
        }
        CreateFontIndirectW(&lf) as isize
    }
}

static EDIT_OLD_PROC: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn panel_edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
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
    // 滚轮统一交给面板按光标所在区域决定滚动输入框还是翻译结果，避免焦点影响滚轮目标。
    if msg == WM_MOUSEWHEEL {
        let parent = unsafe { GetParent(hwnd) };
        if !parent.is_null() {
            unsafe { PostMessageW(parent, WM_MOUSEWHEEL, wp, lp) };
            return 0;
        }
    }
    let old = EDIT_OLD_PROC.load(std::sync::atomic::Ordering::Relaxed);
    let res = if old != 0 {
        type WndProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;
        let proc: WndProc = unsafe { std::mem::transmute(old as usize) };
        unsafe { CallWindowProcW(Some(proc), hwnd, msg, wp, lp) }
    } else {
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    };
    // 键盘导航 / 粘贴 / 撤销等可能改变输入框滚动位置：通知面板重绘自绘滚动条。
    if matches!(
        msg,
        WM_KEYDOWN | WM_CHAR | WM_PASTE | WM_CUT | WM_UNDO | WM_LBUTTONUP
    ) {
        let parent = unsafe { GetParent(hwnd) };
        if !parent.is_null() {
            unsafe { InvalidateRect(parent, ptr::null(), 0) };
        }
    }
    res
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hit {
    Close,
    Auto,
    ZhEn,
    EnZh,
    /// 「译中」按钮：英译中，跳过内置词典直接调用离线模型。
    ToZh,
    /// 「译英」按钮：中译英，跳过内置词典直接调用离线模型。
    ToEn,
    /// 结果条目的喇叭图标（索引对应 `speak_hits`）。
    Speak(usize),
    /// 结果单词后的复制图标（索引对应 `copy_hits`）。
    Copy(usize),
    /// 近似词卡片（索引对应 `similar_hits`）。
    Similar(usize),
    /// 翻译结果区纵向滚动条。
    ResultScroll,
    /// 输入框纵向滚动条（自绘）。
    InputScroll,
    Resize,
}

/// 自绘纵向滚动条几何。
#[derive(Clone, Copy, Debug)]
struct ScrollGeom {
    /// 滚动条整列命中区域（含滑块左右留白）。
    track: Rect,
    /// 滑块矩形（按是否悬停 / 拖动加宽）。
    thumb: Rect,
    /// 最大滚动量（结果区为像素，输入框为行数）。
    max_scroll: i32,
}

#[derive(Clone)]
pub(crate) struct PanelLayout {
    pub close: Rect,
    pub auto_tab: Rect,
    pub zh_en_tab: Rect,
    pub en_zh_tab: Rect,
    /// 「译中」：跳过词典，直接用模型做英译中。
    pub to_zh_tab: Rect,
    /// 「译英」：跳过词典，直接用模型做中译英。
    pub to_en_tab: Rect,
    pub input: Rect,
    pub result: Rect,
    pub grip: Rect,
}

#[derive(Debug)]
pub(crate) enum ResultState {
    Empty,
    /// 输入已变化，等待节流定时器（500ms）到点后查询。
    Pending {
        lang: Lang,
    },
    Dict {
        lang: Lang,
        entries: Vec<Entry>,
    },
    Fallback {
        lang: Lang,
        text: String,
    },
    Busy {
        lang: Lang,
    },
    MissingModel {
        lang: Lang,
    },
    Error(String),
}

pub(crate) struct TranslatePanel {
    pub hwnd: HWND,
    pub edit_hwnd: HWND,
    /// 屏幕坐标窗口矩形；拖动 / 缩放后写回设置。
    pub geom: Rect,
    pub auto_dir: bool,
    pub dir: Lang,
    /// 译中 / 译英：固定方向并跳过内置词典，输入内容直接交给离线模型翻译。
    pub model_direct: bool,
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
    pub input_text: String,
    /// 当前输入框高度（按内容 1～3 行动态计算，超出 3 行后由输入框滚动条滚动）。
    input_h: i32,
    /// 绘制时记录的喇叭图标命中区域与对应朗读文本（词典条目 / 模型翻译全文）。
    pub speak_hits: Vec<(Rect, String)>,
    /// 绘制时记录的复制图标命中区域与对应复制文本。
    pub copy_hits: Vec<(Rect, String)>,
    /// 当前结果对应的近似单词（仅单个单词且命中词典时非空）。
    pub similar: Vec<String>,
    /// 绘制时记录的近似词卡片命中区域与对应近似词。
    pub similar_hits: Vec<(Rect, String)>,
    /// 当前结果区最大滚动距离（像素）与视口高度。
    result_max_scroll: i32,
    result_viewport: i32,
    /// 结果区滚动条拖动时按下的位置距滑块顶部的偏移。
    result_scroll_drag: Option<i32>,
    /// 输入框自绘滚动条拖动偏移。
    input_scroll_drag: Option<i32>,
    /// 刚复制成功时的提示文本（短暂显示后由定时器清除）。
    pub copied: Option<String>,
    /// 离屏双缓冲画布（拖动/缩放重绘时整帧拷贝，避免闪烁）。
    back: Option<Dib>,
    /// 输入框字体：系统默认 GUI 字体仅放大一号（不改家族 / 粗细等其他属性）。
    input_font: isize,
}

/// 计算翻译面板首次显示位置（多屏适配）：
/// - 有上次几何且面板中心位于活动显示器内：保留上次位置，仅约束到该显示器工作区；
/// - 上次位置在其它显示器 / 无记录：在活动显示器工作区居中显示。
fn initial_panel_geom(saved: Option<(i32, i32, i32, i32)>, mon: Rect, work: Rect) -> Rect {
    let mut geom = match saved {
        Some((x, y, w, h)) => {
            let mut g = Rect::new(x, y, w.max(MIN_W), h.max(MIN_H));
            let cx = g.x + g.w / 2;
            let cy = g.y + g.h / 2;
            let on_active = cx >= mon.x && cx < mon.right() && cy >= mon.y && cy < mon.bottom();
            if !on_active {
                g.x = work.x + (work.w - g.w) / 2;
                g.y = work.y + (work.h - g.h) / 2;
            }
            g
        }
        None => {
            let w = 460;
            let h = 420;
            Rect::new(work.x + (work.w - w) / 2, work.y + (work.h - h) / 2, w, h)
        }
    };
    geom.w = geom.w.min(work.w.max(MIN_W));
    geom.h = geom.h.min(work.h.max(MIN_H));
    geom.x = geom.x.clamp(work.x, (work.right() - geom.w).max(work.x));
    geom.y = geom.y.clamp(work.y, (work.bottom() - geom.h).max(work.y));
    geom
}

impl TranslatePanel {
    pub(crate) fn create(engine: *mut c_void, shared: &crate::Shared) -> Option<Self> {
        let accent = shared.accent() | 0xFF00_0000;
        let palette = shared.palette();
        let settings: ShotSettings = shared.settings();
        // 多屏适配：面板始终在「当前工作激活屏幕」（前台窗口所在显示器）上打开；
        // 上次位置在其它显示器时，改在活动屏幕工作区居中显示，不再固定于主屏或虚拟屏中心。
        let (mon, work) = gdi::active_monitor_rects();
        let geom = initial_panel_geom(settings.translate_panel_geom, mon, work);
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
        let input_font = create_input_font();
        if !edit_hwnd.is_null() && input_font != 0 {
            unsafe {
                SendMessageW(edit_hwnd, WM_SETFONT, input_font as WPARAM, 1);
            }
        }
        let mut panel = Self {
            hwnd,
            edit_hwnd,
            geom,
            auto_dir: true,
            dir: Lang::ZhEn,
            model_direct: false,
            result: ResultState::Empty,
            scroll: 0,
            hover: None,
            drag_off: None,
            resize_from: None,
            accent,
            palette,
            seq: 0,
            edit_brush: unsafe { CreateSolidBrush(gdi::colorref(palette.edit_bg)) },
            input_text: String::new(),
            input_h: INPUT_PAD_Y * 2 + INPUT_FALLBACK_LINE_H,
            speak_hits: Vec::new(),
            copy_hits: Vec::new(),
            similar: Vec::new(),
            similar_hits: Vec::new(),
            result_max_scroll: 0,
            result_viewport: 0,
            result_scroll_drag: None,
            input_scroll_drag: None,
            copied: None,
            back: None,
            input_font,
        };
        panel.sync_input_height();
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
                // 输入框字体已在创建时由系统默认 GUI 字体放大一号后设置。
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
            // 抢前台并将焦点交给输入框，确保键盘输入与 Ctrl+V / 剪贴板回填可直接落到输入框。
            super::force_foreground(hwnd);
            if !edit_hwnd.is_null() {
                SetFocus(edit_hwnd);
            }
        }
        Some(panel)
    }

    fn layout(&self, w: i32, h: i32) -> PanelLayout {
        let close = Rect::new(w - 38, 6, 32, 30);
        // 五个选项卡：自动 / 中 → 英 / 英 → 中 / 译中 / 译英。
        // 窗口较窄时按可用宽度等比收缩，保证最小宽度下仍全部位于面板内可点击。
        let pref = [78, 96, 96, 70, 70];
        let mut widths = pref;
        let avail = (w - 24).max(0);
        let budget = (avail - TABS_GAP * (pref.len() as i32 - 1)).max(0);
        let total: i32 = pref.iter().sum();
        if budget < total {
            let scale = budget as f32 / total as f32;
            let mut used = 0;
            for i in 0..pref.len() - 1 {
                widths[i] = ((pref[i] as f32 * scale).round() as i32).max(24);
                used += widths[i];
            }
            widths[pref.len() - 1] = (budget - used).max(24);
        }
        let mut tx = 12;
        let mut tab = |wd: i32| {
            let r = Rect::new(tx, TABS_Y, wd, TABS_H);
            tx += wd + TABS_GAP;
            r
        };
        let auto_tab = tab(widths[0]);
        let zh_en_tab = tab(widths[1]);
        let en_zh_tab = tab(widths[2]);
        let to_zh_tab = tab(widths[3]);
        let to_en_tab = tab(widths[4]);
        let input = Rect::new(12, INPUT_Y, w - 24, self.input_h);
        let result = Rect::new(
            12,
            INPUT_Y + self.input_h + 8,
            w - 24,
            (h - STATUS_H - INPUT_Y - self.input_h - 14).max(40),
        );
        let grip = Rect::new(w - GRIP, h - GRIP, GRIP, GRIP);
        PanelLayout {
            close,
            auto_tab,
            zh_en_tab,
            en_zh_tab,
            to_zh_tab,
            to_en_tab,
            input,
            result,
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
                // 右侧预留自绘滚动条槽位，避免滑块覆盖输入文字。
                (r.w - 20 - SB_GUTTER).max(20),
                (r.h - 20).max(20),
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
    }

    /// 输入框文本总行数（含自动换行）与单行高度。
    fn edit_line_metrics(&self) -> Option<(i32, i32)> {
        if self.edit_hwnd.is_null() {
            return None;
        }
        unsafe {
            let hdc = GetDC(self.edit_hwnd);
            if hdc.is_null() {
                return None;
            }
            let font = SendMessageW(self.edit_hwnd, WM_GETFONT, 0, 0);
            let old = if font != 0 {
                SelectObject(hdc, font as *mut c_void)
            } else {
                ptr::null_mut()
            };
            let mut tm: TEXTMETRICW = std::mem::zeroed();
            let ok = GetTextMetricsW(hdc, &mut tm);
            if !old.is_null() {
                SelectObject(hdc, old);
            }
            ReleaseDC(self.edit_hwnd, hdc);
            if ok == 0 || tm.tmHeight <= 0 {
                return None;
            }
            let total = SendMessageW(self.edit_hwnd, EM_GETLINECOUNT as u32, 0, 0) as i32;
            Some((total.max(1), tm.tmHeight))
        }
    }

    /// 输入框按内容 1～3 行动态计算高度（默认 1 行；超过 3 行后高度封顶并显示滚动条）。
    fn compute_input_height(&self) -> i32 {
        let (lines, line_h) = self
            .edit_line_metrics()
            .unwrap_or((1, INPUT_FALLBACK_LINE_H));
        let lines = lines.clamp(1, INPUT_MAX_LINES);
        INPUT_PAD_Y * 2 + lines * line_h
    }

    /// 内容变化后刷新输入框高度；高度变化时同步移动 Edit 与结果区。
    fn sync_input_height(&mut self) {
        let h = self.compute_input_height();
        if h != self.input_h {
            self.input_h = h;
            self.layout_children();
        }
    }

    /// 输入框当前行数 / 可视行数 / 首个可见行（用于自绘纵向滚动条）。
    fn edit_scroll_metrics(&self) -> Option<(i32, i32, i32)> {
        if self.edit_hwnd.is_null() {
            return None;
        }
        let (total, line_h) = self.edit_line_metrics()?;
        let mut rc: RECT = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetClientRect(self.edit_hwnd, &mut rc) };
        if ok == 0 {
            return None;
        }
        let visible = ((rc.bottom - rc.top).max(1) / line_h).max(1);
        let first = unsafe { SendMessageW(self.edit_hwnd, EM_GETFIRSTVISIBLELINE, 0, 0) } as i32;
        Some((total, visible, first.max(0)))
    }

    fn input_scroll_track(&self, input: Rect) -> Rect {
        Rect::new(
            input.right() - SB_GUTTER,
            input.y + SB_PAD,
            SB_GUTTER,
            (input.h - SB_PAD * 2).max(1),
        )
    }

    fn result_scroll_track(&self, area: Rect) -> Rect {
        Rect::new(
            area.right() - SB_GUTTER,
            area.y + SB_PAD,
            SB_GUTTER,
            (area.h - SB_PAD * 2).max(1),
        )
    }

    /// 输入框自绘滚动条几何（无溢出时返回 None）。
    fn input_scroll_geom(&self, active: bool) -> Option<ScrollGeom> {
        let (total, visible, first) = self.edit_scroll_metrics()?;
        let max_scroll = (total - visible).max(0);
        if max_scroll <= 0 {
            return None;
        }
        let l = self.layout(self.geom.w, self.geom.h);
        let track = self.input_scroll_track(l.input);
        scrollbar_geom(track, visible, max_scroll, first, active)
    }

    /// 结果区自绘滚动条几何（内容未超出时返回 None）。
    fn result_scroll_geom(&self, active: bool) -> Option<ScrollGeom> {
        if self.result_max_scroll <= 0 || self.result_viewport <= 0 {
            return None;
        }
        let l = self.layout(self.geom.w, self.geom.h);
        let track = self.result_scroll_track(l.result);
        scrollbar_geom(
            track,
            self.result_viewport,
            self.result_max_scroll,
            self.scroll,
            active,
        )
    }

    /// 按目标滑块位置滚动输入框（`thumb_y` 为滑块左上角 Y）。
    fn scroll_input_to_thumb(&self, hwnd: HWND, thumb_y: i32, g: &ScrollGeom) {
        if self.edit_hwnd.is_null() {
            return;
        }
        let travel = (g.track.h - g.thumb.h).max(1);
        let ty = thumb_y.clamp(g.track.y, g.track.y + travel);
        let ratio = (ty - g.track.y) as f32 / travel as f32;
        let target = (ratio * g.max_scroll as f32).round() as i32;
        let first = unsafe { SendMessageW(self.edit_hwnd, EM_GETFIRSTVISIBLELINE, 0, 0) as i32 };
        let delta = target.clamp(0, g.max_scroll) - first;
        if delta != 0 {
            unsafe {
                SendMessageW(self.edit_hwnd, EM_LINESCROLL, 0, delta as isize);
                InvalidateRect(hwnd, ptr::null(), 0);
            }
        }
    }

    fn set_edit_text(&self, text: &str) {
        if self.edit_hwnd.is_null() {
            return;
        }
        let w = wide(text);
        unsafe {
            SendMessageW(self.edit_hwnd, WM_SETTEXT, 0, w.as_ptr() as isize);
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
        if l.to_zh_tab.contains(x, y) {
            return Some(Hit::ToZh);
        }
        if l.to_en_tab.contains(x, y) {
            return Some(Hit::ToEn);
        }
        if l.result.contains(x, y)
            && x >= l.result.right() - SB_GUTTER
            && self.result_max_scroll > 0
        {
            return Some(Hit::ResultScroll);
        }
        if l.input.contains(x, y)
            && x >= l.input.right() - SB_GUTTER
            && self.input_scroll_geom(false).is_some()
        {
            return Some(Hit::InputScroll);
        }
        if l.result.contains(x, y) {
            if let Some(i) = self.speak_hits.iter().position(|(r, _)| r.contains(x, y)) {
                return Some(Hit::Speak(i));
            }
            if let Some(i) = self.copy_hits.iter().position(|(r, _)| r.contains(x, y)) {
                return Some(Hit::Copy(i));
            }
            if let Some(i) = self.similar_hits.iter().position(|(r, _)| r.contains(x, y)) {
                return Some(Hit::Similar(i));
            }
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
        self.sync_input_height();
        let trimmed = self.input_text.trim();
        // 输入已变化：让仍在进行的旧模型推理结果失效，并清空上一次的绘制命中区。
        self.seq += 1;
        self.speak_hits.clear();
        self.copy_hits.clear();
        self.similar_hits.clear();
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
        self.similar_hits.clear();
        self.similar.clear();
        if trimmed.is_empty() {
            self.result = ResultState::Empty;
            self.scroll = 0;
            unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
            return;
        }
        let dir = self.effective_dir(&trimmed);
        self.dir = dir;
        // 译中 / 译英：跳过内置词典，直接把整段输入交给离线模型翻译。
        if !self.model_direct {
            let d = dict();
            let entries = match dir {
                Lang::ZhEn => d.lookup_zh(&trimmed),
                Lang::EnZh => d.lookup_en(&trimmed),
            };
            if dict_covers(&trimmed, dir, entries.as_deref()) {
                let entries = entries.unwrap_or_default();
                self.similar = self.compute_similar(&trimmed, dir, &entries);
                self.result = ResultState::Dict { lang: dir, entries };
                self.scroll = 0;
                unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
                return;
            }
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
        self.result_max_scroll = 0;
        self.speak_hits.clear();
        self.copy_hits.clear();
        self.similar_hits.clear();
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
        gdi::text_at(hdc, 14, 9, "查词工具", TITLE_FONT, p.text, 600);
        self.chip(hdc, l.close, "×", Hit::Close, TITLE_FONT, 600);
        self.chip(hdc, l.auto_tab, "自动", Hit::Auto, TAB_FONT, 500);
        self.chip(hdc, l.zh_en_tab, "中 → 英", Hit::ZhEn, TAB_FONT, 500);
        self.chip(hdc, l.en_zh_tab, "英 → 中", Hit::EnZh, TAB_FONT, 500);
        self.chip(hdc, l.to_zh_tab, "译中", Hit::ToZh, TAB_FONT, 500);
        self.chip(hdc, l.to_en_tab, "译英", Hit::ToEn, TAB_FONT, 500);
        gdi::round_rect(hdc, l.input, 8, Some(p.edit_bg), Some((p.border, 1)));
        gdi::round_rect(hdc, l.result, 8, Some(p.card()), Some((p.border, 1)));
        self.paint_result(hdc, l.result, w, h);
        let in_active =
            matches!(self.hover, Some(Hit::InputScroll)) || self.input_scroll_drag.is_some();
        let in_geom = self.input_scroll_geom(in_active);
        draw_scrollbar(
            hdc,
            in_geom,
            &p,
            p.edit_bg,
            in_active,
            self.input_scroll_drag.is_some(),
            self.accent,
        );
        let sy = h - STATUS_H;
        let direct = self.model_direct;
        let status = match &self.result {
            ResultState::Empty => {
                "查词优先内置词典，未收录回退离线模型；译中 / 译英跳过词典直接用模型翻译"
                    .to_string()
            }
            ResultState::Pending { lang } => {
                let name = match lang {
                    Lang::ZhEn => "zh-en",
                    Lang::EnZh => "en-zh",
                };
                if direct {
                    format!("等待输入完成，约 500ms 后直接用本地模型翻译 {name}…")
                } else {
                    format!("等待输入完成，约 500ms 后查询 {name}…")
                }
            }
            ResultState::Dict { .. } => "内置词典命中 · 点喇叭朗读，点复制图标复制单词".to_string(),
            ResultState::Busy { lang } => {
                let name = match lang {
                    Lang::ZhEn => "zh-en",
                    Lang::EnZh => "en-zh",
                };
                if direct {
                    format!("正在本地模型直接翻译 {name}…")
                } else {
                    format!("内置词典未覆盖，正在本地模型推理 {name}…")
                }
            }
            ResultState::Fallback { lang, .. } => {
                let _ = lang;
                if direct {
                    "本地离线模型直接翻译结果（数据不出本机）".to_string()
                } else {
                    "本地离线模型结果（数据不出本机）".to_string()
                }
            }
            ResultState::MissingModel { lang } => match lang {
                Lang::ZhEn => format!(
                    "未下载 zh-en 模型（约 {} MB），请前往「设置 → 查词工具」下载",
                    translate::model_size_mb(Lang::ZhEn)
                ),
                Lang::EnZh => format!(
                    "未下载 en-zh 模型（约 {} MB），请前往「设置 → 查词工具」下载",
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
            STATUS_FONT,
            status_color,
            400,
            0,
            1,
            true,
        );
        draw_resize_grip(hdc, w, h, &p);
    }

    fn chip(&self, hdc: HDC, r: Rect, label: &str, hit: Hit, size: i32, weight: i32) {
        let p = self.palette;
        let hov = self.hover == Some(hit);
        let selected = match hit {
            Hit::Auto => self.auto_dir,
            Hit::ZhEn => !self.auto_dir && !self.model_direct && self.dir == Lang::ZhEn,
            Hit::EnZh => !self.auto_dir && !self.model_direct && self.dir == Lang::EnZh,
            Hit::ToZh => self.model_direct && self.dir == Lang::EnZh,
            Hit::ToEn => self.model_direct && self.dir == Lang::ZhEn,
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

    /// 绘制译文词语网格：每个译文项独立显示词语、复制按钮、音标与朗读按钮；
    /// 复制按钮紧跟单词之后，朗读按钮紧跟音标之后（无音标时直接紧跟复制按钮之后）。
    /// 一行最多 3 项，超出自动换行。每个译文项各自注册复制 / 朗读命中区（均操作该词语本身）。
    /// 返回网格底部 Y 坐标。
    #[allow(clippy::too_many_arguments)]
    fn paint_meaning_grid(
        &mut self,
        hdc: HDC,
        x: i32,
        y: i32,
        max_w: i32,
        items: &[MeaningItem],
        main_size: i32,
        main_weight: i32,
        main_color: u32,
    ) -> i32 {
        if items.is_empty() {
            return y;
        }
        let p = self.palette;
        let accent = self.accent;
        let hover = self.hover;
        let cols = MEANING_COLS as i32;
        let gap_x = MEANING_GAP_X;
        let col_w = ((max_w - gap_x * (cols - 1)) / cols).max(40);
        // 文本换行宽度为右侧图标预留空间，保证换行后图标仍能紧跟最后一行文本。
        let text_w = (col_w - MEANING_ICON - MEANING_ICON_GAP).max(30);
        let mut y = y;
        let chunks: Vec<&[MeaningItem]> = items.chunks(MEANING_COLS).collect();
        for (chunk_ix, chunk) in chunks.iter().enumerate() {
            struct Cell {
                main_lines: Vec<String>,
                main_last_w: i32,
                phon_lines: Vec<String>,
                phon_last_w: i32,
            }
            let mut cells: Vec<Cell> = Vec::with_capacity(chunk.len());
            let mut row_h = RESULT_LINE_H;
            for item in *chunk {
                let main_lines = Self::wrap_lines(hdc, &item.word, main_size, main_weight, text_w);
                let main_last_w = main_lines
                    .last()
                    .map(|l| gdi::measure_text(hdc, l, main_size, main_weight).0)
                    .unwrap_or(0);
                let phon_lines = if item.phon.trim().is_empty() {
                    Vec::new()
                } else {
                    Self::wrap_lines(hdc, &item.phon, RESULT_IPA_FONT, 400, text_w)
                };
                let phon_last_w = phon_lines
                    .last()
                    .map(|l| gdi::measure_text(hdc, l, RESULT_IPA_FONT, 400).0)
                    .unwrap_or(0);
                let mut h = main_lines.len() as i32 * RESULT_LINE_H;
                if !phon_lines.is_empty() {
                    h += phon_lines.len() as i32 * MEANING_SUB_LINE_H;
                } else {
                    // 无音标：朗读按钮直接跟在复制按钮之后；同一行放不下时另起一行。
                    let speaker_x =
                        main_last_w + MEANING_ICON_GAP + MEANING_ICON + MEANING_ICON_GAP;
                    if speaker_x + MEANING_ICON > col_w {
                        h += MEANING_SUB_LINE_H;
                    }
                }
                row_h = row_h.max(h);
                cells.push(Cell {
                    main_lines,
                    main_last_w,
                    phon_lines,
                    phon_last_w,
                });
            }
            for (col, (item, cell)) in chunk.iter().zip(cells.iter()).enumerate() {
                let cx = x + col as i32 * (col_w + gap_x);
                let cell_right = cx + col_w;
                // 词语主文本。
                let mut cy = y;
                for line in &cell.main_lines {
                    gdi::text_at(hdc, cx, cy, line, main_size, main_color, main_weight);
                    cy += RESULT_LINE_H;
                }
                let last_main_top = y + (cell.main_lines.len() as i32 - 1) * RESULT_LINE_H;
                // 复制按钮：紧跟单词最后一行之后。
                let cp = Rect::new(
                    (cx + cell.main_last_w + MEANING_ICON_GAP).min(cell_right - MEANING_ICON),
                    last_main_top + (RESULT_LINE_H - MEANING_ICON) / 2,
                    MEANING_ICON,
                    MEANING_ICON,
                );
                let copy_idx = self.copy_hits.len();
                let hot = hover == Some(Hit::Copy(copy_idx));
                if hot {
                    gdi::round_rect(hdc, cp, 5, Some(p.chip), Some((p.border, 1)));
                }
                Self::draw_copy_icon(
                    hdc,
                    cp,
                    if hot { accent } else { p.text_dim },
                    if hot { p.chip } else { p.card() },
                );
                self.copy_hits.push((cp, item.word.clone()));

                if !cell.phon_lines.is_empty() {
                    // 音标行，朗读按钮紧跟音标最后一行之后。
                    let phon_top = y + cell.main_lines.len() as i32 * RESULT_LINE_H;
                    let mut py = phon_top;
                    for line in &cell.phon_lines {
                        gdi::text_at(hdc, cx, py, line, RESULT_IPA_FONT, p.text_dim, 400);
                        py += MEANING_SUB_LINE_H;
                    }
                    let last_phon_top =
                        phon_top + (cell.phon_lines.len() as i32 - 1) * MEANING_SUB_LINE_H;
                    let sp = Rect::new(
                        (cx + cell.phon_last_w + MEANING_ICON_GAP).min(cell_right - MEANING_ICON),
                        last_phon_top + (MEANING_SUB_LINE_H - MEANING_ICON) / 2,
                        MEANING_ICON,
                        MEANING_ICON,
                    );
                    let speak_idx = self.speak_hits.len();
                    let hot_s = hover == Some(Hit::Speak(speak_idx));
                    if hot_s {
                        gdi::round_rect(hdc, sp, 5, Some(p.chip), Some((p.border, 1)));
                    }
                    Self::draw_speaker(hdc, sp, if hot_s { accent } else { p.text_dim });
                    self.speak_hits.push((sp, item.word.clone()));
                } else {
                    // 无音标：直接显示朗读按钮，紧跟复制按钮之后；放不下则换行。
                    let after_copy_x = cp.right() + MEANING_ICON_GAP;
                    let (sp_x, sp_top, sp_line_h) = if after_copy_x + MEANING_ICON <= cell_right {
                        (after_copy_x, last_main_top, RESULT_LINE_H)
                    } else {
                        (
                            cx,
                            y + cell.main_lines.len() as i32 * RESULT_LINE_H,
                            MEANING_SUB_LINE_H,
                        )
                    };
                    let sp = Rect::new(
                        sp_x,
                        sp_top + (sp_line_h - MEANING_ICON) / 2,
                        MEANING_ICON,
                        MEANING_ICON,
                    );
                    let speak_idx = self.speak_hits.len();
                    let hot_s = hover == Some(Hit::Speak(speak_idx));
                    if hot_s {
                        gdi::round_rect(hdc, sp, 5, Some(p.chip), Some((p.border, 1)));
                    }
                    Self::draw_speaker(hdc, sp, if hot_s { accent } else { p.text_dim });
                    self.speak_hits.push((sp, item.word.clone()));
                }
            }
            y += row_h;
            if chunk_ix + 1 < chunks.len() {
                y += MEANING_ROW_GAP;
            }
        }
        y
    }

    /// 喇叭图标（矢量绘制，不依赖字体/emoji）。
    fn draw_speaker(hdc: HDC, r: Rect, color: u32) {
        let cx = r.x + r.w / 2;
        let cy = r.y + r.h / 2;
        let bx = cx - 9;
        gdi::fill_rect(hdc, Rect::new(bx, cy - 3, 4, 7), color);
        let pts = [
            POINT {
                x: bx + 3,
                y: cy - 3,
            },
            POINT {
                x: bx + 10,
                y: cy - 8,
            },
            POINT {
                x: bx + 10,
                y: cy + 8,
            },
            POINT {
                x: bx + 3,
                y: cy + 3,
            },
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

    /// 复制图标（矢量绘制：两张叠放的纸张；轮廓与内部文本线统一 2px 粗细）。
    fn draw_copy_icon(hdc: HDC, r: Rect, color: u32, bg: u32) {
        let cx = r.x + r.w / 2;
        let cy = r.y + r.h / 2;
        let t = 2;
        let back = Rect::new(cx - 9, cy - 9, 11, 13);
        gdi::stroke_rect(hdc, back, t, color);
        let front = Rect::new(cx - 3, cy - 4, 11, 13);
        gdi::fill_rect(hdc, front, bg);
        gdi::stroke_rect(hdc, front, t, color);
        // 前纸张内的两条文本线，与轮廓保持同样的 2px 线宽。
        gdi::fill_rect(hdc, Rect::new(front.x + 3, front.y + 5, 5, t), color);
        gdi::fill_rect(hdc, Rect::new(front.x + 3, front.y + 9, 4, t), color);
    }

    /// 绘制“近似词”：标题单独一行，其下保留 6px 边距；下方每行 3 张、最多 2 行（最多 6 张）
    /// 独立卡片，卡片底部增加 6px 内边距，左右两端卡片不额外加外边距并紧贴内容区边缘。
    /// 每张卡片右上角显示复制按钮（点击复制该近似词）；第一行为近似词本身，
    /// 第二行中译英显示英文单词、英译中显示中文意思。
    /// 点击卡片（带悬停高亮）会把该近似词载入输入框并重新查询。返回卡片区域底部 Y 坐标。
    fn paint_similar_cards(&mut self, hdc: HDC, x: i32, y: i32, max_w: i32, dir: Lang) -> i32 {
        let p = self.palette;
        let n = self.similar.len().min(SIMILAR_MAX);
        if n == 0 {
            return y;
        }
        gdi::text_at(
            hdc,
            x + 2,
            y + 2,
            "近似词",
            SIMILAR_TITLE_FONT,
            p.text_dim,
            600,
        );
        let grid_y = y + SIMILAR_TITLE_H + SIMILAR_TITLE_GAP;
        let cols = SIMILAR_COLS as i32;
        let gap = SIMILAR_CARD_GAP;
        let card_w = ((max_w - gap * (cols - 1)) / cols).max(40);
        let words: Vec<String> = self.similar.iter().take(n).cloned().collect();
        let d = dict();
        let hover = self.hover;
        let accent = self.accent;
        for (i, word) in words.into_iter().enumerate() {
            let col = (i % SIMILAR_COLS) as i32;
            let row = (i / SIMILAR_COLS) as i32;
            let card = Rect::new(
                x + col * (card_w + gap),
                grid_y + row * (SIMILAR_CARD_H + SIMILAR_ROW_GAP),
                card_w,
                SIMILAR_CARD_H,
            );
            let hot_card = hover == Some(Hit::Similar(i));
            let fill = if hot_card { p.chip_hover } else { p.chip };
            let border = if hot_card { accent } else { p.chip_border };
            gdi::round_rect(hdc, card, 8, Some(fill), Some((border, 1)));
            // 右上角复制按钮：点击复制该卡片对应的近似词。
            let icon = Rect::new(
                card.right() - SIMILAR_PAD - SIMILAR_ICON,
                card.y + 10,
                SIMILAR_ICON,
                SIMILAR_ICON,
            );
            let copy_idx = self.copy_hits.len();
            let hot_copy = hover == Some(Hit::Copy(copy_idx));
            if hot_copy {
                gdi::round_rect(hdc, icon, 5, Some(p.card()), Some((p.border, 1)));
            }
            let icon_bg = if hot_copy { p.card() } else { fill };
            Self::draw_copy_icon(
                hdc,
                icon,
                if hot_copy { accent } else { p.text_dim },
                icon_bg,
            );
            // 第一行：近似词本身（为右上角复制按钮留出右侧空间）
            let word_rect = Rect::new(
                card.x + SIMILAR_PAD,
                card.y + 4,
                (icon.x - 6 - (card.x + SIMILAR_PAD)).max(20),
                20,
            );
            gdi::text_in_rect(
                hdc,
                word_rect,
                &word,
                SIMILAR_WORD_FONT,
                p.text,
                600,
                0,
                0,
                true,
            );
            let sub_rect = Rect::new(
                card.x + SIMILAR_PAD,
                card.y + 26,
                card.w - SIMILAR_PAD * 2,
                18,
            );
            // 复制按钮复制该卡片展示的英文：中译英复制第二行英文译文，英译中复制英文近似词本身。
            let copy_text = match dir {
                Lang::ZhEn => {
                    // 第二行：英文默认第一个单词（同一中文词有多个英文译文时只显示第一个）
                    let en = d
                        .lookup_zh(&word)
                        .and_then(|es| es.into_iter().next())
                        .map(|e| first_translation(&e.en))
                        .unwrap_or_default();
                    gdi::text_in_rect(hdc, sub_rect, &en, SIMILAR_EN_FONT, accent, 500, 0, 0, true);
                    if en.is_empty() { word.clone() } else { en }
                }
                Lang::EnZh => {
                    // 第二行：中文意思
                    let zh = d
                        .lookup_en(&word)
                        .and_then(|es| es.into_iter().next())
                        .map(|e| e.zh)
                        .unwrap_or_default();
                    gdi::text_in_rect(
                        hdc,
                        sub_rect,
                        &zh,
                        SIMILAR_SUB_FONT,
                        p.text_dim,
                        400,
                        0,
                        0,
                        true,
                    );
                    word.clone()
                }
            };
            self.copy_hits.push((icon, copy_text));
            self.similar_hits.push((card, word));
        }
        let rows = ((n + SIMILAR_COLS - 1) / SIMILAR_COLS) as i32;
        grid_y + rows * SIMILAR_CARD_H + (rows - 1).max(0) * SIMILAR_ROW_GAP
    }

    /// 绘制词语标题行：词语（自动换行）+ 副文本（音标 / 拼音，保留 8px 间隔）+ 复制 / 朗读按钮。
    /// 副文本为空或词语行放不下时换行，按钮始终紧跟副文本（无副文本时紧跟词语）。
    /// 复制 / 朗读命中区均操作 `word` 本身。返回标题行底部（下一内容起始）Y 坐标。
    #[allow(clippy::too_many_arguments)]
    fn paint_word_header(
        &mut self,
        hdc: HDC,
        x: i32,
        y: i32,
        max_w: i32,
        content_right: i32,
        word: &str,
        phon: &str,
        word_color: u32,
    ) -> i32 {
        let p = self.palette;
        let accent = self.accent;
        let hover = self.hover;
        let mut y = y;
        let mut lines = Self::wrap_lines(hdc, word, RESULT_FONT, 600, max_w);
        let last_line = lines.pop().unwrap_or_default();
        for line in &lines {
            gdi::text_at(hdc, x, y, line, RESULT_FONT, word_color, 600);
            y += RESULT_LINE_H;
        }
        gdi::text_at(hdc, x, y, &last_line, RESULT_FONT, word_color, 600);
        let (lw, lh) = gdi::measure_text(hdc, &last_line, RESULT_FONT, 600);
        // 副文本（音标 / 拼音）显示在词语之后并保留间隔；复制 / 朗读按钮紧随其后。
        let (pw, ph) = if phon.is_empty() {
            (0, 0)
        } else {
            gdi::measure_text(hdc, phon, RESULT_IPA_FONT, 400)
        };
        let phon_voff = ((lh - ph) / 2).max(0);
        let phon_x = x + lw + 8;
        let phon_drawn = !phon.is_empty() && phon_x + pw <= content_right;
        if phon_drawn {
            gdi::text_at(
                hdc,
                phon_x,
                y + phon_voff,
                phon,
                RESULT_IPA_FONT,
                p.text_dim,
                400,
            );
        }
        let after = if phon_drawn { phon_x + pw } else { x + lw };
        let need = 6 + ICON_BOX + 4 + ICON_BOX + 4;
        let (cp, sp) = if (phon.is_empty() || phon_drawn) && after + need <= content_right {
            let cp = Rect::new(after + 6, y - 4, ICON_BOX, ICON_BOX);
            let sp = Rect::new(cp.right() + 4, cp.y, ICON_BOX, ICON_BOX);
            (cp, sp)
        } else {
            // 词语行放不下：副文本（若尚未绘制）与按钮换到下一行，按钮仍紧跟副文本之后。
            let mut ny = y + RESULT_LINE_H;
            let mut nx = x;
            if !phon.is_empty() && !phon_drawn {
                gdi::text_at(
                    hdc,
                    x,
                    ny + phon_voff,
                    phon,
                    RESULT_IPA_FONT,
                    p.text_dim,
                    400,
                );
                nx = x + pw + 6;
                if nx + ICON_BOX * 2 + 4 > content_right {
                    ny += RESULT_LINE_H;
                    nx = x;
                }
            }
            let cp = Rect::new(nx, ny - 4, ICON_BOX, ICON_BOX);
            let sp = Rect::new(cp.right() + 4, cp.y, ICON_BOX, ICON_BOX);
            (cp, sp)
        };
        let copy_idx = self.copy_hits.len();
        let hot = hover == Some(Hit::Copy(copy_idx));
        if hot {
            gdi::round_rect(hdc, cp, 5, Some(p.chip), Some((p.border, 1)));
        }
        Self::draw_copy_icon(hdc, cp, if hot { accent } else { p.text }, p.card());
        self.copy_hits.push((cp, word.to_string()));

        let speak_idx = self.speak_hits.len();
        let hot_s = hover == Some(Hit::Speak(speak_idx));
        if hot_s {
            gdi::round_rect(hdc, sp, 5, Some(p.chip), Some((p.border, 1)));
        }
        Self::draw_speaker(hdc, sp, if hot_s { accent } else { p.text });
        self.speak_hits.push((sp, word.to_string()));
        // 图标行底部再空一行（与原有排版一致）。
        cp.y + 4 + RESULT_LINE_H
    }

    fn paint_result(&mut self, hdc: HDC, area: Rect, w: i32, h: i32) {
        // 临时取出结果，避免在绘制过程中持有 self.result 的借用而无法写入命中区。
        let result = std::mem::replace(&mut self.result, ResultState::Empty);
        let x = area.x + 12;
        self.scroll = self.scroll.clamp(0, self.result_max_scroll);
        let mut y = area.y + 10 - self.scroll;
        // 右侧预留自绘滚动条槽位，避免文字与滑块重叠。
        let max_w = (area.w - 24 - SB_GUTTER).max(40);
        let content_right = area.right() - SB_GUTTER - 4;
        let p = self.palette;
        let hover = self.hover;
        let accent = self.accent;
        self.speak_hits.clear();
        self.copy_hits.clear();
        self.similar_hits.clear();
        // 结果区可上下滚动：绘制裁剪到卡片内部，滚动时内容不会溢出到状态栏 / 其他区域。
        let saved_dc = unsafe { SaveDC(hdc) };
        unsafe {
            IntersectClipRect(
                hdc,
                area.x + 1,
                area.y + 1,
                area.right() - 1,
                area.bottom() - 1,
            );
        }
        match &result {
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
                    "英 → 中：单词 + 音标、中文释义 + 拼音；未收录时显示模型翻译全文",
                    14,
                    p.text_dim,
                    400,
                );
                gdi::text_at(
                    hdc,
                    x,
                    y + 90,
                    "译中 / 译英：跳过词典，直接用本地模型翻译整段内容",
                    14,
                    p.text_dim,
                    400,
                );
            }
            ResultState::Pending { .. } => {
                gdi::text_at(hdc, x, y + 8, "正在查询…", 15, p.text_dim, 400);
            }
            ResultState::Dict {
                lang: Lang::ZhEn,
                entries,
            } => {
                // 汉译英：标题行显示中文词语、中文拼音与复制 / 朗读按钮；下方每个英文译文词语
                // 独立成格（词语 + 复制按钮 + 音标 + 朗读按钮），一行最多三个、超出自动换行。
                for e in entries.iter().take(80) {
                    // 标题行：中文词语 + 中文拼音（保留间隔）+ 复制 / 朗读按钮。
                    let pinyin = if e.zh.chars().any(dict::is_cjk) {
                        dict::to_pinyin_display(&e.zh)
                    } else {
                        String::new()
                    };
                    y = self.paint_word_header(
                        hdc,
                        x,
                        y,
                        max_w,
                        content_right,
                        &e.zh,
                        &pinyin,
                        p.text,
                    );
                    let items = zh_meaning_items(e);
                    y = self.paint_meaning_grid(hdc, x, y, max_w, &items, RESULT_FONT, 600, accent);
                    y += RESULT_ENTRY_GAP;
                }
                if !self.similar.is_empty() {
                    y = self.paint_similar_cards(hdc, x, y, max_w, Lang::ZhEn) + 12;
                }
            }
            ResultState::Dict {
                lang: Lang::EnZh,
                entries,
            } => {
                // 英译汉：同一英文词的多个中文释义合并为一组；标题行显示英文单词及其复制 /
                // 朗读按钮，下方每个中文译文独立成格（中文词语 + 复制按钮 + 音标 + 朗读按钮），
                // 一行最多三个、超出自动换行。
                let capped: Vec<&Entry> = entries.iter().take(80).collect();
                let mut i = 0usize;
                while i < capped.len() {
                    let en = capped[i].en.clone();
                    let start = i;
                    while i < capped.len() && capped[i].en.eq_ignore_ascii_case(&en) {
                        i += 1;
                    }
                    let group = &capped[start..i];

                    let phon = en_word_phonetic(group[0]);
                    y = self.paint_word_header(hdc, x, y, max_w, content_right, &en, &phon, accent);

                    let items = en_meaning_items(group);
                    y = self.paint_meaning_grid(hdc, x, y, max_w, &items, RESULT_FONT, 600, p.text);
                    y += RESULT_ENTRY_GAP;
                }
                if !self.similar.is_empty() {
                    y = self.paint_similar_cards(hdc, x, y, max_w, Lang::EnZh) + 12;
                }
            }
            ResultState::Fallback { text, .. } => {
                // 词典未命中：直接展示模型翻译全文，并在结果末尾放置复制与朗读图标（中英文均适用）。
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
                // 英文或中文译文均可复制与朗读（长英文翻译得到的中文结果同样带复制 / 朗读按钮）。
                let speakable = text
                    .chars()
                    .any(|c| c.is_ascii_alphabetic() || dict::is_cjk(c));
                if speakable {
                    let last = lines.last().map(|s| s.as_str()).unwrap_or("");
                    let (lw, _) = gdi::measure_text(hdc, last, FALLBACK_FONT, 500);
                    let (bx, by, wrapped) = if x + lw + 6 + ICON_BOX * 2 + 8 <= content_right {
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
                gdi::text_at(
                    hdc,
                    x,
                    y + 8,
                    "正在本地模型中翻译，请稍候…",
                    15,
                    p.text_dim,
                    400,
                );
            }
            ResultState::MissingModel { lang } => {
                let s = if self.model_direct {
                    missing_model_direct_text(*lang)
                } else {
                    missing_model_text(*lang)
                };
                gdi::text_block(hdc, Rect::new(x, y + 8, max_w, 80), &s, 15, p.text_dim, 400);
                let st = translate::model_status_for(*lang);
                if let translate::ModelStatus::Downloading { done, total } = &st {
                    let line = format!(
                        "下载中 {}%（{:.1} / {:.1} MB）",
                        st.percent(),
                        *done as f64 / 1_048_576.0,
                        *total as f64 / 1_048_576.0
                    );
                    gdi::text_at(hdc, x, y + 62, &line, 14, accent, 500);
                }
            }
            ResultState::Error(e) => {
                gdi::text_block(
                    hdc,
                    Rect::new(x, y + 8, max_w, 120),
                    e,
                    15,
                    rgb(0xF8_71_71),
                    400,
                );
            }
        }
        let content_end = y + self.scroll;
        let max_scroll = (content_end - area.bottom() + 12).max(0);
        self.scroll = self.scroll.min(max_scroll);
        self.result_max_scroll = max_scroll;
        self.result_viewport = area.h;
        unsafe { RestoreDC(hdc, saved_dc) };
        // 结果区纵向滚动条：内容超出时显示，支持滑块拖动 / 点击轨道 / 滚轮。
        let sb_active =
            matches!(self.hover, Some(Hit::ResultScroll)) || self.result_scroll_drag.is_some();
        let track = self.result_scroll_track(area);
        let geom = scrollbar_geom(track, area.h, max_scroll, self.scroll, sb_active);
        draw_scrollbar(
            hdc,
            geom,
            &p,
            p.card(),
            sb_active,
            self.result_scroll_drag.is_some(),
            accent,
        );
        self.result = result;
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
                self.model_direct = false;
                self.on_input_change(hwnd);
            }
            Hit::ZhEn => {
                self.auto_dir = false;
                self.model_direct = false;
                self.dir = Lang::ZhEn;
                self.on_input_change(hwnd);
            }
            Hit::EnZh => {
                self.auto_dir = false;
                self.model_direct = false;
                self.dir = Lang::EnZh;
                self.on_input_change(hwnd);
            }
            Hit::ToZh => {
                // 译中：英译中，跳过内置词典直接调用离线模型；点击后立即翻译当前输入。
                self.auto_dir = false;
                self.model_direct = true;
                self.dir = Lang::EnZh;
                self.on_input_change(hwnd);
                self.run_query(hwnd);
            }
            Hit::ToEn => {
                // 译英：中译英，跳过内置词典直接调用离线模型；点击后立即翻译当前输入。
                self.auto_dir = false;
                self.model_direct = true;
                self.dir = Lang::ZhEn;
                self.on_input_change(hwnd);
                self.run_query(hwnd);
            }
            Hit::Speak(idx) => {
                if let Some((_, text)) = self.speak_hits.get(idx) {
                    let _ = tts::speak_text(text);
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
            Hit::Similar(idx) => {
                if let Some((_, word)) = self.similar_hits.get(idx) {
                    let word = word.clone();
                    self.set_edit_text(&word);
                    self.on_input_change(hwnd);
                    // 点击近似词属于明确的查询操作：立即查询，无需再等待输入节流。
                    self.run_query(hwnd);
                    unsafe { SetFocus(self.edit_hwnd) };
                }
            }
            Hit::ResultScroll => {
                if let Some(g) = self.result_scroll_geom(true) {
                    let grab = if g.thumb.contains(x, y) {
                        y - g.thumb.y
                    } else {
                        g.thumb.h / 2
                    };
                    self.result_scroll_drag = Some(grab);
                    let travel = (g.track.h - g.thumb.h).max(1);
                    let ty = (y - grab).clamp(g.track.y, g.track.y + travel);
                    let ratio = (ty - g.track.y) as f32 / travel as f32;
                    self.scroll =
                        ((ratio * g.max_scroll as f32).round() as i32).clamp(0, g.max_scroll);
                    unsafe { SetCapture(hwnd) };
                }
            }
            Hit::InputScroll => {
                if let Some(g) = self.input_scroll_geom(true) {
                    let grab = if g.thumb.contains(x, y) {
                        y - g.thumb.y
                    } else {
                        g.thumb.h / 2
                    };
                    self.input_scroll_drag = Some(grab);
                    self.scroll_input_to_thumb(hwnd, y - grab, &g);
                    unsafe { SetCapture(hwnd) };
                }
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
                    | Hit::ToZh
                    | Hit::ToEn
                    | Hit::Speak(_)
                    | Hit::Copy(_)
                    | Hit::Similar(_)
                    | Hit::ResultScroll
                    | Hit::InputScroll,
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
        if self.result_scroll_drag.is_some() {
            if let Some(g) = self.result_scroll_geom(true) {
                let grab = self.result_scroll_drag.unwrap_or(0);
                let travel = (g.track.h - g.thumb.h).max(1);
                let ty = (y - grab).clamp(g.track.y, g.track.y + travel);
                let ratio = (ty - g.track.y) as f32 / travel as f32;
                let next = ((ratio * g.max_scroll as f32).round() as i32).clamp(0, g.max_scroll);
                if next != self.scroll {
                    self.scroll = next;
                    unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
                }
            }
            return;
        }
        if self.input_scroll_drag.is_some() {
            if let Some(g) = self.input_scroll_geom(true) {
                let grab = self.input_scroll_drag.unwrap_or(0);
                self.scroll_input_to_thumb(hwnd, y - grab, &g);
            }
            return;
        }
        if let Some((ow, oh, sx, sy)) = self.resize_from {
            let nw = (ow + x - sx).max(MIN_W);
            let nh = (oh + y - sy).max(MIN_H);
            if nw == self.geom.w && nh == self.geom.h {
                return;
            }
            self.geom.w = nw;
            self.geom.h = nh;
            self.sync_input_height();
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
        self.result_scroll_drag = None;
        self.input_scroll_drag = None;
        if was_drag || was_resize {
            let mut settings = shared.settings();
            settings.translate_panel_geom =
                Some((self.geom.x, self.geom.y, self.geom.w, self.geom.h));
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
            T_COPY => {
                unsafe { KillTimer(hwnd, T_COPY) };
                self.copied = None;
                unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
            }
            _ => {}
        }
    }

    /// 在面板客户区坐标 `(x, y)` 处滚动滚轮：光标位于输入框时滚动输入框，位于结果区时滚动结果。
    pub(crate) fn on_wheel_at(&mut self, hwnd: HWND, x: i32, y: i32, delta: i32) {
        if delta == 0 {
            return;
        }
        let notches = if delta > 0 {
            (delta + 119) / 120
        } else {
            -((-delta + 119) / 120)
        };
        if notches == 0 {
            return;
        }
        let l = self.layout(self.geom.w, self.geom.h);
        if l.input.contains(x, y) {
            if self.edit_hwnd.is_null() {
                return;
            }
            if let Some((total, visible, first)) = self.edit_scroll_metrics() {
                let max_scroll = (total - visible).max(0);
                if max_scroll <= 0 {
                    return;
                }
                let target = (first - notches * 3).clamp(0, max_scroll);
                let d = target - first;
                if d != 0 {
                    unsafe {
                        SendMessageW(self.edit_hwnd, EM_LINESCROLL, 0, d as isize);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
            }
            return;
        }
        if l.result.contains(x, y) && self.result_max_scroll > 0 {
            let step = RESULT_LINE_H * 3;
            let next = (self.scroll - notches * step).clamp(0, self.result_max_scroll);
            if next != self.scroll {
                self.scroll = next;
                unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
            }
        }
    }

    /// 处理面板窗口消息；返回 Some(LRESULT) 表示已处理。
    /// 显示器布局变化后把面板约束回所在显示器的工作区，避免留在已断开的屏幕外。
    fn fit_to_current_monitor(&mut self, hwnd: HWND) {
        let work = gdi::work_area_for_rect(self.geom);
        let w = self.geom.w.min(work.w.max(MIN_W));
        let h = self.geom.h.min(work.h.max(MIN_H));
        let x = self.geom.x.clamp(work.x, (work.right() - w).max(work.x));
        let y = self.geom.y.clamp(work.y, (work.bottom() - h).max(work.y));
        if (x, y, w, h) == (self.geom.x, self.geom.y, self.geom.w, self.geom.h) {
            return;
        }
        self.geom = Rect::new(x, y, w, h);
        unsafe {
            SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
        }
        self.sync_input_height();
        self.layout_children();
        unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
    }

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
            WM_DISPLAYCHANGE => {
                self.fit_to_current_monitor(hwnd);
                Some(0)
            }
            WM_SIZE => {
                self.sync_input_height();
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
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe { TrackMouseEvent(&mut tme) };
                Some(0)
            }
            WM_MOUSELEAVE => {
                if self.hover.take().is_some() {
                    unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
                }
                Some(0)
            }
            WM_LBUTTONUP => {
                self.on_mouse_up(hwnd, shared);
                unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
                Some(0)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wp >> 16) & 0xffff) as i16 as i32;
                let sx = (lp & 0xffff) as i16 as i32;
                let sy = ((lp >> 16) & 0xffff) as i16 as i32;
                let mut pt = POINT { x: sx, y: sy };
                unsafe { ScreenToClient(hwnd, &mut pt) };
                self.on_wheel_at(hwnd, pt.x, pt.y, delta);
                Some(0)
            }
            WM_SETFOCUS => {
                // 面板重新获得焦点（例如剪贴板回填恢复前台）时把焦点交给输入框，
                // 保证紧随其后的 Ctrl+V / 键盘输入落到输入框。
                if !self.edit_hwnd.is_null() {
                    unsafe { SetFocus(self.edit_hwnd) };
                }
                Some(0)
            }
            WM_PASTE => {
                if !self.edit_hwnd.is_null() {
                    unsafe {
                        SetFocus(self.edit_hwnd);
                        SendMessageW(self.edit_hwnd, WM_PASTE, wp, lp);
                    }
                }
                Some(0)
            }
            WM_KEYDOWN => {
                if wp as u32 == 0x1B {
                    self.request_close(hwnd);
                } else if wp as u32 == VK_V_KEY {
                    let ctrl = unsafe { (GetKeyState(VK_CONTROL_KEY) as u16 & 0x8000) != 0 };
                    if ctrl && !self.edit_hwnd.is_null() {
                        unsafe {
                            SetFocus(self.edit_hwnd);
                            SendMessageW(self.edit_hwnd, WM_PASTE, 0, 0);
                        }
                    }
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
                    KillTimer(hwnd, T_COPY);
                    if !self.edit_brush.is_null() {
                        DeleteObject(self.edit_brush as *mut c_void);
                    }
                    if self.input_font != 0 {
                        DeleteObject(self.input_font as *mut c_void);
                        self.input_font = 0;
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
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64};
    use std::sync::{Arc, Mutex};
    use windows_sys::Win32::UI::WindowsAndMessaging::SetWindowTextW;

    unsafe extern "system" fn test_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        DefWindowProcW(hwnd, msg, wp, lp)
    }

    /// 串行化访问系统剪贴板的测试，避免并行用例互相覆盖剪贴板内容导致偶发失败。
    static CLIPBOARD_TEST_LOCK: Mutex<()> = Mutex::new(());

    /// 多屏：面板在活动显示器上打开；上次位置在其它屏幕时改到活动屏幕居中，并约束在工作区内。
    #[test]
    fn panel_initial_geom_follows_active_monitor() {
        let mon2 = Rect::new(1920, 0, 2560, 1440);
        let work2 = Rect::new(1920, 0, 2560, 1400);
        let center2 = (1920 + (2560 - 460) / 2, (1400 - 420) / 2);

        // 无历史位置：在活动屏工作区居中。
        let g = initial_panel_geom(None, mon2, work2);
        assert_eq!((g.w, g.h), (460, 420));
        assert_eq!((g.x, g.y), center2);

        // 上次在主屏，活动屏是副屏：改到副屏居中。
        let g = initial_panel_geom(Some((100, 100, 460, 420)), mon2, work2);
        assert_eq!((g.x, g.y), center2);

        // 上次已在活动屏内：保留位置。
        let g = initial_panel_geom(Some((2500, 100, 460, 420)), mon2, work2);
        assert_eq!((g.x, g.y), (2500, 100));

        // 上次在活动屏但越界：夹紧到工作区边缘。
        let g = initial_panel_geom(Some((4020, 1000, 460, 420)), mon2, work2);
        assert_eq!((g.right(), g.bottom()), (1920 + 2560, 1400));

        // 历史尺寸超过工作区：收缩到工作区大小并贴齐左上角。
        let g = initial_panel_geom(Some((1920, 0, 9999, 9999)), mon2, work2);
        assert_eq!((g.w, g.h), (2560, 1400));
        assert_eq!((g.x, g.y), (1920, 0));

        // 上次位置在已断开的屏幕（负坐标）：改到活动屏居中。
        let g = initial_panel_geom(Some((-3000, 200, 460, 420)), mon2, work2);
        assert_eq!((g.x, g.y), center2);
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

    /// 常见英文词 / 短语应直接命中词典，不进入模型推理。
    #[test]
    fn common_english_words_route_to_dict_without_model() {
        let _clip_guard = CLIPBOARD_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        super::super::register_class(TRANSLATE_PANEL_CLASS, test_proc, 0);
        let shared = test_shared();
        let dummy = 1usize as *mut c_void;
        let mut panel = TranslatePanel::create(dummy, &shared).expect("panel create");
        for word in [
            "to",
            "the",
            "thank you",
            "tool",
            "water",
            "run",
            "apple",
            "good morning",
        ] {
            set_input(&panel, word);
            query(&mut panel);
            match &panel.result {
                ResultState::Dict { lang, entries } => {
                    assert_eq!(*lang, Lang::EnZh, "{word} 应走英→中词典");
                    assert!(!entries.is_empty(), "{word} 应直出中文释义");
                }
                other => panic!("{word} 应直出词典而不进入模型，实际 {other:?}"),
            }
        }
        set_input(&panel, "to");
        query(&mut panel);
        let zhs: Vec<&str> = match &panel.result {
            ResultState::Dict { entries, .. } => entries.iter().map(|e| e.zh.as_str()).collect(),
            _ => unreachable!(),
        };
        assert!(
            zhs.contains(&"到") && zhs.contains(&"向"),
            "to 应直出「到 / 向」：{zhs:?}"
        );
        assert!(
            !zhs.contains(&"死") && !zhs.contains(&"浮"),
            "to 不应显示「死 / 浮」：{zhs:?}"
        );
    }

    /// 翻译面板：双向词典命中、音标、未命中回退状态与几何记忆。
    #[test]
    fn panel_dictionary_and_fallback_status() {
        let _clip_guard = CLIPBOARD_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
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
        assert!(
            !panel.speak_hits.is_empty(),
            "汉译英结果应在音标后显示喇叭图标"
        );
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
        // 点击复制图标：写入剪贴板并显示短暂反馈（锁屏 / 非活动桌面下剪贴板不可访问时跳过）
        panel.on_click(panel.hwnd, csr.x + csr.w / 2, csr.y + csr.h / 2);
        let clip_ok = unsafe {
            let ok = windows_sys::Win32::System::DataExchange::OpenClipboard(ptr::null_mut()) != 0;
            if ok {
                windows_sys::Win32::System::DataExchange::CloseClipboard();
            }
            ok
        };
        if clip_ok {
            assert_eq!(
                panel.copied.as_deref(),
                Some(ctext.as_str()),
                "复制后记录提示文本"
            );
        } else {
            eprintln!("跳过剪贴板断言：当前桌面会话不允许访问剪贴板");
        }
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
        assert!(
            dict().lookup_en("hello").is_some(),
            "dictionary should contain hello"
        );
        query(&mut panel);
        match &panel.result {
            ResultState::Dict { lang, entries } => {
                assert_eq!(*lang, Lang::EnZh);
                assert!(!entries.is_empty());
                assert!(
                    entries
                        .iter()
                        .any(|e| !e.zh.trim().is_empty() && e.en.eq_ignore_ascii_case("hello")),
                    "英译汉结果应含英文词条对应的中文释义"
                );
                assert!(
                    entries.iter().any(|e| dict().ipa_for(&e.en).is_some()),
                    "英译汉英文词应能查到音标"
                );
            }
            other => panic!("期望英文词典命中，实际 {other:?}"),
        }
        panel.paint(db.hdc, pw, ph);
        assert!(
            !panel.speak_hits.is_empty(),
            "英译汉查询单词应在单词后显示朗读按钮"
        );
        assert!(
            !panel.copy_hits.is_empty(),
            "英译汉单词名称后应显示复制图标"
        );
        let zh_entries: Vec<(String, String)> = match &panel.result {
            ResultState::Dict { entries, .. } => {
                let mut unique_en: Vec<String> = Vec::new();
                for e in entries.iter().take(80) {
                    if !unique_en.iter().any(|w| w.eq_ignore_ascii_case(&e.en)) {
                        unique_en.push(e.en.clone());
                    }
                }
                assert_eq!(
                    panel.copy_hits[0].1, entries[0].en,
                    "英译汉复制图标位于英文单词后并复制该单词"
                );
                assert_eq!(
                    panel.speak_hits.len(),
                    unique_en.len() + entries.len(),
                    "英译汉：标题英文单词一个朗读按钮，外加每个中文译文各一个朗读按钮"
                );
                for (i, en) in unique_en.iter().enumerate() {
                    assert_eq!(&panel.speak_hits[i].1, en, "朗读按钮对应英文单词");
                }
                for (i, e) in entries.iter().enumerate() {
                    assert_eq!(
                        panel.copy_hits[1 + i].1,
                        e.zh,
                        "每个中文译文独立显示并带复制按钮"
                    );
                    assert_eq!(
                        panel.speak_hits[unique_en.len() + i].1,
                        e.zh,
                        "每个中文译文独立显示并带朗读按钮"
                    );
                }
                let (cr, _) = panel.copy_hits[0].clone();
                let (sr, _) = panel.speak_hits[0].clone();
                assert_eq!(sr.x, cr.right() + 4, "朗读按钮紧随复制按钮位于单词后");
                assert_eq!(
                    panel.hit(sr.x + sr.w / 2, sr.y + sr.h / 2),
                    Some(Hit::Speak(0)),
                    "英译汉单词后的朗读按钮可点击命中"
                );
                entries
                    .iter()
                    .map(|e| (e.zh.clone(), e.en.clone()))
                    .collect()
            }
            _ => unreachable!(),
        };
        assert!(!zh_entries.is_empty());
        assert!(
            !panel.similar.is_empty() && panel.similar.len() <= 6,
            "单个单词查询应显示最多 6 个近似词：{:?}",
            panel.similar
        );
        assert!(
            panel.similar.iter().all(|w| w != "hello"),
            "近似词不包含全匹配单词本身"
        );

        // 多词短语不显示近似词卡片
        set_input(&panel, "hello world");
        query(&mut panel);
        assert!(panel.similar.is_empty(), "短语查询不显示近似词");

        // 词典未收录且模型未下载时显示缺失状态（不触发网络请求），并引导到设置中下载
        set_input(&panel, "supercalifragilisticexpialidocious");
        query(&mut panel);
        assert!(matches!(
            panel.result,
            ResultState::MissingModel { lang: Lang::EnZh }
        ));
        let hint = missing_model_text(Lang::EnZh);
        assert!(
            hint.contains("设置") && hint.contains("查词工具") && hint.contains("en-zh"),
            "未下载模型提示应引导到查词工具设置：{hint}"
        );

        // 缩放后写回设置
        panel.geom.w = 520;
        panel.geom.h = 420;
        let mut settings = shared.settings();
        settings.translate_panel_geom =
            Some((panel.geom.x, panel.geom.y, panel.geom.w, panel.geom.h));
        shared.update_settings(settings);
        assert_eq!(shared.settings().translate_panel_geom.unwrap().2, 520);

        unsafe { DestroyWindow(panel.hwnd) };
    }

    /// 面板拖动/缩放光标、拖动坐标换算（连续移动不回跳）、右下角 ⌟ 形角标绘制。
    #[test]
    fn panel_drag_resize_cursor_and_grip() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursor, GetWindowRect, SetCursorPos};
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
        // 面板创建位置取决于前台窗口所在显示器（可能是不同 DPI 的副屏），
        // 本用例只验证拖动/缩放坐标换算，统一挪到主屏已知位置以消除环境差异。
        let home = Rect::new(100, 120, 460, 420);
        panel.geom = home;
        unsafe {
            SetWindowPos(
                hwnd,
                ptr::null_mut(),
                home.x,
                home.y,
                home.w,
                home.h,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
        let cur_sizeall = unsafe { LoadCursorW(ptr::null_mut(), IDC_SIZEALL) };
        let cur_sizenwse = unsafe { LoadCursorW(ptr::null_mut(), IDC_SIZENWSE) };
        let cur_hand = unsafe { LoadCursorW(ptr::null_mut(), IDC_HAND) };

        // DPI 虚拟化下 SetCursorPos 使用逻辑坐标，按实测缩放比例换算到屏幕坐标。
        unsafe { SetCursorPos(100, 100) };
        let mut probe: POINT = unsafe { std::mem::zeroed() };
        unsafe { GetCursorPos(&mut probe) };
        let scale = if probe.x > 0 {
            probe.x as f64 / 100.0
        } else {
            1.0
        };
        let place = |x: i32, y: i32| unsafe {
            SetCursorPos(
                ((x as f64) / scale).round() as i32,
                ((y as f64) / scale).round() as i32,
            )
        };

        // 拖动标题栏：进入拖动状态，光标切换为四向移动，窗口按光标位移跟随且连续移动不回跳
        let g0 = panel.geom;
        place(g0.x + 100, g0.y + 15);
        // 锁屏或非活动输入桌面下 SetCursorPos 会失败，此时跳过依赖真实光标位置的断言。
        let mut check: POINT = unsafe { std::mem::zeroed() };
        unsafe { GetCursorPos(&mut check) };
        if (check.x - (g0.x + 100)).abs() > 2 || (check.y - (g0.y + 15)).abs() > 2 {
            eprintln!("跳过拖动/缩放光标测试：当前桌面会话不允许移动光标");
            unsafe { DestroyWindow(panel.hwnd) };
            return;
        }
        let lp = ((15isize) << 16) | 100;
        assert!(panel.on_msg(hwnd, WM_LBUTTONDOWN, 0, lp, &shared).is_some());
        assert!(panel.drag_off.is_some(), "标题栏按下应进入拖动状态");
        assert_eq!(
            unsafe { GetCursor() },
            cur_sizeall,
            "拖动时鼠标图标应为四向移动"
        );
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
        assert_eq!(
            unsafe { GetCursor() },
            cur_sizenwse,
            "缩放时鼠标图标应为斜向缩放"
        );
        let (w0, h0) = (panel.geom.w, panel.geom.h);
        panel.on_mouse_move(hwnd, gx + 30, gy + 20);
        assert_eq!(
            (panel.geom.w, panel.geom.h),
            (w0 + 30, h0 + 20),
            "缩放尺寸跟随光标"
        );
        unsafe { GetWindowRect(hwnd, &mut rc) };
        assert_eq!(
            (rc.left, rc.top),
            (panel.geom.x, panel.geom.y),
            "缩放不改变窗口位置"
        );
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
        assert_eq!(
            rgb_at(w - 3, h - 3),
            p.window_bg & 0x00FF_FFFF,
            "外侧圆角切角"
        );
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
        assert_eq!(
            at(2, 2),
            panel.palette.window_bg & 0x00FF_FFFF,
            "窗口底色为浅色"
        );
        let lum = |c: u32| {
            let (r, g, b) = gdi::channels(c);
            0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32
        };
        assert!(lum(at(2, 2)) > 200.0, "浅色主题窗口底色应明亮");
        let l = panel.layout(w, h);
        let input_px = at(l.input.x + l.input.w - 6, l.input.y + 4);
        assert_eq!(
            input_px,
            panel.palette.edit_bg & 0x00FF_FFFF,
            "输入框为浅色底"
        );
        unsafe { DestroyWindow(panel.hwnd) };
    }

    /// 输入框：使用系统默认字体（不额外设置字体）、长文本自动换行、超出后显示自绘纵向滚动条，
    /// 不再使用原生滚动条；支持滚轮滚动与点击轨道跳转。
    #[test]
    fn panel_input_wraps_and_scrollbar_is_dynamic() {
        use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;
        super::super::register_class(TRANSLATE_PANEL_CLASS, test_proc, 0);
        let shared = test_shared();
        let mut panel =
            TranslatePanel::create(1usize as *mut c_void, &shared).expect("panel create");
        let font = unsafe { SendMessageW(panel.edit_hwnd, WM_GETFONT, 0, 0) };
        assert_ne!(font, 0, "输入框应设置系统默认字体放大一号");
        let (mut lf, mut dlf): (LOGFONTW, LOGFONTW) =
            unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
        unsafe {
            assert_ne!(
                GetObjectW(
                    font as *mut c_void,
                    std::mem::size_of::<LOGFONTW>() as i32,
                    &mut lf as *mut LOGFONTW as *mut c_void,
                ),
                0
            );
            assert_ne!(
                GetObjectW(
                    GetStockObject(DEFAULT_GUI_FONT),
                    std::mem::size_of::<LOGFONTW>() as i32,
                    &mut dlf as *mut LOGFONTW as *mut c_void,
                ),
                0
            );
        }
        assert_eq!(lf.lfFaceName, dlf.lfFaceName, "字体家族保持系统默认");
        assert_eq!(lf.lfWeight, dlf.lfWeight, "字重等其他属性保持系统默认");
        let expected_h = if dlf.lfHeight < 0 {
            dlf.lfHeight - 1
        } else {
            dlf.lfHeight + 1
        };
        assert_eq!(lf.lfHeight, expected_h, "输入框字号较系统默认放大一号");
        let line_h = panel
            .edit_line_metrics()
            .map(|(_, h)| h)
            .expect("默认字体行高");
        let one_line_h = INPUT_PAD_Y * 2 + line_h;
        let max_h = INPUT_PAD_Y * 2 + INPUT_MAX_LINES * line_h;
        // 默认空输入：高度为一行，不显示滚动条
        assert_eq!(panel.input_h, one_line_h, "输入框默认高度应为一行");
        let l_default = panel.layout(panel.geom.w, panel.geom.h);
        assert_eq!(l_default.input.h, one_line_h);
        assert!(panel.input_scroll_geom(false).is_none());
        let result_top_default = l_default.result.y;
        let has_native_vscroll = |hwnd: HWND| -> bool {
            let mut wr: RECT = unsafe { std::mem::zeroed() };
            let mut cr: RECT = unsafe { std::mem::zeroed() };
            unsafe {
                GetWindowRect(hwnd, &mut wr);
                GetClientRect(hwnd, &mut cr);
            }
            (wr.right - wr.left) > (cr.right - cr.left)
        };
        // 短文本：单行，高度仍为一行，不显示自绘滚动条，也无原生滚动条
        set_input(&panel, "hello");
        panel.on_input_change(panel.hwnd);
        let lines_short =
            unsafe { SendMessageW(panel.edit_hwnd, EM_GETLINECOUNT as u32, 0, 0) } as i32;
        assert_eq!(lines_short, 1, "短文本应为单行");
        assert_eq!(panel.input_h, one_line_h, "单行输入保持一行高度");
        assert!(
            !has_native_vscroll(panel.edit_hwnd),
            "输入框不应使用原生纵向滚动条"
        );
        assert!(
            panel.input_scroll_geom(false).is_none(),
            "短文本不应显示自绘纵向滚动条"
        );
        // 两行、三行：输入框随内容自动增高，结果区下移（Edit 控件换行使用 CRLF）
        set_input(&panel, "a\r\nb");
        panel.on_input_change(panel.hwnd);
        let lines_two =
            unsafe { SendMessageW(panel.edit_hwnd, EM_GETLINECOUNT as u32, 0, 0) } as i32;
        assert_eq!(lines_two, 2, "输入两行文本");
        assert_eq!(
            panel.input_h,
            INPUT_PAD_Y * 2 + 2 * line_h,
            "两行内容输入框自动增高为两行"
        );
        let l_two = panel.layout(panel.geom.w, panel.geom.h);
        assert_eq!(l_two.input.h, INPUT_PAD_Y * 2 + 2 * line_h);
        assert!(
            l_two.result.y > result_top_default,
            "输入框增高后结果区随之下移"
        );
        assert!(
            panel.input_scroll_geom(false).is_none(),
            "两行未超过三行上限时不显示滚动条"
        );
        set_input(&panel, "a\r\nb\r\nc");
        panel.on_input_change(panel.hwnd);
        let lines_three =
            unsafe { SendMessageW(panel.edit_hwnd, EM_GETLINECOUNT as u32, 0, 0) } as i32;
        assert_eq!(lines_three, 3, "输入三行文本");
        assert_eq!(panel.input_h, max_h, "三行内容输入框达到最高三行");
        assert!(
            panel.input_scroll_geom(false).is_none(),
            "恰好三行时无需滚动，不显示滚动条"
        );
        // 超出三行：高度封顶为三行，并显示自绘纵向滚动条
        set_input(&panel, "a\r\nb\r\nc\r\nd");
        panel.on_input_change(panel.hwnd);
        let lines_four =
            unsafe { SendMessageW(panel.edit_hwnd, EM_GETLINECOUNT as u32, 0, 0) } as i32;
        assert_eq!(lines_four, 4, "输入四行文本");
        assert_eq!(panel.input_h, max_h, "超过三行后输入框高度封顶为三行");
        let g_explicit = panel
            .input_scroll_geom(false)
            .expect("超过三行后应显示自绘纵向滚动条");
        assert!(g_explicit.max_scroll > 0);
        assert!(l_default.input.h < l_two.input.h);
        // 长文本：自动换行为多行，并显示自绘纵向滚动条（绘制到输入框右侧槽位）
        set_input(&panel, &"hello world ".repeat(80));
        panel.on_input_change(panel.hwnd);
        let lines_long =
            unsafe { SendMessageW(panel.edit_hwnd, EM_GETLINECOUNT as u32, 0, 0) } as i32;
        assert!(
            lines_long > 3,
            "长文本应在输入框内自动换行超过 3 行，实际行数 {lines_long}"
        );
        assert_eq!(panel.input_h, max_h, "长文本换行后输入框仍保持最高三行");
        let g = panel
            .input_scroll_geom(false)
            .expect("内容超出输入框高度后应显示自绘纵向滚动条");
        assert!(g.max_scroll > 0, "应存在可滚动行数");
        assert!(g.thumb.h >= SB_MIN_THUMB.min(g.track.h) && g.thumb.h <= g.track.h);
        let l = panel.layout(panel.geom.w, panel.geom.h);
        assert_eq!(g.track.right(), l.input.right(), "滚动条位于输入框右侧");
        let (pw, ph) = (panel.geom.w, panel.geom.h);
        let db = Dib::new(pw, ph).expect("dib");
        panel.paint(db.hdc, pw, ph);
        db.flush();
        let px = db.px();
        let at = |x: i32, y: i32| px[(y as usize) * (pw as usize) + (x as usize)] & 0x00FF_FFFF;
        let expected = gdi::mix(panel.palette.edit_bg, panel.palette.text_dim, 0.46) & 0x00FF_FFFF;
        assert_eq!(
            at(g.thumb.x + g.thumb.w / 2, g.thumb.y + g.thumb.h / 2),
            expected,
            "输入框右侧应绘制细圆角滚动条滑块"
        );
        // 滚轮向下滚动输入框，再向上滚回顶部
        let (ix, iy) = (l.input.x + l.input.w / 2, l.input.y + l.input.h / 2);
        panel.on_wheel_at(panel.hwnd, ix, iy, -120);
        let first_down =
            unsafe { SendMessageW(panel.edit_hwnd, EM_GETFIRSTVISIBLELINE, 0, 0) } as i32;
        assert!(first_down > 0, "在输入框区域滚轮向下应滚动输入内容");
        let g_down = panel.input_scroll_geom(false).unwrap();
        assert!(g_down.thumb.y > g.thumb.y, "滑块随内容下移");
        panel.on_wheel_at(panel.hwnd, ix, iy, 120);
        let first_back =
            unsafe { SendMessageW(panel.edit_hwnd, EM_GETFIRSTVISIBLELINE, 0, 0) } as i32;
        assert_eq!(first_back, 0, "滚轮向上应滚回顶部");
        // 点击轨道底部跳到末尾
        let g_active = panel.input_scroll_geom(true).unwrap();
        panel.on_click(
            panel.hwnd,
            g_active.track.x + g_active.track.w / 2,
            g_active.track.bottom() - 2,
        );
        let first_end =
            unsafe { SendMessageW(panel.edit_hwnd, EM_GETFIRSTVISIBLELINE, 0, 0) } as i32;
        assert!(first_end > 0, "点击输入框滚动条轨道应跳转滚动位置");
        panel.on_mouse_up(panel.hwnd, &shared);
        // 清空后恢复一行高度并隐藏滚动条
        set_input(&panel, "");
        panel.on_input_change(panel.hwnd);
        assert_eq!(panel.input_h, one_line_h, "清空后输入框恢复一行高度");
        assert!(
            panel.input_scroll_geom(false).is_none(),
            "内容清空后滚动条应隐藏"
        );
        unsafe { DestroyWindow(panel.hwnd) };
    }

    /// 结果区：内容超出时允许滚轮 / 滚动条上下滚动，并显示与既有滚动条一致的自绘纵向滚动条。
    #[test]
    fn panel_result_scrolls_with_custom_scrollbar() {
        super::super::register_class(TRANSLATE_PANEL_CLASS, test_proc, 0);
        let shared = test_shared();
        let mut panel =
            TranslatePanel::create(1usize as *mut c_void, &shared).expect("panel create");
        let (pw, ph) = (panel.geom.w, panel.geom.h);
        let db = Dib::new(pw, ph).expect("dib");
        let long: String = (0..30)
            .map(|i| format!("line {i}: the quick brown fox jumps over the lazy dog"))
            .collect::<Vec<_>>()
            .join("\n");
        panel.result = ResultState::Fallback {
            lang: Lang::ZhEn,
            text: long,
        };
        panel.paint(db.hdc, pw, ph);
        assert!(panel.result_max_scroll > 0, "长译文应可上下滚动");
        let l = panel.layout(pw, ph);
        // 光标在结果区时滚轮滚动结果，并带动滚动条滑块下移
        let g0 = panel.result_scroll_geom(false).expect("应显示结果区滚动条");
        assert!(g0.thumb.h < g0.track.h, "滑块高度应小于轨道");
        panel.on_wheel_at(
            panel.hwnd,
            l.result.x + l.result.w / 2,
            l.result.y + l.result.h / 2,
            -120,
        );
        assert!(panel.scroll > 0, "结果区滚轮向下应滚动内容");
        let g1 = panel.result_scroll_geom(false).unwrap();
        assert!(g1.thumb.y > g0.thumb.y, "滚动后滑块下移");
        panel.paint(db.hdc, pw, ph);
        assert_eq!(
            panel.hit(g1.track.x + g1.track.w / 2, g1.track.y + 2),
            Some(Hit::ResultScroll),
            "结果区右侧滚动条可命中"
        );
        // 点击轨道底部应跳到接近末尾，拖动滑块可改变滚动位置
        panel.on_click(
            panel.hwnd,
            g1.track.x + g1.track.w / 2,
            g1.track.bottom() - 2,
        );
        assert!(panel.result_scroll_drag.is_some(), "点击滚动条进入拖动状态");
        assert!(panel.scroll > 0);
        let dragged = panel.scroll;
        panel.on_mouse_move(panel.hwnd, g1.track.x, g1.track.y);
        assert!(panel.scroll < dragged, "向上拖动滑块应减小滚动量");
        panel.on_mouse_up(panel.hwnd, &shared);
        assert!(panel.result_scroll_drag.is_none());
        // 短结果不显示滚动条
        panel.result = ResultState::Fallback {
            lang: Lang::ZhEn,
            text: "short".into(),
        };
        panel.scroll = 0;
        panel.paint(db.hdc, pw, ph);
        assert_eq!(panel.result_max_scroll, 0, "短结果无需滚动");
        assert!(panel.result_scroll_geom(false).is_none());
        unsafe { DestroyWindow(panel.hwnd) };
    }

    /// 剪贴板粘贴：面板收到 WM_PASTE / 重新获得焦点时把焦点与粘贴交给输入框。
    #[test]
    fn panel_accepts_clipboard_paste_into_edit() {
        let _clip_guard = CLIPBOARD_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus;
        super::super::register_class(TRANSLATE_PANEL_CLASS, test_proc, 0);
        let shared = test_shared();
        let mut panel =
            TranslatePanel::create(1usize as *mut c_void, &shared).expect("panel create");
        // 锁屏 / 非活动桌面下剪贴板不可访问时跳过依赖剪贴板的断言。
        let clip_ok = unsafe {
            let ok = windows_sys::Win32::System::DataExchange::OpenClipboard(ptr::null_mut()) != 0;
            if ok {
                windows_sys::Win32::System::DataExchange::CloseClipboard();
            }
            ok
        };
        assert!(
            panel
                .on_msg(panel.hwnd, WM_SETFOCUS, 0, 0, &shared)
                .is_some()
        );
        assert_eq!(
            unsafe { GetFocus() },
            panel.edit_hwnd,
            "面板重新获得焦点时应把焦点转交输入框"
        );
        if clip_ok {
            assert!(gdi::copy_text_to_clipboard("粘贴测试文本"));
            // 系统剪贴板写入后可能短暂被其他进程占用（并行测试时更明显），稍等并重试粘贴直到生效。
            let mut pasted = false;
            for _ in 0..20 {
                // 其他进程（或并行测试）可能短暂占用剪贴板，重新写入并稍等后重试粘贴。
                let _ = gdi::copy_text_to_clipboard("粘贴测试文本");
                std::thread::sleep(std::time::Duration::from_millis(25));
                let handled = panel.on_msg(panel.hwnd, WM_PASTE, 0, 0, &shared);
                assert!(handled.is_some());
                if panel.edit_text() == "粘贴测试文本" {
                    pasted = true;
                    break;
                }
            }
            assert!(pasted, "剪贴板内容应能粘贴到输入框");
            panel.on_input_change(panel.hwnd);
            assert!(matches!(panel.result, ResultState::Pending { .. }));
        } else {
            eprintln!("跳过剪贴板粘贴断言：当前桌面会话不允许访问剪贴板");
        }
        unsafe { DestroyWindow(panel.hwnd) };
    }

    /// 近似词：标题单独一行，每行 3 张、最多 6 张独立卡片（左右卡片不加外边距、卡片间留间距）；
    /// 中译英卡片带复制按钮，英译中卡片显示中文意思；点击卡片（带悬停效果）载入输入框并重新查询。
    #[test]
    fn panel_similar_cards_and_copy_hits() {
        let _clip_guard = CLIPBOARD_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        super::super::register_class(TRANSLATE_PANEL_CLASS, test_proc, 0);
        let shared = test_shared();
        let mut panel =
            TranslatePanel::create(1usize as *mut c_void, &shared).expect("panel create");
        let (pw, ph) = (panel.geom.w, panel.geom.h);
        let db = Dib::new(pw, ph).expect("dib");
        // 中译英：近似词卡片第二行为英文单词 + 复制按钮
        set_input(&panel, "你好");
        query(&mut panel);
        // header_count：每个中文词条标题行各带一组复制 / 朗读按钮；entry_count：下方每个英文译文各一组。
        let (entry_count, header_count): (usize, usize) = match &panel.result {
            ResultState::Dict { entries, .. } => (
                entries
                    .iter()
                    .take(80)
                    .map(|e| split_translations(&e.en).len())
                    .sum(),
                entries.len().min(80),
            ),
            other => panic!("期望词典命中，实际 {other:?}"),
        };
        let hit_base = header_count + entry_count;
        assert!(
            !panel.similar.is_empty(),
            "你好 应返回近似词：{:?}",
            panel.similar
        );
        panel.paint(db.hdc, pw, ph);
        let cards: Vec<(Rect, String)> = panel.similar_hits.clone();
        assert!(!cards.is_empty());
        assert_eq!(cards.len(), panel.similar.len().min(SIMILAR_MAX));
        assert!(
            cards.iter().all(|(r, _)| r.h == SIMILAR_CARD_H),
            "近似词卡片底部应包含新增的 6px 内边距（高度 {SIMILAR_CARD_H}）"
        );
        assert_eq!(
            panel.copy_hits.len(),
            hit_base + cards.len(),
            "中译英每个标题行、每个英文译文及每张近似词卡片均应带复制按钮"
        );
        assert_eq!(
            panel.speak_hits.len(),
            hit_base,
            "中译英每个标题行与每个英文译文均应带朗读按钮"
        );
        // 每张近似词卡片右上角均有复制按钮，中译英时点击复制第二行展示的英文译文
        let d = dict();
        for (i, (card, word)) in cards.iter().enumerate() {
            let (r, text) = panel.copy_hits[hit_base + i].clone();
            let expected_en = d
                .lookup_zh(word)
                .and_then(|es| es.into_iter().next())
                .map(|e| first_translation(&e.en))
                .unwrap_or_default();
            assert!(!expected_en.is_empty(), "近似词 {word} 应有英文译文");
            assert_eq!(
                text, expected_en,
                "中译英近似词卡片复制按钮复制该卡片展示的英文译文（而非中文近似词）"
            );
            assert_eq!(
                r.right(),
                card.right() - SIMILAR_PAD,
                "复制按钮位于卡片右上角"
            );
            assert_eq!(r.y, card.y + 10, "复制按钮位于卡片右上角并下移 6px");
            assert!(r.x > card.x + card.w / 2, "复制按钮位于卡片右侧");
            assert_eq!(
                panel.hit(r.x + r.w / 2, r.y + r.h / 2),
                Some(Hit::Copy(hit_base + i)),
                "近似词卡片右上角复制按钮可点击命中"
            );
        }
        let (card_copy_rect, card_copy_en) = panel.copy_hits[hit_base].clone();
        panel.on_click(
            panel.hwnd,
            card_copy_rect.x + card_copy_rect.w / 2,
            card_copy_rect.y + card_copy_rect.h / 2,
        );
        let clip_ok = unsafe {
            let ok = windows_sys::Win32::System::DataExchange::OpenClipboard(ptr::null_mut()) != 0;
            if ok {
                windows_sys::Win32::System::DataExchange::CloseClipboard();
            }
            ok
        };
        if clip_ok {
            assert_eq!(
                panel.copied.as_deref(),
                Some(card_copy_en.as_str()),
                "点击近似词卡片复制按钮应复制英文译文"
            );
        } else {
            eprintln!("跳过近似词复制按钮剪贴板断言：当前桌面会话不允许访问剪贴板");
        }
        // 近似词网格布局：每行 3 个、最多 6 个（最多 2 行），卡片间有间距、左右两端贴齐内容边缘
        let rects: Vec<Rect> = cards.iter().map(|(r, _)| *r).collect();
        assert!(rects.len() <= 6);
        let l = panel.layout(pw, ph);
        let content_x = l.result.x + 12;
        let max_w = l.result.w - 24 - SB_GUTTER;
        assert_eq!(rects[0].x, content_x, "最左侧卡片不额外加左外边距");
        if rects.len() >= 3 {
            assert_eq!(rects[0].y, rects[1].y, "每行三个（前两张同一行）");
            assert_eq!(rects[1].y, rects[2].y, "每行三个（第三张同一行）");
            assert_eq!(
                rects[1].x - rects[0].right(),
                SIMILAR_CARD_GAP,
                "卡片之间保留间距"
            );
            assert_eq!(
                rects[2].x - rects[1].right(),
                SIMILAR_CARD_GAP,
                "卡片之间保留间距"
            );
            assert!(
                (rects[2].right() - (content_x + max_w)).abs() <= 3,
                "最右侧卡片不额外加右外边距并贴齐内容区右边缘"
            );
        }
        if rects.len() > 3 {
            assert_eq!(
                rects[3].y - rects[0].bottom(),
                SIMILAR_ROW_GAP,
                "第二行卡片与第一行保持行间距"
            );
        }
        // 悬停卡片：背景高亮像素发生变化，并命中对应近似词卡片（取底部留白处避开文字与复制按钮）
        let hover_pt = (rects[0].x + 12, rects[0].bottom() - 5);
        assert_eq!(
            panel.hit(hover_pt.0, hover_pt.1),
            Some(Hit::Similar(0)),
            "卡片可命中"
        );
        let normal_px = {
            db.flush();
            let px = db.px();
            px[(hover_pt.1 as usize) * (pw as usize) + (hover_pt.0 as usize)] & 0x00FF_FFFF
        };
        panel.hover = Some(Hit::Similar(0));
        panel.paint(db.hdc, pw, ph);
        db.flush();
        let hover_px = {
            let px = db.px();
            px[(hover_pt.1 as usize) * (pw as usize) + (hover_pt.0 as usize)] & 0x00FF_FFFF
        };
        assert_ne!(normal_px, hover_px, "悬停近似词卡片应有高亮效果");
        // 点击近似词卡片：近似词载入输入框并立即重新查询
        let target = panel.similar[0].clone();
        panel.on_click(panel.hwnd, hover_pt.0, hover_pt.1);
        assert_eq!(panel.edit_text(), target, "点击近似词卡片应载入输入框");
        assert!(
            !matches!(
                panel.result,
                ResultState::Pending { .. } | ResultState::Empty
            ),
            "点击近似词卡片应立即重新查询"
        );
        // 英译中：英文标题及每个中文译文分别带复制 / 朗读按钮；近似词卡片右上角复制按钮复制该英文近似词
        panel.hover = None;
        set_input(&panel, "hello");
        query(&mut panel);
        let (ens, zh_entries): (Vec<String>, Vec<String>) = match &panel.result {
            ResultState::Dict { entries, .. } => {
                let mut unique_en: Vec<String> = Vec::new();
                for e in entries.iter() {
                    if !unique_en.iter().any(|w| w.eq_ignore_ascii_case(&e.en)) {
                        unique_en.push(e.en.clone());
                    }
                }
                (unique_en, entries.iter().map(|e| e.zh.clone()).collect())
            }
            other => panic!("期望词典命中，实际 {other:?}"),
        };
        let result_copy_count = ens.len() + zh_entries.len();
        assert!(
            !panel.similar.is_empty(),
            "hello 应返回近似词：{:?}",
            panel.similar
        );
        panel.paint(db.hdc, pw, ph);
        assert_eq!(
            panel.speak_hits.len(),
            result_copy_count,
            "英译中英文标题及每个中文译文均应显示朗读按钮"
        );
        for (i, en) in ens.iter().enumerate() {
            assert_eq!(panel.speak_hits[i].1, *en, "朗读按钮对应英文标题");
        }
        for (i, zh) in zh_entries.iter().enumerate() {
            assert_eq!(panel.copy_hits[ens.len() + i].1, *zh, "中文译文带复制按钮");
            assert_eq!(panel.speak_hits[ens.len() + i].1, *zh, "中文译文带朗读按钮");
        }
        let en_cards = panel.similar_hits.clone();
        assert_eq!(en_cards.len(), panel.similar.len().min(SIMILAR_MAX));
        assert_eq!(
            panel.copy_hits.len(),
            result_copy_count + en_cards.len(),
            "英译中标题、各中文译文与近似词卡片右上角均应带复制按钮"
        );
        for (i, (_, word)) in en_cards.iter().enumerate() {
            assert_eq!(
                panel.copy_hits[result_copy_count + i].1,
                *word,
                "英译中近似词卡片右上角复制按钮复制该英文近似词"
            );
        }
        let (en_cr, _) = panel.copy_hits[0].clone();
        let (en_sr, _) = panel.speak_hits[0].clone();
        assert_eq!(
            en_sr.x,
            en_cr.right() + 4,
            "英译中朗读按钮显示在单词（复制按钮）后"
        );
        // 英译中词条较多时近似词卡片位于下方：滚动到底部后卡片可见并可点击
        panel.scroll = panel.result_max_scroll;
        panel.paint(db.hdc, pw, ph);
        let en_cards: Vec<(Rect, String)> = panel.similar_hits.clone();
        if let Some((r, w)) = en_cards.first() {
            assert!(
                r.y >= l.result.y && r.y + r.h <= l.result.bottom() + 1,
                "滚动到底部后首张近似词卡片可见：{r:?} in {:?}",
                l.result
            );
            assert_eq!(
                panel.hit(r.x + 8, r.y + 8),
                Some(Hit::Similar(0)),
                "英译中近似词卡片可点击"
            );
            let target = w.clone();
            panel.on_click(panel.hwnd, r.x + 8, r.y + 8);
            assert_eq!(panel.edit_text(), target, "英译中点击近似词卡片载入输入框");
        }
        // 未下载模型：面板内不显示下载按钮（Hit 中已无 Download），结果区提示去设置下载
        set_input(&panel, "supercalifragilisticexpialidocious");
        query(&mut panel);
        assert!(matches!(
            panel.result,
            ResultState::MissingModel { lang: Lang::EnZh }
        ));
        panel.paint(db.hdc, pw, ph);
        assert!(panel.copy_hits.is_empty() && panel.speak_hits.is_empty());
        unsafe { DestroyWindow(panel.hwnd) };
    }

    /// 复制图标：前后两张纸张轮廓与内部文本线统一 2px 粗细。
    #[test]
    fn copy_icon_has_uniform_stroke_width() {
        let (w, h) = (40, 40);
        let db = Dib::new(w, h).expect("dib");
        let color = 0xFFFF_FFFF;
        let bg = 0xFF00_0000;
        gdi::fill_rect(db.hdc, Rect::new(0, 0, w, h), bg);
        let r = Rect::new(7, 7, 26, 26);
        TranslatePanel::draw_copy_icon(db.hdc, r, color, bg);
        db.flush();
        let px = db.px();
        let at = |x: i32, y: i32| px[(y as usize) * (w as usize) + (x as usize)] & 0x00FF_FFFF;
        let cx = r.x + r.w / 2;
        let cy = r.y + r.h / 2;
        let white = color & 0x00FF_FFFF;
        for dy in 0..2 {
            for x in (cx - 9)..(cx - 1) {
                assert_eq!(at(x, cy - 9 + dy), white, "后纸张上边框应统一为 2px");
            }
        }
        for dx in 0..2 {
            for y in (cy - 1)..(cy + 7) {
                assert_eq!(at(cx - 3 + dx, y), white, "前纸张左边框应统一为 2px");
            }
        }
        for dy in 0..2 {
            for x in cx..(cx + 5) {
                assert_eq!(at(x, cy + 1 + dy), white, "内部文本线应为 2px");
            }
        }
    }

    /// 词典覆盖判断：短中文词走词典；长中文句子 / 含标点的句子交给离线模型，避免只返回离散词条。
    #[test]
    fn dict_coverage_routes_long_chinese_to_model() {
        let d = dict();
        let short = d.lookup_zh("你好");
        assert!(super::dict_covers("你好", Lang::ZhEn, short.as_deref()));
        let sentence = "今天天气非常好，我们一起去公园散步吧。";
        let entries = d.lookup_zh(sentence);
        assert!(
            !super::dict_covers(sentence, Lang::ZhEn, entries.as_deref()),
            "长中文句子不应被词典拦截，应交给离线模型完整翻译"
        );
        let long = "人工智能正在改变我们的生活方式";
        let entries = d.lookup_zh(long);
        assert!(!super::dict_covers(long, Lang::ZhEn, entries.as_deref()));
        let en = d.lookup_en("hello");
        assert!(super::dict_covers("hello", Lang::EnZh, en.as_deref()));
        let en_sentence = "Hello world, this is a long English sentence for translation.";
        let entries = d.lookup_en(en_sentence);
        assert!(!super::dict_covers(
            en_sentence,
            Lang::EnZh,
            entries.as_deref()
        ));
    }

    /// 多个译文拆分：按斜杠 / 竖线 / 分号拆成独立词语，默认只取第一个译文。
    #[test]
    fn translations_split_and_default_first() {
        assert_eq!(
            split_translations("to thank/thanks/thank you"),
            vec!["to thank", "thanks", "thank you"]
        );
        assert_eq!(
            split_translations("to thank / thanks"),
            vec!["to thank", "thanks"]
        );
        assert_eq!(
            split_translations("artificial intelligence"),
            vec!["artificial intelligence"]
        );
        assert_eq!(
            split_translations("/variant of 協|协"),
            vec!["variant of 協", "协"]
        );
        assert!(split_translations("   ").is_empty());
        assert_eq!(first_translation("first-rate/top-notch"), "first-rate");
        assert_eq!(first_translation("to learn"), "to learn");
        assert_eq!(first_translation(""), "");
    }

    /// 词典结果多译文分行：每个译文词语独立显示单词 / 复制按钮 / 音标 / 朗读按钮，
    /// 一行最多 3 个、超出自动换行；逐译文复制与朗读均针对该译文本身。
    #[test]
    fn dict_meanings_wrap_three_per_row() {
        super::super::register_class(TRANSLATE_PANEL_CLASS, test_proc, 0);
        let shared = test_shared();
        let mut panel =
            TranslatePanel::create(1usize as *mut c_void, &shared).expect("panel create");
        let (pw, ph) = (panel.geom.w, panel.geom.h);
        let db = Dib::new(pw, ph).expect("dib");
        let entry = |en: &str| Entry {
            zh: "测试".into(),
            en: en.into(),
            ipa: "".into(),
        };
        // 单个译文：词语、复制按钮、音标行与朗读按钮各一份。
        panel.result = ResultState::Dict {
            lang: Lang::ZhEn,
            entries: vec![entry("single")],
        };
        panel.paint(db.hdc, pw, ph);
        // 中文标题行 1 组 + 译文 1 组。
        assert_eq!(panel.copy_hits.len(), 2);
        assert_eq!(panel.speak_hits.len(), 2);
        assert_eq!(
            panel.copy_hits[0].1, "测试",
            "标题行复制按钮复制中文词语本身"
        );
        assert_eq!(
            panel.speak_hits[0].1, "测试",
            "标题行朗读按钮朗读中文词语本身"
        );
        assert_eq!(panel.copy_hits[1].1, "single", "复制按钮复制该译文本身");
        assert_eq!(panel.speak_hits[1].1, "single", "朗读按钮朗读该译文本身");
        let one_y = panel.copy_hits[1].0.y;
        // 4 个译文：每行最多 3 个，自动换到第二行；每个译文各自独立注册复制 / 朗读命中区。
        panel.result = ResultState::Dict {
            lang: Lang::ZhEn,
            entries: vec![entry("one/two/three/four")],
        };
        panel.paint(db.hdc, pw, ph);
        assert_eq!(
            panel.copy_hits.len(),
            5,
            "标题行 1 个 + 4 个译文各 1 个复制按钮"
        );
        assert_eq!(
            panel.speak_hits.len(),
            5,
            "标题行 1 个 + 4 个译文各 1 个朗读按钮"
        );
        let words = ["one", "two", "three", "four"];
        for (i, w) in words.iter().enumerate() {
            assert_eq!(panel.copy_hits[1 + i].1, *w, "复制按钮对应第 {i} 个译文");
            assert_eq!(panel.speak_hits[1 + i].1, *w, "朗读按钮对应第 {i} 个译文");
        }
        // 前三个同处第一行，第四个换到第二行。
        assert_eq!(panel.copy_hits[1].0.y, one_y);
        assert_eq!(panel.copy_hits[2].0.y, one_y, "第二项仍在第一行");
        assert_eq!(panel.copy_hits[3].0.y, one_y, "第三项仍在第一行");
        let row_h = RESULT_LINE_H + MEANING_SUB_LINE_H + MEANING_ROW_GAP;
        assert_eq!(
            panel.copy_hits[4].0.y - one_y,
            row_h,
            "第 4 个译文应换到第二行（词语行 + 音标行 + 行间距）"
        );
        assert!(
            panel.copy_hits[4].0.x < panel.copy_hits[1].0.x + 40,
            "换行后第 4 项从第一列开始"
        );
        for (i, (r, _)) in panel.copy_hits.iter().enumerate() {
            assert_eq!(
                panel.hit(r.x + r.w / 2, r.y + r.h / 2),
                Some(Hit::Copy(i)),
                "第 {i} 个复制按钮可点击命中"
            );
        }
        for (i, (r, _)) in panel.speak_hits.iter().enumerate() {
            assert_eq!(
                panel.hit(r.x + r.w / 2, r.y + r.h / 2),
                Some(Hit::Speak(i)),
                "第 {i} 个朗读按钮可点击命中"
            );
        }
        // 3 个译文仍为一行，与单个译文底部位置一致。
        panel.result = ResultState::Dict {
            lang: Lang::ZhEn,
            entries: vec![entry("one/two/three")],
        };
        panel.paint(db.hdc, pw, ph);
        assert_eq!(panel.copy_hits.len(), 4);
        assert!(
            panel.copy_hits[1..].iter().all(|(r, _)| r.y == one_y),
            "3 个译文保持一行显示"
        );
        // 英译汉：同一英文词的 5 个中文译文分别独立显示，各自带复制 / 朗读按钮与英文音标；
        // 英文标题行另带一组复制 / 朗读按钮。
        panel.result = ResultState::Dict {
            lang: Lang::EnZh,
            entries: (0..5)
                .map(|i| Entry {
                    zh: format!("译文{i}"),
                    en: "hello".into(),
                    ipa: "".into(),
                })
                .collect(),
        };
        panel.paint(db.hdc, pw, ph);
        assert_eq!(
            panel.copy_hits.len(),
            6,
            "英文标题 1 个 + 5 个中文译文各 1 个复制按钮"
        );
        assert_eq!(
            panel.speak_hits.len(),
            6,
            "英文标题 1 个 + 5 个中文译文各 1 个朗读按钮"
        );
        assert_eq!(panel.copy_hits[0].1, "hello");
        assert_eq!(panel.speak_hits[0].1, "hello");
        for i in 0..5 {
            assert_eq!(panel.copy_hits[1 + i].1, format!("译文{i}"));
            assert_eq!(panel.speak_hits[1 + i].1, format!("译文{i}"));
        }
        unsafe { DestroyWindow(panel.hwnd) };
    }

    /// 译文项数据：汉译英逐词拆分并查询音标；英译汉逐词条拆分并显示英文词的音标。
    #[test]
    fn meaning_items_carry_phonetic_and_default_first_word() {
        let e = Entry {
            zh: "谢谢".into(),
            en: "hello/thank you".into(),
            ipa: "".into(),
        };
        let items = zh_meaning_items(&e);
        assert_eq!(
            items.iter().map(|m| m.word.as_str()).collect::<Vec<_>>(),
            vec!["hello", "thank you"],
            "多个英文译词各自独立成项"
        );
        assert!(
            items[0].phon.starts_with('/') && items[0].phon.ends_with('/'),
            "英文译词应显示音标：{:?}",
            items[0].phon
        );
        assert!(!items[0].phon[1..items[0].phon.len() - 1].trim().is_empty());
        // 多译文词条：每个英文译词都能查到完整音标（含词典中无独立英文词条的词）
        let e_tools = Entry {
            zh: "工具".into(),
            en: "tool/instrument/utensil/means".into(),
            ipa: "".into(),
        };
        let items = zh_meaning_items(&e_tools);
        assert_eq!(items.len(), 4, "工具 应拆成 4 个英文译文");
        for item in &items {
            assert!(
                item.phon.starts_with('/')
                    && item.phon.ends_with('/')
                    && item.phon.chars().count() > 3,
                "译词 {} 应显示完整音标，实际 {:?}",
                item.word,
                item.phon
            );
        }
        // 词典查不到单词音标时，回退使用词条自带的音标
        let e2 = Entry {
            zh: "测试".into(),
            en: "zzzzqq".into(),
            ipa: "test-ipa".into(),
        };
        let items = zh_meaning_items(&e2);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].phon, "/test-ipa/");
        // 无任何音标时 phon 为空（界面不再显示 //，直接显示朗读按钮）
        let e3 = Entry {
            zh: "测试".into(),
            en: "zzqq".into(),
            ipa: "".into(),
        };
        let items = zh_meaning_items(&e3);
        assert_eq!(items.len(), 1);
        assert!(items[0].phon.is_empty(), "无音标时不显示空音标占位");

        // 英译汉：每个中文词条独立成项，副文本显示该中文词条的中文拼音（不再显示英文音标）
        let e3 = Entry {
            zh: "你好".into(),
            en: "hello".into(),
            ipa: "həˈloʊ".into(),
        };
        let group = [&e3];
        let items = en_meaning_items(&group);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].word, "你好");
        assert_eq!(items[0].phon, "nǐ hǎo", "中文释义应显示中文拼音");
        // 多个中文词条各自显示自己的中文拼音
        let e_multi = [
            Entry {
                zh: "苹果".into(),
                en: "apple".into(),
                ipa: "".into(),
            },
            Entry {
                zh: "苹果公司".into(),
                en: "apple".into(),
                ipa: "".into(),
            },
        ];
        let refs: Vec<&Entry> = e_multi.iter().collect();
        let items = en_meaning_items(&refs);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].phon, "píng guǒ");
        assert_eq!(items[1].phon, "píng guǒ gōng sī");
        // 非中文词条没有拼音，phon 为空（不显示空占位）
        let e_ascii = Entry {
            zh: "OK".into(),
            en: "ok".into(),
            ipa: "".into(),
        };
        let items = en_meaning_items(&[&e_ascii]);
        assert!(items[0].phon.is_empty(), "非中文释义无拼音时 phon 为空");
        // 英文标题音标：优先逐词音标表，查不到回退词条自带音标
        let hello_ipa = dict().ipa_for("hello").expect("hello 应有音标");
        assert_eq!(en_word_phonetic(&e3), format!("/{hello_ipa}/"));
        let e_fallback = Entry {
            zh: "测试".into(),
            en: "zzzzqq".into(),
            ipa: "test-ipa".into(),
        };
        assert_eq!(en_word_phonetic(&e_fallback), "/test-ipa/");
        let e_none = Entry {
            zh: "测试".into(),
            en: "zzqq".into(),
            ipa: "".into(),
        };
        assert!(en_word_phonetic(&e_none).is_empty());
    }

    /// 图标紧随文本：复制按钮紧跟单词之后，朗读按钮紧跟音标之后；无音标时朗读按钮直接跟在复制按钮之后。
    #[test]
    fn meaning_grid_icons_follow_word_and_phonetic() {
        super::super::register_class(TRANSLATE_PANEL_CLASS, test_proc, 0);
        let shared = test_shared();
        let mut panel =
            TranslatePanel::create(1usize as *mut c_void, &shared).expect("panel create");
        let (pw, ph) = (panel.geom.w, panel.geom.h);
        let db = Dib::new(pw, ph).expect("dib");
        let l = panel.layout(pw, ph);
        let content_x = l.result.x + 12;
        assert_eq!(MEANING_ICON_GAP, 6, "复制 / 朗读图标左侧与文本的间距为 6px");

        // 有音标：复制按钮紧跟单词，朗读按钮紧跟音标。
        panel.result = ResultState::Dict {
            lang: Lang::ZhEn,
            entries: vec![Entry {
                zh: "工具".into(),
                en: "tool".into(),
                ipa: "".into(),
            }],
        };
        panel.paint(db.hdc, pw, ph);
        // 标题行（中文词语 + 拼音 + 复制 / 朗读）1 组 + 译文网格 1 组。
        assert_eq!(panel.copy_hits.len(), 2);
        assert_eq!(panel.speak_hits.len(), 2);
        // 标题行：拼音位于中文词语之后并保留间隔，复制 / 朗读按钮紧随拼音之后。
        assert_eq!(panel.copy_hits[0].1, "工具");
        assert_eq!(panel.speak_hits[0].1, "工具");
        let (head_w, _) = gdi::measure_text(db.hdc, "工具", RESULT_FONT, 600);
        let (pinyin_w, _) = gdi::measure_text(db.hdc, "gōng jù", RESULT_IPA_FONT, 400);
        assert_eq!(
            panel.copy_hits[0].0.x,
            content_x + head_w + 8 + pinyin_w + 6,
            "标题行复制按钮应位于拼音之后（拼音紧跟中文词语并保留间隔）"
        );
        assert_eq!(
            panel.speak_hits[0].0.x,
            panel.copy_hits[0].0.right() + 4,
            "标题行朗读按钮紧随复制按钮"
        );
        assert_eq!(panel.speak_hits[0].0.y, panel.copy_hits[0].0.y);
        // 译文网格：复制按钮紧跟单词，朗读按钮紧跟音标。
        assert_eq!(panel.copy_hits[1].1, "tool");
        assert_eq!(panel.speak_hits[1].1, "tool");
        let (word_w, _) = gdi::measure_text(db.hdc, "tool", RESULT_FONT, 600);
        assert_eq!(
            panel.copy_hits[1].0.x,
            content_x + word_w + MEANING_ICON_GAP,
            "复制按钮应紧跟单词之后（而非单元格右边缘）"
        );
        let phon = zh_meaning_items(&Entry {
            zh: "工具".into(),
            en: "tool".into(),
            ipa: "".into(),
        })[0]
            .phon
            .clone();
        assert!(!phon.is_empty());
        let (phon_w, _) = gdi::measure_text(db.hdc, &phon, RESULT_IPA_FONT, 400);
        assert_eq!(
            panel.speak_hits[1].0.x,
            content_x + phon_w + MEANING_ICON_GAP,
            "朗读按钮应紧跟音标之后（而非单元格右边缘）"
        );
        assert!(
            panel.speak_hits[1].0.y > panel.copy_hits[1].0.y,
            "音标行位于单词行下方"
        );

        // 无音标：不显示 //，朗读按钮直接紧跟复制按钮之后。
        panel.result = ResultState::Dict {
            lang: Lang::ZhEn,
            entries: vec![Entry {
                zh: "测试".into(),
                en: "zzqq".into(),
                ipa: "".into(),
            }],
        };
        panel.paint(db.hdc, pw, ph);
        assert_eq!(panel.copy_hits.len(), 2);
        assert_eq!(panel.speak_hits.len(), 2);
        let (fake_w, _) = gdi::measure_text(db.hdc, "zzqq", RESULT_FONT, 600);
        assert_eq!(
            panel.copy_hits[1].0.x,
            content_x + fake_w + MEANING_ICON_GAP,
            "复制按钮紧跟无音标单词"
        );
        assert_eq!(
            panel.speak_hits[1].0.x,
            panel.copy_hits[1].0.right() + MEANING_ICON_GAP,
            "无音标时朗读按钮直接紧跟在复制按钮之后"
        );
        assert_eq!(
            panel.speak_hits[1].0.y, panel.copy_hits[1].0.y,
            "无音标时朗读按钮与复制按钮同一行"
        );
        unsafe { DestroyWindow(panel.hwnd) };
    }

    /// 英文查词不区分大小写：首字母大写（Why）与全小写（why）都应命中内置词典并给出近似词。
    #[test]
    fn english_query_is_case_insensitive() {
        super::super::register_class(TRANSLATE_PANEL_CLASS, test_proc, 0);
        let shared = test_shared();
        let mut panel =
            TranslatePanel::create(1usize as *mut c_void, &shared).expect("panel create");
        for input in ["why", "Why", "WHY"] {
            set_input(&panel, input);
            query(&mut panel);
            match &panel.result {
                ResultState::Dict { lang, entries } => {
                    assert_eq!(*lang, Lang::EnZh, "{input} 应判定为英译汉");
                    assert!(
                        entries.iter().any(|e| e.en.eq_ignore_ascii_case("why")),
                        "{input} 应命中内置词典：{entries:?}"
                    );
                }
                other => panic!("{input} 应命中内置词典，实际 {other:?}"),
            }
            assert!(
                !panel.similar.is_empty(),
                "{input} 应显示近似词卡片：{:?}",
                panel.similar
            );
            assert!(
                panel.similar.iter().all(|w| !w.eq_ignore_ascii_case("why")),
                "{input} 近似词不包含全匹配单词本身：{:?}",
                panel.similar
            );
        }
        unsafe { DestroyWindow(panel.hwnd) };
    }

    /// 长英文翻译回退：翻译完成的中文结果后同样显示复制与朗读按钮。
    #[test]
    fn fallback_chinese_result_shows_copy_and_speak_buttons() {
        super::super::register_class(TRANSLATE_PANEL_CLASS, test_proc, 0);
        let shared = test_shared();
        let mut panel =
            TranslatePanel::create(1usize as *mut c_void, &shared).expect("panel create");
        let (pw, ph) = (panel.geom.w, panel.geom.h);
        let db = Dib::new(pw, ph).expect("dib");
        let text =
            "这是一个由本地离线模型翻译得到的中文结果，用于验证长英文翻译后的复制与朗读按钮。";
        panel.result = ResultState::Fallback {
            lang: Lang::EnZh,
            text: text.into(),
        };
        panel.paint(db.hdc, pw, ph);
        assert_eq!(panel.copy_hits.len(), 1, "中文翻译结果后应显示复制按钮");
        assert_eq!(panel.speak_hits.len(), 1, "中文翻译结果后应显示朗读按钮");
        let (cr, ct) = panel.copy_hits[0].clone();
        let (sr, st) = panel.speak_hits[0].clone();
        assert_eq!(ct, text, "复制按钮复制完整中文译文");
        assert_eq!(st, text, "朗读按钮朗读完整中文译文");
        assert_eq!(
            panel.hit(cr.x + cr.w / 2, cr.y + cr.h / 2),
            Some(Hit::Copy(0))
        );
        assert_eq!(
            panel.hit(sr.x + sr.w / 2, sr.y + sr.h / 2),
            Some(Hit::Speak(0))
        );
        unsafe { DestroyWindow(panel.hwnd) };
    }

    /// 英译汉标题行：音标显示在英文单词之后并保留间隔，复制 / 朗读按钮紧随音标之后且相对位置不变。
    #[test]
    fn en_header_puts_phonetic_between_word_and_icons() {
        super::super::register_class(TRANSLATE_PANEL_CLASS, test_proc, 0);
        let shared = test_shared();
        let mut panel =
            TranslatePanel::create(1usize as *mut c_void, &shared).expect("panel create");
        let (pw, ph) = (panel.geom.w, panel.geom.h);
        let db = Dib::new(pw, ph).expect("dib");
        let l = panel.layout(pw, ph);
        let content_x = l.result.x + 12;
        let e = Entry {
            zh: "使命".into(),
            en: "mission".into(),
            ipa: "".into(),
        };
        let phon = en_word_phonetic(&e);
        assert!(
            phon.starts_with('/') && phon.ends_with('/'),
            "英文单词应带 /.../ 音标：{phon:?}"
        );
        panel.result = ResultState::Dict {
            lang: Lang::EnZh,
            entries: vec![e],
        };
        panel.paint(db.hdc, pw, ph);
        let (word_w, _) = gdi::measure_text(db.hdc, "mission", RESULT_FONT, 600);
        let (phon_w, _) = gdi::measure_text(db.hdc, &phon, RESULT_IPA_FONT, 400);
        let (cr, ct) = panel.copy_hits[0].clone();
        let (sr, st) = panel.speak_hits[0].clone();
        assert_eq!(ct, "mission");
        assert_eq!(st, "mission");
        assert_eq!(
            cr.x,
            content_x + word_w + 8 + phon_w + 6,
            "复制按钮应位于音标之后（音标紧跟单词并保留间隔）"
        );
        assert_eq!(sr.x, cr.right() + 4, "朗读按钮仍紧随复制按钮");
        assert_eq!(sr.y, cr.y, "复制与朗读按钮仍在同一行");
        unsafe { DestroyWindow(panel.hwnd) };
    }

    /// 译中 / 译英 按钮：位于「英 → 中」之后，跳过内置词典直接调用模型，结果沿用复制 / 朗读按钮。
    #[test]
    fn direct_model_tabs_skip_dictionary_and_keep_copy_speak() {
        super::super::register_class(TRANSLATE_PANEL_CLASS, test_proc, 0);
        let shared = test_shared();
        let mut panel =
            TranslatePanel::create(1usize as *mut c_void, &shared).expect("panel create");
        let (pw, ph) = (panel.geom.w, panel.geom.h);
        // 按钮顺序：自动 / 中 → 英 / 英 → 中 / 译中 / 译英；默认宽度与最小宽度下均不出界且不重叠。
        let l = panel.layout(pw, ph);
        assert!(l.to_zh_tab.x > l.en_zh_tab.right(), "译中应位于英→中之后");
        assert!(l.to_en_tab.x > l.to_zh_tab.right(), "译英应位于译中之后");
        assert!(l.to_en_tab.right() <= pw, "默认宽度下译英按钮应在面板内");
        assert_eq!(
            panel.hit(
                l.to_zh_tab.x + l.to_zh_tab.w / 2,
                l.to_zh_tab.y + l.to_zh_tab.h / 2
            ),
            Some(Hit::ToZh)
        );
        assert_eq!(
            panel.hit(
                l.to_en_tab.x + l.to_en_tab.w / 2,
                l.to_en_tab.y + l.to_en_tab.h / 2
            ),
            Some(Hit::ToEn)
        );
        let lmin = panel.layout(MIN_W, 420);
        let tabs = [
            lmin.auto_tab,
            lmin.zh_en_tab,
            lmin.en_zh_tab,
            lmin.to_zh_tab,
            lmin.to_en_tab,
        ];
        for w in tabs.windows(2) {
            assert!(
                w[1].x > w[0].right(),
                "最小宽度下选项卡不应重叠：{:?} / {:?}",
                w[0],
                w[1]
            );
        }
        assert!(
            tabs.iter().all(|r| r.w >= 24) && tabs.last().unwrap().right() <= MIN_W,
            "最小宽度下五个选项卡应全部位于面板内：{tabs:?}"
        );

        // 译中：输入词典可命中的 hello，点击后跳过词典直接进入模型翻译。
        set_input(&panel, "hello");
        query(&mut panel);
        assert!(matches!(panel.result, ResultState::Dict { .. }));
        panel.on_click(
            panel.hwnd,
            l.to_zh_tab.x + l.to_zh_tab.w / 2,
            l.to_zh_tab.y + l.to_zh_tab.h / 2,
        );
        assert!(panel.model_direct, "译中应进入直接模型模式");
        assert!(!panel.auto_dir);
        assert_eq!(panel.dir, Lang::EnZh);
        match &panel.result {
            ResultState::Dict { .. } => panic!("译中应跳过内置词典"),
            ResultState::MissingModel { lang } | ResultState::Busy { lang } => {
                assert_eq!(*lang, Lang::EnZh)
            }
            ResultState::Fallback { lang, .. } => assert_eq!(*lang, Lang::EnZh),
            other => panic!("译中点击后应立即发起模型翻译，实际 {other:?}"),
        }
        // 模型直接翻译结果（Fallback）仍带复制 / 朗读按钮，操作整段译文。
        let zh = "你好，世界。这是跳过词典直接由本地模型翻译得到的中文结果。";
        panel.result = ResultState::Fallback {
            lang: Lang::EnZh,
            text: zh.into(),
        };
        let db = Dib::new(pw, ph).expect("dib");
        panel.paint(db.hdc, pw, ph);
        assert_eq!(panel.speak_hits.len(), 1, "直接翻译结果应显示朗读按钮");
        assert_eq!(panel.copy_hits.len(), 1, "直接翻译结果应显示复制按钮");
        assert_eq!(panel.speak_hits[0].1, zh, "朗读整段译文");
        assert_eq!(panel.copy_hits[0].1, zh, "复制整段译文");
        let (sr, _) = panel.speak_hits[0].clone();
        let (cr, _) = panel.copy_hits[0].clone();
        assert_eq!(
            panel.hit(sr.x + sr.w / 2, sr.y + sr.h / 2),
            Some(Hit::Speak(0))
        );
        assert_eq!(
            panel.hit(cr.x + cr.w / 2, cr.y + cr.h / 2),
            Some(Hit::Copy(0))
        );

        // 译英：先切回自动模式，中文词典可命中词同样跳过词典，方向为中→英。
        panel.on_click(
            panel.hwnd,
            l.auto_tab.x + l.auto_tab.w / 2,
            l.auto_tab.y + l.auto_tab.h / 2,
        );
        assert!(panel.auto_dir && !panel.model_direct);
        set_input(&panel, "你好");
        query(&mut panel);
        assert!(matches!(panel.result, ResultState::Dict { .. }));
        panel.on_click(
            panel.hwnd,
            l.to_en_tab.x + l.to_en_tab.w / 2,
            l.to_en_tab.y + l.to_en_tab.h / 2,
        );
        assert!(panel.model_direct);
        assert!(!panel.auto_dir);
        assert_eq!(panel.dir, Lang::ZhEn);
        match &panel.result {
            ResultState::Dict { .. } => panic!("译英应跳过内置词典"),
            ResultState::MissingModel { lang } | ResultState::Busy { lang } => {
                assert_eq!(*lang, Lang::ZhEn)
            }
            ResultState::Fallback { lang, .. } => assert_eq!(*lang, Lang::ZhEn),
            other => panic!("译英点击后应立即发起模型翻译，实际 {other:?}"),
        }
        let hint = missing_model_direct_text(Lang::ZhEn);
        assert!(
            hint.contains("设置")
                && hint.contains("查词工具")
                && hint.contains("zh-en")
                && !hint.contains("内置词典未覆盖"),
            "直接翻译缺少模型时提示下载对应模型：{hint}"
        );

        // 切回原有方向按钮：「中 → 英」恢复词典优先并退出直接模型模式。
        panel.on_click(
            panel.hwnd,
            l.zh_en_tab.x + l.zh_en_tab.w / 2,
            l.zh_en_tab.y + l.zh_en_tab.h / 2,
        );
        assert!(!panel.model_direct);
        assert!(!panel.auto_dir);
        assert_eq!(panel.dir, Lang::ZhEn);
        assert!(matches!(panel.result, ResultState::Pending { .. }));
        panel.on_click(
            panel.hwnd,
            l.to_zh_tab.x + l.to_zh_tab.w / 2,
            l.to_zh_tab.y + l.to_zh_tab.h / 2,
        );
        assert!(panel.model_direct);
        panel.on_click(
            panel.hwnd,
            l.auto_tab.x + l.auto_tab.w / 2,
            l.auto_tab.y + l.auto_tab.h / 2,
        );
        assert!(panel.auto_dir && !panel.model_direct, "自动模式应退出直接模型模式");
        unsafe { DestroyWindow(panel.hwnd) };
    }

    /// 近似词卡片：中译英卡片第二行英文字号比中文副文本大一号。
    #[test]
    fn similar_card_english_font_is_one_size_larger() {
        assert_eq!(SIMILAR_EN_FONT, SIMILAR_SUB_FONT + 1);
        assert_eq!(SIMILAR_EN_FONT, 13);
    }
}
