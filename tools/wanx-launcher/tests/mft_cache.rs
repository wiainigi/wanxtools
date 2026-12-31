//! NTFS MFT 索引缓存语义测试（非管理员权限下的回退行为）：
//! - `search_mft = true` 时接受由 MFT 构建并带 `mft_cursors` 的缓存（不重建）；
//! - `search_mft = false` 时忽略 MFT 缓存，回退目录扫描并生成无游标的新缓存。

use wanx_launcher::cache::{self, FileEntry, MftCursor};
use wanx_launcher::index::search_files;
use wanx_launcher::settings::LauncherSettings;

#[test]
fn mft_cache_reused_when_enabled_and_ignored_when_disabled() {
    let root = std::env::temp_dir().join(format!("wanx_mft_cache_test_{}", std::process::id()));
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
    std::fs::create_dir_all(docs.join("nested")).unwrap();
    std::fs::write(docs.join("alpha-note.txt"), "hello").unwrap();
    std::fs::write(docs.join("nested").join("report.md"), "needle").unwrap();
    let dirs = vec![docs.to_string_lossy().to_string()];

    // 伪造一份“由管理员权限的 MFT 构建”的新鲜缓存。
    let sentinel = FileEntry {
        path: r"C:\sentinel\sentinel-mft-unique.txt".to_string(),
        name: "sentinel-mft-unique.txt".to_string(),
        size: 1,
        is_text: false,
        initials: String::new(),
        full_pinyin: Vec::new(),
    };
    let cursors = vec![MftCursor {
        volume: "C:".to_string(),
        journal_id: 0x1234_5678,
        next_usn: 0x9abc,
    }];
    assert!(cache::save_file_index(&dirs, vec![sentinel], cursors.clone(), true));

    // 开关开启：直接复用 MFT 缓存（能搜到仅存在于缓存中的哨兵条目），不触发重建。
    let enabled = LauncherSettings {
        search_dirs: dirs.clone(),
        search_filenames: true,
        search_mft: true,
        ..Default::default()
    };
    let hits = search_files(&enabled, "sentinel-mft-unique");
    assert_eq!(hits.len(), 1, "应复用 MFT 缓存命中哨兵条目");
    assert_eq!(hits[0].title, "sentinel-mft-unique.txt");
    let on_disk = cache::load_file_index(&dirs).expect("缓存应仍可读取");
    assert_eq!(on_disk.mft_cursors, cursors, "复用缓存不应重写 mft_cursors");
    assert_eq!(on_disk.entries.len(), 1);

    // 开关关闭：内存/磁盘中的 MFT 缓存均不可用，按目录扫描重建。
    let disabled = LauncherSettings {
        search_mft: false,
        ..enabled.clone()
    };
    let hits = search_files(&disabled, "alpha");
    assert!(
        hits.iter().any(|i| i.title == "alpha-note.txt"),
        "关闭 MFT 后应回退目录扫描并命中真实文件"
    );
    assert!(
        search_files(&disabled, "sentinel-mft-unique").is_empty(),
        "关闭 MFT 后不应再使用伪造的 MFT 缓存条目"
    );
    let rebuilt = cache::load_file_index(&dirs).expect("重建后的缓存应可读取");
    assert!(
        rebuilt.mft_cursors.is_empty(),
        "目录扫描生成的索引不应携带 MFT 游标"
    );
    assert_eq!(rebuilt.entries.len(), 2);
    assert!(rebuilt.entries.iter().any(|e| e.name == "alpha-note.txt"));
    assert!(rebuilt.entries.iter().any(|e| e.name == "report.md"));

    // 缓存版本号符合预期（v5 记录 exclude_dev_libs）。
    let raw: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(cache::index_dir().join("files.json")).unwrap())
            .unwrap();
    assert_eq!(raw["version"], cache::CACHE_VERSION);
    assert_eq!(cache::CACHE_VERSION, 5);

    let _ = std::fs::remove_dir_all(&root);
}
