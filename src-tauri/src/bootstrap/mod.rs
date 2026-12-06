//! 启动期一次性装配。
//!
//! `lib.rs` 只做 wiring；"解析根目录 → 建目录 → 读运行配置 → 初始化日志"这一串
//! 顺序敏感的动作放在这里，避免 `setup` 闭包继续膨胀（`lib.rs` 已有单文件上限）。
//!
//! 顺序为什么不能换：
//!
//! 1. 先有数据根，才能定位 `config.toml` 与 `Logs/`；
//! 2. 先读配置，才能知道日志级别与是否写文件；
//! 3. 日志必须尽早就绪，后续子系统才有一致的输出通道。
//!
//! 配置损坏/版本过高都**不阻断启动**：使用默认运行配置并留痕，用户仍能进入应用。

use std::io::Write;
use std::path::Path;

use crate::config::app_config::{self, AppConfig};
use crate::portable::RootLayout;

/// 初始化数据根、运行配置与日志，返回布局供后续子系统使用。
pub fn init_runtime(data_dir: &Path) -> Result<RootLayout, String> {
    let layout = RootLayout::new(data_dir);
    layout.ensure_base()?;

    let config = match app_config::load(&layout) {
        Ok(loaded) => {
            if loaded.recovered {
                let _ = writeln!(
                    std::io::stderr(),
                    "[配置] config.toml 解析失败，已隔离为 {} 并改用默认值",
                    loaded
                        .backup
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "（隔离失败，原文件保留）".to_string())
                );
            }
            loaded.value
        }
        Err(e) => {
            let _ = writeln!(std::io::stderr(), "[配置] {e}；本次使用默认运行配置");
            AppConfig::default()
        }
    };

    if let Err(e) = crate::logging::init(&layout, &config.logging) {
        let _ = writeln!(
            std::io::stderr(),
            "[日志] 初始化失败（继续使用 stderr）: {e}"
        );
    }

    Ok(layout)
}
