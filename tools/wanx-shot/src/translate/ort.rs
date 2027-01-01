//! 动态加载系统 `onnxruntime.dll` 并调用其稳定 C API 的最小 FFI 封装。
//!
//! 不静态链接 ONNX Runtime，也不在 exe 中打包运行库：Windows 11 自带
//! `C:\Windows\System32\onnxruntime.dll`（OrtApi 为追加式 ABI，槽位序号跨版本稳定），
//! 运行时通过 `LoadLibraryW` 加载，失败时返回可读错误。

use std::ffi::{CStr, CString, c_char, c_void};
use std::path::Path;

use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

type Status = *mut c_void;
type Api = *const c_void;

#[repr(C)]
struct OrtApiBase {
    get_api: unsafe extern "system" fn(u32) -> *const c_void,
    get_version: unsafe extern "system" fn() -> *const c_char,
}

unsafe fn slot<F: Copy>(api: Api, idx: usize) -> F {
    unsafe { std::mem::transmute_copy(&*((api as *const *const c_void).add(idx))) }
}

unsafe fn check(api: Api, status: Status) -> Result<(), String> {
    if status.is_null() {
        return Ok(());
    }
    let get_msg: unsafe extern "system" fn(Status) -> *const c_char = unsafe { slot(api, 2) };
    let release: unsafe extern "system" fn(Status) = unsafe { slot(api, 93) };
    let msg = unsafe { CStr::from_ptr(get_msg(status)) }
        .to_string_lossy()
        .into_owned();
    unsafe { release(status) };
    Err(msg)
}

fn widest(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// OrtApi 函数槽位（对应 onnxruntime_c_api.h 1.17.1 的 OrtApi 结构顺序；ABI 只追加不重排）。
mod idx {
    pub const CREATE_ENV: usize = 3;
    pub const CREATE_SESSION: usize = 7;
    pub const CREATE_SESSION_FROM_ARRAY: usize = 8;
    pub const RUN: usize = 9;
    pub const CREATE_SESSION_OPTIONS: usize = 10;
    pub const SET_GRAPH_OPTIMIZATION_LEVEL: usize = 23;
    pub const SET_INTRA_OP_THREADS: usize = 24;
    pub const CREATE_TENSOR_WITH_DATA: usize = 49;
    pub const GET_TENSOR_MUTABLE_DATA: usize = 51;
    pub const GET_DIMENSIONS_COUNT: usize = 61;
    pub const GET_DIMENSIONS: usize = 62;
    pub const GET_TENSOR_TYPE_AND_SHAPE: usize = 65;
    pub const CREATE_CPU_MEMORY_INFO: usize = 69;
    pub const RELEASE_ENV: usize = 92;
    pub const RELEASE_MEMORY_INFO: usize = 94;
    pub const RELEASE_SESSION: usize = 95;
    pub const RELEASE_VALUE: usize = 96;
    pub const RELEASE_TENSOR_INFO: usize = 99;
    pub const RELEASE_SESSION_OPTIONS: usize = 100;
}

/// 进程级 ONNX Runtime 运行时（环境 + CPU 内存信息）。
pub struct OrtRuntime {
    api: Api,
    env: *mut c_void,
    mem: *mut c_void,
    version: String,
}

unsafe impl Send for OrtRuntime {}
unsafe impl Sync for OrtRuntime {}

impl OrtRuntime {
    fn load() -> Result<Self, String> {
        let candidates = [
            {
                let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
                format!(r"{root}\System32\onnxruntime.dll")
            },
            r"C:\Windows\System32\onnxruntime.dll".to_string(),
        ];
        let mut lib = std::ptr::null_mut();
        for path in &candidates {
            let wide = widest(path);
            lib = unsafe { LoadLibraryW(wide.as_ptr()) };
            if !lib.is_null() {
                break;
            }
        }
        if lib.is_null() {
            return Err("未找到系统 ONNX Runtime（C:\\Windows\\System32\\onnxruntime.dll），无法使用本地翻译".into());
        }
        let proc = unsafe { GetProcAddress(lib, c"OrtGetApiBase".as_ptr() as *const u8) }
            .ok_or_else(|| "onnxruntime.dll 缺少 OrtGetApiBase 导出".to_string())?;
        let get_base: unsafe extern "system" fn() -> *const OrtApiBase =
            unsafe { std::mem::transmute(proc) };
        let base = unsafe { &*get_base() };
        let version = unsafe { CStr::from_ptr((base.get_version)()) }
            .to_string_lossy()
            .into_owned();
        // 请求 ABI 版本 17：OrtApi 槽位只追加，可兼容更旧/更新的运行库。
        let api = unsafe { (base.get_api)(17) };
        if api.is_null() {
            return Err(format!(
                "系统 ONNX Runtime（{version}）不支持所需的 C API 版本"
            ));
        }
        unsafe {
            let create_env: unsafe extern "system" fn(
                i32,
                *const c_char,
                *mut *mut c_void,
            ) -> Status = slot(api, idx::CREATE_ENV);
            let mut env = std::ptr::null_mut();
            check(api, create_env(3, c"wanxtools".as_ptr(), &mut env))?;
            let create_mem: unsafe extern "system" fn(i32, i32, *mut *mut c_void) -> Status =
                slot(api, idx::CREATE_CPU_MEMORY_INFO);
            let mut mem = std::ptr::null_mut();
            if let Err(e) = check(api, create_mem(1, 0, &mut mem)) {
                let release_env: unsafe extern "system" fn(*mut c_void) =
                    slot(api, idx::RELEASE_ENV);
                release_env(env);
                return Err(e);
            }
            Ok(Self {
                api,
                env,
                mem,
                version,
            })
        }
    }

    pub fn version(&self) -> &str {
        &self.version
    }
}

impl Drop for OrtRuntime {
    fn drop(&mut self) {
        unsafe {
            let release_mem: unsafe extern "system" fn(*mut c_void) =
                slot(self.api, idx::RELEASE_MEMORY_INFO);
            release_mem(self.mem);
            let release_env: unsafe extern "system" fn(*mut c_void) =
                slot(self.api, idx::RELEASE_ENV);
            release_env(self.env);
        }
    }
}

static RUNTIME: std::sync::OnceLock<Result<OrtRuntime, String>> = std::sync::OnceLock::new();

pub fn runtime() -> Result<&'static OrtRuntime, String> {
    RUNTIME
        .get_or_init(OrtRuntime::load)
        .as_ref()
        .map_err(|e| e.clone())
}

