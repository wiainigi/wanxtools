//! 本地翻译模型（Firefox Translations / Bergamot en→zh int8）按需下载与校验。
//!
//! 下载使用系统 WinINet（HTTPS、自动跟随重定向），先写入 `.part` 临时文件，
//! 校验大小与 SHA-256 通过后再原子重命名为正式文件；支持多个镜像源回退。

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// 下载文件清单：(文件名, 字节数, SHA-256 十六进制；空串表示仅按大小校验)。
pub const EN_ZH_FILES: [(&str, u64, &str); 5] = [
    (
        "encoder_model.int8.onnx",
        23_135_745,
        "c17126cff9aef1d316b780f0beb5f8d45ac79aced0e4ce99e112e286619b2a0d",
    ),
    (
        "decoder_model_merged.int8.onnx",
        33_146_027,
        "2ef23c23e52739d009334af2678225b0908332619345f2ceeed75728e86abbf8",
    ),
    (
        "source.tsv",
        939_409,
        "8cd6b142d9be7d767ac618692d835dd7b59c09bea3461001a773ed117f23de03",
    ),
    (
        "vocab.json",
        621_460,
        "4ac4dc481c69876a816048496953b6c01e6d38fcd6da22f42e68543f08344b6c",
    ),
    (
        "target_vocab.json",
        586_520,
        "2e10b4b9a75e8955465cb8d9fe5d8d5ce2b49b99268a9dba85c60c321e385735",
    ),
];

/// zh→en（Bergamot int8）文件清单，与 en-zh 同结构，复用同一套 ORT / SentencePiece 引擎。
pub const ZH_EN_FILES: [(&str, u64, &str); 5] = [
    ("encoder_model.int8.onnx", 36_593_790, ""),
    ("decoder_model_merged.int8.onnx", 56_645_463, ""),
    ("source.tsv", 1_869_525, ""),
    ("vocab.json", 1_238_174, ""),
    ("target_vocab.json", 1_238_190, ""),
];

/// 翻译方向。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    EnZh,
    ZhEn,
}

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::EnZh, Lang::ZhEn];

    pub fn dir_name(self) -> &'static str {
        match self {
            Lang::EnZh => "en-zh",
            Lang::ZhEn => "zh-en",
        }
    }

    pub fn base(self) -> &'static str {
        match self {
            Lang::EnZh => {
                "https://huggingface.co/marcosremar2/firefox-translations-ucast-onnx/resolve/main/en-zh"
            }
            Lang::ZhEn => {
                "https://huggingface.co/marcosremar2/firefox-translations-ucast-onnx/resolve/main/zh-en"
            }
        }
    }

    pub fn mirror(self) -> &'static str {
        match self {
            Lang::EnZh => {
                "https://hf-mirror.com/marcosremar2/firefox-translations-ucast-onnx/resolve/main/en-zh"
            }
            Lang::ZhEn => {
                "https://hf-mirror.com/marcosremar2/firefox-translations-ucast-onnx/resolve/main/zh-en"
            }
        }
    }

    pub fn files(self) -> &'static [(&'static str, u64, &'static str); 5] {
        match self {
            Lang::EnZh => &EN_ZH_FILES,
            Lang::ZhEn => &ZH_EN_FILES,
        }
    }

    pub fn total_bytes(self) -> u64 {
        self.files().iter().map(|f| f.1).sum()
    }

    pub fn size_mb(self) -> u64 {
        (self.total_bytes() + 1_048_576 - 1) / 1_048_576
    }
}

/// 兼容旧调用的 en-zh 文件清单。
pub const MODEL_FILES: [(&str, u64, &str); 5] = EN_ZH_FILES;

pub fn total_bytes() -> u64 {
    Lang::EnZh.total_bytes()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadStatus {
    Idle,
    Running { done: u64, total: u64 },
    Done,
    Failed(String),
}

static STATUS: OnceLock<Mutex<DownloadStatus>> = OnceLock::new();
/// 模型完整性校验结果缓存：SHA-256 校验耗时较长，避免设置页每次重绘都重复读取并哈希整个模型。
/// 值为 `(文件元数据签名, 是否完整)`；每次查询仅做 5 次 `metadata` 统计，签名变化（下载完成、
/// 文件被替换等）时才重新做 SHA-256 校验。
static INSTALLED_CACHE: OnceLock<Mutex<HashMap<(PathBuf, u8), (u64, bool)>>> = OnceLock::new();
static DONE_BYTES: AtomicU64 = AtomicU64::new(0);
static ACTIVE_LANG: OnceLock<Mutex<Option<Lang>>> = OnceLock::new();

fn status_lock() -> &'static Mutex<DownloadStatus> {
    STATUS.get_or_init(|| Mutex::new(DownloadStatus::Idle))
}

