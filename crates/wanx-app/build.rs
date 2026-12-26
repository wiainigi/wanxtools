//! 构建脚本：从项目根目录的 `Logo.png` 生成多尺寸 ICO 并嵌入 exe 资源。
//!
//! 图标资源组 ID 固定为 `1`（`1 ICON "wanx-logo.ico"`），运行时通过
//! `LoadImageW(GetModuleHandleW(null), MAKEINTRESOURCE(1), ...)` 取得同一图标，
//! 用于主窗口 WM_SETICON 与系统托盘。

use std::io::Cursor;
use std::path::{Path, PathBuf};

/// 生成的 ICO 包含的尺寸（像素）；256 尺寸使用 PNG 压缩（Windows Vista+ 支持）。
const ICON_SIZES: &[u32] = &[16, 24, 32, 48, 64, 128, 256];

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let logo = manifest.join("../../Logo.png");
    println!("cargo:rerun-if-changed={}", logo.display());

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let ico_path = out_dir.join("wanx-logo.ico");
    if let Err(err) = build_ico(&logo, &ico_path) {
        panic!("[WanxTools] 从 {} 生成 ICO 失败：{err}", logo.display());
    }

    let rc_path = out_dir.join("wanx-resource.rc");
    let ico_rc = ico_path.to_string_lossy().replace('\\', "/");
    std::fs::write(&rc_path, format!("1 ICON \"{ico_rc}\"\n")).expect("写入 rc 文件");
    println!("cargo:rerun-if-changed={}", rc_path.display());

    embed_resource::compile(&rc_path, embed_resource::NONE)
        .manifest_optional()
        .expect("嵌入 Windows 图标资源失败");
}

/// 读取 PNG logo，缩放为多个尺寸并写出标准 ICO 文件（条目使用 PNG 数据）。
fn build_ico(source: &Path, target: &Path) -> Result<(), String> {
    let bytes = std::fs::read(source).map_err(|e| format!("读取失败：{e}"))?;
    let img = image::load_from_memory(&bytes)
        .map_err(|e| format!("解码失败：{e}"))?
        .to_rgba8();

    let mut entries: Vec<(u32, Vec<u8>)> = Vec::with_capacity(ICON_SIZES.len());
    for &size in ICON_SIZES {
        let frame = if img.width() == size && img.height() == size {
            img.clone()
        } else {
            image::imageops::resize(&img, size, size, image::imageops::FilterType::Lanczos3)
        };
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(frame)
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .map_err(|e| format!("编码 {size}px PNG 失败：{e}"))?;
        entries.push((size, png));
    }

    let mut ico = Vec::new();
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type = icon
    ico.extend_from_slice(&(entries.len() as u16).to_le_bytes());

    let mut offset = 6 + entries.len() * 16;
    for (size, png) in &entries {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        ico.push(dim); // width
        ico.push(dim); // height
        ico.push(0); // color count
        ico.push(0); // reserved
        ico.extend_from_slice(&1u16.to_le_bytes()); // planes
        ico.extend_from_slice(&32u16.to_le_bytes()); // bit count
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
        ico.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += png.len();
    }
    for (_, png) in &entries {
        ico.extend_from_slice(png);
    }

    std::fs::write(target, ico).map_err(|e| format!("写入 ICO 失败：{e}"))
}