/// 一个 ONNX Runtime 会话。
pub struct Session {
    api: Api,
    ptr: *mut c_void,
}

unsafe impl Send for Session {}

impl Session {
    /// 创建会话选项（图优化级别 + 推理线程数）。
    unsafe fn create_options(api: Api) -> Result<*mut c_void, String> {
        unsafe {
            let create_opts: unsafe extern "system" fn(*mut *mut c_void) -> Status =
                slot(api, idx::CREATE_SESSION_OPTIONS);
            let mut opts = std::ptr::null_mut();
            check(api, create_opts(&mut opts))?;
            let set_level: unsafe extern "system" fn(*mut c_void, i32) -> Status =
                slot(api, idx::SET_GRAPH_OPTIMIZATION_LEVEL);
            let _ = check(api, set_level(opts, 99));
            let set_threads: unsafe extern "system" fn(*mut c_void, i32) -> Status =
                slot(api, idx::SET_INTRA_OP_THREADS);
            let _ = check(api, set_threads(opts, 4));
            Ok(opts)
        }
    }

    unsafe fn release_options(api: Api, opts: *mut c_void) {
        unsafe {
            let release_opts: unsafe extern "system" fn(*mut c_void) =
                slot(api, idx::RELEASE_SESSION_OPTIONS);
            release_opts(opts);
        }
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let rt = runtime()?;
        let path = path.to_string_lossy().to_string();
        let path_w = widest(&path);
        unsafe {
            let opts = Self::create_options(rt.api)?;
            let create: unsafe extern "system" fn(
                *mut c_void,
                *const u16,
                *mut c_void,
                *mut *mut c_void,
            ) -> Status = slot(rt.api, idx::CREATE_SESSION);
            let mut sess = std::ptr::null_mut();
            let res = check(rt.api, create(rt.env, path_w.as_ptr(), opts, &mut sess));
            Self::release_options(rt.api, opts);
            res?;
            Ok(Self {
                api: rt.api,
                ptr: sess,
            })
        }
    }