fn active_lang_lock() -> &'static Mutex<Option<Lang>> {
    ACTIVE_LANG.get_or_init(|| Mutex::new(None))
}

/// 查询指定方向的下载状态（设置页与翻译工具共享同一进程内状态，天然同步）。
pub fn status_for(lang: Lang) -> DownloadStatus {
    let active = active_lang_lock().lock().map(|g| *g).unwrap_or(None);
    let st = status_lock()
        .lock()
        .map(|g| g.clone())
        .unwrap_or(DownloadStatus::Idle);
    match st {
        DownloadStatus::Running { done, total } if active == Some(lang) => {
            DownloadStatus::Running { done, total }
        }
        DownloadStatus::Failed(e) if active == Some(lang) => DownloadStatus::Failed(e),
        DownloadStatus::Done if active == Some(lang) => DownloadStatus::Done,
        _ => {
            if installed_for(lang) {
                DownloadStatus::Done
            } else {
                DownloadStatus::Idle
            }
        }
    }
}

/// 兼容旧调用的 en-zh 状态。
pub fn status() -> DownloadStatus {
    status_for(Lang::EnZh)
}

/// 模型目录：`<缓存根目录>/wanx-shot/models/{en-zh|zh-en}`。
pub fn model_dir_for(lang: Lang) -> PathBuf {
    wanx_core::Config::tool_cache_dir(crate::TOOL_ID)
        .join("models")
        .join(lang.dir_name())
}

pub fn model_dir() -> PathBuf {
    model_dir_for(Lang::EnZh)
}

pub fn file_valid(dir: &Path, name: &str, size: u64, sha: &str) -> bool {
    let path = dir.join(name);
    let Ok(meta) = std::fs::metadata(&path) else {
        return false;
    };
    if meta.len() != size {
        return false;
    }
    if sha.is_empty() {
        return true;
    }
    match sha256_file(&path) {
        Ok(digest) => hex(&digest) == sha,
        Err(_) => false,
    }
}

/// 所有模型文件均已存在且通过大小/SHA-256 校验。
pub fn installed_in(dir: &Path) -> bool {
    EN_ZH_FILES
        .iter()
        .all(|(name, size, sha)| file_valid(dir, name, *size, sha))
}

fn lang_index(lang: Lang) -> u8 {
    match lang {
        Lang::EnZh => 0,
        Lang::ZhEn => 1,
    }
}

fn installed_cache() -> &'static Mutex<HashMap<(PathBuf, u8), (u64, bool)>> {
    INSTALLED_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 计算模型文件元数据签名：任一文件缺失返回 0，否则混合各文件大小与修改时间。
/// 仅读取目录元数据，不读文件内容，开销极小。
fn files_signature(dir: &Path, lang: Lang) -> u64 {
    let mut sig: u64 = 0xcbf2_9ce4_8422_2325;
    for &(name, size, _) in lang.files() {
        let Ok(meta) = std::fs::metadata(dir.join(name)) else {
            return 0;
        };
        if meta.len() != size {
            return 0;
        }
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        sig ^= meta.len().wrapping_mul(0x100000001b3);
        sig = sig.rotate_left(7) ^ mtime.wrapping_mul(0x9e3779b97f4a7c15);
    }
    sig | 1
}

/// 清除指定方向的模型校验缓存（开始下载 / 下载状态变化后调用）。
fn invalidate_installed_cache(lang: Lang) {
    let dir = model_dir_for(lang);
    let idx = lang_index(lang);
    let mut cache = installed_cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|(p, i), _| !(*i == idx && *p == dir));
}

/// 模型文件是否完整（含 SHA-256 校验）。校验结果按模型目录与元数据签名缓存，
/// 避免界面重绘反复哈希大文件；只有文件大小或修改时间变化时才重新哈希。
pub fn installed_for(lang: Lang) -> bool {
    let dir = model_dir_for(lang);
    let idx = lang_index(lang);
    let sig = files_signature(&dir, lang);
    {
        let cache = installed_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&(cached_sig, ok)) = cache.get(&(dir.clone(), idx)) {
            if cached_sig == sig && (sig != 0 || !ok) {
                return ok;
            }
        }
    }
    if sig == 0 {
        // 文件缺失或大小不符，无需读取内容做哈希。
        let mut cache = installed_cache().lock().unwrap_or_else(|e| e.into_inner());
        cache.insert((dir, idx), (0, false));
        return false;
    }
    let ok = lang
        .files()
        .iter()
        .all(|(name, size, sha)| file_valid(&dir, name, *size, sha));
    let mut cache = installed_cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.insert((dir, idx), (sig, ok));
    ok
}

