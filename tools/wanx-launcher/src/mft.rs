//! NTFS MFT / USN 文件索引（方案 A：MFT 仅作为扫描器替代，不常驻全盘路径）。
//!
//! 设计要点：
//! - **权限约束**：读取卷 `\\.\C:` 并调用 `FSCTL_ENUM_USN_DATA` / `FSCTL_QUERY_USN_JOURNAL`
//!   需要管理员权限。任何失败（无权限、非 NTFS、无 USN 日志、UNC / 相对路径目录）都返回
//!   `Err`，由调用方 `index.rs` 回退到现有 `std::fs::read_dir` 目录扫描。
//! - **单遍枚举**：一次 `FSCTL_ENUM_USN_DATA` 枚举完成目录路径表与文件筛选：
//!   - 目录记录：以 `FRN & 0x0000_FFFF_FFFF_FFFF` 为键保存 `{ parent, name, root, depth, skip }`，
//!     其中 `root` 是 `search_dirs` 中对应根目录的下标（`-1` 表示不在任何搜索目录内）。
//!   - 是否位于搜索目录内通过 FRN 传播（搜索根目录的 FRN 由 `GetFileInformationByHandle` 取得），
//!     因此无需为全卷目录拼接完整路径；只有最终命中的文件（不超过 `MAX_INDEX_ENTRIES`）才拼接路径。
//!   - 极少数“父目录记录号大于子项”的记录（记录号复用）先暂存 `pending`，枚举结束后再解析。
//! - **增量检查**：索引构建完成后把每个卷的 `{ journal_id, next_usn }` 写入缓存；下次索引过期时
//!   只读取 `FSCTL_READ_USN_JOURNAL` 增量判断卷上是否有相关变化（创建 / 删除 / 重命名 / 大小 /
//!   属性变化），无变化则跳过重建，避免周期性全量枚举。只读取系统已有 USN 日志，绝不创建或重置它。
//! - **内存**：扫描期间唯一的大对象是全卷目录表（C 盘约 29 万目录 × ~60 B ≈ 18 MB），扫描结束后
//!   立即释放；常驻内存只有缓存文件索引本身与若干 USN 游标。

use crate::cache::{FileEntry, MftCursor};
use std::sync::atomic::{AtomicUsize, Ordering};

/// MFT 扫描失败原因；调用方统一回退目录扫描。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MftError {
    /// 非 Windows、非本地盘符路径（如 UNC）或非 NTFS 卷。
    Unsupported,
    /// 无管理员权限 / 卷句柄被拒绝访问。
    AccessDenied,
    /// 卷未启用 USN 更改日志。
    NoJournal,
    /// 其它 Win32 调用失败。
    Failed,
}

impl std::fmt::Display for MftError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MftError::Unsupported => write!(f, "当前卷或路径不支持 NTFS MFT 枚举"),
            MftError::AccessDenied => write!(f, "读取 NTFS MFT 需要管理员权限"),
            MftError::NoJournal => write!(f, "卷未启用 USN 更改日志"),
            MftError::Failed => write!(f, "NTFS MFT 枚举失败"),
        }
    }
}

/// MFT 扫描结果：命中的文件条目（已按路径排序、去重）与每个已处理卷的 USN 游标。
pub struct MftScanResult {
    pub entries: Vec<FileEntry>,
    pub cursors: Vec<MftCursor>,
}

/// 扫描期间临时工作集（目录表）的估算字节数，供 `index::memory_estimate_bytes` 统计。
static WORKING_BYTES: AtomicUsize = AtomicUsize::new(0);

/// 当前 MFT 扫描临时工作集估算字节数（未扫描时为 0）。
pub fn working_bytes() -> usize {
    WORKING_BYTES.load(Ordering::Relaxed)
}

#[cfg(target_os = "windows")]
mod imp {
    use super::{MftError, MftScanResult, WORKING_BYTES};
    use crate::cache::{FileEntry, MftCursor};
    use crate::index::{is_text_file, should_skip_dir};
    use crate::pinyin;
    use crate::quota::RootQuotaCollector;
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::sync::OnceLock;
    use std::sync::atomic::Ordering;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_HANDLE_EOF, ERROR_MORE_DATA, GetLastError, HANDLE,
        INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    /// 打开卷句柄的访问权限（`GENERIC_READ`）。
    const GENERIC_READ: u32 = 0x8000_0000;
    /// 打开目录句柄仅查询文件索引号（`FILE_READ_ATTRIBUTES`）。
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    /// 控制码：枚举卷上全部 USN（MFT）记录。
    const FSCTL_ENUM_USN_DATA: u32 = 0x0009_00B3;
    /// 控制码：从指定 USN 读取更改日志。
    const FSCTL_READ_USN_JOURNAL: u32 = 0x0009_00BB;
    /// 控制码：查询 USN 更改日志状态。
    const FSCTL_QUERY_USN_JOURNAL: u32 = 0x0009_00F4;
    /// FRN（文件引用号）低 48 位为 MFT 记录号，高 16 位为序列号。
    const FRN_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;
    /// 目录属性位。
    const ATTR_DIRECTORY: u32 = 0x10;
    /// 重解析点属性位（符号链接 / 挂载点），跳过其子树避免跨卷与环路。
    const ATTR_REPARSE: u32 = 0x400;
    /// `FSCTL_ENUM_USN_DATA` 输出缓冲：256 KiB（约 1000~2000 条记录）。
    const ENUM_BUF_BYTES: usize = 256 * 1024;
    /// `FSCTL_READ_USN_JOURNAL` 输出缓冲：64 KiB。
    const READ_BUF_BYTES: usize = 64 * 1024;
    /// 暂存文件记录上限：父目录尚未解析的文件；正常卷上接近 0，超限时回退目录扫描。
    const MAX_PENDING_FILES: usize = 200_000;
    /// 目录表记录数保护上限：超过视为异常卷并回退目录扫描。
    const MAX_DIRS: usize = 2_000_000;
    /// ERROR_JOURNAL_NOT_ACTIVE：卷未启用 USN 日志。
    const ERROR_JOURNAL_NOT_ACTIVE: u32 = 1179;
    /// ERROR_INVALID_FUNCTION：文件系统不支持该控制码（非 NTFS）。
    const ERROR_INVALID_FUNCTION: u32 = 1;
    /// 触发增量检查判定的 USN 原因掩码：
    /// 数据覆写 / 扩展 / 截断、文件创建 / 删除、重命名旧名 / 新名、基本属性变化。
    const REASON_MASK: u32 = 0x0000_0001
        | 0x0000_0002
        | 0x0000_0004
        | 0x0000_0100
        | 0x0000_0200
        | 0x0000_1000
        | 0x0000_2000
        | 0x0000_8000;

