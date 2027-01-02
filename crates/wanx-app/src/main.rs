//! WanxTools 主进程（Rust + GPUI）。
//!
//! 架构：
//! - 无边框窗口 + 自实现顶栏；全局界面与元素统一 8px 圆角；
//! - 主进程持有全局键盘钩子；启用的工具挂载到主进程，带快捷键的工具注册到钩子路由；
//! - 全部配置（系统 / 主题 / 每个工具）保存在单个 config.json 中；
//! - 工具按启用状态在主进程内挂载或销毁，不使用独立进程。

// Windows GUI 子系统：启动时不额外弹出控制台（CMD）窗口。
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod host;
mod hotkey_def_editor;
mod hotkey_defs_popup;
mod settings_view;
mod tool_memory;
mod tray;

use gpui::{
    App, AppContext, Bounds, KeyBinding, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use gpui_platform::application;
use host::{HostEvent, HostWindows, SETTINGS_HEIGHT, SETTINGS_WIDTH};
use settings_view::SettingsView;
use std::sync::mpsc;
use std::time::Duration;
use wanx_core::{Config, ConfigSaver, parse_hotkey};
use wanx_hotkey::{HookEvent, HotkeyHook};
use wanx_launcher::LauncherCommand;
use wanx_launcher::view::{
    Confirm, Dismiss, MoveDown, MoveLeft, MoveRight, MoveUp, NextTab, PrevTab, QuickLaunch1,
    QuickLaunch2, QuickLaunch3, QuickLaunch4, QuickLaunch5, QuickLaunch6, QuickLaunch7,
    QuickLaunch8, QuickLaunch9,
};
use wanx_ui::input::{
    Backspace, Copy, Cut, Delete, End, Home, Left, Paste, Right, SelectAll, SelectLeft,
    SelectRight, SelectToEnd, SelectToHome, ShowCharacterPalette,
};
use wanx_ui::{Palette, win32};

/// 前台为 WanxTools 自有窗口时暂时撤销键盘原始输入。
///
/// Windows 在本进程注册了键盘 Raw Input 且自有窗口位于前台时，会跳过本进程的
/// `WH_KEYBOARD_LL` 钩子（Win+V 替换、全局热键等会失效）。后台线程通过
/// `EVENT_SYSTEM_FOREGROUND` 系统事件（而非轮询）感知前台切换，前台属于本进程时
/// 暂停键盘 Raw Input，离开后恢复；剪贴板面板抢前台前也会主动暂停。
/// 事件驱动在空闲时零 CPU 占用（原实现为 50ms 轮询线程，每秒约 20 次唤醒），
/// 且前台切换的响应延迟更低；钩子注册失败时回退为轮询以保持行为一致。
#[cfg(target_os = "windows")]
fn spawn_foreground_raw_input_watch() {
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, EVENT_SYSTEM_FOREGROUND, GetForegroundWindow, GetMessageW,
        GetWindowThreadProcessId, MSG, WINEVENT_OUTOFCONTEXT,
    };

    static PAUSED: AtomicBool = AtomicBool::new(false);

    /// 前台窗口属于本进程则暂停键盘 Raw Input，离开后恢复（按状态去重，仅在变化时调用）。
    fn sync_foreground_state() {
        let self_foreground = unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() {
                false
            } else {
                let mut pid = 0u32;
                GetWindowThreadProcessId(fg, &mut pid);
                pid == std::process::id()
            }
        };
        if PAUSED.swap(self_foreground, Ordering::Relaxed) != self_foreground {
            wanx_keymap::set_keyboard_raw_input_enabled(!self_foreground);
        }
    }

    /// `EVENT_SYSTEM_FOREGROUND` 回调：任何前台窗口切换都会触发。
    unsafe extern "system" fn on_foreground(
        _hook: HWINEVENTHOOK,
        _event: u32,
        _hwnd: HWND,
        _id_object: i32,
        _id_child: i32,
        _thread: u32,
        _time: u32,
    ) {
        sync_foreground_state();
    }

    let _ = std::thread::Builder::new()
        .name("wanx-foreground-raw-input".into())
        .spawn(move || {
            // 启动时先同步一次初始状态（例如开机自启后直接被唤起主窗口的场景）。
            sync_foreground_state();
            let hook = unsafe {
                SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    std::ptr::null_mut(),
                    Some(on_foreground),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                )
            };
            if !hook.is_null() {
                // 事件驱动：WINEVENT_OUTOFCONTEXT 回调经本线程消息循环投递，
                // GetMessageW 无消息时阻塞，空闲零唤醒。
                unsafe {
                    let mut msg: MSG = std::mem::zeroed();
                    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                        DispatchMessageW(&msg);
                    }
                }
            } else {
                // 钩子注册失败（理论上仅系统资源耗尽）：回退 50ms 轮询，行为不变。
                loop {
                    sync_foreground_state();
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        });
}

