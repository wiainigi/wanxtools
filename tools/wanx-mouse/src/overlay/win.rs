//! 透明点击穿透叠加层窗口 + D3D11 / Direct2D / DirectComposition 渲染线程。

use super::paint::{
    DrawScratch, HighlightBrushCache, OrbBrushCache, Painter, create_round_stroke,
    create_text_formats, draw_scene,
};
use super::scene::Scene;
use super::{OverlayInput, OverlayShared};
use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::ptr;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread::JoinHandle;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_MULTI_THREADED,
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1DeviceContext, ID2D1Factory1, ID2D1RenderTarget,
    ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
    D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};
use windows::core::Interface;
use windows_sys::Win32::Foundation::{GetLastError, HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, HMENU, HTTRANSPARENT,
    HWND_TOPMOST, LWA_ALPHA, MA_NOACTIVATE, MSG, MsgWaitForMultipleObjects, PM_REMOVE,
    PeekMessageW, QS_ALLINPUT, RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SetLayeredWindowAttributes, SetWindowPos, ShowWindow, TranslateMessage, WM_APP,
    WM_ERASEBKGND, WM_MOUSEACTIVATE, WM_NCHITTEST, WM_QUIT, WNDCLASSEXW, WS_CLIPSIBLINGS,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

pub(crate) const WM_APP_WAKE: u32 = WM_APP + 1;
const WM_APP_STOP: u32 = WM_APP + 2;
const WAIT_TIMEOUT: u32 = 258;
const INFINITE: u32 = 0xFFFF_FFFF;
const ERROR_CLASS_ALREADY_EXISTS: u32 = 1410;
const CLASS_NAME: &str = "WanxMouseOverlayWindow";
/// 视觉特效全部结束且无交互后，延迟释放全屏交换链与图形设备的秒数。
const IDLE_RELEASE_SECS: f64 = 30.0;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub(crate) fn spawn(shared: Arc<OverlayShared>) -> Result<JoinHandle<()>, String> {
    let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), String>>(1);
    let join = std::thread::Builder::new()
        .name("wanx-mouse-overlay".into())
        .spawn(move || {
            if let Err(e) = thread_main(shared.clone(), init_tx.clone()) {
                let _ = init_tx.send(Err(e.clone()));
                eprintln!("[WanxTools] 鼠标工具：叠加层已停止（{e}）");
            }
            shared.set_hwnd(0);
        })
        .map_err(|e| format!("无法启动鼠标叠加层线程：{e}"))?;
    match init_rx.recv() {
        Ok(Ok(())) => Ok(join),
        Ok(Err(e)) => {
            let _ = join.join();
            Err(e)
        }
        Err(_) => {
            let _ = join.join();
            Err("鼠标叠加层线程异常退出".into())
        }
    }
}

fn monitor_metrics() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        )
    }
}

/// 叠加层窗口矩形：相对虚拟屏幕四边各内缩 1px。
/// 铺满整屏的顶层窗口会被 Windows 判定为“全屏应用”，从而自动开启请勿打扰；
/// 内缩 1px 可避开该判定，实际只裁掉屏幕最外侧 1 像素宽的绘制区域。
fn overlay_rect() -> (i32, i32, i32, i32) {
    let (x, y, w, h) = monitor_metrics();
    ((x + 1), (y + 1), (w - 2).max(1), (h - 2).max(1))
}

