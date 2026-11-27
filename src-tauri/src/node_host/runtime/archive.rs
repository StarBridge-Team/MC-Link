//! Node 运行时压缩包的安全解压与可执行文件定位。
//!
//! 从 `runtime.rs` 拆出：解压是纯文件处理，和"清单/状态/下载"不是一回事；
//! 单独成子模块也避免主文件越过 500 行上限。

use std::io;
use std::path::{Path, PathBuf};

use crate::node_host::runtime::{node_exe, NodeRuntimeManifest};

/// 从清单里选出压缩包文件名（按扩展名）。
pub(super) fn archive_file_name(manifest: &NodeRuntimeManifest) -> Result<String, String> {
    for url in &manifest.urls {
        let path = url.split(['?', '#']).next().unwrap_or(url);
        let lower = path.to_ascii_lowercase();
        if lower.ends_with(".zip") {
            return Ok("node.zip".to_string());
        }
        if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
            return Ok("node.tar.gz".to_string());
        }
    }
    Err(format!(
        "Node 运行时清单没有 .zip / .tar.gz 地址（版本 {}）",
        manifest.version
    ))
}

/// 安全解压：拒绝路径逃逸、绝对路径与符号链接。
pub(super) fn extract_archive(archive: &Path, dest: &Path) -> Result<(), String> {
    let name = archive
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if name.ends_with(".zip") {
        extract_zip(archive, dest)
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        extract_tar_gz(archive, dest)
    } else {
        Err(format!("不支持的 Node 压缩包格式: {}", archive.display()))
    }
}

fn extract_zip(archive: &Path, dest: &Path) -> Result<(), String> {
    let file = std::fs::File::open(archive)
        .map_err(|e| format!("打开 Node 压缩包失败（{}）: {e}", archive.display()))?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| format!("解析 Node zip 失败（{}）: {e}", archive.display()))?;

    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|e| format!("读取 zip 条目失败: {e}"))?;
        // `enclosed_name` 已经拒绝 `..` 与绝对路径；这里再拒绝符号链接，
        // 否则解压出来的链接可以指向任意位置。
        let Some(relative) = entry.enclosed_name() else {
            return Err(format!("zip 条目路径越界: {}", entry.name()));
        };
        if entry
            .unix_mode()
            .map(|mode| mode & 0o170000 == 0o120000)
            .unwrap_or(false)
        {
            return Err(format!("zip 条目是符号链接，拒绝解压: {}", entry.name()));
        }
        let out = dest.join(relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&out)
                .map_err(|e| format!("创建解压目录失败（{}）: {e}", out.display()))?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("创建解压目录失败（{}）: {e}", parent.display()))?;
        }
        let mut target = std::fs::File::create(&out)
            .map_err(|e| format!("创建解压文件失败（{}）: {e}", out.display()))?;
        io::copy(&mut entry, &mut target)
            .map_err(|e| format!("写入解压文件失败（{}）: {e}", out.display()))?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&out, std::fs::Permissions::from_mode(mode));
        }
    }
    Ok(())
}

fn extract_tar_gz(archive: &Path, dest: &Path) -> Result<(), String> {
    let file = std::fs::File::open(archive)
        .map_err(|e| format!("打开 Node 压缩包失败（{}）: {e}", archive.display()))?;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut tar = tar::Archive::new(decoder);
    let entries = tar
        .entries()
        .map_err(|e| format!("解析 Node tar.gz 失败: {e}"))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| format!("读取 tar 条目失败: {e}"))?;
        let kind = entry.header().entry_type();
        if kind.is_symlink() || kind.is_hard_link() {
            return Err(format!(
                "tar 条目是链接，拒绝解压: {}",
                entry.path().map(|p| p.display().to_string()).unwrap_or_default()
            ));
        }
        // `unpack_in` 会校验路径不逃逸；返回值 false 表示跳过了不安全路径。
        let unpacked = entry
            .unpack_in(dest)
            .map_err(|e| format!("解压 tar 条目失败: {e}"))?;
        if !unpacked {
            return Err("tar 条目路径越界".to_string());
        }
    }
    Ok(())
}

/// 在解压目录里找到 `node(.exe)`（优先常见位置，最后才递归）。
pub(super) fn find_node_exe(root: &Path) -> Option<PathBuf> {
    fn walk(dir: &Path, depth: usize) -> Option<PathBuf> {
        let direct = node_exe(dir);
        if direct.is_file() {
            return Some(direct);
        }
        if depth >= 3 {
            return None;
        }
        let entries = std::fs::read_dir(dir).ok()?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if let Some(found) = walk(&path, depth + 1) {
                    return Some(found);
                }
            }
        }
        None
    }
    walk(root, 0)
}

/// 解压后真正的包根：Windows 是 `node.exe` 所在目录，Unix 是 `bin/` 的父目录。
pub(super) fn package_root(exe: &Path, staging: &Path) -> PathBuf {
    if cfg!(windows) {
        exe.parent().unwrap_or(staging).to_path_buf()
    } else {
        exe.parent()
            .and_then(|bin| bin.parent())
            .unwrap_or(staging)
            .to_path_buf()
    }
}