    /// 直接从内存中的 ONNX 模型字节创建会话（用于随 exe 内嵌的小模型权重）。
    pub fn load_from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let rt = runtime()?;
        unsafe {
            let opts = Self::create_options(rt.api)?;
            let create: unsafe extern "system" fn(
                *const c_void,
                *const c_void,
                usize,
                *mut c_void,
                *mut *mut c_void,
            ) -> Status = slot(rt.api, idx::CREATE_SESSION_FROM_ARRAY);
            let mut sess = std::ptr::null_mut();
            let res = check(
                rt.api,
                create(
                    rt.env,
                    bytes.as_ptr() as *const c_void,
                    bytes.len(),
                    opts,
                    &mut sess,
                ),
            );
            Self::release_options(rt.api, opts);
            res?;
            Ok(Self {
                api: rt.api,
                ptr: sess,
            })
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            let release: unsafe extern "system" fn(*mut c_void) =
                slot(self.api, idx::RELEASE_SESSION);
            release(self.ptr);
        }
    }
}

pub struct Value {
    api: Api,
    ptr: *mut c_void,
}

impl Drop for Value {
    fn drop(&mut self) {
        unsafe {
            let release: unsafe extern "system" fn(*mut c_void) =
                slot(self.api, idx::RELEASE_VALUE);
            release(self.ptr);
        }
    }
}

const TY_FLOAT: i32 = 1;
const TY_INT64: i32 = 7;
const TY_BOOL: i32 = 9;

pub fn tensor<T: Copy>(
    rt: &OrtRuntime,
    data: &mut [T],
    shape: &[i64],
    ty: i32,
) -> Result<Value, String> {
    unsafe {
        let create: unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            usize,
            *const i64,
            usize,
            i32,
            *mut *mut c_void,
        ) -> Status = slot(rt.api, idx::CREATE_TENSOR_WITH_DATA);
        let mut val = std::ptr::null_mut();
        let bytes = data.len() * std::mem::size_of::<T>();
        check(
            rt.api,
            create(
                rt.mem,
                data.as_mut_ptr() as *mut c_void,
                bytes,
                shape.as_ptr(),
                shape.len(),
                ty,
                &mut val,
            ),
        )?;
        Ok(Value {
            api: rt.api,
            ptr: val,
        })
    }
}

pub fn run(
    rt: &OrtRuntime,
    sess: &Session,
    in_names: &[CString],
    inputs: &[&Value],
    out_names: &[CString],
) -> Result<Vec<Value>, String> {
    unsafe {
        let run_fn: unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            *const *const c_char,
            *const *const c_void,
            usize,
            *const *const c_char,
            usize,
            *mut *mut c_void,
        ) -> Status = slot(rt.api, idx::RUN);
        let names: Vec<*const c_char> = in_names.iter().map(|s| s.as_ptr()).collect();
        let vals: Vec<*const c_void> = inputs.iter().map(|v| v.ptr as *const c_void).collect();
        let outs_names: Vec<*const c_char> = out_names.iter().map(|s| s.as_ptr()).collect();
        let mut outs: Vec<*mut c_void> = vec![std::ptr::null_mut(); out_names.len()];
        check(
            rt.api,
            run_fn(
                sess.ptr,
                std::ptr::null_mut(),
                names.as_ptr(),
                vals.as_ptr(),
                inputs.len(),
                outs_names.as_ptr(),
                out_names.len(),
                outs.as_mut_ptr(),
            ),
        )?;
        Ok(outs
            .into_iter()
            .map(|ptr| Value { api: rt.api, ptr })
            .collect())
    }
}

/// 读取 float 输出张量：返回 (数据, 形状)，保留原始维度以适配不同方向的模型
/// （例如 en-zh 编码器输出 `[1, src, 384]`，zh-en 为 `[8, 8, src, 48]`）。
pub fn f32_data(rt: &OrtRuntime, v: &Value) -> Result<(Vec<f32>, Vec<i64>), String> {
    unsafe {
        let get_data: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> Status =
            slot(rt.api, idx::GET_TENSOR_MUTABLE_DATA);
        let mut data = std::ptr::null_mut();
        check(rt.api, get_data(v.ptr, &mut data))?;
        let get_info: unsafe extern "system" fn(*const c_void, *mut *mut c_void) -> Status =
            slot(rt.api, idx::GET_TENSOR_TYPE_AND_SHAPE);
        let mut info = std::ptr::null_mut();
        check(rt.api, get_info(v.ptr, &mut info))?;
        let count_fn: unsafe extern "system" fn(*mut c_void, *mut usize) -> Status =
            slot(rt.api, idx::GET_DIMENSIONS_COUNT);
        let mut ndim = 0usize;
        let res = check(rt.api, count_fn(info, &mut ndim));
        let get_dims: unsafe extern "system" fn(*mut c_void, *mut i64, usize) -> Status =
            slot(rt.api, idx::GET_DIMENSIONS);
        let mut dims = [0i64; 8];
        let res2 = if res.is_ok() && ndim > 0 && ndim <= dims.len() {
            check(rt.api, get_dims(info, dims.as_mut_ptr(), ndim))
        } else {
            Err("ONNX 输出维度异常".into())
        };
        let release: unsafe extern "system" fn(*mut c_void) =
            slot(rt.api, idx::RELEASE_TENSOR_INFO);
        release(info);
        res?;
        res2?;
        let mut len = 1usize;
        for d in &dims[..ndim] {
            if *d <= 0 {
                return Err("ONNX 输出张量维度异常".into());
            }
            len *= *d as usize;
        }
        Ok((
            std::slice::from_raw_parts(data as *const f32, len).to_vec(),
            dims[..ndim].to_vec(),
        ))
    }
}

