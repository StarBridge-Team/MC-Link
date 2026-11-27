//! 日志初始化：`tracing` → stderr（可选同时写文件）。
//!
//! # 为什么日志必须写 stderr
//!
//! 后续的 Node Host 会用 **stdio** 与核心通信：`stdout` 是协议帧，写入任何非协议内容
//! 都会让对端解析失败。Rust 侧虽然不通过 stdout 与 Host 通信，但同一套约束适用于
//! 子进程与诊断输出——把"日志去 stdout"变成硬规则，比事后逐处排查可靠。
//!
//! # 为什么不在 `main()` 初始化
//!
//! 日志文件要落在数据根下，而数据根要到 Tauri `setup` 里才能解析（便携标记、
//! `app_data_dir`）。因此初始化放在 `setup` 的最前面；在此之前发生的错误仍走
//! stderr（`eprintln!`），不会丢失。
//!
//! # 文件输出
//!
//! 单文件追加（`<root>/Logs/mclink.log`），不做轮转。轮转需要额外的日期/大小判断，
//! 留到有真实排障需求时再加；当前目标只是"用户反馈问题时能拿到一份完整日志"。

use std::io::Write;
use std::sync::{Arc, Mutex};

use tracing_subscriber::prelude::*;
use tracing_subscriber::EnvFilter;

use crate::config::app_config::LoggingConfig;
use crate::portable::RootLayout;

/// 日志文件名。
pub const LOG_FILE: &str = "mclink.log";

/// 初始化全局日志订阅者。
///
/// 重复调用（理论上只会发生在测试/热重载）返回错误；调用方应把它当作非致命问题，
/// 继续用已有订阅者。
pub fn init(layout: &RootLayout, config: &LoggingConfig) -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(normalize_level(&config.level)));

    // stderr 始终开启：即使文件打不开，排障信息也不能丢。
    let stderr_layer = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_target(true)
        .with_level(true);

    let file_writer = if config.file {
        match open_log_file(layout) {
            Ok(writer) => Some(writer),
            Err(e) => {
                // 文件日志是增强项，失败不阻断启动；用 stderr 直接说清楚。
                let _ = writeln!(
                    std::io::stderr(),
                    "[日志] 文件日志不可用，仅输出到 stderr: {e}"
                );
                None
            }
        }
    } else {
        None
    };

    match file_writer {
        Some(writer) => {
            let file_layer = tracing_subscriber::fmt::layer()
                .with_writer(writer)
                .with_ansi(false)
                .with_target(true)
                .with_level(true);
            tracing_subscriber::registry()
                .with(filter)
                .with(stderr_layer)
                .with(file_layer)
                .try_init()
                .map_err(|e| anyhow::anyhow!("初始化日志订阅者失败: {e}"))?;
        }
        None => {
            tracing_subscriber::registry()
                .with(filter)
                .with(stderr_layer)
                .try_init()
                .map_err(|e| anyhow::anyhow!("初始化日志订阅者失败: {e}"))?;
        }
    }

    install_panic_hook();
    Ok(())
}

fn normalize_level(level: &str) -> &'static str {
    match level.trim().to_ascii_lowercase().as_str() {
        "trace" => "trace",
        "debug" => "debug",
        "warn" => "warn",
        "error" => "error",
        _ => "info",
    }
}

/// 打开日志文件并返回可克隆的写入器。
///
/// `tracing_subscriber` 的 `MakeWriter` 会在每条日志上调用一次闭包，因此这里用
/// `Arc<Mutex<File>>`：句柄共享，写入串行化，避免多线程日志交错成半行。
fn open_log_file(
    layout: &RootLayout,
) -> anyhow::Result<impl Fn() -> FileWriter + Clone + Send + Sync + 'static> {
    let dir = layout.logs_dir();
    std::fs::create_dir_all(&dir)
        .map_err(|e| anyhow::anyhow!("创建日志目录 {} 失败: {e}", dir.display()))?;
    let path = dir.join(LOG_FILE);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| anyhow::anyhow!("打开日志文件 {} 失败: {e}", path.display()))?;

    let file = Arc::new(Mutex::new(file));
    Ok(move || FileWriter { file: file.clone() })
}

/// 把日志写入共享文件句柄。
#[derive(Clone)]
struct FileWriter {
    file: Arc<Mutex<std::fs::File>>,
}

impl Write for FileWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut file = self
            .file
            .lock()
            .map_err(|_| std::io::Error::other("日志文件锁已中毒"))?;
        file.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let mut file = self
            .file
            .lock()
            .map_err(|_| std::io::Error::other("日志文件锁已中毒"))?;
        file.flush()
    }
}

/// panic 也进日志：默认 hook 只打印到 stderr，且没有时间/级别；先记录再交回原 hook。
fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!("panic: {info}");
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_levels_fall_back_to_info() {
        assert_eq!(normalize_level("VERBOSE"), "info");
        assert_eq!(normalize_level(""), "info");
        assert_eq!(normalize_level(" debug "), "debug");
        assert_eq!(normalize_level("WARN"), "warn");
    }

    #[test]
    fn log_file_is_created_under_logs_dir() {
        let root = std::env::temp_dir().join(format!(
            "mclink-log-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let layout = RootLayout::new(&root);
        let writer = open_log_file(&layout).unwrap();
        let mut file = writer();
        file.write_all(b"hello\n").unwrap();
        file.flush().unwrap();

        let path = layout.logs_dir().join(LOG_FILE);
        assert!(path.is_file());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello\n");
        let _ = std::fs::remove_dir_all(&root);
    }
}
