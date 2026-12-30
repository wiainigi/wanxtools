//! 系统亮度（WMI）与系统音量（Core Audio）调节。
//!
//! 全部调用运行在鼠标工具的工作线程上；WMI 与音频端点对象按需惰性建立并复用，
//! 仅在失败时释放并在冷却时间后重试。

use crate::EdgeAction;

#[cfg(target_os = "windows")]
mod imp {
    use super::EdgeAction;
    use crate::{MonitorBox, OsdKind};
    use std::ptr;
    use std::time::{Duration, Instant};
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoInitializeSecurity, CoSetProxyBlanket, CoTaskMemFree, CoUninitialize, EOAC_NONE,
        RPC_C_AUTHN_LEVEL_CALL, RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE,
    };
    use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
    use windows::Win32::System::Variant::{
        VARIANT, VARIANT_0_0, VT_BSTR, VT_I1, VT_I2, VT_I4, VT_I8, VT_UI1, VT_UI2, VT_UI4, VT_UI8,
        VariantClear,
    };
    use windows::Win32::System::Wmi::{
        IEnumWbemClassObject, IWbemClassObject, IWbemContext, IWbemLocator, IWbemServices,
        WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_GENERIC_FLAG_TYPE,
        WBEM_INFINITE, WbemLocator,
    };
    use windows::core::{BSTR, PCWSTR};
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    /// 连续滚动期间复用上次读到的值；超过该间隔则重新读取，以兼容外部修改。
    const FRESH_WINDOW: Duration = Duration::from_millis(900);
    /// 连接/调用失败后的重试冷却时间，避免每次滚轮都重复失败并刷日志。
    const RETRY_COOLDOWN: Duration = Duration::from_secs(10);

    /// 调节后交给叠加层显示 HUD 的数据。
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) struct OsdUpdate {
        pub kind: OsdKind,
        pub value: i32,
        pub muted: bool,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum VolumeTransition {
        Apply { pct: i32, muted: bool },
        Unchanged { pct: i32, muted: bool },
    }

    /// 音量状态转移（纯逻辑）：
    /// - 非静音：按 delta 加减，结果跨过 0（小于 0）时音量归零并静音；
    /// - 静音：继续减小保持静音；增大则从 0 起算并取消静音。
    fn volume_transition(pct: i32, muted: bool, delta: i32) -> VolumeTransition {
        let pct = pct.clamp(0, 100);
        if delta == 0 {
            return VolumeTransition::Unchanged { pct, muted };
        }
        if muted {
            if delta > 0 {
                VolumeTransition::Apply {
                    pct: delta.clamp(1, 100),
                    muted: false,
                }
            } else {
                VolumeTransition::Unchanged { pct, muted: true }
            }
        } else {
            let raw = pct.saturating_add(delta);
            if raw < 0 {
                VolumeTransition::Apply {
                    pct: 0,
                    muted: true,
                }
            } else {
                let target = raw.min(100);
                if target == pct {
                    VolumeTransition::Unchanged { pct, muted: false }
                } else {
                    VolumeTransition::Apply {
                        pct: target,
                        muted: false,
                    }
                }
            }
        }
    }

    /// 光标所在显示器的物理矩形与工作区，供 HUD 定位。
    pub(crate) fn monitor_box_at(x: i32, y: i32) -> MonitorBox {
        unsafe {
            let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
            if !monitor.is_null() {
                let mut info: MONITORINFO = std::mem::zeroed();
                info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                if GetMonitorInfoW(monitor, &mut info) != 0 {
                    return MonitorBox {
                        left: info.rcMonitor.left,
                        top: info.rcMonitor.top,
                        right: info.rcMonitor.right,
                        bottom: info.rcMonitor.bottom,
                        work_left: info.rcWork.left,
                        work_top: info.rcWork.top,
                        work_right: info.rcWork.right,
                        work_bottom: info.rcWork.bottom,
                    };
                }
            }
            let w = GetSystemMetrics(SM_CXSCREEN);
            let h = GetSystemMetrics(SM_CYSCREEN);
            MonitorBox {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
                work_left: 0,
                work_top: 0,
                work_right: w,
                work_bottom: h,
            }
        }
    }

    /// 工作线程内的系统控制器；必须在同一线程内构造、使用与销毁（COM 套间要求）。
    pub(crate) struct SystemController {
        com_ready: bool,
        wmi: Option<WmiBrightness>,
        wmi_retry_at: Option<Instant>,
        volume: Option<VolumeState>,
        volume_retry_at: Option<Instant>,
    }

    impl SystemController {
        pub(crate) fn new() -> Self {
            // 鼠标钩子工作线程为普通线程，先初始化为多线程套间以便调用 COM / WMI。
            let com_ready = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.0 >= 0;
            if !com_ready {
                eprintln!("[WanxTools] 鼠标工具：COM 初始化失败，无法调节亮度与音量");
            } else {
                // 进程级 COM 安全设置：允许 WMI 使用模拟级别访问本地 ROOT\WMI；
                // 若进程内其他组件已设置过（RPC_E_TOO_LATE），忽略错误继续使用现有设置。
                let _ = unsafe {
                    CoInitializeSecurity(
                        None,
                        -1,
                        None,
                        None,
                        RPC_C_AUTHN_LEVEL_DEFAULT,
                        RPC_C_IMP_LEVEL_IMPERSONATE,
                        None,
                        EOAC_NONE,
                        None,
                    )
                };
            }
            Self {
                com_ready,
                wmi: None,
                wmi_retry_at: None,
                volume: None,
                volume_retry_at: None,
            }
        }

        /// 执行一次调节并返回应显示的 HUD 数据；失败返回 `None`。
        pub(crate) fn adjust(
            &mut self,
            action: EdgeAction,
            steps: i32,
            step: i32,
        ) -> Option<OsdUpdate> {
            if !self.com_ready || steps == 0 {
                return None;
            }
            let delta = steps.saturating_mul(step.max(1));
            match action {
                EdgeAction::Brightness => self.adjust_brightness(delta),
                EdgeAction::Volume => self.adjust_volume(delta),
            }
        }

        fn adjust_brightness(&mut self, delta: i32) -> Option<OsdUpdate> {
            let now = Instant::now();
            if self.wmi.is_none() {
                if self.wmi_retry_at.is_some_and(|t| now < t) {
                    return None;
                }
                match WmiBrightness::connect() {
                    Ok(w) => {
                        self.wmi = Some(w);
                        self.wmi_retry_at = None;
                    }
                    Err(e) => {
                        eprintln!("[WanxTools] 鼠标工具：屏幕亮度控制不可用（{e}）");
                        self.wmi_retry_at = Some(now + RETRY_COOLDOWN);
                        return None;
                    }
                }
            }

            let mut failure: Option<String> = None;
            let mut update: Option<OsdUpdate> = None;
            if let Some(wmi) = self.wmi.as_mut() {
                let refresh = wmi.cached.is_none()
                    || wmi
                        .last_at
                        .is_none_or(|t| now.saturating_duration_since(t) >= FRESH_WINDOW);
                if refresh {
                    match wmi.read_current() {
                        Ok(v) => wmi.cached = Some(v),
                        Err(e) => {
                            if wmi.cached.is_none() {
                                failure = Some(format!("读取屏幕亮度失败（{e}）"));
                            }
                        }
                    }
                }
                if failure.is_none() {
                    if let Some(current) = wmi.cached {
                        let target = (i32::from(current) + delta).clamp(0, 100) as u8;
                        let mut applied = true;
                        if target == current {
                            wmi.last_at = Some(now);
                        } else {
                            match wmi.set(target) {
                                Ok(()) => {
                                    wmi.cached = Some(target);
                                    wmi.last_at = Some(now);
                                }
                                Err(e) => {
                                    applied = false;
                                    failure = Some(format!("设置屏幕亮度失败（{e}）"));
                                }
                            }
                        }
                        if applied {
                            update = Some(OsdUpdate {
                                kind: OsdKind::Brightness,
                                value: i32::from(target),
                                muted: false,
                            });
                        }
                    }
                }
            }

            if let Some(e) = failure {
                eprintln!("[WanxTools] 鼠标工具：{e}");
                self.wmi = None;
                self.wmi_retry_at = Some(now + RETRY_COOLDOWN);
                return None;
            }
            update
        }

        fn adjust_volume(&mut self, delta: i32) -> Option<OsdUpdate> {
            let now = Instant::now();
            if !self.ensure_volume(now) {
                return None;
            }

            let mut failure: Option<String> = None;
            let mut update: Option<OsdUpdate> = None;
            if let Some(vol) = self.volume.as_mut() {
                // 新插入耳机 / 蓝牙耳机时系统默认播放设备会切换：每次调节前核对默认设备，
                // 变化时切换到新端点并清空缓存，否则会继续调节旧设备（听感上毫无变化）。
                if let Err(e) = vol.refresh_endpoint() {
                    failure = Some(e);
                } else {
                    let refresh = vol.cached_pct.is_none()
                        || vol.cached_muted.is_none()
                        || vol
                            .last_at
                            .is_none_or(|t| now.saturating_duration_since(t) >= FRESH_WINDOW);
                    if refresh {
                        match vol.read() {
                            Ok((pct, muted)) => {
                                vol.cached_pct = Some(pct);
                                vol.cached_muted = Some(muted);
                            }
                            Err(e) => {
                                if vol.cached_pct.is_none() || vol.cached_muted.is_none() {
                                    failure = Some(format!("读取系统音量失败（{e}）"));
                                }
                            }
                        }
                    }
                    if failure.is_none() {
                        if let (Some(pct), Some(muted)) = (vol.cached_pct, vol.cached_muted) {
                            match volume_transition(pct, muted, delta) {
                                VolumeTransition::Unchanged { pct, muted } => {
                                    vol.last_at = Some(now);
                                    update = Some(OsdUpdate {
                                        kind: OsdKind::Volume,
                                        value: pct,
                                        muted,
                                    });
                                }
                                VolumeTransition::Apply {
                                    pct: new_pct,
                                    muted: new_muted,
                                } => match vol.apply(new_pct, new_muted) {
                                    Ok(()) => {
                                        vol.cached_pct = Some(new_pct);
                                        vol.cached_muted = Some(new_muted);
                                        vol.last_at = Some(now);
                                        update = Some(OsdUpdate {
                                            kind: OsdKind::Volume,
                                            value: new_pct,
                                            muted: new_muted,
                                        });
                                    }
                                    Err(e) => failure = Some(format!("设置系统音量失败：{e}")),
                                },
                            }
                        }
                    }
                }
            }

            if let Some(e) = failure {
                // 播放设备可能已切换或端点失效：释放后尽快允许下次事件重新获取。
                eprintln!("[WanxTools] 鼠标工具：{e}");
                self.volume = None;
                self.volume_retry_at = Some(now + Duration::from_millis(300));
                return None;
            }
            update
        }
        /// 确保音量端点已建立（含连接失败冷却）；成功返回 true。
        fn ensure_volume(&mut self, now: Instant) -> bool {
            if self.volume.is_some() {
                return true;
            }
            if self.volume_retry_at.is_some_and(|t| now < t) {
                return false;
            }
            match VolumeState::connect() {
                Ok(v) => {
                    self.volume = Some(v);
                    self.volume_retry_at = None;
                    true
                }
                Err(e) => {
                    eprintln!("[WanxTools] 鼠标工具：系统音量控制不可用（{e}）");
                    self.volume_retry_at = Some(now + RETRY_COOLDOWN);
                    false
                }
            }
        }

        /// 读取当前默认播放设备的音量百分比（不修改系统状态），用于开启音量记忆时记录当前值。
        pub(crate) fn current_volume_pct(&mut self) -> Option<i32> {
            if !self.com_ready {
                return None;
            }
            let now = Instant::now();
            if !self.ensure_volume(now) {
                return None;
            }
            let mut failure: Option<String> = None;
            let mut pct: Option<i32> = None;
            if let Some(vol) = self.volume.as_mut() {
                if let Err(e) = vol.refresh_endpoint() {
                    failure = Some(e);
                } else {
                    match vol.read() {
                        Ok((current, muted)) => {
                            vol.cached_pct = Some(current);
                            vol.cached_muted = Some(muted);
                            vol.last_at = Some(now);
                            pct = Some(current);
                        }
                        Err(e) => failure = Some(format!("读取系统音量失败（{e}）")),
                    }
                }
            }
            if let Some(e) = failure {
                eprintln!("[WanxTools] 鼠标工具：{e}");
                self.volume = None;
                self.volume_retry_at = Some(now + Duration::from_millis(300));
                return None;
            }
            pct
        }

        /// 音量记忆：核对默认播放设备并读取当前音量，与 `target_pct` 不一致时强制写回。
        /// 新设备接入导致默认设备切换时由 `refresh_endpoint` 切到新端点，随后读取到的
        /// 新设备默认音量（常见为最大）同样被强制改回记忆值。返回是否执行了写回。
        pub(crate) fn enforce_volume_memory(&mut self, target_pct: i32) -> bool {
            if !self.com_ready {
                return false;
            }
            let now = Instant::now();
            if !self.ensure_volume(now) {
                return false;
            }
            let mut failure: Option<String> = None;
            let mut corrected = false;
            if let Some(vol) = self.volume.as_mut() {
                if let Err(e) = vol.refresh_endpoint() {
                    failure = Some(e);
                } else {
                    match vol.read() {
                        Ok((pct, muted)) => {
                            if let Some(target) = memory_correction(pct, target_pct) {
                                match vol.set_scalar(target) {
                                    Ok(()) => corrected = true,
                                    Err(e) => failure = Some(format!("恢复记忆音量失败（{e}）")),
                                }
                            }
                            if failure.is_none() {
                                vol.cached_pct = Some(target_pct.clamp(0, 100));
                                vol.cached_muted = Some(muted);
                                vol.last_at = Some(now);
                            }
                        }
                        Err(e) => failure = Some(format!("读取系统音量失败（{e}）")),
                    }
                }
            }
            if let Some(e) = failure {
                eprintln!("[WanxTools] 鼠标工具：{e}");
                self.volume = None;
                self.volume_retry_at = Some(now + Duration::from_millis(300));
                return false;
            }
            corrected
        }
    }

    impl Drop for SystemController {
        fn drop(&mut self) {
            // 先释放 COM 对象，再反初始化套间。
            self.volume = None;
            self.wmi = None;
            if self.com_ready {
                unsafe { CoUninitialize() };
            }
        }
    }

    fn scalar_to_percent(scalar: f32) -> i32 {
        if scalar.is_finite() {
            (scalar.clamp(0.0, 1.0) * 100.0).round() as i32
        } else {
            0
        }
    }

    /// 音量记忆判定：当前音量与记忆值不一致时返回应写回的目标值（0–100）。
    fn memory_correction(current_pct: i32, target_pct: i32) -> Option<i32> {
        let target = target_pct.clamp(0, 100);
        (current_pct.clamp(0, 100) != target).then_some(target)
    }

    struct VolumeState {
        /// 长期持有枚举器，便于每次调节前重新查询默认播放设备。
        enumerator: IMMDeviceEnumerator,
        /// 当前 `endpoint` 对应的播放设备 ID；用于识别默认设备切换（如插入耳机 / 蓝牙耳机）。
        device_id: String,
        endpoint: IAudioEndpointVolume,
        cached_pct: Option<i32>,
        cached_muted: Option<bool>,
        last_at: Option<Instant>,
    }

    impl VolumeState {
        fn connect() -> Result<Self, String> {
            unsafe {
                let enumerator: IMMDeviceEnumerator =
                    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                        .map_err(|e| format!("初始化音频设备枚举器失败：{e}"))?;
                let (device_id, endpoint) = Self::open_default(&enumerator)?;
                Ok(Self {
                    enumerator,
                    device_id,
                    endpoint,
                    cached_pct: None,
                    cached_muted: None,
                    last_at: None,
                })
            }
        }

        /// 获取当前默认播放设备（eRender / eMultimedia）的标识并激活其主音量接口。
        fn open_default(
            enumerator: &IMMDeviceEnumerator,
        ) -> Result<(String, IAudioEndpointVolume), String> {
            unsafe {
                let device = enumerator
                    .GetDefaultAudioEndpoint(eRender, eMultimedia)
                    .map_err(|e| format!("获取默认播放设备失败：{e}"))?;
                let device_id = Self::device_id(&device)?;
                let endpoint = device
                    .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
                    .map_err(|e| format!("激活主音量接口失败：{e}"))?;
                Ok((device_id, endpoint))
            }
        }

        fn device_id(device: &IMMDevice) -> Result<String, String> {
            unsafe {
                let raw = device
                    .GetId()
                    .map_err(|e| format!("读取默认播放设备标识失败：{e}"))?;
                let id = raw.to_string().ok();
                CoTaskMemFree(Some(raw.0 as *const std::ffi::c_void));
                id.filter(|s| !s.is_empty())
                    .ok_or_else(|| "默认播放设备标识为空".to_string())
            }
        }

        /// 核对系统默认播放设备：未变化时保持现有端点（不重复激活接口）；
        /// 变化时切换到新端点并清空音量缓存，使滚轮立即作用于新插入的耳机 / 蓝牙耳机。
        fn refresh_endpoint(&mut self) -> Result<(), String> {
            unsafe {
                let device = self
                    .enumerator
                    .GetDefaultAudioEndpoint(eRender, eMultimedia)
                    .map_err(|e| format!("获取默认播放设备失败：{e}"))?;
                let current_id = Self::device_id(&device)?;
                if current_id == self.device_id {
                    return Ok(());
                }
                let endpoint = device
                    .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
                    .map_err(|e| format!("激活主音量接口失败：{e}"))?;
                self.device_id = current_id;
                self.endpoint = endpoint;
                self.cached_pct = None;
                self.cached_muted = None;
                self.last_at = None;
                Ok(())
            }
        }

        /// 读取当前主音量（百分比）与静音状态。
        fn read(&self) -> Result<(i32, bool), windows::core::Error> {
            unsafe {
                let scalar = self.endpoint.GetMasterVolumeLevelScalar()?;
                let muted = self.endpoint.GetMute()?.as_bool();
                Ok((scalar_to_percent(scalar), muted))
            }
        }

        /// 仅写入主音量标量，不改变静音状态（供音量记忆强制恢复使用）。
        fn set_scalar(&self, pct: i32) -> Result<(), windows::core::Error> {
            unsafe {
                let scalar = pct.clamp(0, 100) as f32 / 100.0;
                self.endpoint.SetMasterVolumeLevelScalar(scalar, ptr::null())
            }
        }

        /// 应用目标音量与静音状态：静音时先静音再落音量；取消静音时先落音量再解除静音。
        fn apply(&self, pct: i32, muted: bool) -> Result<(), windows::core::Error> {
            unsafe {
                let scalar = pct.clamp(0, 100) as f32 / 100.0;
                if muted {
                    self.endpoint.SetMute(true, ptr::null())?;
                    self.endpoint
                        .SetMasterVolumeLevelScalar(scalar, ptr::null())?;
                } else {
                    self.endpoint
                        .SetMasterVolumeLevelScalar(scalar, ptr::null())?;
                    self.endpoint.SetMute(false, ptr::null())?;
                }
                Ok(())
            }
        }
    }

    struct WmiTarget {
        path: BSTR,
        in_params: IWbemClassObject,
    }

    struct WmiBrightness {
        services: IWbemServices,
        targets: Vec<WmiTarget>,
        cached: Option<u8>,
        last_at: Option<Instant>,
    }

    impl WmiBrightness {
        fn connect() -> Result<Self, String> {
            unsafe {
                let locator: IWbemLocator =
                    CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
                        .map_err(|e| format!("创建 WMI 定位器失败：{e}"))?;
                let services = locator
                    .ConnectServer(
                        &BSTR::from("ROOT\\WMI"),
                        &BSTR::new(),
                        &BSTR::new(),
                        &BSTR::new(),
                        0,
                        &BSTR::new(),
                        None::<&IWbemContext>,
                    )
                    .map_err(|e| format!("连接 ROOT\\WMI 命名空间失败：{e}"))?;
                // WMI 通过 DCOM 代理访问，需显式设置认证与模拟级别，否则查询会被拒绝。
                CoSetProxyBlanket(
                    &services,
                    RPC_C_AUTHN_WINNT,
                    RPC_C_AUTHZ_NONE,
                    PCWSTR::null(),
                    RPC_C_AUTHN_LEVEL_CALL,
                    RPC_C_IMP_LEVEL_IMPERSONATE,
                    None,
                    EOAC_NONE,
                )
                .map_err(|e| format!("设置 WMI 代理访问权限失败：{e}"))?;
                let targets = Self::collect_targets(&services)?;
                Ok(Self {
                    services,
                    targets,
                    cached: None,
                    last_at: None,
                })
            }
        }

        unsafe fn collect_targets(services: &IWbemServices) -> Result<Vec<WmiTarget>, String> {
            unsafe {
                let mut paths: Vec<BSTR> = Vec::new();
                let instances = services
                    .ExecQuery(
                        &BSTR::from("WQL"),
                        &BSTR::from("SELECT * FROM WmiMonitorBrightnessMethods"),
                        WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                        None::<&IWbemContext>,
                    )
                    .map_err(|e| format!("查询 WmiMonitorBrightnessMethods 失败：{e}"))?;
                while let Some(instance) = next_object(&instances) {
                    let mut var = VARIANT::default();
                    let name = wide("__PATH");
                    let ok = instance
                        .Get(PCWSTR::from_raw(name.as_ptr()), 0, &mut var, None, None)
                        .is_ok();
                    let path = if ok { variant_to_string(&var) } else { None };
                    let _ = VariantClear(&mut var);
                    if let Some(path) = path {
                        paths.push(BSTR::from(path));
                    }
                }
                if paths.is_empty() {
                    return Err("未找到支持亮度控制的显示器".into());
                }

                // 从类定义取得 WmiSetBrightness 入参模板（Timeout + Brightness）。
                let classes = services
                    .ExecQuery(
                        &BSTR::from("WQL"),
                        &BSTR::from(
                            "SELECT * FROM meta_class WHERE __CLASS = 'WmiMonitorBrightnessMethods'",
                        ),
                        WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                        None::<&IWbemContext>,
                    )
                    .map_err(|e| format!("查询亮度控制类定义失败：{e}"))?;
                let class_obj = next_object(&classes)
                    .ok_or_else(|| "未找到 WmiMonitorBrightnessMethods 类定义".to_string())?;
                let mut in_sig: Option<IWbemClassObject> = None;
                let method = wide("WmiSetBrightness");
                class_obj
                    .GetMethod(
                        PCWSTR::from_raw(method.as_ptr()),
                        0,
                        &mut in_sig,
                        ptr::null_mut(),
                    )
                    .map_err(|e| format!("读取 WmiSetBrightness 方法签名失败：{e}"))?;
                let in_sig =
                    in_sig.ok_or_else(|| "未找到 WmiSetBrightness 方法签名".to_string())?;
                let template = in_sig
                    .SpawnInstance(0)
                    .map_err(|e| format!("创建 WmiSetBrightness 参数失败：{e}"))?;
                let timeout_name = wide("Timeout");
                template
                    .Put(
                        PCWSTR::from_raw(timeout_name.as_ptr()),
                        0,
                        &variant_i32(1),
                        0,
                    )
                    .map_err(|e| format!("写入 Timeout 参数失败：{e}"))?;
                let brightness_name = wide("Brightness");
                template
                    .Put(
                        PCWSTR::from_raw(brightness_name.as_ptr()),
                        0,
                        &variant_u8(0),
                        0,
                    )
                    .map_err(|e| format!("写入 Brightness 参数失败：{e}"))?;

                Ok(paths
                    .into_iter()
                    .map(|path| WmiTarget {
                        path,
                        in_params: template.clone(),
                    })
                    .collect())
            }
        }

        fn read_current(&self) -> Result<u8, String> {
            unsafe {
                let rows = self
                    .services
                    .ExecQuery(
                        &BSTR::from("WQL"),
                        &BSTR::from("SELECT CurrentBrightness FROM WmiMonitorBrightness"),
                        WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                        None::<&IWbemContext>,
                    )
                    .map_err(|e| format!("查询当前亮度失败：{e}"))?;
                let instance =
                    next_object(&rows).ok_or_else(|| "未找到亮度传感器实例".to_string())?;
                let mut var = VARIANT::default();
                let name = wide("CurrentBrightness");
                let read = instance.Get(PCWSTR::from_raw(name.as_ptr()), 0, &mut var, None, None);
                let value = if read.is_ok() {
                    variant_to_u32(&var)
                } else {
                    None
                };
                let _ = VariantClear(&mut var);
                read.map_err(|e| format!("读取 CurrentBrightness 属性失败：{e}"))?;
                value
                    .map(|v| v.min(100) as u8)
                    .ok_or_else(|| "CurrentBrightness 属性类型无效".to_string())
            }
        }

        fn set(&mut self, value: u8) -> Result<(), String> {
            unsafe {
                let brightness = variant_u8(value);
                let brightness_name = wide("Brightness");
                let method = BSTR::from("WmiSetBrightness");
                for target in &mut self.targets {
                    target
                        .in_params
                        .Put(
                            PCWSTR::from_raw(brightness_name.as_ptr()),
                            0,
                            &brightness,
                            0,
                        )
                        .map_err(|e| format!("写入 Brightness 参数失败：{e}"))?;
                    self.services
                        .ExecMethod(
                            &target.path,
                            &method,
                            WBEM_GENERIC_FLAG_TYPE(0),
                            None::<&IWbemContext>,
                            &target.in_params,
                            None,
                            None,
                        )
                        .map_err(|e| format!("调用 WmiSetBrightness 失败：{e}"))?;
                }
                Ok(())
            }
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn next_object(enumerator: &IEnumWbemClassObject) -> Option<IWbemClassObject> {
        unsafe {
            let mut objects: [Option<IWbemClassObject>; 1] = [None];
            let mut returned = 0u32;
            let hr = enumerator.Next(WBEM_INFINITE, &mut objects, &mut returned);
            if hr.0 < 0 || returned == 0 {
                None
            } else {
                objects[0].take()
            }
        }
    }

    /// 构造整型 VARIANT；调用方保证 `vt` 与写入的联合字段匹配。
    unsafe fn variant_inner_mut(var: &mut VARIANT) -> &mut VARIANT_0_0 {
        unsafe {
            &mut *(&mut var.Anonymous.Anonymous as *mut std::mem::ManuallyDrop<VARIANT_0_0>
                as *mut VARIANT_0_0)
        }
    }

    fn variant_i32(value: i32) -> VARIANT {
        let mut var = VARIANT::default();
        unsafe {
            let inner = variant_inner_mut(&mut var);
            inner.vt = VT_I4;
            inner.Anonymous.lVal = value;
        }
        var
    }

    fn variant_u8(value: u8) -> VARIANT {
        let mut var = VARIANT::default();
        unsafe {
            let inner = variant_inner_mut(&mut var);
            inner.vt = VT_UI1;
            inner.Anonymous.bVal = value;
        }
        var
    }

    fn variant_to_u32(var: &VARIANT) -> Option<u32> {
        let inner = unsafe { &var.Anonymous.Anonymous };
        let value = &inner.Anonymous;
        let vt = inner.vt;
        if vt == VT_UI1 {
            Some(unsafe { value.bVal } as u32)
        } else if vt == VT_I1 {
            Some(unsafe { value.cVal } as i32 as u32)
        } else if vt == VT_UI2 {
            Some(unsafe { value.uiVal } as u32)
        } else if vt == VT_I2 {
            Some(unsafe { value.iVal } as i32 as u32)
        } else if vt == VT_UI4 {
            Some(unsafe { value.ulVal })
        } else if vt == VT_I4 {
            Some(unsafe { value.lVal } as u32)
        } else if vt == VT_UI8 {
            Some(unsafe { value.ullVal } as u32)
        } else if vt == VT_I8 {
            Some(unsafe { value.llVal } as u32)
        } else {
            None
        }
    }

    fn variant_to_string(var: &VARIANT) -> Option<String> {
        let inner = unsafe { &var.Anonymous.Anonymous };
        if inner.vt != VT_BSTR {
            return None;
        }
        let text = unsafe { inner.Anonymous.bstrVal.to_string() };
        if text.is_empty() { None } else { Some(text) }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn scalar_conversion_rounds_and_clamps() {
            assert_eq!(scalar_to_percent(0.0), 0);
            assert_eq!(scalar_to_percent(0.424), 42);
            assert_eq!(scalar_to_percent(0.425), 43);
            assert_eq!(scalar_to_percent(1.0), 100);
            assert_eq!(scalar_to_percent(-0.5), 0);
            assert_eq!(scalar_to_percent(2.0), 100);
            assert_eq!(scalar_to_percent(f32::NAN), 0);
        }

        #[test]
        fn memory_correction_only_targets_mismatch() {
            assert_eq!(memory_correction(100, 35), Some(35));
            assert_eq!(memory_correction(35, 35), None);
            assert_eq!(memory_correction(34, 35), Some(35));
            assert_eq!(memory_correction(0, 0), None);
            // 越界记忆值按合法范围规范化后再比较与写回。
            assert_eq!(memory_correction(80, 250), Some(100));
            assert_eq!(memory_correction(100, 250), None);
            assert_eq!(memory_correction(0, -5), None);
            assert_eq!(memory_correction(10, -5), Some(0));
        }

        #[test]
        fn integer_variants_round_trip() {
            assert_eq!(variant_to_u32(&variant_u8(73)), Some(73));
            assert_eq!(variant_to_u32(&variant_i32(42)), Some(42));
        }

        #[test]
        fn volume_transition_adjusts_and_clamps() {
            // 普通增减
            assert_eq!(
                volume_transition(40, false, 5),
                VolumeTransition::Apply {
                    pct: 45,
                    muted: false
                }
            );
            assert_eq!(
                volume_transition(40, false, -3),
                VolumeTransition::Apply {
                    pct: 37,
                    muted: false
                }
            );
            // 到顶 / 到底但不越界：仅到达边界不静音
            assert_eq!(
                volume_transition(98, false, 5),
                VolumeTransition::Apply {
                    pct: 100,
                    muted: false
                }
            );
            assert_eq!(
                volume_transition(100, false, 5),
                VolumeTransition::Unchanged {
                    pct: 100,
                    muted: false
                }
            );
            assert_eq!(
                volume_transition(3, false, -3),
                VolumeTransition::Apply {
                    pct: 0,
                    muted: false
                }
            );
            assert_eq!(
                volume_transition(0, false, -1),
                VolumeTransition::Apply {
                    pct: 0,
                    muted: true
                }
            );
        }

        #[test]
        fn volume_transition_mutes_on_underflow_and_unmutes_from_zero() {
            // 音量为 0 继续减小 → 静音；快速档一次越过 0 也进入静音
            assert_eq!(
                volume_transition(0, false, -1),
                VolumeTransition::Apply {
                    pct: 0,
                    muted: true
                }
            );
            assert_eq!(
                volume_transition(10, false, -12),
                VolumeTransition::Apply {
                    pct: 0,
                    muted: true
                }
            );
            // 静音时继续减小：保持静音且不改变数值
            assert_eq!(
                volume_transition(0, true, -5),
                VolumeTransition::Unchanged {
                    pct: 0,
                    muted: true
                }
            );
            // 静音时增大：从 0 起算并解除静音
            assert_eq!(
                volume_transition(0, true, 1),
                VolumeTransition::Apply {
                    pct: 1,
                    muted: false
                }
            );
            assert_eq!(
                volume_transition(65, true, 5),
                VolumeTransition::Apply {
                    pct: 5,
                    muted: false
                }
            );
            assert_eq!(
                volume_transition(0, true, 150),
                VolumeTransition::Apply {
                    pct: 100,
                    muted: false
                }
            );
            // 非法缓存值被钳制
            assert_eq!(
                volume_transition(140, false, -10),
                VolumeTransition::Apply {
                    pct: 90,
                    muted: false
                }
            );
        }

        /// 只读探测当前系统亮度与音量（不改动系统状态）。
        #[test]
        #[ignore]
        fn probe_read_state() {
            let _ctrl = SystemController::new();
            let brightness = WmiBrightness::connect()
                .and_then(|w| w.read_current())
                .map(|v| v.to_string())
                .unwrap_or_else(|e| format!("ERR({e})"));
            let volume = VolumeState::connect()
                .map(|v| {
                    let scalar = unsafe { v.endpoint.GetMasterVolumeLevelScalar() }.unwrap_or(-1.0);
                    format!("{:02}%", scalar_to_percent(scalar))
                })
                .unwrap_or_else(|e| format!("ERR({e})"));
            println!("STATE brightness={brightness} volume={volume}");
        }

        /// 手动探测本机亮度 / 音量调节（会短暂修改并恢复系统状态）：
        /// `cargo test -p wanx-mouse probe_system_controls -- --ignored --nocapture`
        #[test]
        #[ignore]
        fn probe_system_controls() {
            let mut ctrl = SystemController::new();
            let before = {
                let mut wmi = WmiBrightness::connect().expect("WMI brightness unavailable");
                let before = wmi.read_current().expect("read brightness");
                let delta = if before <= 50 { 2 } else { -2 };
                println!("brightness before = {before}, apply {delta}");
                wmi.set((i32::from(before) + delta) as u8)
                    .expect("set brightness");
                std::thread::sleep(std::time::Duration::from_millis(250));
                let after = wmi.read_current().expect("read brightness after set");
                println!("brightness after = {after}");
                assert_eq!(i32::from(after), i32::from(before) + delta);
                wmi.set(before).expect("restore brightness");
                std::thread::sleep(std::time::Duration::from_millis(250));
                let restored = wmi.read_current().expect("read brightness restored");
                println!("brightness restored = {restored}");
                assert_eq!(restored, before);
                before
            };
            let _ = before;

            let vol = VolumeState::connect().expect("volume endpoint unavailable");
            let v0 = unsafe { vol.endpoint.GetMasterVolumeLevelScalar().unwrap() };
            let pct0 = scalar_to_percent(v0);
            let direction = if pct0 <= 50 { 2 } else { -2 };
            println!("volume before = {v0:.4} ({pct0}%), apply {direction}");
            ctrl.adjust(EdgeAction::Volume, direction, 1);
            let v1 = unsafe { vol.endpoint.GetMasterVolumeLevelScalar().unwrap() };
            let pct1 = scalar_to_percent(v1);
            println!("volume after = {v1:.4} ({pct1}%)");
            assert_eq!(pct1, (pct0 + direction).clamp(0, 100));
            ctrl.adjust(EdgeAction::Volume, -direction, 1);
            let v2 = unsafe { vol.endpoint.GetMasterVolumeLevelScalar().unwrap() };
            println!("volume restored = {v2:.4} ({}%)", scalar_to_percent(v2));
            assert_eq!(scalar_to_percent(v2), pct0);
        }
    }
}

#[cfg(target_os = "windows")]
pub(crate) use imp::{SystemController, monitor_box_at};

#[cfg(not(target_os = "windows"))]
pub(crate) fn monitor_box_at(_x: i32, _y: i32) -> crate::MonitorBox {
    crate::MonitorBox {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
        work_left: 0,
        work_top: 0,
        work_right: 0,
        work_bottom: 0,
    }
}

#[cfg(not(target_os = "windows"))]
pub(crate) struct SystemController;

#[cfg(not(target_os = "windows"))]
impl SystemController {
    pub(crate) fn new() -> Self {
        Self
    }

    pub(crate) fn adjust(&mut self, _action: EdgeAction, _steps: i32, _step: i32) -> Option<()> {
        None
    }
}