/// 主循环固定节拍源：由独立休眠线程按 16ms / 10ms 推进节拍并异步唤醒主线程。
/// 相比每轮向后台执行器申请一次性定时器，避免反复创建 / 销毁系统线程池定时器
/// 以及多一次线程池回调切换的开销。
struct MainTicker {
    state: std::sync::Arc<std::sync::Mutex<TickState>>,
    fast: std::sync::Arc<std::sync::atomic::AtomicBool>,
    seen: u64,
}

struct TickState {
    seq: u64,
    waker: Option<std::task::Waker>,
}

impl MainTicker {
    fn spawn() -> Self {
        let state = std::sync::Arc::new(std::sync::Mutex::new(TickState {
            seq: 0,
            waker: None,
        }));
        let fast = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let thread_state = state.clone();
        let thread_fast = fast.clone();
        let _ = std::thread::Builder::new()
            .name("wanx-main-ticker".into())
            .spawn(move || {
                loop {
                    use std::sync::atomic::Ordering;
                    let ms = if thread_fast.load(Ordering::Relaxed) {
                        10
                    } else {
                        16
                    };
                    std::thread::sleep(Duration::from_millis(ms));
                    let waker = {
                        let mut st = thread_state.lock().unwrap_or_else(|e| e.into_inner());
                        st.seq = st.seq.wrapping_add(1);
                        st.waker.take()
                    };
                    if let Some(waker) = waker {
                        waker.wake();
                    }
                }
            });
        Self {
            state,
            fast,
            seen: 0,
        }
    }

    fn set_fast(&self, fast: bool) {
        self.fast.store(fast, std::sync::atomic::Ordering::Relaxed);
    }
}

impl std::future::Future for MainTicker {
    type Output = ();

    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<()> {
        let this = self.get_mut();
        let mut st = this.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.seq != this.seen {
            this.seen = st.seq;
            std::task::Poll::Ready(())
        } else {
            st.waker = Some(cx.waker().clone());
            std::task::Poll::Pending
        }
    }
}

