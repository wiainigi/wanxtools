//! 缓存目录布局与迁移。
//!
//! 缓存统一存放在缓存根目录下：默认位于程序运行目录的 `cache` 文件夹
//! （即 `<可执行文件所在目录>/cache`），可通过 `general.cache_dir` 配置项修改。
//! 根目录下按工具组件的英文名分文件夹，例如 `wanx-launcher/{icons,index}`。
//! 缓存均为可重建数据，迁移采用「复制成功后删除源文件」的语义。

use crate::config::{Config, TOOL_REGISTRY};
use std::path::{Component, Path, PathBuf};

/// 缓存根目录环境变量覆盖（用于测试隔离与临时调试）。
pub const CACHE_ENV: &str = "WANXTOOLS_CACHE";
/// 更名前使用的缓存环境变量，仍作为回退以保持兼容。
pub const LEGACY_CACHE_ENV: &str = "WANX_CACHE";

/// 迁移统计结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CacheMigration {
    /// 成功迁移的文件数。
    pub moved_files: usize,
    /// 成功迁移的字节数。
    pub moved_bytes: u64,
    /// 目标位置已存在同名文件、跳过复制并清理源文件的数量。
    pub skipped_files: usize,
    /// 迁移失败的条目说明；非空表示旧目录仍有残留文件。
    pub failures: Vec<String>,
}

/// 规范化用户输入的缓存根目录：去除首尾空白、包裹引号与末尾分隔符，
/// 空串表示使用默认位置；盘符根目录（如 `C:\`）保持原样。
pub fn sanitize_root_input(raw: &str) -> String {
    let s = raw.trim().trim_matches('"').trim();
    if s.is_empty() {
        return String::new();
    }
    let trimmed = s.trim_end_matches(['\\', '/']);
    if trimmed.is_empty() || trimmed.ends_with(':') {
        s.to_string()
    } else {
        trimmed.to_string()
    }
}

/// 去掉路径中的 `.`、多余分隔符与可消解的 `..`，不做文件系统访问。
fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

/// 解析配置中的缓存根目录为绝对路径：
/// 空串 → 默认 `<运行目录>/cache`；相对路径相对于程序运行目录解析。
pub fn resolve_cache_root(raw: &str) -> PathBuf {
    let cleaned = sanitize_root_input(raw);
    if cleaned.is_empty() {
        return Config::default_cache_root();
    }
    let p = PathBuf::from(cleaned);
    if p.is_absolute() {
        normalize_path(&p)
    } else {
        normalize_path(&Config::runtime_dir().join(p))
    }
}

/// 用于比较的路径键：统一分隔符、去除末尾分隔符并忽略大小写（Windows 语义）。
fn path_key(path: &Path) -> String {
    let s = path.to_string_lossy().replace('/', "\\");
    let s = s.trim_end_matches('\\');
    s.to_ascii_lowercase()
}

