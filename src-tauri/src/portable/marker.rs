//! 便携模式的标记判定。
//!
//! # 为什么需要固定 magic
//!
//! 旧实现只看 `data/`、`portable.txt`、`portable` 是否存在。标记文件的内容完全不看，
//! 于是"同目录出现一个同名空文件"就会把数据根切到 exe 旁边。更糟的是，标记文件
//! 本身可以是符号链接：指向一个可写目录后，数据根就被重定向到任意位置。
//!
//! 新格式 `portable.flag` 要求：
//!
//! 1. 是**普通文件**（拒绝符号链接、目录、设备等）；
//! 2. 内容恰好是 [`MAGIC`]（允许首尾空白，便于编辑器保存时带换行）。
//!
//! 旧标记继续识别（见 [`inspect`]），但只作为兼容路径，并返回迁移提示。这样老用户
//! 升级后不会突然变成"安装版"、把数据挪到 `%APPDATA%` 里。

use std::path::{Path, PathBuf};

/// 便携标记文件名。
pub const FLAG_FILE: &str = "portable.flag";

/// 标记文件的固定内容（不含换行）。
pub const MAGIC: &str = "MCLINK-PORTABLE-V1";

/// 标记来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerSource {
    /// 新格式 `portable.flag`。
    Flag,
    /// 旧格式：exe 同目录存在 `data/` 目录。
    LegacyDataDir,
    /// 旧格式：exe 同目录存在 `portable.txt` 文件。
    LegacyPortableTxt,
    /// 旧格式：exe 同目录存在 `portable` 文件。
    LegacyPortableFile,
}

impl MarkerSource {
    /// 诊断/日志用的稳定名字。
    #[allow(dead_code)] // 供 B10 的启动日志与插件管理界面展示来源
    pub fn as_str(&self) -> &'static str {
        match self {
            MarkerSource::Flag => "portable.flag",
            MarkerSource::LegacyDataDir => "data/",
            MarkerSource::LegacyPortableTxt => "portable.txt",
            MarkerSource::LegacyPortableFile => "portable",
        }
    }
}

/// 判定结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkerDecision {
    /// 是否按便携模式运行。
    pub portable: bool,
    /// 命中的标记来源；`None` 表示没有标记。
    pub source: Option<MarkerSource>,
    /// 面向日志/界面的提示（旧标记迁移、忽略等）。
    pub warnings: Vec<String>,
}

impl MarkerDecision {
    #[cfg(not(windows))]
    fn installed() -> Self {
        Self {
            portable: false,
            source: None,
            warnings: Vec::new(),
        }
    }
}