    /// 卷句柄包装：离开作用域自动关闭。
    struct VolumeHandle(HANDLE);

    impl Drop for VolumeHandle {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn open_volume(volume: &str) -> Result<VolumeHandle, MftError> {
        let path = format!("\\\\.\\{volume}");
        let wide = to_wide(&path);
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            let err = unsafe { GetLastError() };
            return Err(if err == ERROR_ACCESS_DENIED {
                MftError::AccessDenied
            } else {
                MftError::Failed
            });
        }
        Ok(VolumeHandle(h))
    }

    /// 取得本地目录的 MFT 记录号（低 48 位）。`GetFileInformationByHandle` 的
    /// `nFileIndexHigh/Low` 在 NTFS 上即文件引用号。
    fn dir_frn(path: &str) -> Result<u64, MftError> {
        let wide = to_wide(path);
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return Err(MftError::Failed);
        }
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetFileInformationByHandle(h, &mut info) };
        unsafe { CloseHandle(h) };
        if ok == 0 {
            return Err(MftError::Failed);
        }
        let index = ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64;
        Ok(index & FRN_MASK)
    }

    /// 调用 `DeviceIoControl`：成功返回输出字节数，失败返回 Win32 错误码。
    fn ioctl(h: HANDLE, code: u32, input: &[u8], output: &mut [u8]) -> Result<usize, u32> {
        let mut bytes = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                h,
                code,
                if input.is_empty() {
                    std::ptr::null()
                } else {
                    input.as_ptr() as *const c_void
                },
                input.len() as u32,
                output.as_mut_ptr() as *mut c_void,
                output.len() as u32,
                &mut bytes,
                std::ptr::null_mut(),
            )
        };
        if ok != 0 {
            Ok(bytes as usize)
        } else {
            Err(unsafe { GetLastError() })
        }
    }

    fn le_u16(b: &[u8], o: usize) -> u16 {
        u16::from_le_bytes([b[o], b[o + 1]])
    }
    fn le_u32(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    }
    fn le_u64(b: &[u8], o: usize) -> u64 {
        u64::from_le_bytes([
            b[o],
            b[o + 1],
            b[o + 2],
            b[o + 3],
            b[o + 4],
            b[o + 5],
            b[o + 6],
            b[o + 7],
        ])
    }
    fn le_i64(b: &[u8], o: usize) -> i64 {
        le_u64(b, o) as i64
    }

    /// `USN_JOURNAL_DATA_V0` 前 56 字节中的关键字段。
    struct JournalInfo {
        journal_id: u64,
        first_usn: i64,
        next_usn: i64,
    }

    fn query_journal(h: HANDLE) -> Result<JournalInfo, MftError> {
        let mut buf = [0u8; 128];
        match ioctl(h, FSCTL_QUERY_USN_JOURNAL, &[], &mut buf) {
            Ok(n) if n >= 56 => Ok(JournalInfo {
                journal_id: le_u64(&buf, 0),
                first_usn: le_i64(&buf, 8),
                next_usn: le_i64(&buf, 16),
            }),
            Ok(_) => Err(MftError::Failed),
            Err(e) if e == ERROR_JOURNAL_NOT_ACTIVE || e == ERROR_INVALID_FUNCTION => {
                Err(MftError::NoJournal)
            }
            Err(e) if e == ERROR_ACCESS_DENIED => Err(MftError::AccessDenied),
            Err(_) => Err(MftError::Failed),
        }
    }

    /// 从 USN 记录缓冲中解析出的只读视图（`USN_RECORD_V2`）。
    struct UsnRecord<'a> {
        /// 文件引用号（低 48 位记录号）。
        frn: u64,
        /// 父目录引用号（低 48 位记录号）。
        parent: u64,
        /// 文件属性位。
        attrs: u32,
        /// 文件名 UTF-16LE 字节。
        name_utf16: &'a [u8],
    }

    impl UsnRecord<'_> {
        fn name(&self) -> String {
            decode_utf16(self.name_utf16)
        }
    }

    fn decode_utf16(bytes: &[u8]) -> String {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    }

    /// 解析一个 USN 记录；返回 `Some((记录, 记录长度))`，版本不受支持或长度异常时返回 `None`。
    fn parse_usn_record(buf: &[u8], off: usize) -> Option<(UsnRecord<'_>, usize)> {
        if off + 60 > buf.len() {
            return None;
        }
        let rec_len = le_u32(buf, off) as usize;
        if rec_len < 60 || off + rec_len > buf.len() {
            return None;
        }
        let major = le_u16(buf, off + 4);
        if major != 2 {
            // 仅处理 USN_RECORD_V2（MFT_ENUM_DATA_V0 / READ_USN_JOURNAL_DATA_V0 的返回格式）。
            return Some((
                UsnRecord {
                    frn: 0,
                    parent: 0,
                    attrs: 0,
                    name_utf16: &[],
                },
                rec_len,
            ));
        }
        let name_len = le_u16(buf, off + 56) as usize;
        let name_off = le_u16(buf, off + 58) as usize;
        if name_off < 60 || name_len % 2 != 0 || off + name_off + name_len > off + rec_len {
            return None;
        }
        let rec = UsnRecord {
            frn: le_u64(buf, off + 8) & FRN_MASK,
            parent: le_u64(buf, off + 16) & FRN_MASK,
            attrs: le_u32(buf, off + 52),
            name_utf16: &buf[off + name_off..off + name_off + name_len],
        };
        Some((rec, rec_len))
    }

    /// 枚举卷上全部 USN（MFT）记录；`visit` 返回 `false` 时提前终止。
    fn enumerate_usn(
        h: HANDLE,
        mut visit: impl FnMut(&UsnRecord<'_>) -> bool,
    ) -> Result<(), MftError> {
        let mut buf = vec![0u8; ENUM_BUF_BYTES];
        // MFT_ENUM_DATA_V0：StartFileReferenceNumber、LowUsn、HighUsn。
        let mut input = [0u8; 24];
        input[8..16].copy_from_slice(&0i64.to_le_bytes());
        input[16..24].copy_from_slice(&i64::MAX.to_le_bytes());
        let mut start: u64 = 0;
        // 防御性迭代上限（正常卷数万批以内）。
        for _ in 0..2_000_000u32 {
            input[0..8].copy_from_slice(&start.to_le_bytes());
            let mut bytes = 0u32;
            let ok = unsafe {
                DeviceIoControl(
                    h,
                    FSCTL_ENUM_USN_DATA,
                    input.as_ptr() as *const c_void,
                    24,
                    buf.as_mut_ptr() as *mut c_void,
                    buf.len() as u32,
                    &mut bytes,
                    std::ptr::null_mut(),
                )
            };
            let n = bytes as usize;
            if ok == 0 {
                let err = unsafe { GetLastError() };
                if err == ERROR_HANDLE_EOF {
                    break;
                }
                if err == ERROR_ACCESS_DENIED {
                    return Err(MftError::AccessDenied);
                }
                if err == ERROR_MORE_DATA {
                    // 缓冲已满：内核仍返回了填充好的记录，继续解析本批。
                    if n < 8 {
                        break;
                    }
                } else if n < 8 {
                    break;
                } else {
                    return Err(MftError::Failed);
                }
            }
            if n > buf.len() {
                break;
            }
            if n < 8 {
                break;
            }
            let next_start = le_u64(&buf, 0);
            let mut off = 8usize;
            let mut keep_going = true;
            while let Some((rec, rec_len)) = parse_usn_record(&buf[..n], off) {
                if !visit(&rec) {
                    keep_going = false;
                    break;
                }
                off += rec_len;
            }
            if !keep_going {
                break;
            }
            if next_start == 0 || next_start == start {
                break;
            }
            start = next_start;
        }
        Ok(())
    }

    /// 搜索目录按卷分组后的任务。
    struct VolumeJob {
        /// 盘符，如 `C:`。
        volume: String,
        /// 规范化后的搜索根目录绝对路径（反斜杠、无尾随 `\`；卷根保留 `C:\`）。
        roots: Vec<String>,
    }

    /// 已解析的搜索根目录：FRN、规范化绝对路径与全局配额下标。
    struct RootInfo {
        frn: u64,
        path: String,
        /// 跨卷统一的根目录下标，用于按目录公平分配条目配额。
        quota_ix: usize,
    }

    /// 规范化搜索目录：仅接受本地盘符绝对路径（`C:\...`），其它（UNC / 相对路径）返回 `None`。
    fn normalize_root(dir: &str) -> Option<(String, String)> {
        let t = dir.trim();
        let b = t.as_bytes();
        if b.len() < 2 || !b[0].is_ascii_alphabetic() || b[1] != b':' {
            return None;
        }
        let volume = format!("{}:", (b[0] as char).to_ascii_uppercase());
        let rest = t[2..].replace('/', "\\");
        let mut path = volume.clone();
        let trimmed = rest.trim_end_matches('\\');
        if trimmed.is_empty() {
            path.push('\\');
        } else {
            path.push_str(trimmed);
        }
        Some((volume, path))
    }

    /// 规范化后的搜索根目录：已去除重复项，按出现顺序排列。
    fn plan_jobs(dirs: &[String]) -> Result<Vec<VolumeJob>, MftError> {
        let mut jobs: Vec<VolumeJob> = Vec::new();
        for dir in dirs {
            let Some((volume, path)) = normalize_root(dir) else {
                return Err(MftError::Unsupported);
            };
            match jobs.iter_mut().find(|j| j.volume == volume) {
                Some(job) => {
                    if !job.roots.iter().any(|r| r.eq_ignore_ascii_case(&path)) {
                        job.roots.push(path);
                    }
                }
                None => jobs.push(VolumeJob {
                    volume,
                    roots: vec![path],
                }),
            }
        }
        if jobs.is_empty() {
            return Err(MftError::Failed);
        }
        Ok(jobs)
    }

    /// 目录表节点。`root < 0` 表示该目录不在任何搜索根目录子树内；
    /// `depth` 为相对搜索根目录的层级（根为 0）；`skip` 表示命中跳过规则（`.` 开头或开发库目录等）。
    struct DirNode {
        parent: u64,
        name: String,
        root: i16,
        depth: u8,
        skip: bool,
        /// 是否已完成范围判定（父目录尚未到达时先标记为 false，枚举结束后统一补算）。
        resolved: bool,
    }

    struct PendingFile {
        parent: u64,
        name: String,
    }

    fn is_skip_name(name: &str, exclude_dev_libs: bool) -> bool {
        should_skip_dir(name, exclude_dev_libs)
    }

    fn insert_dir(
        rec: &UsnRecord<'_>,
        roots: &[RootInfo],
        dirs: &mut HashMap<u64, DirNode>,
        max_depth: u8,
        exclude_dev_libs: bool,
    ) {
        if dirs.len() >= MAX_DIRS {
            return;
        }
        let key = rec.frn;
        let name = rec.name();
        if name.is_empty() {
            return;
        }
        // 同一 FRN 可能返回长名与 8.3 短名两条记录：保留更长的名称。
        if let Some(existing) = dirs.get_mut(&key) {
            if name.len() > existing.name.len() {
                existing.name = name;
            }
            return;
        }
        let extra = std::mem::size_of::<DirNode>() + name.len() + 24;
        WORKING_BYTES.fetch_add(extra, Ordering::Relaxed);
        // 搜索根目录自身：优先按 FRN 命中（即使其父目录记录尚未到达也能立即可用）。
        if let Some(ix) = roots.iter().position(|r| r.frn == key) {
            dirs.insert(
                key,
                DirNode {
                    parent: rec.parent,
                    name,
                    root: ix as i16,
                    depth: 0,
                    skip: false,
                    resolved: true,
                },
            );
            return;
        }
        let up = dirs
            .get(&rec.parent)
            .map(|p| (p.root, p.depth, p.skip, p.resolved));
        match up {
            Some((p_root, p_depth, p_skip, true)) => {
                let (root, depth, skip) = if p_root < 0 {
                    (-1i16, 0u8, false)
                } else {
                    let d = if p_depth >= max_depth {
                        max_depth.saturating_add(1)
                    } else {
                        p_depth + 1
                    };
                    (p_root, d, p_skip || is_skip_name(&name, exclude_dev_libs))
                };
                dirs.insert(
                    key,
                    DirNode {
                        parent: rec.parent,
                        name,
                        root,
                        depth,
                        skip,
                        resolved: true,
                    },
                );
            }
            _ => {
                // 父目录尚未出现（记录号复用的极少数情况）：延后解析。
                dirs.insert(
                    key,
                    DirNode {
                        parent: rec.parent,
                        name,
                        root: -1,
                        depth: 0,
                        skip: false,
                        resolved: false,
                    },
                );
            }
        }
    }

    /// 补算枚举阶段未能解析的目录（父目录记录号大于子项的极少数情况）。
    fn resolve_pending_dirs(
        dirs: &mut HashMap<u64, DirNode>,
        max_depth: u8,
        exclude_dev_libs: bool,
    ) {
        loop {
            let mut updates: Vec<(u64, i16, u8, bool)> = Vec::new();
            for (&key, node) in dirs.iter() {
                if node.resolved {
                    continue;
                }
                if node.parent == key {
                    updates.push((key, -1, 0, false));
                    continue;
                }
                if let Some(p) = dirs.get(&node.parent) {
                    if !p.resolved {
                        continue;
                    }
                    if p.root < 0 {
                        updates.push((key, -1, 0, false));
                    } else {
                        let d = if p.depth >= max_depth {
                            max_depth.saturating_add(1)
                        } else {
                            p.depth + 1
                        };
                        updates.push((
                            key,
                            p.root,
                            d,
                            p.skip || is_skip_name(&node.name, exclude_dev_libs),
                        ));
                    }
                }
            }
            if updates.is_empty() {
                break;
            }
            for (key, root, depth, skip) in updates {
                if let Some(n) = dirs.get_mut(&key) {
                    n.root = root;
                    n.depth = depth;
                    n.skip = skip;
                    n.resolved = true;
                }
            }
        }
        // 父目录不存在的孤儿目录：标记为已解析且不在任何搜索范围内。
        for node in dirs.values_mut() {
            if !node.resolved {
                node.resolved = true;
                node.root = -1;
            }
        }
    }

    /// 由父目录节点向上回溯到搜索根目录，拼接文件完整路径。
    fn build_path(
        parent: u64,
        name: &str,
        dirs: &HashMap<u64, DirNode>,
        roots: &[RootInfo],
    ) -> Option<String> {
        let pnode = dirs.get(&parent)?;
        let root_ix = pnode.root;
        if root_ix < 0 {
            return None;
        }
        let base = roots.get(root_ix as usize)?.path.trim_end_matches('\\');
        let mut stack: Vec<u64> = Vec::new();
        let mut cur = parent;
        let mut guard = 0u32;
        loop {
            let node = dirs.get(&cur)?;
            if node.depth == 0 {
                break;
            }
            stack.push(cur);
            if node.parent == cur || guard > 512 {
                break;
            }
            cur = node.parent;
            guard += 1;
        }
        let mut out = String::with_capacity(base.len() + name.len() + 64);
        out.push_str(base);
        for key in stack.iter().rev() {
            if let Some(node) = dirs.get(key) {
                out.push('\\');
                out.push_str(&node.name);
            }
        }
        out.push('\\');
        out.push_str(name);
        Some(out)
    }

    /// 尝试收录一个文件记录：仅当父目录位于搜索范围内、未命中跳过名单且层级未超限时生效；
    /// 各搜索根目录的配额与溢出池由 `collector` 统一管理。
    #[allow(clippy::too_many_arguments)]
    fn collect_file(
        parent: u64,
        name: &str,
        dirs: &HashMap<u64, DirNode>,
        roots: &[RootInfo],
        max_depth: usize,
        collector: &mut RootQuotaCollector,
    ) {
        if name.is_empty() {
            return;
        }
        let Some(p) = dirs.get(&parent) else {
            return;
        };
        if p.root < 0 || p.skip || (p.depth as usize) > max_depth {
            return;
        }
        let Some(root_info) = roots.get(p.root as usize) else {
            return;
        };
        let quota_ix = root_info.quota_ix;
        if !collector.wants(quota_ix) {
            return;
        }
        let Some(path) = build_path(parent, name, dirs, roots) else {
            return;
        };
        let Ok(meta) = std::fs::metadata(&path) else {
            return;
        };
        if !meta.is_file() {
            return;
        }
        let size = meta.len();
        let lower = name.to_ascii_lowercase();
        let is_text = size <= 1024 * 1024 && is_text_file(&lower);
        collector.push(
            quota_ix,
            FileEntry {
                path,
                name: name.to_string(),
                size,
                is_text,
                initials: pinyin::initials(name),
                full_pinyin: pinyin::full_pinyin(name),
            },
        );
    }

    /// 单卷扫描状态：目录表与暂存文件。
    /// `on_record` 逐条处理 USN 记录，`finish` 在枚举结束后补算暂存项；
    /// 与 Win32 调用解耦，便于用合成记录做单元测试。
    struct ScanState<'a> {
        roots: &'a [RootInfo],
        dirs: HashMap<u64, DirNode>,
        pending: Vec<PendingFile>,
        overflow: bool,
        max_depth: usize,
        max_depth_u8: u8,
        exclude_dev_libs: bool,
    }

    impl<'a> ScanState<'a> {
        fn new(roots: &'a [RootInfo], max_depth: usize, exclude_dev_libs: bool) -> Self {
            Self {
                roots,
                dirs: HashMap::new(),
                pending: Vec::new(),
                overflow: false,
                max_depth,
                max_depth_u8: max_depth.min(240) as u8,
                exclude_dev_libs,
            }
        }

        /// 处理一条 USN 记录；返回 `false` 表示可提前结束枚举。
        fn on_record(&mut self, rec: &UsnRecord<'_>, collector: &mut RootQuotaCollector) -> bool {
            if collector.all_quotas_met() || self.overflow {
                return false;
            }
            if rec.attrs & ATTR_DIRECTORY != 0 {
                // 跳过符号链接 / 挂载点等重解析点目录，避免跨卷与环路；
                // 但用户显式配置的搜索根目录即使是重解析点（如 relocated 用户目录）也保留。
                let is_root = self.roots.iter().any(|r| r.frn == rec.frn);
                if rec.attrs & ATTR_REPARSE == 0 || is_root {
                    insert_dir(
                        rec,
                        self.roots,
                        &mut self.dirs,
                        self.max_depth_u8,
                        self.exclude_dev_libs,
                    );
                }
                return !collector.all_quotas_met();
            }
            let name = rec.name();
            if name.is_empty() {
                return !collector.all_quotas_met();
            }
            match self.dirs.get(&rec.parent) {
                Some(p) if p.resolved => {
                    collect_file(
                        rec.parent,
                        &name,
                        &self.dirs,
                        self.roots,
                        self.max_depth,
                        collector,
                    );
                }
                _ => {
                    if self.pending.len() >= MAX_PENDING_FILES {
                        self.overflow = true;
                        return false;
                    }
                    self.pending.push(PendingFile {
                        parent: rec.parent,
                        name,
                    });
                }
            }
            !collector.all_quotas_met() && !self.overflow
        }

        /// 枚举结束后的收尾：解析暂存的父目录并补收暂存文件。
        fn finish(&mut self, collector: &mut RootQuotaCollector) {
            if collector.all_quotas_met() || self.pending.is_empty() {
                // 配额已满时不再处理暂存项（枚举本就提前结束）。
                return;
            }
            resolve_pending_dirs(&mut self.dirs, self.max_depth_u8, self.exclude_dev_libs);
            for pf in std::mem::take(&mut self.pending) {
                if collector.all_quotas_met() {
                    break;
                }
                collect_file(
                    pf.parent,
                    &pf.name,
                    &self.dirs,
                    self.roots,
                    self.max_depth,
                    collector,
                );
            }
        }
    }

    /// 扫描单个卷：返回该卷的 USN 游标，命中的文件写入 `collector`。
    fn scan_volume(
        job: &VolumeJob,
        roots: &[RootInfo],
        collector: &mut RootQuotaCollector,
        max_depth: usize,
        exclude_dev_libs: bool,
    ) -> Result<MftCursor, MftError> {
        struct WorkGuard;
        impl Drop for WorkGuard {
            fn drop(&mut self) {
                WORKING_BYTES.store(0, Ordering::Relaxed);
            }
        }
        let _guard = WorkGuard;

        let handle = open_volume(&job.volume)?;
        let journal = query_journal(handle.0)?;
        let cursor = MftCursor {
            volume: job.volume.clone(),
            journal_id: journal.journal_id,
            next_usn: journal.next_usn.max(0) as u64,
        };
        if roots.is_empty() {
            return Ok(cursor);
        }

        let mut state = ScanState::new(roots, max_depth, exclude_dev_libs);
        enumerate_usn(handle.0, |rec| state.on_record(rec, collector))?;
        if state.overflow {
            return Err(MftError::Failed);
        }
        state.finish(collector);
        Ok(cursor)
    }

    /// 使用 NTFS MFT/USN 枚举在 `search_dirs` 范围内生成文件索引。
    ///
    /// `limit` 为总条目上限（`MAX_INDEX_ENTRIES`），按实际可访问的搜索根目录公平分配；
    /// `max_depth` 为相对搜索根目录的最大目录层级；
    /// `exclude_dev_libs` 为「排除开发库」开关（开启时不收录 node_modules / .git / .pip 等目录）。
    pub fn scan(
        dirs: &[String],
        limit: usize,
        max_depth: usize,
        exclude_dev_libs: bool,
    ) -> Result<MftScanResult, MftError> {
        let jobs = plan_jobs(dirs)?;
        // 先解析全部搜索根目录的 FRN：仅把存在且可访问的根目录计入配额，
        // 避免不存在的目录占用份额；重复目录已在 plan_jobs 中合并。
        let mut resolved: Vec<Vec<RootInfo>> = Vec::with_capacity(jobs.len());
        let mut root_total = 0usize;
        for job in &jobs {
            let mut roots = Vec::new();
            for path in &job.roots {
                if let Ok(frn) = dir_frn(path) {
                    roots.push(RootInfo {
                        frn,
                        path: path.clone(),
                        quota_ix: root_total,
                    });
                    root_total += 1;
                }
            }
            resolved.push(roots);
        }
        let mut collector = RootQuotaCollector::new(root_total, limit);
        let mut cursors: Vec<MftCursor> = Vec::new();
        for (job, roots) in jobs.iter().zip(resolved.iter()) {
            if collector.all_quotas_met() {
                break;
            }
            let cursor = scan_volume(
                job,
                roots,
                &mut collector,
                max_depth,
                exclude_dev_libs,
            )?;
            cursors.push(cursor);
        }
        let mut entries = collector.finish();
        entries.sort_by_cached_key(|e| e.path.to_ascii_lowercase());
        entries.dedup_by(|a, b| a.path.eq_ignore_ascii_case(&b.path));
        WORKING_BYTES.store(0, Ordering::Relaxed);
        Ok(MftScanResult { entries, cursors })
    }

    /// 当前进程是否具备 MFT 扫描条件（可打开系统卷句柄且 USN 日志可用）。
    /// 结果进程内缓存：以管理员身份重启后会重新判定。
    pub fn available() -> bool {
        static AVAILABLE: OnceLock<bool> = OnceLock::new();
        *AVAILABLE.get_or_init(|| match open_volume("C:") {
            Ok(v) => query_journal(v.0).is_ok(),
            Err(_) => false,
        })
    }

    enum CursorState {
        Unchanged,
        Changed,
        Stale,
    }

    /// 检查单个卷自游标以来是否存在相关变化。
    fn check_cursor(c: &MftCursor) -> CursorState {
        let Ok(vol) = open_volume(&c.volume) else {
            return CursorState::Stale;
        };
        let Ok(j) = query_journal(vol.0) else {
            return CursorState::Stale;
        };
        // 日志 ID 变化或游标已早于日志起始位置（日志被重置 / 回绕 / 截断）→ 需要全量重建。
        if j.journal_id != c.journal_id {
            return CursorState::Stale;
        }
        let first = j.first_usn.max(0) as u64;
        let next = j.next_usn.max(0) as u64;
        if c.next_usn < first {
            return CursorState::Stale;
        }
        if c.next_usn >= next {
            return CursorState::Unchanged;
        }
        // READ_USN_JOURNAL_DATA_V0：StartUsn、ReasonMask、ReturnOnlyOnClose、Timeout、
        // BytesToWaitFor、UsnJournalID。
        let mut input = [0u8; 40];
        input[8..12].copy_from_slice(&REASON_MASK.to_le_bytes());
        input[32..40].copy_from_slice(&j.journal_id.to_le_bytes());
        let mut buf = vec![0u8; READ_BUF_BYTES];
        let mut cur = c.next_usn;
        // 最多顺序读取 64 个缓冲块（4 MiB 增量），只判断“是否有变化”。
        for _ in 0..64 {
            input[0..8].copy_from_slice(&(cur as i64).to_le_bytes());
            let Ok(n) = ioctl(vol.0, FSCTL_READ_USN_JOURNAL, &input, &mut buf) else {
                return CursorState::Stale;
            };
            if n < 8 || n > buf.len() {
                break;
            }
            if has_usn_record(&buf[..n]) {
                return CursorState::Changed;
            }
            let next_usn = le_u64(&buf, 0);
            if next_usn <= cur || next_usn >= next {
                break;
            }
            cur = next_usn;
        }
        CursorState::Unchanged
    }

    /// 判断 `READ_USN_JOURNAL` 输出缓冲（前 8 字节为下一个 USN）是否包含至少一条 USN_RECORD_V2。
    fn has_usn_record(buf: &[u8]) -> bool {
        let mut off = 8usize;
        while off + 60 <= buf.len() {
            let rec_len = le_u32(buf, off) as usize;
            if rec_len < 60 || off + rec_len > buf.len() {
                break;
            }
            if le_u16(buf, off + 4) == 2 {
                return true;
            }
            off += rec_len;
        }
        false
    }

    /// 检查所有卷自游标以来是否均无相关变化；任一有变化、游标失效或无法访问时返回 `false`。
    pub fn volumes_unchanged(cursors: &[MftCursor]) -> bool {
        if cursors.is_empty() {
            return false;
        }
        for c in cursors {
            match check_cursor(c) {
                CursorState::Unchanged => {}
                CursorState::Changed | CursorState::Stale => return false,
            }
        }
        true
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn normalize_root_accepts_drive_paths_and_rejects_unc() {
            assert_eq!(
                normalize_root(r"C:\Users\wangz\Documents\\"),
                Some(("C:".into(), r"C:\Users\wangz\Documents".into()))
            );
            assert_eq!(
                normalize_root("d:/work/sub/"),
                Some(("D:".into(), r"D:\work\sub".into()))
            );
            assert_eq!(normalize_root(r"C:\"), Some(("C:".into(), r"C:\".into())));
            assert_eq!(normalize_root("c:"), Some(("C:".into(), r"C:\".into())));
            assert_eq!(normalize_root(r"\\server\share\dir"), None);
            assert_eq!(normalize_root(r"relative\dir"), None);
            assert_eq!(normalize_root(""), None);
        }

        #[test]
        fn plan_jobs_groups_roots_by_volume_in_order() {
            let dirs = vec![
                r"C:\Users\a\Documents".to_string(),
                r"D:\Work".to_string(),
                r"c:/Users/a/Downloads".to_string(),
                r"C:\Users\a\Documents".to_string(),
            ];
            let jobs = plan_jobs(&dirs).expect("应可分组");
            assert_eq!(jobs.len(), 2);
            assert_eq!(jobs[0].volume, "C:");
            assert_eq!(jobs[0].roots.len(), 2);
            assert_eq!(jobs[1].volume, "D:");
            assert!(matches!(
                plan_jobs(&[r"\\server\share".to_string()]),
                Err(MftError::Unsupported)
            ));
        }

        #[test]
        fn skip_names_match_dot_and_skip_dirs() {
            assert!(is_skip_name(".git", true));
            assert!(is_skip_name("node_modules", true));
            assert!(is_skip_name("TARGET", true));
            assert!(!is_skip_name("Documents", true));
            assert!(!is_skip_name(".git", false));
            assert!(!is_skip_name("node_modules", false));
            assert!(!is_skip_name("TARGET", false));
            assert!(is_skip_name("AppData", true));
            assert!(is_skip_name("AppData", false));
        }

        #[test]
        fn parse_usn_record_reads_v2_layout() {
            // 构造一条 60 + 6 字节（3 个 UTF-16 字符）的 USN_RECORD_V2。
            let mut rec = vec![0u8; 66];
            rec[0..4].copy_from_slice(&66u32.to_le_bytes());
            rec[4..6].copy_from_slice(&2u16.to_le_bytes());
            rec[8..16].copy_from_slice(&0x42u64.to_le_bytes());
            rec[16..24].copy_from_slice(&0x10u64.to_le_bytes());
            rec[52..56].copy_from_slice(&ATTR_DIRECTORY.to_le_bytes());
            rec[56..58].copy_from_slice(&6u16.to_le_bytes());
            rec[58..60].copy_from_slice(&60u16.to_le_bytes());
            for (i, ch) in "abC".encode_utf16().enumerate() {
                rec[60 + i * 2..62 + i * 2].copy_from_slice(&ch.to_le_bytes());
            }
            let (parsed, len) = parse_usn_record(&rec, 0).expect("应解析成功");
            assert_eq!(len, 66);
            assert_eq!(parsed.frn, 0x42);
            assert_eq!(parsed.parent, 0x10);
            assert_eq!(parsed.attrs & ATTR_DIRECTORY, ATTR_DIRECTORY);
            assert_eq!(parsed.name(), "abC");
            // 截断缓冲不应 panic。
            assert!(parse_usn_record(&rec[..30], 0).is_none());
        }

        /// 构造测试用记录：名称字节泄漏到 `'static`，仅用于单测（单次运行、数据量极小）。
        fn rec(frn: u64, parent: u64, attrs: u32, name: &str) -> UsnRecord<'static> {
            let bytes: Vec<u8> = name
                .encode_utf16()
                .flat_map(|u| u.to_le_bytes())
                .collect();
            let leaked: &'static [u8] = Box::leak(bytes.into_boxed_slice());
            UsnRecord {
                frn,
                parent,
                attrs,
                name_utf16: leaked,
            }
        }

        fn temp_fixture(tag: &str) -> std::path::PathBuf {
            let dir = std::env::temp_dir().join(format!(
                "wanx_mft_logic_{tag}_{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            dir
        }

        fn write_file(path: &std::path::Path, bytes: &[u8]) {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(path, bytes).unwrap();
        }

        #[test]
        fn scan_state_filters_scope_depth_skip_and_resolves_pending() {
            let root = temp_fixture("scope");
            write_file(&root.join("f1.txt"), b"0123456789");
            write_file(&root.join("sub").join("a.md"), b"needle");
            write_file(&root.join("sub").join("deep").join("b.rs"), b"12345");
            write_file(
                &root.join("sub").join("deep").join("too").join("c.txt"),
                b"deep",
            );
            write_file(&root.join("node_modules").join("skip.js"), b"x");
            write_file(&root.join(".hidden").join("x.txt"), b"x");
            write_file(&root.join("AppData").join("y.txt"), b"x");
            write_file(&root.join("中文").join("记.md"), b"hi");
            write_file(&root.join("junction").join("j.txt"), b"x");

            let roots = vec![RootInfo {
                frn: 100,
                path: root.to_string_lossy().to_string(),
                quota_ix: 0,
            }];
            let mut state = ScanState::new(&roots, 2, true);
            let mut collector = RootQuotaCollector::new(roots.len(), 20_000);

            let dir = |frn, parent, name| rec(frn, parent, ATTR_DIRECTORY, name);
            let file = |frn, parent, name| rec(frn, parent, 0, name);

            // 根目录记录先到（FRN 命中 roots）。
            assert!(state.on_record(&dir(100, 5, "rootfolder"), &mut collector));
            // 目录记录；其中 `deep`（106）早于父目录 `sub`（104）到达，需暂存后解析。
            for r in [
                dir(101, 100, "node_modules"),
                dir(102, 100, ".hidden"),
                dir(103, 100, "AppData"),
                dir(105, 100, "中文"),
                dir(106, 104, "deep"),
            ] {
                assert!(state.on_record(&r, &mut collector));
            }
            // 文件早于父目录：进入 pending。
            assert!(state.on_record(&file(201, 106, "b.rs"), &mut collector));
            assert!(state.on_record(&dir(104, 100, "sub"), &mut collector));
            assert!(state.on_record(&file(202, 104, "a.md"), &mut collector));
            // 跳过目录内的文件应全部丢弃。
            assert!(state.on_record(&file(203, 101, "skip.js"), &mut collector));
            assert!(state.on_record(&file(204, 102, "x.txt"), &mut collector));
            assert!(state.on_record(&file(205, 103, "y.txt"), &mut collector));
            assert!(state.on_record(&file(206, 105, "记.md"), &mut collector));
            assert!(state.on_record(&file(207, 100, "f1.txt"), &mut collector));
            // 深度 3 的目录及其文件（max_depth=2 应排除）。
            assert!(state.on_record(&dir(107, 106, "too"), &mut collector));
            assert!(state.on_record(&file(208, 107, "c.txt"), &mut collector));
            // 不存在的父目录（记录号复用/已删除）：最终丢弃。
            assert!(state.on_record(&file(209, 999, "ghost.txt"), &mut collector));
            // 重解析点目录（符号链接/挂载点）整棵子树跳过。
            assert!(
                state.on_record(
                    &rec(110, 100, ATTR_DIRECTORY | ATTR_REPARSE, "junction"),
                    &mut collector
                )
            );
            assert!(state.on_record(&file(210, 110, "j.txt"), &mut collector));

            state.finish(&mut collector);
            let entries = collector.finish();

            let mut got: Vec<(String, u64)> = entries
                .iter()
                .map(|e| (e.name.clone(), e.size))
                .collect();
            got.sort();
            assert_eq!(
                got,
                vec![
                    ("a.md".to_string(), 6),
                    ("b.rs".to_string(), 5),
                    ("f1.txt".to_string(), 10),
                    ("记.md".to_string(), 2),
                ]
            );
            let root_str = root.to_string_lossy().to_string();
            let by_name = |n: &str| entries.iter().find(|e| e.name == n).unwrap();
            assert_eq!(
                by_name("b.rs").path,
                format!(r"{root_str}\sub\deep\b.rs"),
                "pending 文件路径应由父目录链正确拼接"
            );
            assert_eq!(by_name("a.md").path, format!(r"{root_str}\sub\a.md"));
            assert_eq!(by_name("记.md").path, format!(r"{root_str}\中文\记.md"));
            assert_eq!(by_name("f1.txt").path, format!(r"{root_str}\f1.txt"));
            assert!(by_name("f1.txt").is_text);
            assert!(by_name("b.rs").is_text);
            // 暂存队列在收尾后清空。
            assert!(state.pending.is_empty());
            let _ = std::fs::remove_dir_all(&root);
        }

        #[test]
        fn scan_state_respects_exclude_dev_libs_switch() {
            let root = temp_fixture("devlibs");
            write_file(&root.join("src").join("main.rs"), b"fn main() {}");
            write_file(&root.join("node_modules").join("pkg.js"), b"x");
            write_file(&root.join(".git").join("config"), b"x");
            write_file(&root.join(".pip").join("cache.txt"), b"x");
            write_file(&root.join("AppData").join("a.txt"), b"x");
            write_file(&root.join(".hidden").join("h.txt"), b"x");
            let roots = vec![RootInfo {
                frn: 550,
                path: root.to_string_lossy().to_string(),
                quota_ix: 0,
            }];
            let dir = |frn, parent, name| rec(frn, parent, ATTR_DIRECTORY, name);
            let file = |frn, parent, name| rec(frn, parent, 0, name);
            let feed = |state: &mut ScanState, collector: &mut RootQuotaCollector| {
                for r in [
                    dir(550, 5, "root"),
                    dir(551, 550, "src"),
                    dir(552, 550, "node_modules"),
                    dir(553, 550, ".git"),
                    dir(554, 550, ".pip"),
                    dir(555, 550, "AppData"),
                    dir(556, 550, ".hidden"),
                ] {
                    assert!(state.on_record(&r, collector));
                }
                for r in [
                    file(601, 551, "main.rs"),
                    file(602, 552, "pkg.js"),
                    file(603, 553, "config"),
                    file(604, 554, "cache.txt"),
                    file(605, 555, "a.txt"),
                    file(606, 556, "h.txt"),
                ] {
                    assert!(state.on_record(&r, collector));
                }
                state.finish(collector);
            };

            // 开启「排除开发库」：开发库目录不收录；系统目录与普通隐藏目录同样跳过。
            let mut state = ScanState::new(&roots, 5, true);
            let mut collector = RootQuotaCollector::new(1, 20_000);
            feed(&mut state, &mut collector);
            let names: Vec<String> = collector
                .finish()
                .into_iter()
                .map(|e| e.name)
                .collect();
            assert_eq!(names, vec!["main.rs".to_string()]);

            // 关闭「排除开发库」：node_modules / .git / .pip 内文件被收录，系统与普通隐藏目录仍跳过。
            let mut state = ScanState::new(&roots, 5, false);
            let mut collector = RootQuotaCollector::new(1, 20_000);
            feed(&mut state, &mut collector);
            let mut names: Vec<String> = collector
                .finish()
                .into_iter()
                .map(|e| e.name)
                .collect();
            names.sort();
            assert_eq!(
                names,
                vec![
                    "cache.txt".to_string(),
                    "config".to_string(),
                    "main.rs".to_string(),
                    "pkg.js".to_string(),
                ]
            );
            let _ = std::fs::remove_dir_all(&root);
        }

        #[test]
        fn scan_state_prefers_long_name_for_duplicate_frn() {
            let root = temp_fixture("longname");
            write_file(&root.join("long_folder_name").join("x.txt"), b"x");
            write_file(&root.join("ProgFiles").join("y.txt"), b"y");
            let roots = vec![RootInfo {
                frn: 200,
                path: root.to_string_lossy().to_string(),
                quota_ix: 0,
            }];
            let mut state = ScanState::new(&roots, 5, true);
            let mut collector = RootQuotaCollector::new(roots.len(), 20_000);
            let dir = |frn, parent, name| rec(frn, parent, ATTR_DIRECTORY, name);
            let file = |frn, parent, name| rec(frn, parent, 0, name);

            state.on_record(&dir(200, 5, "root"), &mut collector);
            // 同一 FRN 先短名后长名：应保留长名。
            state.on_record(&dir(201, 200, "LONGFO~1"), &mut collector);
            state.on_record(&dir(201, 200, "long_folder_name"), &mut collector);
            // 同一 FRN 先长名后短名：应保留长名。
            state.on_record(&dir(202, 200, "ProgFiles"), &mut collector);
            state.on_record(&dir(202, 200, "PROGFI~1"), &mut collector);
            state.on_record(&file(301, 201, "x.txt"), &mut collector);
            state.on_record(&file(302, 202, "y.txt"), &mut collector);
            state.finish(&mut collector);
            let entries = collector.finish();

            let mut paths: Vec<String> = entries.iter().map(|e| e.path.clone()).collect();
            paths.sort();
            let root_str = root.to_string_lossy().to_string();
            assert_eq!(
                paths,
                vec![
                    format!(r"{root_str}\ProgFiles\y.txt"),
                    format!(r"{root_str}\long_folder_name\x.txt"),
                ]
            );
            let _ = std::fs::remove_dir_all(&root);
        }

        #[test]
        fn scan_state_respects_limit_and_reparse_root() {
            let root = temp_fixture("limit");
            for i in 0..5 {
                write_file(&root.join(format!("f{i}.txt")), b"x");
            }
            let roots = vec![RootInfo {
                frn: 300,
                path: root.to_string_lossy().to_string(),
                quota_ix: 0,
            }];
            let mut state = ScanState::new(&roots, 5, true);
            let mut collector = RootQuotaCollector::new(roots.len(), 3);
            // 搜索根目录本身是重解析点时仍应保留（is_root 例外）。
            assert!(state.on_record(
                &rec(300, 5, ATTR_DIRECTORY | ATTR_REPARSE, "root"),
                &mut collector
            ));
            let mut last = true;
            for i in 0..5 {
                last = state.on_record(&rec(400 + i as u64, 300, 0, &format!("f{i}.txt")), &mut collector);
            }
            // 达到上限后 on_record 立即返回 false，不再收录后续记录。
            assert!(!last);
            let entries = {
                state.finish(&mut collector);
                collector.finish()
            };
            assert_eq!(entries.len(), 3);
            let _ = std::fs::remove_dir_all(&root);
        }

        #[test]
        fn scan_state_distributes_quota_across_roots() {
            let root_a = temp_fixture("quota_a");
            let root_b = temp_fixture("quota_b");
            for i in 0..10 {
                write_file(&root_a.join(format!("a{i}.txt")), b"x");
            }
            for i in 0..2 {
                write_file(&root_b.join(format!("b{i}.txt")), b"x");
            }
            let roots = vec![
                RootInfo {
                    frn: 500,
                    path: root_a.to_string_lossy().to_string(),
                    quota_ix: 0,
                },
                RootInfo {
                    frn: 600,
                    path: root_b.to_string_lossy().to_string(),
                    quota_ix: 1,
                },
            ];
            // 两个根目录、总上限 6：各 3 条配额；root_a 超额，root_b 仅 2 个文件。
            let mut state = ScanState::new(&roots, 5, true);
            let mut collector = RootQuotaCollector::new(2, 6);
            assert!(state.on_record(
                &rec(500, 5, ATTR_DIRECTORY, "a"),
                &mut collector
            ));
            assert!(state.on_record(
                &rec(600, 5, ATTR_DIRECTORY, "b"),
                &mut collector
            ));
            let mut last = true;
            for i in 0..10 {
                last = state.on_record(
                    &rec(700 + i as u64, 500, 0, &format!("a{i}.txt")),
                    &mut collector,
                );
            }
            // root_b 尚未收满配额，即使 root_a 已满也不能提前结束。
            assert!(last);
            for i in 0..2 {
                assert!(state.on_record(
                    &rec(800 + i as u64, 600, 0, &format!("b{i}.txt")),
                    &mut collector,
                ));
            }
            state.finish(&mut collector);
            let entries = collector.finish();
            assert_eq!(entries.len(), 6);
            let b_count = entries.iter().filter(|e| e.name.starts_with('b')).count();
            let a_count = entries.iter().filter(|e| e.name.starts_with('a')).count();
            // root_b 的 2 条全部保留，root_a 用溢出池补齐到 4 条。
            assert_eq!(b_count, 2);
            assert_eq!(a_count, 4);
            let _ = std::fs::remove_dir_all(&root_a);
            let _ = std::fs::remove_dir_all(&root_b);
        }

        #[test]
        fn has_usn_record_requires_complete_v2_record() {
            assert!(!has_usn_record(&[]));
            assert!(!has_usn_record(&[0u8; 8]));
            // 8 字节头 + 一条 60 字节空名 V2 记录。
            let mut buf = vec![0u8; 8 + 60];
            buf[8..12].copy_from_slice(&60u32.to_le_bytes());
            buf[12..14].copy_from_slice(&2u16.to_le_bytes());
            assert!(has_usn_record(&buf));
            // 记录被截断（不足 60 字节）不应误判。
            assert!(!has_usn_record(&buf[..8 + 40]));
            // 非 V2 版本忽略。
            buf[12..14].copy_from_slice(&4u16.to_le_bytes());
            assert!(!has_usn_record(&buf));
            // 记录长度异常（小于 60）时停止解析且不 panic。
            let mut bad = vec![0u8; 100];
            bad[8..12].copy_from_slice(&4u32.to_le_bytes());
            bad[12..14].copy_from_slice(&2u16.to_le_bytes());
            assert!(!has_usn_record(&bad));
        }

        #[test]
        fn volumes_unchanged_rejects_empty_cursors() {
            assert!(!volumes_unchanged(&[]));
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use super::{MftError, MftScanResult};
    use crate::cache::MftCursor;

    pub fn scan(
        _dirs: &[String],
        _limit: usize,
        _max_depth: usize,
        _exclude_dev_libs: bool,
    ) -> Result<MftScanResult, MftError> {
        Err(MftError::Unsupported)
    }

    pub fn available() -> bool {
        false
    }

    pub fn volumes_unchanged(_cursors: &[MftCursor]) -> bool {
        false
    }
}

pub use imp::{available, scan, volumes_unchanged};
