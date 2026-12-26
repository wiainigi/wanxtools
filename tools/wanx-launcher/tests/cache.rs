//! 缓存目录与搜索索引回归测试：通过 `WANXTOOLS_CACHE` 隔离缓存根目录，验证
//! `<缓存根>/wanx-launcher/{icons,index}` 的生成与复用。

use std::path::PathBuf;
use wanx_launcher::cache;
use wanx_launcher::index::{refresh_start_menu_cache, search_files, warm_icons_in_background};
use wanx_launcher::settings::LauncherSettings;

#[test]
fn launcher_cache_layout_and_search_index() {
    let root =
        std::env::temp_dir().join(format!("wanx_launcher_cache_test_{}", std::process::id()));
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
    // 缓存应按工具组件英文名分目录位于缓存根目录下。
    assert_eq!(cache::cache_root(), cache_base.join("wanx-launcher"));

    // 准备搜索目录样本。
    let docs = root.join("docs");
    std::fs::create_dir_all(docs.join("nested")).unwrap();
    std::fs::write(docs.join("alpha-note.txt"), "nothing here").unwrap();
    std::fs::write(docs.join("测试报告.txt"), "nothing here").unwrap();
    std::fs::write(
        docs.join("nested").join("report.md"),
        "contains the SEARCH_NEEDLE inside",
    )
    .unwrap();

    let settings = LauncherSettings {
        search_dirs: vec![docs.to_string_lossy().to_string()],
        search_filenames: true,
        search_contents: true,
        ..Default::default()
    };

    // 1. 文件名搜索命中，并生成文件索引缓存。
    let by_name = search_files(&settings, "alpha");
    assert!(
        by_name
            .iter()
            .any(|i| i.title == "alpha-note.txt" && i.tab == "files"),
        "文件名搜索未命中：{}",
        by_name.len()
    );
    // 中文文件名：首字母与全拼均可命中。
    for q in ["csbg", "ceshibaogao", "shibaogao"] {
        assert!(
            search_files(&settings, q)
                .iter()
                .any(|i| i.title == "测试报告.txt" && i.tab == "files"),
            "中文文件名拼音搜索未命中：{q}"
        );
    }
    let files_cache = cache::index_dir().join("files.json");
    assert!(
        files_cache.is_file(),
        "缺少文件索引缓存：{}",
        files_cache.display()
    );
    let loaded = cache::load_file_index(&settings.search_dirs).expect("文件索引缓存不可复用");
    assert_eq!(loaded.dirs, settings.search_dirs);
    assert!(
        loaded
            .entries
            .iter()
            .any(|e| e.name == "report.md" && e.is_text)
    );
    assert!(
        loaded.entries.iter().any(|e| e.name == "测试报告.txt"
            && e.full_pinyin.iter().any(|p| p.starts_with("ceshibaogao")))
    );
    assert_eq!(loaded.entries.len(), 3);

    // 2. 文件内容搜索命中（基于同一索引）。
    let by_content = search_files(&settings, "search_needle");
    assert!(
        by_content
            .iter()
            .any(|i| i.title == "report.md" && i.tab == "content"),
        "内容搜索未命中：{}",
        by_content.len()
    );

    // 3. 开始菜单索引写入同一缓存根目录。
    refresh_start_menu_cache();
    let start_menu_cache = cache::index_dir().join("start_menu.json");
    assert!(
        start_menu_cache.is_file(),
        "缺少开始菜单索引缓存：{}",
        start_menu_cache.display()
    );
    let start_menu = cache::load_start_menu().expect("开始菜单索引缓存不可读取");
    let rebuilt = wanx_launcher::start_menu_apps();
    assert_eq!(start_menu.apps.len(), rebuilt.len());

    // 4. 应用图标缓存落在 <缓存根>/wanx-launcher/icons，不再写入配置目录。
    #[cfg(target_os = "windows")]
    {
        let target = r"C:\Windows\System32\notepad.exe";
        if std::path::Path::new(target).is_file() {
            let icon = wanx_ui::win32::app_icon_png(target).expect("无法提取 notepad 图标");
            let icon_path = PathBuf::from(&icon);
            assert!(icon_path.is_file());
            assert!(
                icon_path.starts_with(cache::icons_dir()),
                "图标未写入缓存目录：{}",
                icon_path.display()
            );
            assert!(!cache::cache_root().starts_with(&cfg_dir.join("icons")));
            assert!(!cfg_dir.join("icons").join("dummy").exists());
            // 二次调用命中进程内记忆，返回相同路径。
            assert_eq!(
                wanx_ui::win32::app_icon_png(target).as_deref(),
                Some(icon.as_str())
            );
            // 后台线程（图标预热线程路径）同样可提取。
            wanx_ui::win32::clear_app_icon_memo();
            let bg = std::thread::spawn(move || wanx_ui::win32::app_icon_png(target))
                .join()
                .unwrap();
            assert!(bg.is_some(), "后台线程提取图标失败");
            // 后台预热入口：清空记忆后仍能生成 PNG 缓存。
            wanx_ui::win32::clear_app_icon_memo();
            warm_icons_in_background(&[target.to_string()]);
            let mut generated = false;
            for _ in 0..40 {
                if let Ok(rd) = std::fs::read_dir(cache::icons_dir()) {
                    if rd
                        .flatten()
                        .any(|e| e.path().extension().and_then(|x| x.to_str()) == Some("png"))
                    {
                        generated = true;
                        break;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            assert!(generated, "后台图标预热未生成 PNG 缓存");
        }
    }

    let _ = std::fs::remove_dir_all(&root);
}