/// 标记判定失败。
#[derive(Debug, thiserror::Error)]
pub enum MarkerError {
    #[error("便携标记 {path} 是符号链接，拒绝按便携模式运行（数据根可能被重定向）")]
    Symlink { path: PathBuf },
    #[error("便携标记 {path} 不是普通文件，拒绝按便携模式运行")]
    NotRegularFile { path: PathBuf },
    #[error("便携标记 {path} 内容非法：期望 {MAGIC}")]
    InvalidMagic { path: PathBuf },
    #[error("读取便携标记 {path} 失败: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// 检查 exe 同目录的便携标记。
///
/// # 平台差异
///
/// 非 Windows 平台**恒不判定便携**：Tauri 在 Linux/macOS 上依赖系统 WebView，
/// 裸二进制不满足"拷走就能跑"的语义（详见 `datadir.rs` 的说明）。因此即使有人放了
/// `portable.flag`，也直接忽略——这既是既有行为，也避免把数据写进 AppImage 旁边的
/// 只读位置。
pub fn inspect(exe_dir: &Path) -> Result<MarkerDecision, MarkerError> {
    #[cfg(not(windows))]
    {
        let _ = exe_dir;
        return Ok(MarkerDecision::installed());
    }

    #[cfg(windows)]
    {
        let flag = exe_dir.join(FLAG_FILE);
        match std::fs::symlink_metadata(&flag) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(MarkerError::Symlink { path: flag });
                }
                if !meta.is_file() {
                    return Err(MarkerError::NotRegularFile { path: flag });
                }
                let text = std::fs::read_to_string(&flag).map_err(|source| MarkerError::Io {
                    path: flag.clone(),
                    source,
                })?;
                if text.trim() != MAGIC {
                    return Err(MarkerError::InvalidMagic { path: flag });
                }
                return Ok(MarkerDecision {
                    portable: true,
                    source: Some(MarkerSource::Flag),
                    warnings: Vec::new(),
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => return Err(MarkerError::Io { path: flag, source }),
        }

        // 旧标记：只做兼容，逐个检查，命中第一个即可；全部命中时保留所有来源提示。
        let mut source = None;
        let mut warnings = Vec::new();

        let legacy_data = exe_dir.join("data");
        if let Ok(meta) = std::fs::symlink_metadata(&legacy_data) {
            if meta.file_type().is_symlink() {
                return Err(MarkerError::Symlink { path: legacy_data });
            }
            if meta.is_dir() {
                source = Some(MarkerSource::LegacyDataDir);
                warnings.push(
                    "检测到旧便携标记 data/；建议改用 portable.flag（内容 MCLINK-PORTABLE-V1）"
                        .to_string(),
                );
            }
        }

        for (name, kind) in [
            ("portable.txt", MarkerSource::LegacyPortableTxt),
            ("portable", MarkerSource::LegacyPortableFile),
        ] {
            let path = exe_dir.join(name);
            match std::fs::symlink_metadata(&path) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(MarkerError::Symlink { path });
                    }
                    if meta.is_file() {
                        if source.is_none() {
                            source = Some(kind);
                        }
                        warnings.push(format!(
                            "检测到旧便携标记 {}；建议改用 portable.flag（内容 MCLINK-PORTABLE-V1）",
                            name
                        ));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(source_err) => {
                    return Err(MarkerError::Io {
                        path,
                        source: source_err,
                    })
                }
            }
        }

        Ok(MarkerDecision {
            portable: source.is_some(),
            source,
            warnings,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mclink-marker-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn cleanup(dir: &Path) {
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn empty_dir_is_not_portable() {
        let dir = temp_dir("empty");
        let decision = inspect(&dir).unwrap();
        assert!(!decision.portable);
        assert!(decision.source.is_none());
        assert!(decision.warnings.is_empty());
        cleanup(&dir);
    }

    // 以下四条只对 Windows 有意义：`inspect` 在非 Windows 上恒返回"安装版"，
    // 不读任何标记（见 `inspect` 的平台差异说明）。不加门控会让 Linux CI 全红。
    #[cfg(windows)]
    #[test]
    fn valid_flag_has_magic_and_no_warning() {
        let dir = temp_dir("flag");
        std::fs::write(dir.join(FLAG_FILE), format!("{}\n", MAGIC)).unwrap();
        let decision = inspect(&dir).unwrap();
        assert!(decision.portable);
        assert_eq!(decision.source, Some(MarkerSource::Flag));
        assert!(decision.warnings.is_empty());
        cleanup(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn flag_with_trailing_whitespace_is_accepted() {
        let dir = temp_dir("flag-space");
        std::fs::write(dir.join(FLAG_FILE), format!("  {}  \r\n", MAGIC)).unwrap();
        assert!(inspect(&dir).unwrap().portable);
        cleanup(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn invalid_magic_is_rejected() {
        let dir = temp_dir("bad-magic");
        std::fs::write(dir.join(FLAG_FILE), "not-a-mclink-marker").unwrap();
        let err = inspect(&dir).unwrap_err();
        assert!(matches!(err, MarkerError::InvalidMagic { .. }), "{err}");
        cleanup(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn flag_as_directory_is_rejected() {
        let dir = temp_dir("flag-dir");
        std::fs::create_dir(dir.join(FLAG_FILE)).unwrap();
        let err = inspect(&dir).unwrap_err();
        assert!(matches!(err, MarkerError::NotRegularFile { .. }), "{err}");
        cleanup(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn flag_symlink_is_rejected() {
        let dir = temp_dir("flag-link");
        let target = dir.join("target.txt");
        std::fs::write(&target, MAGIC).unwrap();
        let link = dir.join(FLAG_FILE);

        // 普通用户没有创建符号链接的权限时跳过：这条用例的价值在开发者模式/CI 上。
        if std::os::windows::fs::symlink_file(&target, &link).is_err() {
            cleanup(&dir);
            return;
        }

        let err = inspect(&dir).unwrap_err();
        assert!(matches!(err, MarkerError::Symlink { .. }), "{err}");
        cleanup(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn legacy_markers_are_accepted_with_warning() {
        for (tag, create) in [
            ("legacy-data", 0u8),
            ("legacy-txt", 1u8),
            ("legacy-bare", 2u8),
        ] {
            let dir = temp_dir(tag);
            match create {
                0 => std::fs::create_dir(dir.join("data")).unwrap(),
                1 => std::fs::write(dir.join("portable.txt"), b"").unwrap(),
                _ => std::fs::write(dir.join("portable"), b"").unwrap(),
            }
            let decision = inspect(&dir).unwrap();
            assert!(decision.portable, "{tag}");
            assert!(decision.source.is_some(), "{tag}");
            assert!(!decision.warnings.is_empty(), "{tag}");
            cleanup(&dir);
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn portable_flag_is_ignored_off_windows() {
        let dir = temp_dir("off-windows");
        std::fs::write(dir.join(FLAG_FILE), MAGIC).unwrap();
        std::fs::create_dir(dir.join("data")).unwrap();
        std::fs::write(dir.join("portable.txt"), b"").unwrap();
        std::fs::write(dir.join("portable"), b"").unwrap();
        assert!(!inspect(&dir).unwrap().portable);
        cleanup(&dir);
    }
}