fn system_dpi_scale() -> f32 {
    let dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForSystem() };
    if dpi == 0 {
        1.0
    } else {
        (dpi as f32 / 96.0).clamp(1.0, 4.0)
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: *mut c_void,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match msg {
            WM_NCHITTEST => return HTTRANSPARENT as LRESULT,
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
            WM_ERASEBKGND => return 1,
            WM_APP_STOP => return 0,
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

fn create_window() -> Result<*mut c_void, String> {
    let (x, y, w, h) = overlay_rect();
    unsafe {
        let hinstance = GetModuleHandleW(ptr::null());
        let class = wide(CLASS_NAME);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance as HINSTANCE,
            hIcon: ptr::null_mut(),
            hCursor: ptr::null_mut(),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: class.as_ptr(),
            hIconSm: ptr::null_mut(),
        };
        if RegisterClassExW(&wc) == 0 {
            let err = GetLastError();
            if err != ERROR_CLASS_ALREADY_EXISTS {
                return Err(format!("注册叠加层窗口类失败（Win32 错误 {err}）"));
            }
        }
        let title = wide("WanxTools Mouse Overlay");
        // 顶层窗口要真正穿透点击，必须同时具备 WS_EX_LAYERED | WS_EX_TRANSPARENT；
        // 仅靠 WM_NCHITTEST 返回 HTTRANSPARENT 只对同线程窗口生效。
        let ex_style = WS_EX_TOPMOST
            | WS_EX_TOOLWINDOW
            | WS_EX_NOACTIVATE
            | WS_EX_NOREDIRECTIONBITMAP
            | WS_EX_LAYERED
            | WS_EX_TRANSPARENT;
        let hwnd = CreateWindowExW(
            ex_style,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_CLIPSIBLINGS,
            x,
            y,
            w,
            h,
            ptr::null_mut(),
            ptr::null_mut::<c_void>() as HMENU,
            hinstance as HINSTANCE,
            ptr::null(),
        );
        if hwnd.is_null() {
            return Err(format!(
                "创建叠加层窗口失败（Win32 错误 {}）",
                GetLastError()
            ));
        }
        // 分层窗口必须设置 LWA_ALPHA 才会被 DWM 合成；255 表示不对内容附加整体透明度，
        // 画面透明度仍由 Direct2D 交换链的预乘 Alpha 决定。
        if SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA) == 0 {
            let err = GetLastError();
            DestroyWindow(hwnd);
            return Err(format!("设置叠加层穿透属性失败（Win32 错误 {err}）"));
        }
        Ok(hwnd)
    }
}

struct Gfx {
    _width: u32,
    _height: u32,
    _device: ID3D11Device,
    _context: ID3D11DeviceContext,
    d2d_factory: ID2D1Factory1,
    d2d_ctx: ID2D1DeviceContext,
    swap_chain: IDXGISwapChain1,
    target: Option<ID2D1Bitmap1>,
    _comp_device: IDCompositionDevice,
    _comp_target: IDCompositionTarget,
    _comp_visual: IDCompositionVisual,
    brush: ID2D1SolidColorBrush,
    stroke: ID2D1StrokeStyle,
    text_left: Option<IDWriteTextFormat>,
    text_right: Option<IDWriteTextFormat>,
    _dwrite: Option<IDWriteFactory>,
    /// 荧光笔柔光渐变画刷缓存。
    hl_brush: RefCell<HighlightBrushCache>,
    /// 光球径向渐变画刷缓存。
    orb_brush: RefCell<OrbBrushCache>,
    /// 逐帧绘制复用缓冲（轨迹采样与粒子列表）。
    scratch: DrawScratch,
}