/// 判断两个路径是否指向同一目录（忽略大小写与末尾分隔符差异）。
pub fn same_path(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

/// 判断 `child` 是否严格位于 `parent` 目录内部。
fn is_inside(child: &Path, parent: &Path) -> bool {
    let c = path_key(child);
    let p = path_key(parent);
    c.len() > p.len() && c.starts_with(&p) && c.as_bytes().get(p.len()) == Some(&b'\\')
}

/// 校验缓存根目录迁移是否可行（纯路径检查，不触碰文件系统）。
pub fn validate_cache_move(from: &Path, to: &Path) -> Result<(), String> {
    if same_path(from, to) {
        return Ok(());
    }
    if is_inside(to, from) || is_inside(from, to) {
        return Err("新旧缓存目录不能相互包含，请选择其它目录".into());
    }
    Ok(())
}

/// 确认缓存根目录可创建且可写：创建目录并写入探测文件后立即删除。
pub fn ensure_cache_root_writable(root: &Path) -> Result<(), String> {
    std::fs::create_dir_all(root)
        .map_err(|e| format!("无法创建缓存目录（{}）：{e}", root.display()))?;
    let probe = root.join(format!(".wanx_cache_probe_{}", std::process::id()));
    std::fs::write(&probe, b"")
        .map_err(|e| format!("缓存目录不可写（{}）：{e}", root.display()))?;
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

/// 带跨卷回退的文件移动：优先重命名；失败时复制后删除源文件。
fn move_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    std::fs::copy(src, dst)?;
    std::fs::remove_file(src)
}

fn move_dir_contents(src: &Path, dst: &Path, stats: &mut CacheMigration) {
    let entries = match std::fs::read_dir(src) {
        Ok(rd) => rd,
        Err(e) => {
            stats
                .failures
                .push(format!("读取目录失败 {}：{e}", src.display()));
            return;
        }
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name() else {
            continue;
        };
        let target = dst.join(name);
        let Ok(meta) = entry.metadata() else {
            stats
                .failures
                .push(format!("读取条目失败 {}", path.display()));
            continue;
        };
        if meta.is_dir() {
            if let Err(e) = std::fs::create_dir_all(&target) {
                stats
                    .failures
                    .push(format!("创建目录失败 {}：{e}", target.display()));
                continue;
            }
            move_dir_contents(&path, &target, stats);
            // 子目录内容全部迁移后清理空目录；有残留文件时保留。
            let _ = std::fs::remove_dir(&path);
        } else if meta.is_file() {
            if target.is_file() {
                // 目标已存在（通常为迁移期间新写入的缓存，内容更新），保留目标并删除源文件。
                if std::fs::remove_file(&path).is_ok() {
                    stats.skipped_files += 1;
                } else {
                    stats
                        .failures
                        .push(format!("无法删除重复文件 {}", path.display()));
                }
                continue;
            }
            match move_file(&path, &target) {
                Ok(()) => {
                    stats.moved_files += 1;
                    stats.moved_bytes += meta.len();
                }
                Err(e) => stats
                    .failures
                    .push(format!("迁移文件失败 {}：{e}", path.display())),
            }
        }
    }
}

/// 迁移缓存根目录：把旧根目录下各工具缓存子目录移动到新根目录。
///
/// - 仅迁移注册表中的工具子目录，不触碰旧根目录中的其它文件；旧根目录为空时一并移除。
/// - 新目录中已存在的同名文件以新目录为准，仅清理旧文件。
/// - 单个条目失败不会中断整体迁移，失败说明记录在 [`CacheMigration::failures`]。
pub fn migrate_cache_root(from: &Path, to: &Path) -> Result<CacheMigration, String> {
    validate_cache_move(from, to)?;
    let mut stats = CacheMigration::default();
    if same_path(from, to) {
        return Ok(stats);
    }
    ensure_cache_root_writable(to)?;
    if !from.is_dir() {
        return Ok(stats);
    }
    for meta in TOOL_REGISTRY {
        if meta.hidden {
            continue;
        }
        let src = from.join(meta.cache_dir);
        if !src.is_dir() {
            continue;
        }
        let dst = to.join(meta.cache_dir);
        if let Err(e) = std::fs::create_dir_all(&dst) {
            stats
                .failures
                .push(format!("创建目录失败 {}：{e}", dst.display()));
            continue;
        }
        move_dir_contents(&src, &dst, &mut stats);
        let _ = std::fs::remove_dir(&src);
    }
    // 旧根目录仅在为空时才能被移除，非空说明仍有未迁移内容或其它文件。
    let _ = std::fs::remove_dir(from);
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "wanx_core_cache_test_{}_{}",
            tag,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn resolve_and_compare_paths() {
        assert_eq!(sanitize_root_input("  \"D:\\Data\\\""), "D:\\Data");
        let default = resolve_cache_root("");
        assert!(same_path(&default, &Config::default_cache_root()));
        assert_eq!(
            resolve_cache_root("E:/DevDesktop/Rust/WanX/../WanX/cache"),
            resolve_cache_root("E:\\DevDesktop\\Rust\\WanX\\cache")
        );
        assert!(same_path(Path::new(r"D:\Cache\"), Path::new(r"d:\cache")));
        assert!(validate_cache_move(Path::new(r"D:\cache"), Path::new(r"D:\cache2")).is_ok());
        assert!(validate_cache_move(Path::new(r"D:\cache"), Path::new(r"D:\cache\sub")).is_err());
        assert!(validate_cache_move(Path::new(r"D:\cache\sub"), Path::new(r"D:\cache")).is_err());
    }

    #[test]
    fn migrate_moves_tool_subdirectories() {
        let base = temp_root("migrate");
        let old = base.join("old");
        let new = base.join("new");
        let icons = old.join("wanx-launcher").join("icons");
        let index = old.join("wanx-launcher").join("index");
        std::fs::create_dir_all(&icons).unwrap();
        std::fs::create_dir_all(&index).unwrap();
        std::fs::write(icons.join("a.png"), b"icon-a").unwrap();
        std::fs::write(index.join("start_menu.json"), b"{}").unwrap();
        let new_icons = new.join("wanx-launcher").join("icons");
        std::fs::create_dir_all(&new_icons).unwrap();
        // 新目录已有同名文件时保留新文件并清理旧文件。
        std::fs::write(new_icons.join("a.png"), b"newer").unwrap();

        let stats = migrate_cache_root(&old, &new).unwrap();
        assert!(stats.failures.is_empty(), "{:?}", stats.failures);
        assert_eq!(stats.moved_files, 1);
        assert_eq!(stats.skipped_files, 1);
        assert_eq!(
            std::fs::read(new.join("wanx-launcher").join("icons").join("a.png")).unwrap(),
            b"newer"
        );
        assert!(
            new.join("wanx-launcher")
                .join("index")
                .join("start_menu.json")
                .is_file()
        );
        assert!(!old.exists(), "旧缓存目录应被清理");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn migrate_keeps_unrelated_files_and_reports_invalid_target() {
        let base = temp_root("migrate_safe");
        let old = base.join("old");
        let new = base.join("new");
        std::fs::create_dir_all(old.join("wanx-launcher").join("icons")).unwrap();
        std::fs::write(old.join("wanx-launcher").join("icons").join("a.png"), b"a").unwrap();
        std::fs::write(old.join("keep.txt"), b"unrelated").unwrap();

        let stats = migrate_cache_root(&old, &new).unwrap();
        assert_eq!(stats.moved_files, 1);
        assert!(stats.failures.is_empty());
        assert!(
            new.join("wanx-launcher")
                .join("icons")
                .join("a.png")
                .is_file()
        );
        // 非缓存文件不迁移，旧目录因此保留。
        assert!(old.join("keep.txt").is_file());
        assert!(!old.join("wanx-launcher").exists());

        // 目标目录为新根目录的子目录：拒绝。
        assert!(migrate_cache_root(&new, &new.join("sub")).is_err());
        // 目标路径被已有文件占用：不可写校验失败。
        let blocker = base.join("blocker");
        std::fs::write(&blocker, b"file").unwrap();
        assert!(migrate_cache_root(&new, &blocker).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