/// 启动后台下载；若已在下载或模型已就绪则返回 false。
pub fn start_download() -> bool {
    start_download_lang(Lang::EnZh)
}

/// 启动指定方向的后台模型下载；两方向共享同一状态机，任一处触发另一处同步显示进度。
pub fn start_download_lang(lang: Lang) -> bool {
    let dir = model_dir_for(lang);
    if installed_for(lang) {
        set_status(DownloadStatus::Done, Some(lang));
        return false;
    }
    {
        let mut st = status_lock().lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*st, DownloadStatus::Running { .. }) {
            return false;
        }
        *st = DownloadStatus::Running {
            done: 0,
            total: lang.total_bytes(),
        };
    }
    invalidate_installed_cache(lang);
    if let Ok(mut g) = active_lang_lock().lock() {
        *g = Some(lang);
    }
    DONE_BYTES.store(0, Ordering::Relaxed);
    let spawned = std::thread::Builder::new()
        .name("wanx-translate-dl".into())
        .spawn(move || {
            let res = download_all(&dir, lang);
            match res {
                Ok(()) => set_status(DownloadStatus::Done, Some(lang)),
                Err(e) => {
                    crate::engine_log(format!("translate {lang:?} model download failed: {e}"));
                    set_status(DownloadStatus::Failed(e), Some(lang));
                }
            }
        });
    if let Err(e) = spawned {
        set_status(
            DownloadStatus::Failed(format!("无法启动下载线程：{e}")),
            Some(lang),
        );
        return false;
    }
    true
}

fn set_status(st: DownloadStatus, lang: Option<Lang>) {
    if let Some(l) = lang {
        invalidate_installed_cache(l);
    }
    if let Ok(mut g) = active_lang_lock().lock() {
        *g = lang;
    }
    if let Ok(mut g) = status_lock().lock() {
        *g = st;
    }
}

fn update_progress(total: u64) {
    let done = DONE_BYTES.load(Ordering::Relaxed);
    if let Ok(mut g) = status_lock().lock() {
        if let DownloadStatus::Running { done: d, .. } = &mut *g {
            let step = (total / 1000).max(1);
            if done >= *d + step || done >= total {
                *d = done;
            }
        }
    }
}