fn main() {
    // 会话内单例：已有实例运行时静默退出，不做任何提示，也不触发配置/钩子/托盘初始化。
    if !win32::acquire_single_instance_lock() {
        return;
    }
    let config = Config::load();
    // 配置要求以管理员身份启动且当前未提权：释放单实例锁并以管理员身份重启自身；
    // 用户取消 UAC 或启动失败时重新获取锁并继续普通启动。
    if config.general.run_as_admin && !wanx_core::autostart::is_elevated() {
        if let Ok(exe) = std::env::current_exe() {
            win32::release_single_instance_lock();
            match win32::launch_elevated(&exe.to_string_lossy()) {
                Ok(()) => return,
                Err(e) => {
                    eprintln!("[WanxTools] 以管理员身份启动失败：{e}");
                    if !win32::acquire_single_instance_lock() {
                        return;
                    }
                }
            }
        }
    }
    // 应用缓存位置：默认运行目录的 cache；旧版配置目录缓存会自动迁移一次。
    config.init_cache();
    // 同步开机启动项：普通模式写注册表 Run 项，管理员模式写最高权限计划任务。
    if let Err(e) =
        wanx_core::autostart::apply(config.general.auto_start, config.general.run_as_admin)
    {
        eprintln!("[WanxTools] 同步开机启动项失败：{e}");
    }
    let hook = match HotkeyHook::start() {
        Ok(h) => h,
        Err(e) => {
            eprintln!("[WanxTools] 键盘钩子启动失败：{e}");
            return;
        }
    };
    let initial_routes: Vec<_> = config
        .active_shortcuts()
        .into_iter()
        .filter_map(|(s, id)| parse_hotkey(&s).ok().map(|h| (h, id)))
        .collect();
    hook.set_routes(initial_routes);
    // 截图快捷键在键盘钩子线程内直接投递到截图引擎，避免主循环轮询延迟。
    hook.set_fast_hook(std::sync::Arc::new(|tool_id| {
        if tool_id == wanx_shot::TOOL_ID {
            wanx_shot::trigger_fast();
            true
        } else if tool_id == wanx_shot::TRANSLATE_TOOL_ID {
            wanx_shot::trigger_fast_translate();
            true
        } else if tool_id == wanx_shot::QUICK_PIN_TOOL_ID {
            wanx_shot::trigger_fast_quick_pin();
            true
        } else if tool_id == wanx_shot::FILE_PIN_TOOL_ID {
            wanx_shot::trigger_fast_file_pin();
            true
        } else if tool_id == wanx_shot::LAST_PIN_TOOL_ID {
            wanx_shot::trigger_fast_last_pin();
            true
        } else if tool_id == wanx_shot::ANNOTATION_TOOL_ID {
            wanx_shot::trigger_fast_annotation();
            true
        } else if tool_id == wanx_shot::TRANSLATE_PANEL_TOOL_ID {
            wanx_shot::trigger_fast_translate_panel();
            true
        } else {
            false
        }
    }));
    let routes = hook.routes();

    // 前台为自有窗口时暂停键盘 Raw Input，避免系统跳过本进程的低级键盘钩子。
    #[cfg(target_os = "windows")]
    spawn_foreground_raw_input_watch();

    let (tx, rx) = mpsc::channel::<HostEvent>();
    let (launcher_tx, launcher_rx) = mpsc::channel::<LauncherCommand>();
    let saver = ConfigSaver::spawn();
    let windows = HostWindows::default();
    let start_minimized = config.general.start_minimized;
    let close_to_tray = config.general.close_to_tray;
    let show_tray_icon = config.general.show_tray_icon;
    // 托盘图标线程：图标与窗口/托盘共用 exe 嵌入的 Logo 资源。
    tray::start(tx.clone(), show_tray_icon);

    application().run(move |cx: &mut App| {
        let secondary = |keys: &str, action: Box<dyn gpui::Action>| {
            KeyBinding::load(keys, action, None, false, None, cx).expect("invalid key binding")
        };
        cx.bind_keys([
            KeyBinding::new("backspace", Backspace, None),
            KeyBinding::new("delete", Delete, None),
            KeyBinding::new("left", Left, None),
            KeyBinding::new("right", Right, None),
            KeyBinding::new("shift-left", SelectLeft, None),
            KeyBinding::new("shift-right", SelectRight, None),
            secondary("secondary-a", Box::new(SelectAll)),
            secondary("secondary-v", Box::new(Paste)),
            secondary("secondary-c", Box::new(Copy)),
            secondary("secondary-x", Box::new(Cut)),
            KeyBinding::new("home", Home, None),
            KeyBinding::new("end", End, None),
            KeyBinding::new("shift-home", SelectToHome, None),
            KeyBinding::new("shift-end", SelectToEnd, None),
            KeyBinding::new("ctrl-shift-space", ShowCharacterPalette, None),
            // 启动器导航与确认；设置界面不监听这些动作
            KeyBinding::new("up", MoveUp, None),
            KeyBinding::new("down", MoveDown, None),
            KeyBinding::new("enter", Confirm, None),
            KeyBinding::new("escape", Dismiss, None),
            KeyBinding::new("tab", NextTab, None),
            KeyBinding::new("shift-tab", PrevTab, None),
            // 左右方向键：无上下文绑定后注册，优先级高于输入框的 Left/Right；
            // 仅启动器「快速启动」选项卡注册对应处理器，其余场景自动回落到输入框光标移动。
            KeyBinding::new("left", MoveLeft, None),
            KeyBinding::new("right", MoveRight, None),
            // 当前选项卡列表项 Ctrl+1-9：绑定到启动器上下文，避免中文输入法选字（裸数字）误触发。
            KeyBinding::new("ctrl-1", QuickLaunch1, Some("WanxLauncher")),
            KeyBinding::new("ctrl-2", QuickLaunch2, Some("WanxLauncher")),
            KeyBinding::new("ctrl-3", QuickLaunch3, Some("WanxLauncher")),
            KeyBinding::new("ctrl-4", QuickLaunch4, Some("WanxLauncher")),
            KeyBinding::new("ctrl-5", QuickLaunch5, Some("WanxLauncher")),
            KeyBinding::new("ctrl-6", QuickLaunch6, Some("WanxLauncher")),
            KeyBinding::new("ctrl-7", QuickLaunch7, Some("WanxLauncher")),
            KeyBinding::new("ctrl-8", QuickLaunch8, Some("WanxLauncher")),
            KeyBinding::new("ctrl-9", QuickLaunch9, Some("WanxLauncher")),
        ]);

        // ── 主设置窗口：无边框 + 自绘顶栏 ──
        let settings_bounds =
            Bounds::centered(None, size(px(SETTINGS_WIDTH), px(SETTINGS_HEIGHT)), cx);
        let win_settings = windows.clone();
        let tx_settings = tx.clone();
        let tx_close = tx.clone();
        let cfg_settings = config.clone();
        let routes_settings = routes.clone();
        let launcher_tx_settings = launcher_tx.clone();
        let saver_settings = saver.clone();
        let settings_open = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(settings_bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("WanxTools".into()),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                // 初始尺寸即最小尺寸：只允许拉大，不允许缩小到初始宽高以下。
                window_min_size: Some(size(px(SETTINGS_WIDTH), px(SETTINGS_HEIGHT))),
                // 开启「启动时最小化到系统托盘」时窗口创建即保持隐藏，避免闪现。
                show: !start_minimized,
                ..Default::default()
            },
            move |window, cx| {
                if let Some(hwnd) = win32::window_hwnd(window) {
                    win32::apply_round_borderless(hwnd);
                    win32::set_window_icon(hwnd);
                    if let Ok(mut g) = win_settings.settings_hwnd.lock() {
                        *g = Some(hwnd as isize);
                    }
                }
                let wh = win_settings.clone();
                let tx_close = tx_close.clone();
                window.on_window_should_close(cx, move |_w, _cx| {
                    if close_to_tray {
                        host::hide_settings(&wh);
                    } else {
                        // 不隐藏到托盘时关闭主窗口即退出进程（走统一退出路径清理托盘）。
                        let _ = tx_close
                            .send(HostEvent::Launcher(wanx_launcher::LauncherCommand::QuitApp));
                    }
                    false
                });
                cx.new(SettingsView::new(
                    cfg_settings,
                    win_settings,
                    tx_settings,
                    routes_settings,
                    launcher_tx_settings,
                    saver_settings,
                ))
            },
        );

        // ── 仅挂载已启用的工具 ──
        if config.is_enabled(wanx_launcher::TOOL_ID) {
            let palette = Palette::from_theme(config.theme.mode, &config.theme.accent);
            let launcher_settings = wanx_launcher::LauncherSettings::from_value(
                &config.tool(wanx_launcher::TOOL_ID).settings,
            );
            host::mount_launcher(&windows, cx, launcher_settings, palette, launcher_tx);
        }
        if config.is_enabled(wanx_mouse::TOOL_ID) {
            let palette = Palette::from_theme(config.theme.mode, &config.theme.accent);
            let mut mouse_settings =
                wanx_mouse::MouseSettings::from_value(&config.tool(wanx_mouse::TOOL_ID).settings);
            mouse_settings.theme_dark = palette.bg < 0x800000;
            mouse_settings.theme_accent = format!("{:06x}", palette.accent);
            host::mount_mouse(&windows, mouse_settings, tx.clone());
        }
        if config.is_enabled(wanx_stats::TOOL_ID) {
            let stats_settings =
                wanx_stats::StatsSettings::from_value(&config.tool(wanx_stats::TOOL_ID).settings);
            host::mount_stats(&windows, stats_settings);
        }
        if config.is_enabled(wanx_health::TOOL_ID) {
            let palette = Palette::from_theme(config.theme.mode, &config.theme.accent);
            let mut health_settings = wanx_health::HealthSettings::from_value(
                &config.tool(wanx_health::TOOL_ID).settings,
            );
            health_settings.theme_dark = palette.bg < 0x800000;
            health_settings.theme_accent = palette.accent;
            host::mount_health(&windows, health_settings);
        }
        if config.is_enabled(wanx_keymap::TOOL_ID) {
            let palette = Palette::from_theme(config.theme.mode, &config.theme.accent);
            let mut keymap_settings = wanx_keymap::KeymapSettings::from_value(
                &config.tool(wanx_keymap::TOOL_ID).settings,
            );
            keymap_settings.theme_dark = palette.bg < 0x800000;
            keymap_settings.theme_accent = palette.accent;
            host::mount_keymap(&windows, keymap_settings);
        }
        if config.is_enabled(wanx_window::TOOL_ID) {
            let palette = Palette::from_theme(config.theme.mode, &config.theme.accent);
            let mut window_settings = wanx_window::WindowSettings::from_value(
                &config.tool(wanx_window::TOOL_ID).settings,
            );
            window_settings.theme_dark = palette.bg < 0x800000;
            window_settings.theme_accent = palette.accent;
            host::mount_window(&windows, window_settings);
        }
        if config.is_enabled(wanx_clipboard::TOOL_ID) {
            let clipboard_settings = wanx_clipboard::ClipboardSettings::from_value(
                &config.tool(wanx_clipboard::TOOL_ID).settings,
            );
            host::mount_clipboard(&windows, clipboard_settings);
        }
        if config.is_enabled(wanx_todo::TOOL_ID) {
            let palette = Palette::from_theme(config.theme.mode, &config.theme.accent);
            let todo_settings =
                wanx_todo::TodoSettings::from_value(&config.tool(wanx_todo::TOOL_ID).settings);
            host::mount_todo(&windows, cx, todo_settings, palette);
        }
        if config.is_enabled(wanx_shot::TOOL_ID) {
            let palette = Palette::from_theme(config.theme.mode, &config.theme.accent);
            let shot_settings =
                wanx_shot::ShotSettings::from_value(&config.tool(wanx_shot::TOOL_ID).settings);
            host::mount_shot(
                &windows,
                shot_settings,
                palette.accent,
                palette.bg < 0x800000,
                tx.clone(),
            );
        }

        // ── 登记窗口句柄并应用初始显隐 ──
        let win_init = windows.clone();
        cx.spawn(async move |cx| {
            let Ok(s_view) = settings_open.await else {
                return;
            };
            let _ = cx.update(|cx| {
                win_init.set_settings(s_view, win_init.settings_hwnd());
                host::hide_launcher(&win_init);
                if start_minimized {
                    host::hide_settings(&win_init);
                    // 隐藏启动时把主窗口缩到实际逻辑尺寸，避免保留默认大尺寸交换链。
                    if let Some(hwnd) = win_init.settings_hwnd() {
                        win32::place_hidden_centered(
                            hwnd as *mut core::ffi::c_void,
                            SETTINGS_WIDTH,
                            SETTINGS_HEIGHT,
                        );
                    }
                }
                host::tick_repaint(&win_init);
                cx.activate(true);
            });
        })
        .detach();

        // ── 合并键盘钩子与工具事件到主循环 ──
        let win_loop = windows.clone();
        cx.spawn(async move |cx| {
            let _hook_guard = hook;
            let mut fast_timer = false;
            let mut last_theme_check = std::time::Instant::now();
            let mut system_light = win32::system_uses_light_theme();
            // 复用事件批次 / 悬停目标缓冲，避免每轮轮询都分配新 Vec。
            let mut batch: Vec<HostEvent> = Vec::new();
            let mut hover_ids: Vec<u64> = Vec::new();
            let mut ticker = MainTicker::spawn();
            loop {
                // 胶囊拖动、窗口拖动或动画期间提升到高帧率（10ms 轮询并开启 1ms 定时器
                // 分辨率，约 60fps 以上不丢帧），空闲时恢复约 16ms 轮询。
                let fast = wanx_todo::tick_fast();
                if fast != fast_timer {
                    fast_timer = fast;
                    ticker.set_fast(fast);
                    win32::set_high_res_timer(fast);
                }
                // 空闲时也以约 16ms 轮询原子标志，保证按压 / 悬停能立即进入高帧率响应。
                (&mut ticker).await;
                batch.clear();
                while let Some(ev) = _hook_guard.try_recv() {
                    match ev {
                        HookEvent::Hotkey { tool_id, .. } => {
                            batch.push(HostEvent::Hotkey { tool_id })
                        }
                        HookEvent::ClickOutside => batch.push(HostEvent::ClickOutside),
                    }
                }
                while let Ok(cmd) = launcher_rx.try_recv() {
                    batch.push(HostEvent::Launcher(cmd));
                }
                while let Ok(ev) = rx.try_recv() {
                    batch.push(ev);
                }
                // 空闲时跳过 GPUI 更新调度：仅在有事件、主题检查周期、待处理重绘、
                // 后台文件搜索或图标更新时进入主线程更新，避免每 50ms 空转。
                // 每约 2 秒检测一次系统深浅色切换。
                let theme_tick = last_theme_check.elapsed() >= Duration::from_millis(2000);
                if theme_tick {
                    last_theme_check = std::time::Instant::now();
                }
                let clipboard_settings_request = wanx_clipboard::take_open_settings_request();
                let clipboard_panel_resized = wanx_clipboard::take_panel_size_request();
                // 待办记事全屏避让：前台出现 / 退出全屏程序时切换胶囊显隐。
                let todo_fullscreen_changed = host::poll_todo_fullscreen(&win_loop);
                // 子胶囊悬停：按光标位置驱动关闭按钮展开 / 折叠。
                let todo_item_hover_changed = host::poll_todo_item_hover(&win_loop, &mut hover_ids);
                let need_update = theme_tick
                    || todo_fullscreen_changed
                    || todo_item_hover_changed
                    || !batch.is_empty()
                    || win_loop.repaint_pending()
                    || wanx_launcher::file_work_pending()
                    || wanx_launcher::icons_dirty_pending()
                    || wanx_stats::changed_pending()
                    || clipboard_settings_request
                    || clipboard_panel_resized.is_some()
                    // 待办记事：有待处理命令、待刷新数据，或菜单 / 编辑窗口打开时轮询失焦关闭。
                    || wanx_todo::has_commands()
                    || wanx_todo::refresh_pending()
                    || win_loop.todo_popup_is_open()
                    || win_loop.todo_editor_is_open()
                    // 胶囊按压 / 拖动 / 排序动画与悬停状态轮询。
                    || wanx_todo::tick_fast();
                if !need_update {
                    continue;
                }
                let _ = cx.update(|cx| {
                    // 记录处理本批事件前菜单是否已经打开：刚在本批打开的跳过本次失焦判断。
                    let todo_popup_was_open = win_loop.todo_popup_is_open();
                    let mut todo_popup_just_opened = false;
                    if clipboard_settings_request {
                        host::hide_launcher(&win_loop);
                        host::show_settings(&win_loop);
                        host::open_clipboard_settings(&win_loop, cx);
                        cx.activate(true);
                    }
                    if let Some((w, h)) = clipboard_panel_resized {
                        host::persist_clipboard_panel_size(&win_loop, cx, w as i32, h as i32);
                    }
                    // 每约 2 秒检测一次系统深浅色切换，供「跟随系统」实时响应用户设置。
                    if theme_tick {
                        let light = win32::system_uses_light_theme();
                        if light != system_light {
                            system_light = light;
                            host::refresh_system_theme(&win_loop, cx);
                        }
                    }
                    for ev in batch.drain(..) {
                        match ev {
                            HostEvent::Hotkey { tool_id } => {
                                if tool_id == wanx_launcher::TOOL_ID {
                                    // 已打开时再次按快捷键则关闭窗口。
                                    host::toggle_launcher(&win_loop, cx);
                                } else if tool_id == wanx_shot::TOOL_ID {
                                    host::trigger_shot(&win_loop);
                                } else if tool_id == wanx_shot::TRANSLATE_TOOL_ID {
                                    host::trigger_shot_translate(&win_loop);
                                } else if tool_id == wanx_shot::QUICK_PIN_TOOL_ID {
                                    host::trigger_shot_quick_pin(&win_loop);
                                } else if tool_id == wanx_shot::FILE_PIN_TOOL_ID {
                                    host::trigger_shot_file_pin(&win_loop);
                                } else if tool_id == wanx_shot::LAST_PIN_TOOL_ID {
                                    host::trigger_shot_last_pin(&win_loop);
                                } else if tool_id == wanx_shot::ANNOTATION_TOOL_ID {
                                    host::trigger_shot_annotation(&win_loop);
                                } else if tool_id == wanx_shot::TRANSLATE_PANEL_TOOL_ID {
                                    host::trigger_shot_translate_panel(&win_loop);
                                } else if tool_id == wanx_clipboard::TOOL_ID {
                                    host::toggle_clipboard(&win_loop);
                                } else if tool_id == "keymap_show_defs" {
                                    host::toggle_keymap_defs_popup(&win_loop, cx);
                                }
                            }
                            HostEvent::ClickOutside => host::handle_click_outside(&win_loop, cx),
                            HostEvent::Launcher(cmd) => match cmd {
                                LauncherCommand::HideLauncher => host::hide_launcher(&win_loop),
                                LauncherCommand::OpenSettings => {
                                    host::hide_launcher(&win_loop);
                                    host::show_settings(&win_loop);
                                }
                                LauncherCommand::QuitApp => {
                                    saver.flush();
                                    host::flush_stats(&win_loop);
                                    host::unmount_shot(&win_loop);
                                    host::unmount_todo(&win_loop, cx);
                                    tray::shutdown();
                                    std::process::exit(0);
                                }
                                LauncherCommand::OpenConfigFile => {
                                    host::hide_launcher(&win_loop);
                                    let p = Config::path().to_string_lossy().to_string();
                                    // 后台线程执行 ShellExecute，避免其内部消息泵重入 GPUI 主循环。
                                    std::thread::spawn(move || {
                                        let _ = win32::launch_target(&p);
                                    });
                                }
                                LauncherCommand::OpenConfigDir => {
                                    host::hide_launcher(&win_loop);
                                    if let Some(dir) = Config::path().parent() {
                                        let dir = dir.to_string_lossy().to_string();
                                        std::thread::spawn(move || {
                                            let _ = win32::launch_target(&dir);
                                        });
                                    }
                                }
                                LauncherCommand::ShowError(e) => eprintln!("[WanxTools] {e}"),
                                LauncherCommand::ReorderQuick(order) => {
                                    host::reorder_quick_items(&win_loop, cx, order);
                                }
                                LauncherCommand::ReorderQuickDirs(order) => {
                                    host::reorder_quick_dirs(&win_loop, cx, order);
                                }
                                LauncherCommand::AddQuick(item) => {
                                    host::add_quick_item(&win_loop, cx, item);
                                }
                                LauncherCommand::AddQuickDir(item) => {
                                    host::add_quick_dir(&win_loop, cx, item);
                                }
                                LauncherCommand::RecordHistory(entry) => {
                                    host::record_launch_history(&win_loop, cx, entry);
                                }
                                LauncherCommand::RemoveHistory(target) => {
                                    host::remove_launch_history(&win_loop, cx, target);
                                }
                                LauncherCommand::ClearHistory => {
                                    host::clear_launch_history(&win_loop, cx);
                                }
                            },
                            HostEvent::UpdateAppearance {
                                palette,
                                transparency,
                            } => {
                                host::set_transparency(&win_loop, transparency);
                                host::update_appearance(&win_loop, cx, palette);
                            }
                            HostEvent::SetTransparency(transparency) => {
                                host::set_transparency(&win_loop, transparency);
                            }
                            HostEvent::SyncLauncher {
                                settings,
                                palette,
                                reindex,
                            } => {
                                host::sync_launcher(&win_loop, cx, settings, palette, reindex);
                            }
                            HostEvent::TrayShowMain => {
                                host::show_settings(&win_loop);
                                cx.activate(true);
                            }
                            HostEvent::TrayClick => {
                                let _ = host::tray_click(&win_loop);
                            }
                            HostEvent::TrayQuit => {
                                saver.flush();
                                host::flush_stats(&win_loop);
                                host::unmount_shot(&win_loop);
                                host::unmount_todo(&win_loop, cx);
                                tray::shutdown();
                                std::process::exit(0);
                            }
                            HostEvent::SetTrayVisible(visible) => tray::set_visible(visible),
                            HostEvent::SyncMouse { settings } => {
                                host::sync_mouse(&win_loop, settings);
                            }
                            HostEvent::PersistMouseVolume { pct } => {
                                host::persist_mouse_volume(&win_loop, cx, pct);
                            }
                            HostEvent::SyncStats { settings } => {
                                host::sync_stats(&win_loop, settings);
                            }
                            HostEvent::SyncShot {
                                settings,
                                accent,
                                dark,
                            } => {
                                host::sync_shot(&win_loop, settings, accent, dark);
                            }
                            HostEvent::PersistShot { settings } => {
                                host::persist_shot(&win_loop, cx, settings);
                            }
                            HostEvent::SyncHealth { settings } => {
                                host::sync_health(&win_loop, settings);
                            }
                            HostEvent::SyncKeymap { settings } => {
                                host::sync_keymap(&win_loop, settings);
                            }
                            HostEvent::SyncWindow { settings } => {
                                host::sync_window(&win_loop, settings);
                            }
                            HostEvent::SyncClipboard { settings } => {
                                host::sync_clipboard(&win_loop, settings);
                            }
                            HostEvent::SyncTodo { settings, palette } => {
                                host::sync_todo(&win_loop, cx, settings, palette);
                            }
                        }
                    }
                    host::poll_launcher_files(&win_loop, cx);
                    if todo_fullscreen_changed {
                        host::apply_todo_fullscreen(&win_loop, cx);
                    }
                    // 待办记事：先推进胶囊按压 / 拖动 / 动画（可能投递命令或请求刷新）。
                    host::tick_todo_interaction(&win_loop, cx);
                    // 待办记事：处理胶囊 / 菜单 / 编辑窗口投递的命令与数据刷新，并在打开时检测失焦关闭。
                    while let Some(cmd) = wanx_todo::next_command() {
                        match cmd {
                            wanx_todo::TodoCommand::OpenPopup => {
                                host::open_todo_popup(&win_loop, cx);
                                todo_popup_just_opened = true;
                            }
                            wanx_todo::TodoCommand::ClosePopup => {
                                host::close_todo_popup(&win_loop);
                            }
                            wanx_todo::TodoCommand::OpenEditor(id) => {
                                host::close_todo_popup(&win_loop);
                                host::open_todo_editor(&win_loop, cx, id);
                            }
                            wanx_todo::TodoCommand::ToggleEditor(id) => {
                                host::toggle_todo_editor(&win_loop, cx, id);
                            }
                            wanx_todo::TodoCommand::CloseEditor(id) => {
                                host::close_todo_editor(&win_loop, cx, id);
                            }
                        }
                    }
                    if wanx_todo::take_refresh() {
                        host::refresh_todo(&win_loop, cx);
                    }
                    // 悬停状态（主胶囊 / 子胶囊按钮 / 关闭区展开）变化后重绘对应窗口。
                    if todo_item_hover_changed {
                        host::notify_todo_hover_views(&win_loop, cx);
                    }
                    if todo_popup_was_open
                        && !todo_popup_just_opened
                        && win_loop.todo_popup_is_open()
                        && !host::todo_popup_focused(&win_loop)
                    {
                        host::close_todo_popup(&win_loop);
                    }
                    // 编辑窗口失焦自动关闭（置顶窗口保留；本工具窗口之间切换不触发）。
                    host::poll_todo_editor_blur(&win_loop, cx);
                    // 后台图标提取有新结果时通知可见窗口重绘，使已就绪图标及时显示。
                    if wanx_launcher::take_icons_dirty() {
                        host::notify_icons_updated(&win_loop, cx);
                    }
                    if wanx_stats::take_changed() {
                        host::notify_stats_changed(&win_loop, cx);
                    }
                    host::tick_repaint(&win_loop);
                });
            }
        })
        .detach();
    });
}