impl Gfx {
    fn new(hwnd: *mut c_void, width: u32, height: u32, scale: f32) -> Result<Self, String> {
        let map = |stage: &str, e: windows::core::Error| format!("{stage}：{e}");
        unsafe {
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                windows::Win32::Foundation::HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[
                    D3D_FEATURE_LEVEL_11_1,
                    D3D_FEATURE_LEVEL_11_0,
                    D3D_FEATURE_LEVEL_10_1,
                ]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map_err(|e| map("创建 D3D11 设备失败", e))?;
            let device = device.ok_or_else(|| "创建 D3D11 设备失败：返回空设备".to_string())?;
            let context = context.ok_or_else(|| "创建 D3D11 设备失败：返回空上下文".to_string())?;

            let dxgi_device: IDXGIDevice =
                device.cast().map_err(|e| map("获取 DXGI 设备失败", e))?;
            let adapter = dxgi_device
                .GetAdapter()
                .map_err(|e| map("获取显卡适配器失败", e))?;
            let dxgi_factory: IDXGIFactory2 = adapter
                .GetParent()
                .map_err(|e| map("获取 DXGI 工厂失败", e))?;

            let d2d_factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None)
                    .map_err(|e| map("创建 Direct2D 工厂失败", e))?;
            let d2d_device = d2d_factory
                .CreateDevice(&dxgi_device)
                .map_err(|e| map("创建 Direct2D 设备失败", e))?;
            let d2d_ctx = d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| map("创建 Direct2D 上下文失败", e))?;
            d2d_ctx.SetDpi(96.0, 96.0);
            d2d_ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width,
                Height: height,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
            };
            let swap_chain = dxgi_factory
                .CreateSwapChainForComposition(&device, &desc, None)
                .map_err(|e| map("创建透明交换链失败", e))?;

            let comp_device: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)
                .map_err(|e| map("创建 DirectComposition 设备失败", e))?;
            let comp_target = comp_device
                .CreateTargetForHwnd(HWND(hwnd), false)
                .map_err(|e| map("创建合成目标失败", e))?;
            let comp_visual = comp_device
                .CreateVisual()
                .map_err(|e| map("创建合成视觉失败", e))?;
            comp_visual
                .SetContent(&swap_chain)
                .map_err(|e| map("绑定交换链失败", e))?;
            comp_target
                .SetRoot(&comp_visual)
                .map_err(|e| map("设置合成根节点失败", e))?;
            comp_device.Commit().map_err(|e| map("提交合成失败", e))?;

            let rt: &ID2D1RenderTarget = &d2d_ctx;
            let brush = rt
                .CreateSolidColorBrush(
                    &D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.0,
                    },
                    None,
                )
                .map_err(|e| map("创建画刷失败", e))?;
            let stroke = create_round_stroke(&d2d_factory)
                .ok_or_else(|| "创建圆头描边样式失败".to_string())?;

            let dwrite: Option<IDWriteFactory> =
                DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok();
            let (text_left, text_right) = match &dwrite {
                Some(f) => match create_text_formats(f, scale) {
                    Some((l, r)) => (Some(l), Some(r)),
                    None => (None, None),
                },
                None => (None, None),
            };

            let mut gfx = Self {
                _width: width,
                _height: height,
                _device: device,
                _context: context,
                d2d_factory,
                d2d_ctx,
                swap_chain,
                target: None,
                _comp_device: comp_device,
                _comp_target: comp_target,
                _comp_visual: comp_visual,
                brush,
                stroke,
                text_left,
                text_right,
                _dwrite: dwrite,
                hl_brush: RefCell::new(HighlightBrushCache::new()),
                orb_brush: RefCell::new(OrbBrushCache::new()),
                scratch: DrawScratch::default(),
            };
            gfx.bind_target()?;
            Ok(gfx)
        }
    }

    unsafe fn bind_target(&mut self) -> Result<(), String> {
        unsafe {
            let surface: IDXGISurface = self
                .swap_chain
                .GetBuffer(0)
                .map_err(|e| format!("获取交换链后备缓冲失败：{e}"))?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: ManuallyDrop::new(None),
            };
            let target = self
                .d2d_ctx
                .CreateBitmapFromDxgiSurface(&surface, Some(&props))
                .map_err(|e| format!("创建 Direct2D 后备位图失败：{e}"))?;
            self.d2d_ctx.SetTarget(&target);
            self.target = Some(target);
            Ok(())
        }
    }

    fn render(&mut self, scene: &Scene) {
        unsafe {
            self.d2d_ctx.BeginDraw();
            self.d2d_ctx.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
            {
                let rt: &ID2D1RenderTarget = &self.d2d_ctx;
                let painter = Painter {
                    rt,
                    factory: &self.d2d_factory,
                    brush: &self.brush,
                    round_stroke: &self.stroke,
                    text_left: self.text_left.as_ref(),
                    text_right: self.text_right.as_ref(),
                    hl_cache: &self.hl_brush,
                    orb_cache: &self.orb_brush,
                };
                draw_scene(&painter, scene, &mut self.scratch);
            }
            let _ = self.d2d_ctx.EndDraw(None, None);
            let _ = self.swap_chain.Present(1, DXGI_PRESENT(0));
        }
    }
}

