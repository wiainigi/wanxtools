//! 过期 MFT 缓存（带游标）在无管理员权限时的恢复路径：
//! 索引过期 → USN 增量检查（无权限判定 Stale）→ 后台回退目录扫描 → 覆盖缓存。

use wanx_launcher::cache::{self, FileEntry, FileIndex, MftCursor};
use wanx_launcher::index::search_files;
use wanx_launcher::settings::LauncherSettings;

#[test]
fn stale_mft_cache_refreshes_via_directory_scan_fallback() {
    let root = std::env::temp_dir().join(format!("wanx_mft_stale_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let cfg_dir = root.join("cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let cfg_path = cfg_dir.join("config.json");
    let cache_base = root.join("cache");
    // SAFETY: 本测试二进制仅此一个测试，运行期间没有其它线程读取该环境变量。
    unsafe {
        std::env::set_var("WANXTOOLS_CONFIG", &cfg_path);
        std::env::set_var("WANXTOOLS_CACHE", &cache_base);
    }

    let docs = root.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(docs.join("alpha-note.txt"), "hello").unwrap();
    let dirs = vec![docs.to_string_lossy().to_string()];

    // 写入一份已过期、带 USN 游标的伪造 MFT 缓存。
    let fake = FileIndex {
        version: cache::CACHE_VERSION,
        built_at: cache::now_secs().saturating_sub(cache::FILE_INDEX_TTL_SECS + 60),
        dirs: dirs.clone(),
        entries: vec![FileEntry {
            path: r"C:\sentinel\sentinel-mft-unique.txt".to_string(),
            name: "sentinel-mft-unique.txt".to_string(),
            size: 1,
            is_text: false,
            initials: String::new(),
            full_pinyin: Vec::new(),
        }],
        mft_cursors: vec![MftCursor {
            volume: "C:".to_string(),
            journal_id: 0x1234_5678,
            next_usn: 0x9abc,
        }],
        exclude_dev_libs: true,
    };
    let idx_dir = cache::index_dir();
    std::fs::create_dir_all(&idx_dir).unwrap();
    std::fs::write(
        idx_dir.join("files.json"),
        serde_json::to_vec(&fake).unwrap(),
    )
    .unwrap();

    let settings = LauncherSettings {
        search_dirs: dirs.clone(),
        search_filenames: true,
        search_mft: true,
        ..Default::default()
    };

    // 过期索引先在内存中返回旧快照，同时触发后台刷新。
    let first = search_files(&settings, "sentinel-mft-unique");
    assert_eq!(first.len(), 1, "过期缓存应先返回旧快照");

    if wanx_launcher::mft::available() {
        // 管理员环境：USN 检查可能判定无变化而继续复用缓存，本用例只验证无权限回退。
        eprintln!("skip fallback assertions: MFT available in this environment");
        let _ = std::fs::remove_dir_all(&root);
        return;
    }
    assert!(
        matches!(
            wanx_launcher::mft::scan(&dirs, 100, 3, true),
            Err(wanx_launcher::mft::MftError::AccessDenied)
        ),
        "无管理员权限时 MFT 扫描应返回 AccessDenied 以便调用方回退"
    );

    // 等待后台回退目录扫描完成并覆盖缓存（清空 mft_cursors）。
    let mut refreshed = false;
    for _ in 0..100 {
        if let Some(idx) = cache::load_file_index(&dirs) {
            if idx.mft_cursors.is_empty()
                && idx.entries.iter().any(|e| e.name == "alpha-note.txt")
            {
                refreshed = true;
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(refreshed, "后台回退目录扫描未在 5 秒内覆盖过期 MFT 缓存");

    let hits = search_files(&settings, "alpha");
    assert!(
        hits.iter().any(|i| i.title == "alpha-note.txt"),
        "回退后应能搜索到真实文件"
    );
    assert!(
        search_files(&settings, "sentinel-mft-unique").is_empty(),
        "回退后的索引不应再包含伪造缓存条目"
    );

    let _ = std::fs::remove_dir_all(&root);
}
