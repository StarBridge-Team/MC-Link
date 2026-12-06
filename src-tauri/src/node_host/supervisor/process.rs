//! Host 进程的拉起与进程树清理。
//!
//! 单独成子模块：`supervisor.rs` 只保留生命周期状态机，进程/平台细节放这里，
//! 避免主文件越过 500 行上限。

use std::path::Path;

use tokio::process::{Child, Command};

use crate::node_host::rpc::MAX_FRAME_BYTES;
use crate::node_host::supervisor::PROTOCOL_VERSION;

pub(super) fn spawn_host(node: &Path, script: &Path) -> Result<Child, String> {
    let mut cmd = Command::new(node);
    cmd.arg(script);
    cmd.current_dir(script.parent().unwrap_or_else(|| Path::new(".")));
    cmd.env_clear();
    for key in [
        "PATH",
        "SYSTEMROOT",
        "WINDIR",
        "TEMP",
        "TMP",
        "HOME",
        "USERPROFILE",
        "LANG",
    ] {
        if let Ok(value) = std::env::var(key) {
            cmd.env(key, value);
        }
    }
    cmd.env("MCLINK_HOST_PROTOCOL", PROTOCOL_VERSION.to_string());
    cmd.env("MCLINK_APP_VERSION", env!("CARGO_PKG_VERSION"));
    cmd.env("MCLINK_MAX_FRAME_BYTES", MAX_FRAME_BYTES.to_string());
    cmd.stdin(std::process::Stdio::piped());
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.spawn()
        .map_err(|e| format!("启动 Node Host 失败（{}）: {e}", node.display()))
}

/// 按 pid 杀进程树。Host 下面还有 worker，必须连带。
pub(super) fn kill_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(unix)]
    {
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status();
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
    }
}