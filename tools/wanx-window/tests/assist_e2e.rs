#![cfg(windows)]
//! 端到端验证：用真实注入输入（SendInput）验证窗口排布、任意拖动、九宫格缩放、
//! 扩展菜单尺寸与动作、结束进程二次确认、安装位置后聚焦资源管理器。
//! 需要真实桌面会话与目标窗口程序，默认忽略，手动运行：
//!   cargo build -p wanx-window --example win_target_helper
//!   WANX_TARGET_EXE=target/debug/examples/win_target_helper.exe \
//!     cargo test -p wanx-window --test assist_e2e -- --ignored --test-threads=1 --nocapture
//! 注意：测试会短暂移动系统光标并注入按键/鼠标事件。

use std::ffi::c_void;
use std::sync::Mutex;
use std::time::Duration;
use wanx_window::geometry::{
    PhysRect, bar_layout, dpi_to_scale, placed_rect, trigger_strip_rect, zone_rects,
};
use wanx_window::{LayoutKind, WindowService, WindowSettings, trigger_from_keys};
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BITMAPINFO, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
    GetDIBits, ReleaseDC, SelectObject,
};
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEINPUT, SendInput,
    VK_CONTROL, VK_F10, VK_F11, VK_MENU,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowW, GWL_EXSTYLE, GetClassNameW, GetForegroundWindow, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, HWND_NOTOPMOST,
    HWND_TOPMOST, IsWindowVisible, PostMessageW, SM_CXSCREEN, SM_CYSCREEN, SPI_GETWORKAREA,
    SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetForegroundWindow, SetProcessDPIAware, SetWindowPos,
    SystemParametersInfoW, WS_EX_LAYERED,
};

/// 同一进程内共享窗口工具静态状态，端到端用例必须串行执行。
static SERIAL: Mutex<()> = Mutex::new(());

fn serial_lock() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn sc(v: i32, s: f32) -> i32 {
    (v as f32 * s).round().max(1.0) as i32
}

struct Helper(std::process::Child);

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_helper() -> (Helper, HWND) {
    let helper = std::env::var("WANX_TARGET_EXE").expect("需要设置 WANX_TARGET_EXE");
    spawn_helper_from(std::path::Path::new(&helper))
}

fn spawn_helper_from(helper: &std::path::Path) -> (Helper, HWND) {
    let child = std::process::Command::new(helper)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("启动目标窗口失败");
    let guard = Helper(child);
    let title = wide("WanxTestTarget");
    let hwnd = (0..40)
        .find_map(|_| {
            wait(100);
            let h = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
            if h.is_null() { None } else { Some(h) }
        })
        .expect("未找到目标窗口");
    wait(250);
    // 将测试目标窗口提到最前，避免被桌面上其它窗口（如正在运行的正式实例）遮挡而点不到。
    unsafe {
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        SetWindowPos(
            hwnd,
            HWND_NOTOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        SetForegroundWindow(hwnd);
    }
    wait(150);
    (guard, hwnd)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wait(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// 按类名查找属于当前测试进程的覆盖层窗口（避免命中同机运行的其它 WanxTools 实例）。
fn find_our_window(class_name: &str) -> HWND {
    struct Ctx {
        pid: u32,
        class: Vec<u16>,
        found: HWND,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> i32 {
        unsafe {
            let ctx = &mut *(lp as *mut Ctx);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == ctx.pid {
                let mut buf = [0u16; 128];
                let n = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
                if n > 0 && buf[..n as usize] == ctx.class[..n as usize] {
                    ctx.found = hwnd;
                    return 0;
                }
            }
        }
        1
    }
    let mut ctx = Ctx {
        pid: std::process::id(),
        class: wide(class_name),
        found: std::ptr::null_mut(),
    };
    unsafe {
        EnumWindows(Some(cb), &mut ctx as *mut Ctx as LPARAM);
    }
    ctx.found
}

/// 以绝对坐标注入鼠标移动（SetCursorPos 不会触发低级鼠标钩子的事件）。
fn move_cursor(x: i32, y: i32) {
    let w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1);
    let h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(1);
    let nx = ((x as i64 * 65535) / (w as i64 - 1).max(1)) as i32;
    let ny = ((y as i64 * 65535) / (h as i64 - 1).max(1)) as i32;
    let mi = MOUSEINPUT {
        dx: nx,
        dy: ny,
        mouseData: 0,
        dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
        time: 0,
        dwExtraInfo: 0,
    };
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi },
    };
    unsafe {
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
}

fn send_mouse(flags: u32) {
    let mi = MOUSEINPUT {
        dx: 0,
        dy: 0,
        mouseData: 0,
        dwFlags: flags,
        time: 0,
        dwExtraInfo: 0,
    };
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi },
    };
    let sent = unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) };
    assert_eq!(sent, 1, "SendInput 失败（鼠标）");
}

