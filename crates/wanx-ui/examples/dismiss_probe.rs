use std::sync::mpsc;
use std::time::{Duration, Instant};
use wanx_ui::win32;
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, EnumWindows, GetClassNameW, GetWindowRect,
    GetWindowThreadProcessId, IsWindowVisible, SW_SHOW, SetForegroundWindow, ShowWindow,
};

fn find_dialog(pid: u32) -> Option<HWND> {
    struct Ctx {
        pid: u32,
        found: Option<HWND>,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> i32 {
        let ctx = unsafe { &mut *(lparam as *mut Ctx) };
        let mut wpid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut wpid) };
        if wpid == ctx.pid && unsafe { IsWindowVisible(hwnd) } != 0 {
            let mut buf = [0u16; 64];
            let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
            let class = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
            if class == "#32770" {
                let mut r: RECT = unsafe { std::mem::zeroed() };
                unsafe { GetWindowRect(hwnd, &mut r) };
                if r.right - r.left > 300 && r.bottom - r.top > 300 {
                    ctx.found = Some(hwnd);
                    return 0;
                }
            }
        }
        1
    }
    let mut ctx = Ctx { pid, found: None };
    unsafe { EnumWindows(Some(cb), &mut ctx as *mut Ctx as LPARAM) };
    ctx.found
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn main() {
    let pid = std::process::id();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let r = win32::pick_color(std::ptr::null_mut(), 0x60a5fa, Some((300, 300)));
        let _ = tx.send(r);
    });

    let mut dialog = None;
    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(100));
        if let Some(h) = find_dialog(pid) {
            dialog = Some(h);
            break;
        }
    }
    let Some(_dialog) = dialog else {
        println!("FAIL: dialog not found");
        return;
    };
    println!("dialog found, activating another window...");

    // 模拟用户点击另一个窗口：先让另一个可见顶层窗口成为前台窗口。
    let class = wide("STATIC");
    let title = wide("probe");
    let other: HWND = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            0x8000_0000 | 0x1000_0000, // WS_POPUP | WS_VISIBLE
            40,
            40,
            200,
            150,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    unsafe {
        ShowWindow(other, SW_SHOW);
        let ok = SetForegroundWindow(other);
        println!("SetForegroundWindow -> {ok}");
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(v) => {
                println!("RESULT after activating other window: {:?}", v);
                break;
            }
            Err(_) if Instant::now() < deadline => continue,
            Err(_) => {
                println!("FAIL: dialog still open");
                break;
            }
        }
    }
    unsafe {
        DestroyWindow(other);
    }
}