/// 创建 F32 输入张量（借用调用方的 buffer，运行期间必须保持存活）。
pub fn tensor_f32(rt: &OrtRuntime, data: &mut [f32], shape: &[i64]) -> Result<Value, String> {
    tensor(rt, data, shape, TY_FLOAT)
}

/// 创建 INT64 输入张量（借用调用方的 buffer，运行期间必须保持存活）。
pub fn tensor_i64(rt: &OrtRuntime, data: &mut [i64], shape: &[i64]) -> Result<Value, String> {
    tensor(rt, data, shape, TY_INT64)
}

/// 读取 INT64 输出张量的全部元素（按形状展平）。
pub fn i64_data(rt: &OrtRuntime, v: &Value) -> Result<Vec<i64>, String> {
    unsafe {
        let get_data: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> Status =
            slot(rt.api, idx::GET_TENSOR_MUTABLE_DATA);
        let mut data = std::ptr::null_mut();
        check(rt.api, get_data(v.ptr, &mut data))?;
        let get_info: unsafe extern "system" fn(*const c_void, *mut *mut c_void) -> Status =
            slot(rt.api, idx::GET_TENSOR_TYPE_AND_SHAPE);
        let mut info = std::ptr::null_mut();
        check(rt.api, get_info(v.ptr, &mut info))?;
        let count_fn: unsafe extern "system" fn(*mut c_void, *mut usize) -> Status =
            slot(rt.api, idx::GET_DIMENSIONS_COUNT);
        let mut ndim = 0usize;
        let res = check(rt.api, count_fn(info, &mut ndim));
        let get_dims: unsafe extern "system" fn(*mut c_void, *mut i64, usize) -> Status =
            slot(rt.api, idx::GET_DIMENSIONS);
        let mut dims = [0i64; 8];
        let res2 = if res.is_ok() && ndim > 0 && ndim <= dims.len() {
            check(rt.api, get_dims(info, dims.as_mut_ptr(), ndim))
        } else {
            Err("ONNX 输出维度异常".into())
        };
        let release: unsafe extern "system" fn(*mut c_void) =
            slot(rt.api, idx::RELEASE_TENSOR_INFO);
        release(info);
        res?;
        res2?;
        let mut len = 1usize;
        for d in &dims[..ndim] {
            if *d <= 0 {
                return Err("ONNX 输出张量维度异常".into());
            }
            len *= *d as usize;
        }
        Ok(std::slice::from_raw_parts(data as *const i64, len).to_vec())
    }
}

/// 编码器 + 解码器会话（Bergamot en→zh 模型接口）。
pub struct Model {
    rt: &'static OrtRuntime,
    encoder: Session,
    decoder: Session,
    enc_in: [CString; 2],
    enc_out: [CString; 1],
    dec_in: Vec<CString>,
    dec_out: Vec<CString>,
}

impl Model {
    pub fn load(dir: &Path) -> Result<Self, String> {
        let rt = runtime()?;
        let encoder = Session::load(&dir.join("encoder_model.int8.onnx"))?;
        let decoder = Session::load(&dir.join("decoder_model_merged.int8.onnx"))?;
        let mut dec_in: Vec<CString> = [
            "input_ids",
            "encoder_attention_mask",
            "encoder_hidden_states",
            "use_cache_branch",
        ]
        .into_iter()
        .map(|s| CString::new(s).unwrap())
        .collect();
        for l in 0..4 {
            dec_in.push(CString::new(format!("past_key_values.{l}.decoder.key")).unwrap());
        }
        dec_in.push(CString::new("past_key_values.4.decoder.key").unwrap());
        let mut dec_out = vec![CString::new("logits").unwrap()];
        for l in 0..4 {
            dec_out.push(CString::new(format!("present.{l}.decoder.key")).unwrap());
        }
        dec_out.push(CString::new("present.4.decoder.key").unwrap());
        Ok(Self {
            rt,
            encoder,
            decoder,
            enc_in: [
                CString::new("input_ids").unwrap(),
                CString::new("attention_mask").unwrap(),
            ],
            enc_out: [CString::new("last_hidden_state").unwrap()],
            dec_in,
            dec_out,
        })
    }