fn send_key(vk: u16, up: bool) {
    let ki = KEYBDINPUT {
        wVk: vk,
        wScan: 0,
        dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
        time: 0,
        dwExtraInfo: 0,
    };
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki },
    };
    unsafe {
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
}

fn q(r: &RECT) -> (i32, i32, i32, i32) {
    (r.left, r.top, r.right, r.bottom)
}

fn get_rect(hwnd: HWND) -> RECT {
    let mut rc: RECT = unsafe { std::mem::zeroed() };
    unsafe {
        GetWindowRect(hwnd, &mut rc);
    }
    rc
}

/// 测试使用不与正在运行的正式实例冲突的自定义组合键 Ctrl+Alt+F11。
fn assist_hotkey() -> String {
    trigger_from_keys(&["ctrl".into(), "alt".into(), "f11".into()]).expect("测试快捷键无效")
}

fn press_trigger() {
    send_key(VK_CONTROL, false);
    wait(50);
    send_key(VK_MENU, false);
    wait(50);
    send_key(VK_F11, false);
    wait(140);
}

fn release_trigger() {
    send_key(VK_F11, true);
    wait(50);
    send_key(VK_MENU, true);
    wait(50);
    send_key(VK_CONTROL, true);
    wait(140);
}

#[test]
#[ignore = "需要真实桌面环境与 WANX_TARGET_EXE，手动运行"]
fn assist_drag_and_resize_work() {
    let _serial = serial_lock();
    unsafe {
        SetProcessDPIAware();
    }
    let (_helper, hwnd) = spawn_helper();

    let mut settings = WindowSettings::default();
    settings.arrange_enabled = false;
    settings.assist_enabled = true;
    settings.assist_hotkey = assist_hotkey();
    let svc = WindowService::start(settings).expect("启动窗口服务失败");
    wait(300);

    // ── 任意拖动：按住 Alt+Win 后左键拖动窗口内任意位置 ──
    let r0 = get_rect(hwnd);
    let x0 = r0.left + 120;
    let y0 = r0.top + 90;
    move_cursor(x0, y0);
    wait(120);
    press_trigger();
    send_mouse(MOUSEEVENTF_LEFTDOWN);
    wait(120);
    for i in 1..=10 {
        move_cursor(x0 + i * 9, y0 + i * 4);
        wait(15);
    }
    wait(120);
    send_mouse(MOUSEEVENTF_LEFTUP);
    wait(120);
    release_trigger();
    let r1 = get_rect(hwnd);
    println!("drag: {:?} -> {:?}", q(&r0), q(&r1));
    assert!(
        (r1.left - r0.left - 90).abs() <= 4 && (r1.top - r0.top - 40).abs() <= 4,
        "任意拖动未生效：{:?} -> {:?}",
        q(&r0),
        q(&r1)
    );
    assert_eq!(
        (r1.right - r1.left, r1.bottom - r1.top),
        (r0.right - r0.left, r0.bottom - r0.top),
        "拖动不应改变窗口尺寸"
    );

    // ── 任意缩放：左中区域固定右边，向左拖动左边使窗口变宽 ──
    let r2 = r1;
    let sx = r2.left + 8;
    let sy = r2.top + (r2.bottom - r2.top) / 2;
    move_cursor(sx, sy);
    wait(120);
    press_trigger();
    send_mouse(MOUSEEVENTF_RIGHTDOWN);
    wait(120);
    for i in 1..=10 {
        move_cursor(sx - i * 6, sy);
        wait(15);
    }
    wait(120);
    send_mouse(MOUSEEVENTF_RIGHTUP);
    wait(120);
    release_trigger();
    let r3 = get_rect(hwnd);
    println!("resize: {:?} -> {:?}", q(&r2), q(&r3));
    assert!(
        (r2.left - r3.left - 60).abs() <= 4,
        "左边界缩放未生效：{:?} -> {:?}",
        q(&r2),
        q(&r3)
    );
    assert_eq!(r3.right, r2.right, "左中区域缩放应固定右边");
    assert_eq!(
        (r3.top, r3.bottom),
        (r2.top, r2.bottom),
        "左中区域缩放不应改变上下边界"
    );

    drop(svc);
}