fn download_all(dir: &Path, lang: Lang) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("创建模型目录失败：{e}"))?;
    let total = lang.total_bytes();
    let mut base_done: u64 = 0;
    for &(name, size, sha) in lang.files() {
        let final_path = dir.join(name);
        if file_valid(dir, name, size, sha) {
            base_done += size;
            DONE_BYTES.store(base_done, Ordering::Relaxed);
            update_progress(total);
            continue;
        }
        let part_path = dir.join(format!("{name}.part"));
        let mut last_err = String::new();
        let mut ok = false;
        for base in [lang.base(), lang.mirror()] {
            let url = format!("{base}/{name}");
            let _ = std::fs::remove_file(&part_path);
            match fetch_to_file(&url, &part_path, |got| {
                DONE_BYTES.store(base_done + got, Ordering::Relaxed);
                update_progress(total);
            }) {
                Ok(()) => {
                    let meta = std::fs::metadata(&part_path)
                        .map_err(|e| format!("读取下载文件信息失败：{e}"))?;
                    if meta.len() != size {
                        last_err =
                            format!("文件 {name} 大小不匹配（期望 {size}，实际 {}）", meta.len());
                        continue;
                    }
                    if !sha.is_empty() {
                        let digest = sha256_file(&part_path)?;
                        if hex(&digest) != sha {
                            last_err = format!("文件 {name} 校验失败（SHA-256 不匹配）");
                            continue;
                        }
                    }
                    std::fs::rename(&part_path, &final_path)
                        .map_err(|e| format!("保存模型文件 {name} 失败：{e}"))?;
                    ok = true;
                    break;
                }
                Err(e) => {
                    last_err = e;
                }
            }
        }
        let _ = std::fs::remove_file(&part_path);
        if !ok {
            return Err(if last_err.is_empty() {
                format!("下载 {name} 失败")
            } else {
                last_err
            });
        }
        base_done += size;
        DONE_BYTES.store(base_done.min(total), Ordering::Relaxed);
        update_progress(total);
    }
    Ok(())
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 通过 WinINet 下载 URL 到文件，逐块回调已下载字节数。
fn fetch_to_file(url: &str, path: &Path, mut progress: impl FnMut(u64)) -> Result<(), String> {
    use windows_sys::Win32::Networking::WinInet::{
        INTERNET_FLAG_NO_CACHE_WRITE, INTERNET_FLAG_NO_UI, INTERNET_FLAG_RELOAD,
        INTERNET_OPEN_TYPE_PRECONFIG, InternetCloseHandle, InternetOpenUrlW, InternetOpenW,
        InternetReadFile,
    };
    let agent = wide("WanxTools/0.1 (Windows; local translation model download)");
    let url_w = wide(url);
    let mut out = File::create(path).map_err(|e| format!("创建临时文件失败：{e}"))?;
    unsafe {
        let net = InternetOpenW(
            agent.as_ptr(),
            INTERNET_OPEN_TYPE_PRECONFIG,
            std::ptr::null(),
            std::ptr::null(),
            0,
        );
        if net.is_null() {
            return Err("初始化网络连接失败".into());
        }
        let req = InternetOpenUrlW(
            net,
            url_w.as_ptr(),
            std::ptr::null(),
            0,
            INTERNET_FLAG_RELOAD | INTERNET_FLAG_NO_UI | INTERNET_FLAG_NO_CACHE_WRITE,
            0,
        );
        if req.is_null() {
            InternetCloseHandle(net);
            return Err(format!("无法连接下载地址：{url}"));
        }
        let mut buf = vec![0u8; 64 * 1024];
        let mut got: u64 = 0;
        let mut res = Ok(());
        loop {
            let mut read: u32 = 0;
            let ok = InternetReadFile(
                req,
                buf.as_mut_ptr() as *mut core::ffi::c_void,
                buf.len() as u32,
                &mut read,
            );
            if ok == 0 {
                res = Err(format!("下载中断：{url}"));
                break;
            }
            if read == 0 {
                break;
            }
            if let Err(e) = out.write_all(&buf[..read as usize]) {
                res = Err(format!("写入临时文件失败：{e}"));
                break;
            }
            got += read as u64;
            progress(got);
        }
        InternetCloseHandle(req);
        InternetCloseHandle(net);
        res?;
    }
    out.flush().map_err(|e| format!("写入临时文件失败：{e}"))?;
    Ok(())
}

// ───────────────────────────── SHA-256 ─────────────────────────────

fn hex(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn sha256_file(path: &Path) -> Result<[u8; 32], String> {
    let mut f = File::open(path).map_err(|e| format!("打开文件失败：{e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("读取文件失败：{e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finish())
}

struct Sha256 {
    h: [u32; 8],
    block: [u8; 64],
    used: usize,
    total_len: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            block: [0; 64],
            used: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.used > 0 {
            let need = 64 - self.used;
            let take = need.min(data.len());
            self.block[self.used..self.used + take].copy_from_slice(&data[..take]);
            self.used += take;
            data = &data[take..];
            if self.used == 64 {
                let blk = self.block;
                self.compress(&blk);
                self.used = 0;
            }
        }
        while data.len() >= 64 {
            let mut blk = [0u8; 64];
            blk.copy_from_slice(&data[..64]);
            self.compress(&blk);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.block[..data.len()].copy_from_slice(data);
            self.used = data.len();
        }
    }

    fn finish(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.block[self.used] = 0x80;
        self.used += 1;
        if self.used > 56 {
            for b in &mut self.block[self.used..] {
                *b = 0;
            }
            let blk = self.block;
            self.compress(&blk);
            self.used = 0;
        }
        for b in &mut self.block[self.used..56] {
            *b = 0;
        }
        self.block[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let blk = self.block;
        self.compress(&blk);
        let mut out = [0u8; 32];
        for (i, w) in self.h.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
            0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
            0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
            0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
            0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
            0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
            0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
            0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
            0xc67178f2,
        ];
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        self.h[0] = self.h[0].wrapping_add(a);
        self.h[1] = self.h[1].wrapping_add(b);
        self.h[2] = self.h[2].wrapping_add(c);
        self.h[3] = self.h[3].wrapping_add(d);
        self.h[4] = self.h[4].wrapping_add(e);
        self.h[5] = self.h[5].wrapping_add(f);
        self.h[6] = self.h[6].wrapping_add(g);
        self.h[7] = self.h[7].wrapping_add(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_vectors() {
        let mut h = Sha256::new();
        h.update(b"abc");
        assert_eq!(
            hex(&h.finish()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let mut h = Sha256::new();
        h.update(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq");
        assert_eq!(
            hex(&h.finish()),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }
}
