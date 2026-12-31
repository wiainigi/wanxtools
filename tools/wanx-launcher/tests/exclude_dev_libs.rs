//! 「排除开发库」开关的索引缓存语义测试：
//! - 开启时 node_modules / .git / .pip 等开发库目录不进入索引；
//! - 关闭后应识别缓存与当前设置不一致并重建，收录开发库目录内文件；
//! - 系统目录（AppData）与普通隐藏目录（.hidden）始终不收录。

use wanx_launcher::cache;
use wanx_launcher::index::search_files;
use wanx_launcher::settings::LauncherSettings;

#[test]
fn exclude_dev_libs_switch_rebuilds_index() {
    let root = std::env::temp_dir().join(format!("wanx_devlibs_cache_test_{}", std::process::id()));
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
    std::fs::create_dir_all(docs.join("src")).unwrap();
    std::fs::create_dir_all(docs.join("node_modules")).unwrap();
    std::fs::create_dir_all(docs.join(".git")).unwrap();
    std::fs::create_dir_all(docs.join(".pip")).unwrap();
    std::fs::create_dir_all(docs.join("AppData")).unwrap();
    std::fs::create_dir_all(docs.join(".hidden")).unwrap();
    std::fs::write(docs.join("src").join("normal-doc.txt"), "hello").unwrap();
    std::fs::write(docs.join("node_modules").join("pkg-unique.js"), "x").unwrap();
    std::fs::write(docs.join(".git").join("config-unique"), "x").unwrap();
    std::fs::write(docs.join(".pip").join("cache-unique.txt"), "x").unwrap();
    std::fs::write(docs.join("AppData").join("appdata-unique.txt"), "x").unwrap();
    std::fs::write(docs.join(".hidden").join("dot-unique.txt"), "x").unwrap();
    let dirs = vec![docs.to_string_lossy().to_string()];

    let base_settings = LauncherSettings {
        search_dirs: dirs.clone(),
        search_filenames: true,
        search_contents: false,
        // 强制走目录扫描，避免依赖当前进程是否具备管理员权限。
        search_mft: false,
        exclude_dev_libs: true,
        ..Default::default()
    };

    let hit = |s: &LauncherSettings, q: &str| -> bool {
        search_files(s, q).iter().any(|i| i.title.contains(q))
    };

    // 默认开启：普通文件可搜，开发库目录、系统目录与普通隐藏目录都不收录。
    assert!(hit(&base_settings, "normal-doc"));
    assert!(!hit(&base_settings, "pkg-unique"));
    assert!(!hit(&base_settings, "config-unique"));
    assert!(!hit(&base_settings, "cache-unique"));
    assert!(!hit(&base_settings, "appdata-unique"));
    assert!(!hit(&base_settings, "dot-unique"));

    // 关闭开关：缓存与当前设置不一致必须重建，开发库目录内文件变为可搜。
    let include_dev = LauncherSettings {
        exclude_dev_libs: false,
        ..base_settings.clone()
    };
    assert!(hit(&include_dev, "pkg-unique"));
    assert!(hit(&include_dev, "config-unique"));
    assert!(hit(&include_dev, "cache-unique"));
    assert!(hit(&include_dev, "normal-doc"));
    assert!(!hit(&include_dev, "appdata-unique"));
    assert!(!hit(&include_dev, "dot-unique"));

    // 重新开启：再次重建，开发库文件不再出现。
    assert!(hit(&base_settings, "normal-doc"));
    assert!(!hit(&base_settings, "pkg-unique"));
    assert!(!hit(&base_settings, "config-unique"));
    assert!(!hit(&base_settings, "cache-unique"));

    // 落盘缓存记录当前开关状态（写入节流可能使本用例只保留首次写盘结果，故仅校验字段存在）。
    if let Some(idx) = cache::load_file_index(&dirs) {
        assert_eq!(idx.exclude_dev_libs, true);
    }

    let _ = std::fs::remove_dir_all(&root);
}