#[test]
#[ignore = "需要真实桌面环境与 WANX_TARGET_EXE，手动运行"]
fn arrange_shift_drag_places_window_and_bar_is_rendered() {
    let _serial = serial_lock();
    unsafe {
        SetProcessDPIAware();
    }
    let (_helper, hwnd) = spawn_helper();

    let mut settings = WindowSettings::default();
    settings.arrange_enabled = true;
    settings.arrange_hotkey = "f10".into();
    settings.assist_enabled = false;
    let svc = WindowService::start(settings.clone()).expect("启动窗口服务失败");
    wait(300);

    let cx = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let cy = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    let monitor = PhysRect::new(0, 0, cx, cy);
    let scale = dpi_to_scale(unsafe { GetDpiForSystem() });
    let layouts: Vec<LayoutKind> = settings.enabled_layouts();
    let strip = trigger_strip_rect(monitor, &layouts, scale);
    let bar = bar_layout(monitor, &layouts, scale);
    let first = bar.thumbs[0];
    assert_eq!(first.kind, LayoutKind::LeftRightEqual);
    let target = zone_rects(first.rect, first.kind)[0].center();
    println!(
        "screen={cx}x{cy} scale={scale} strip={strip:?} bar={:?} target={target:?}",
        bar.bar
    );

    let r0 = get_rect(hwnd);
    let cap_x = r0.left + (r0.right - r0.left) / 2;
    let cap_y = r0.top + 14;
    move_cursor(cap_x, cap_y);
    wait(120);
    send_key(VK_F10, false);
    wait(80);
    send_mouse(MOUSEEVENTF_LEFTDOWN);
    wait(150);
    // 逐步移动到窗口顶部区域（触发感应条展开），再移动到第一个布局的左侧区域。
    let start_x = cap_x;
    let start_y = cap_y;
    let strip_cx = strip.x + strip.w / 2;
    let strip_cy = strip.y + strip.h / 2;
    for i in 1..=12 {
        let t = i as f32 / 12.0;
        move_cursor(
            start_x + ((strip_cx - start_x) as f32 * t) as i32,
            start_y + ((strip_cy - start_y) as f32 * t) as i32,
        );
        wait(18);
    }
    wait(220);
    for i in 1..=8 {
        let t = i as f32 / 8.0;
        move_cursor(
            strip_cx + ((target.0 - strip_cx) as f32 * t) as i32,
            strip_cy + ((target.1 - strip_cy) as f32 * t) as i32,
        );
        wait(18);
    }
    wait(300);
    // 截取屏幕顶部（含排布条）用于人工核对布局示意绘制。
    let shot =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/arrange_bar.bmp");
    capture_bmp(&shot.to_string_lossy(), 0, 0, cx, 300.min(cy));
    send_mouse(MOUSEEVENTF_LEFTUP);
    wait(150);
    send_key(VK_F10, true);
    wait(600);

    let mut work: RECT = unsafe { std::mem::zeroed() };
    unsafe {
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as *mut c_void, 0);
    }
    let work = PhysRect::new(
        work.left,
        work.top,
        work.right - work.left,
        work.bottom - work.top,
    );
    let expect = placed_rect(work, first.kind, 0).expect("计算目标矩形失败");
    let got = get_rect(hwnd);
    println!(
        "work={work:?} expect={expect:?} got=({},{},{},{})",
        got.left,
        got.top,
        got.right - got.left,
        got.bottom - got.top
    );
    assert!(
        (got.left - expect.x).abs() <= 3
            && (got.top - expect.y).abs() <= 3
            && ((got.right - got.left) - expect.w).abs() <= 3
            && ((got.bottom - got.top) - expect.h).abs() <= 3,
        "排布放置结果不符：expect={expect:?}"
    );
    drop(svc);
}