/// 估算当前叠加层图形资源占用：两块全屏交换链后备缓冲 + D3D11/Direct2D/DirectComposition 设备与管线。
fn gfx_memory_estimate(metrics: (i32, i32, i32, i32)) -> u64 {
    let (_, _, w, h) = metrics;
    let pixels = (w.max(1) as u64).saturating_mul(h.max(1) as u64);
    pixels.saturating_mul(4).saturating_mul(2) + 28 * 1024 * 1024
}

/// 释放全屏交换链、D3D11/Direct2D/DirectComposition 资源并隐藏叠加层窗口。
fn release_overlay(hwnd: *mut c_void, gfx: &mut Option<Gfx>, shown: &mut bool) {
    if *shown {
        unsafe {
            ShowWindow(hwnd, SW_HIDE);
        }
        *shown = false;
    }
    let _ = gfx.take();
}

/// 按需创建图形资源并显示叠加层窗口。
fn ensure_overlay(
    hwnd: *mut c_void,
    gfx: &mut Option<Gfx>,
    shown: &mut bool,
    metrics: (i32, i32, i32, i32),
    scale: f32,
) -> Result<(), String> {
    if !*shown {
        let (x, y, w, h) = metrics;
        unsafe {
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        *shown = true;
    }
    if gfx.is_none() {
        let (_, _, w, h) = metrics;
        match Gfx::new(hwnd, w.max(1) as u32, h.max(1) as u32, scale) {
            Ok(g) => *gfx = Some(g),
            Err(e) => {
                // 创建失败时恢复隐藏状态，避免留下空窗口。
                unsafe {
                    ShowWindow(hwnd, SW_HIDE);
                }
                *shown = false;
                return Err(e);
            }
        }
    }
    Ok(())
}

fn thread_main(
    shared: Arc<OverlayShared>,
    init_tx: mpsc::SyncSender<Result<(), String>>,
) -> Result<(), String> {
    let hwnd = create_window()?;
    let mut current_metrics = overlay_rect();
    let mut scale = system_dpi_scale();
    let initial_settings = shared.take_pending_settings().unwrap_or_default();

    // 启动时不创建 D3D/D2D/DirectComposition 与全屏交换链，仅保留隐藏的
    // 点击穿透窗口用于接收唤醒消息；首次需要显示视觉特效时再按需创建。
    let mut gfx: Option<Gfx> = None;
    let mut shown = false;
    let mut scene = Scene::new(
        initial_settings,
        current_metrics.0,
        current_metrics.1,
        current_metrics.2 as f32,
        current_metrics.3 as f32,
        scale,
    );
    shared.set_hwnd(hwnd as isize);
    let _ = init_tx.send(Ok(()));

    let mut dirty = false;
    let mut last_paused = scene.paused;
    let mut idle_since: Option<f64> = None;
    let mut inputs: Vec<(f64, OverlayInput)> = Vec::new();
    loop {
        if shared.stop_requested() {
            break;
        }
        let metrics = overlay_rect();
        if metrics != current_metrics {
            current_metrics = metrics;
            release_overlay(hwnd, &mut gfx, &mut shown);
            let (nx, ny, nw, nh) = metrics;
            unsafe {
                SetWindowPos(hwnd, HWND_TOPMOST, nx, ny, nw, nh, SWP_NOACTIVATE);
            }
            scale = system_dpi_scale();
            scene.set_viewport(nx, ny, nw as f32, nh as f32, scale);
            idle_since = None;
            dirty = true;
        }

        if let Some(settings) = shared.take_pending_settings() {
            scene.update_settings(settings);
            dirty = true;
        }
        let paused = shared.is_paused();
        if paused != last_paused {
            scene.set_paused(paused);
            last_paused = paused;
            dirty = true;
        }
        shared.take_input(&mut inputs);
        if !inputs.is_empty() {
            idle_since = None;
        }
        for (ts, input) in inputs.drain(..) {
            match input {
                OverlayInput::Move { x, y } => scene.push_move(x, y, ts),
                OverlayInput::ButtonDown { button, x, y } => {
                    scene.push_button_down(button, x, y, ts)
                }
                OverlayInput::Osd {
                    kind,
                    value,
                    muted,
                    monitor,
                } => scene.push_osd(kind, value, muted, monitor, ts),
                OverlayInput::Find { x, y } => scene.push_find(x, y, ts),
            }
            dirty = true;
        }
        shared.clear_wake_pending();
        if shared.stop_requested() {
            break;
        }
        // 清标记后再次确认，避免漏掉清标记前已入队的新事件。
        if !shared.input_is_empty() {
            continue;
        }

        let now = super::now_secs();
        scene.advance(now);
        let continuous = scene.needs_continuous();
        let visuals_active = shared.visuals_active();
        // 荧光笔是随光标持久显示的视觉；开启且光标已就位时保留叠加层，避免改变观感。
        let persistent_cursor =
            !scene.paused && scene.settings.highlighter_enabled && scene.cursor.is_some();
        let want_visible = visuals_active && !scene.paused && (continuous || persistent_cursor);

        if !visuals_active || scene.paused {
            // 全部视觉特效关闭或进入全屏暂停：立即释放图形资源。
            release_overlay(hwnd, &mut gfx, &mut shown);
            idle_since = None;
            dirty = false;
        } else if dirty && want_visible {
            if let Err(e) = ensure_overlay(hwnd, &mut gfx, &mut shown, current_metrics, scale) {
                release_overlay(hwnd, &mut gfx, &mut shown);
                unsafe {
                    DestroyWindow(hwnd);
                }
                return Err(e);
            }
        }

        if dirty && gfx.is_some() {
            if let Some(g) = gfx.as_mut() {
                g.render(&scene);
            }
            dirty = false;
        }
        shared.set_gfx_bytes(if gfx.is_some() {
            gfx_memory_estimate(current_metrics)
        } else {
            0
        });

        if want_visible {
            idle_since = None;
        } else if gfx.is_some() {
            let _ = *idle_since.get_or_insert(now);
        } else {
            idle_since = None;
        }

        let timeout = if continuous {
            4
        } else if let Some(since) = idle_since {
            let remain = IDLE_RELEASE_SECS - (super::now_secs() - since);
            if remain <= 0.0 {
                release_overlay(hwnd, &mut gfx, &mut shown);
                idle_since = None;
                INFINITE
            } else {
                (remain * 1000.0).ceil().max(1.0) as u32
            }
        } else {
            INFINITE
        };
        let wait = unsafe { MsgWaitForMultipleObjects(0, ptr::null(), 0, timeout, QS_ALLINPUT) };
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        loop {
            let has = unsafe { PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) };
            if has == 0 {
                break;
            }
            if msg.message == WM_QUIT {
                shared.request_stop();
                break;
            }
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if wait == WAIT_TIMEOUT {
            if continuous {
                dirty = true;
            } else if idle_since.is_some_and(|since| super::now_secs() - since >= IDLE_RELEASE_SECS)
            {
                release_overlay(hwnd, &mut gfx, &mut shown);
                idle_since = None;
                shared.set_gfx_bytes(0);
            }
        }
    }

    release_overlay(hwnd, &mut gfx, &mut shown);
    unsafe {
        DestroyWindow(hwnd);
    }
    Ok(())
}