    /// 模型接口自检：模型输入输出是否与预期一致。
    pub fn ort_version(&self) -> &str {
        self.rt.version()
    }

    /// 翻译一条源语言 token 序列（末尾必须已追加 EOS=0），返回目标语言 token 序列（不含 EOS）。
    /// `pad_id` 为解码器首步输入（通常为目标词表中的 `<pad>` token，嵌入为零向量）。
    pub fn translate_ids(&mut self, src_ids: &[i64], pad_id: i64) -> Result<Vec<i64>, String> {
        if src_ids.is_empty() || src_ids.len() > 1024 {
            return Err("文本长度超出翻译模型限制".into());
        }
        let src_len = src_ids.len();
        let mut buf_ids = src_ids.to_vec();
        let mut buf_mask = vec![1i64; src_len];
        let v_ids = tensor(self.rt, &mut buf_ids, &[1, src_len as i64], TY_INT64)?;
        let v_mask = tensor(self.rt, &mut buf_mask, &[1, src_len as i64], TY_INT64)?;
        let enc_outs = run(
            self.rt,
            &self.encoder,
            &self.enc_in,
            &[&v_ids, &v_mask],
            &self.enc_out,
        )?;
        let (mut h, enc_shape) = f32_data(self.rt, &enc_outs[0])?;
        if h.is_empty() || enc_shape.is_empty() {
            return Err("翻译编码器输出维度异常".into());
        }

        let mut states: [Vec<f32>; 4] = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
        let mut tok: i64 = pad_id;
        let max_steps = (src_len * 4 + 16).clamp(32, 640);
        let mut out = Vec::new();
        let mut buf_mask = vec![1i64; src_len];
        let mut buf_branch = [false];
        for step in 0..max_steps {
            let mut buf_tok = [tok];
            let mut buf_h = std::mem::take(&mut h);
            let mut buf_states: Vec<Vec<f32>> = (0..4)
                .map(|l| {
                    if step == 0 {
                        Vec::new()
                    } else {
                        std::mem::take(&mut states[l])
                    }
                })
                .collect();
            let mut buf_steps = vec![1f32; step];
            let v_tok = tensor(self.rt, &mut buf_tok, &[1, 1], TY_INT64)?;
            let v_mask = tensor(self.rt, &mut buf_mask, &[1, src_len as i64], TY_INT64)?;
            let v_h = tensor(self.rt, &mut buf_h, &enc_shape, TY_FLOAT)?;
            let v_branch = tensor(self.rt, &mut buf_branch, &[1], TY_BOOL)?;
            let mut past_vals = Vec::with_capacity(5);
            for data in buf_states.iter_mut() {
                let shape: [i64; 4] = if step == 0 {
                    [1, 1, 0, 384]
                } else {
                    [1, 1, 1, 384]
                };
                past_vals.push(tensor(self.rt, data, &shape, TY_FLOAT)?);
            }
            let v_step = tensor(self.rt, &mut buf_steps, &[1, 1, step as i64, 1], TY_FLOAT)?;
            let mut inputs: Vec<&Value> = vec![&v_tok, &v_mask, &v_h, &v_branch];
            for v in &past_vals {
                inputs.push(v);
            }
            inputs.push(&v_step);
            let outs = run(self.rt, &self.decoder, &self.dec_in, &inputs, &self.dec_out)?;
            let (logits, _) = f32_data(self.rt, &outs[0])?;
            let mut best = 0usize;
            let mut best_v = f32::NEG_INFINITY;
            for (i, &v) in logits.iter().enumerate() {
                if v > best_v {
                    best_v = v;
                    best = i;
                }
            }
            let mut new_states: Vec<Vec<f32>> = Vec::with_capacity(4);
            for l in 0..4 {
                new_states.push(f32_data(self.rt, &outs[1 + l])?.0);
            }
            drop(outs);
            drop(inputs);
            drop(past_vals);
            h = buf_h;
            for l in 0..4 {
                states[l] = std::mem::take(&mut new_states[l]);
            }
            tok = best as i64;
            if tok == 0 {
                break;
            }
            out.push(tok);
        }
        Ok(out)
    }
}