#[test]
#[ignore = "需要真实桌面环境与 WANX_TARGET_EXE，手动运行（会短暂打开资源管理器窗口）"]
fn context_menu_reveal_focuses_explorer() {
    let _serial = serial_lock();
    unsafe {
        SetProcessDPIAware();
    }
    let src = std::env::var("WANX_TARGET_EXE").expect("需要设置 WANX_TARGET_EXE");
    let dir = std::env::temp_dir().join(format!("wanx_reveal_probe_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("创建临时目录失败");
    let helper_exe = dir.join("wanx_win_helper.exe");
    std::fs::copy(&src, &helper_exe).expect("复制辅助程序失败");
    let folder_name = dir.file_name().unwrap().to_string_lossy().to_string();
    let (_helper, hwnd) = spawn_helper_from(&helper_exe);

    let mut settings = WindowSettings::default();
    settings.arrange_enabled = false;
    settings.assist_enabled = true;
    settings.assist_hotkey = assist_hotkey();
    let svc = WindowService::start(settings).expect("启动窗口服务失败");
    wait(250);
    let s = dpi_to_scale(unsafe { GetDpiForSystem() });
    let main_w = sc(176, s);
    let row_h = sc(30, s);
    let pad = sc(6, s);

    let r = get_rect(hwnd);
    let px = r.left + 160;
    let py = r.top + 120;
    move_cursor(px, py);
    wait(120);
    press_trigger();
    send_mouse(MOUSEEVENTF_MIDDLEDOWN);
    wait(100);
    send_mouse(MOUSEEVENTF_MIDDLEUP);
    wait(260);
    let menu = find_our_window("WanxWindowToolMenu");
    assert!(!menu.is_null(), "未找到扩展菜单窗口");
    let mr = get_rect(menu);
    // 第 5 项「安装位置」（主菜单第 5 行）。
    let item_x = mr.left + main_w / 2;
    let item_y = mr.top + pad + 4 * row_h + row_h / 2;
    move_cursor(item_x, item_y);
    wait(200);
    send_mouse(MOUSEEVENTF_LEFTDOWN);
    wait(80);
    send_mouse(MOUSEEVENTF_LEFTUP);
    wait(150);
    release_trigger();

    // 等待资源管理器打开并聚焦。
    let mut fg = std::ptr::null_mut();
    let mut cls = String::new();
    let mut title = String::new();
    for _ in 0..45 {
        wait(100);
        fg = unsafe { GetForegroundWindow() };
        if !fg.is_null() {
            cls = hwnd_class(fg);
            title = hwnd_title(fg);
            if cls == "CabinetWClass" {
                break;
            }
        }
    }
    println!("foreground class={cls} title={title} expect={folder_name}");
    // 关闭测试打开的资源管理器窗口并清理临时目录（先清理再断言，避免失败时遗留窗口）。
    if cls == "CabinetWClass" {
        unsafe {
            PostMessageW(fg, 0x0010, 0, 0);
        }
        wait(400);
    }
    assert_eq!(cls, "CabinetWClass", "安装位置后应将资源管理器切到前台");
    assert!(
        title == folder_name || title.starts_with(&format!("{folder_name} - ")),
        "聚焦的应为定位到目标 exe 所在目录的资源管理器窗口：{title}"
    );
    drop(svc);
    let _ = std::fs::remove_dir_all(&dir);
}

fn hwnd_class(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

fn hwnd_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

#[test]
#[ignore = "需要真实桌面环境与 WANX_TARGET_EXE，手动运行"]
fn context_menu_compact_and_opacity_action() {
    let _serial = serial_lock();
    unsafe {
        SetProcessDPIAware();
    }
    let (_helper, hwnd) = spawn_helper();
    let mut settings = WindowSettings::default();
    settings.arrange_enabled = false;
    settings.assist_enabled = true;
    settings.assist_hotkey = assist_hotkey();
    let svc = WindowService::start(settings).expect("启动窗口服务失败");
    wait(250);
    let s = dpi_to_scale(unsafe { GetDpiForSystem() });
    let main_w = sc(176, s);
    let sub_w = sc(150, s);
    let row_h = sc(30, s);
    let pad = sc(6, s);
    let sub_row_h = sc(24, s);
    let main_h = pad * 2 + 9 * row_h + 2 * sc(9, s);
    let sub_h = pad * 2 + 10 * sub_row_h;
    assert!(sub_h < main_h, "二级菜单应比主菜单更矮");

    let r = get_rect(hwnd);
    let px = r.left + 160;
    let py = r.top + 120;
    move_cursor(px, py);
    wait(120);
    press_trigger();
    send_mouse(MOUSEEVENTF_MIDDLEDOWN);
    wait(100);
    send_mouse(MOUSEEVENTF_MIDDLEUP);
    wait(280);
    let menu = find_our_window("WanxWindowToolMenu");
    assert!(!menu.is_null(), "未找到扩展菜单窗口");
    let m0 = get_rect(menu);
    println!("menu base: {:?}", q(&m0));
    assert_eq!(m0.right - m0.left, main_w, "一级菜单宽度不符");
    assert_eq!(m0.bottom - m0.top, main_h, "主菜单高度不符");

    let mx = m0.left;
    let my = m0.top;
    let op_x = mx + main_w / 2;
    let op_y = my + pad + row_h + row_h / 2;
    move_cursor(op_x, op_y);
    wait(350);
    let m1 = get_rect(menu);
    println!("menu sub: {:?}", q(&m1));
    assert_eq!(
        m1.right - m1.left,
        main_w + sub_w,
        "二级菜单展开后的总宽度不符"
    );
    assert_eq!(
        m1.bottom - m1.top,
        main_h,
        "二级菜单较矮时窗口高度应维持主菜单高度"
    );
    let shot =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/context_menu.bmp");
    capture_bmp(
        &shot.to_string_lossy(),
        (m1.left - 10).max(0),
        (m1.top - 10).max(0),
        main_w + sub_w + 20,
        main_h + 40,
    );

    // 点击二级菜单第一项「不透明」。
    let sub_x = mx + main_w + sub_w / 2;
    let sub_y = my + pad + sub_row_h / 2;
    move_cursor(sub_x, sub_y);
    wait(250);
    send_mouse(MOUSEEVENTF_LEFTDOWN);
    wait(80);
    send_mouse(MOUSEEVENTF_LEFTUP);
    wait(250);
    release_trigger();
    let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as usize };
    assert_ne!(
        ex & WS_EX_LAYERED as usize,
        0,
        "不透明度菜单项应让窗口启用分层属性"
    );
    wait(200);
    let visible = unsafe { IsWindowVisible(menu) };
    assert_eq!(visible, 0, "点击菜单项后菜单应关闭");
    drop(svc);
}

#[test]
#[ignore = "需要真实桌面环境与 WANX_TARGET_EXE，手动运行"]
fn context_menu_kill_requires_confirmation() {
    let _serial = serial_lock();
    unsafe {
        SetProcessDPIAware();
    }
    let (_helper, hwnd) = spawn_helper();
    let mut settings = WindowSettings::default();
    settings.arrange_enabled = false;
    settings.assist_enabled = true;
    settings.assist_hotkey = assist_hotkey();
    let svc = WindowService::start(settings).expect("启动窗口服务失败");
    wait(250);
    let s = dpi_to_scale(unsafe { GetDpiForSystem() });
    let main_w = sc(176, s);
    let row_h = sc(30, s);
    let pad = sc(6, s);
    let sep_h = sc(9, s);
    let main_h = pad * 2 + 9 * row_h + 2 * sep_h;

    let r = get_rect(hwnd);
    let px = r.left + 160;
    let py = r.top + 120;
    move_cursor(px, py);
    wait(120);
    press_trigger();
    send_mouse(MOUSEEVENTF_MIDDLEDOWN);
    wait(100);
    send_mouse(MOUSEEVENTF_MIDDLEUP);
    wait(260);
    let menu = find_our_window("WanxWindowToolMenu");
    assert!(!menu.is_null(), "未找到扩展菜单窗口");
    let m0 = get_rect(menu);
    assert_eq!(m0.right - m0.left, main_w, "一级菜单宽度不符");
    assert_eq!(m0.bottom - m0.top, main_h, "主菜单高度不符");

    // 点击「结束进程」：应进入确认面板而非直接结束进程。
    let kill_local_y = pad + 7 * row_h + sep_h + row_h / 2;
    let click_menu = |mx: i32, my: i32| {
        move_cursor(mx, my);
        wait(160);
        send_mouse(MOUSEEVENTF_LEFTDOWN);
        wait(70);
        send_mouse(MOUSEEVENTF_LEFTUP);
        wait(240);
    };
    click_menu(m0.left + main_w / 2, m0.top + kill_local_y);
    assert_ne!(
        unsafe { IsWindowVisible(menu) },
        0,
        "点击结束进程后应停留在确认面板"
    );
    let confirm_w = sc(224, s);
    let confirm_h = sc(108, s);
    let cm = get_rect(menu);
    println!("confirm: {:?}", q(&cm));
    assert_eq!(cm.right - cm.left, confirm_w, "确认面板宽度不符");
    assert_eq!(cm.bottom - cm.top, confirm_h, "确认面板高度不符");
    assert!(
        unsafe { FindWindowW(std::ptr::null(), wide("WanxTestTarget").as_ptr()) }
            != std::ptr::null_mut(),
        "未确认前不应结束目标进程"
    );
    let shot = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/tmp/context_confirm.bmp");
    capture_bmp(
        &shot.to_string_lossy(),
        (cm.left - 10).max(0),
        (cm.top - 10).max(0),
        confirm_w + 20,
        confirm_h + 20,
    );

    // 取消：返回主菜单，目标进程仍存活。
    let cpad = sc(12, s);
    let cgap = sc(8, s);
    let btn_h = sc(30, s);
    let btn_w = (confirm_w - 2 * cpad - cgap) / 2;
    let btn_y = cm.top + confirm_h - cpad - btn_h + btn_h / 2;
    let cancel_x = cm.left + cpad + btn_w / 2;
    click_menu(cancel_x, btn_y);
    let back = get_rect(menu);
    assert_ne!(unsafe { IsWindowVisible(menu) }, 0, "取消后应回到主菜单");
    assert_eq!(back.right - back.left, main_w, "取消后应恢复主菜单宽度");
    assert_eq!(back.bottom - back.top, main_h, "取消后应恢复主菜单高度");

    // 再次点击「结束进程」，然后点击确认按钮。
    click_menu(back.left + main_w / 2, back.top + kill_local_y);
    let cm2 = get_rect(menu);
    assert_eq!(cm2.right - cm2.left, confirm_w, "确认面板未重新打开");
    let kill_x = cm2.left + cpad + btn_w + cgap + btn_w / 2;
    click_menu(kill_x, btn_y);
    release_trigger();

    let mut gone = false;
    for _ in 0..30 {
        wait(100);
        let h = unsafe { FindWindowW(std::ptr::null(), wide("WanxTestTarget").as_ptr()) };
        if h.is_null() {
            gone = true;
            break;
        }
    }
    assert!(gone, "确认结束进程后目标窗口应消失");
    assert_eq!(unsafe { IsWindowVisible(menu) }, 0, "确认后菜单应关闭");
    drop(svc);
}

fn capture_bmp(path: &str, x: i32, y: i32, w: i32, h: i32) {
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        let mem = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp);
        BitBlt(mem, 0, 0, w, h, screen, x, y, 0x00CC_0020);
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize =
            std::mem::size_of::<windows_sys::Win32::Graphics::Gdi::BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = 0;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let lines = GetDIBits(
            mem,
            bmp,
            0,
            h as u32,
            buf.as_mut_ptr() as *mut c_void,
            &mut bmi,
            0,
        );
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
        ReleaseDC(std::ptr::null_mut(), screen);
        assert!(lines > 0, "GetDIBits 失败：{lines}");
        let mut out = Vec::with_capacity(54 + buf.len());
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&((54 + buf.len()) as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&w.to_le_bytes());
        out.extend_from_slice(&h.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(buf.len() as u32).to_le_bytes());
        out.extend_from_slice(&0i32.to_le_bytes());
        out.extend_from_slice(&0i32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&buf);
        std::fs::write(path, out).expect("写入截图失败");
    }
}
