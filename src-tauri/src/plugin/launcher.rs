//! 外部插件进程的启动与会话文件分发。
//!
//! # 为什么不把令牌放在命令行里
//!
//! 进程命令行在同一台机器上是可以被读到的（`wmic process get commandline`、
//! `/proc/<pid>/cmdline`、部分任务管理器视图）。把一次性启动令牌放进 argv
//! 等于把它公开。因此这里把令牌写进**权限受限的会话文件**，命令行只传文件路径。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::plugin::manifest::RuntimeKind;
use crate::plugin::protocol::PROTOCOL_VERSION;
use crate::plugin::registry::{PluginRecord, PluginSource};

/// 会话文件内容：外部插件启动后读取它来知道该连哪里。
///
/// `psk` 也在其中：PSK 是握手的信任根，核心与插件必须共享同一份。它不出现在
/// 命令行（进程列表可读），只出现在这份**权限受限**的文件里；文件权限由
/// `fs_secure::restrict_to_current_user` 收紧，且路径含插件 ID 哈希、不可猜测。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionDescriptor {
    /// 协议版本。
    pub protocol: u16,
    /// 插件 ID。
    pub plugin_id: String,
    /// 网关地址（不含令牌与插件参数）。
    pub endpoint: String,
    /// 一次性启动令牌。
    pub token: String,
    /// 预共享密钥（hex，64 字符）。插件用它完成 PSK 挑战-应答。
    pub psk: String,
    /// 插件可写的数据目录（见 [`crate::plugin::plugin_data`]）。
    ///
    /// 插件**不得**把运行期状态写进自己的安装目录：那会让下一次扫描的目录级
    /// 验签失败，整个插件被忽略。
    #[serde(default)]
    pub data_dir: String,
    /// 核心期望的心跳间隔（毫秒）。
    pub heartbeat_ms: u64,
}

/// 会话文件路径。
pub fn session_file(runtime_dir: &Path, plugin_id: &str) -> PathBuf {
    runtime_dir.join(format!("{}.session.json", plugin_id))
}

/// 会话文件所在目录（`Plugins/runtime/`）。
///
/// 放在这里而不是让调用方自己拼：卸载插件时要按同一个规则删会话文件，
/// 两处规则不一致就会留下含 PSK 的孤儿文件。
pub fn session_dir(data_dir: &Path) -> PathBuf {
    crate::portable::RootLayout::new(data_dir)
        .plugins_dir()
        .join("runtime")
}

/// 写入会话文件并返回路径。
#[allow(clippy::too_many_arguments)]
pub fn write_session_file(
    runtime_dir: &Path,
    plugin_id: &str,
    endpoint: &str,
    token: &str,
    psk_hex: &str,
    data_dir: &Path,
    heartbeat_ms: u64,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(runtime_dir).map_err(|e| format!("创建插件运行时目录失败: {}", e))?;
    let path = session_file(runtime_dir, plugin_id);
    let desc = SessionDescriptor {
        protocol: PROTOCOL_VERSION,
        plugin_id: plugin_id.to_string(),
        endpoint: endpoint.to_string(),
        token: token.to_string(),
        psk: psk_hex.to_string(),
        data_dir: data_dir.to_string_lossy().to_string(),
        heartbeat_ms,
    };
    let text =
        serde_json::to_string_pretty(&desc).map_err(|e| format!("序列化会话描述失败: {}", e))?;
    std::fs::write(&path, text).map_err(|e| format!("写入会话文件失败: {}", e))?;
    // 收紧权限；失败即上抛——会话文件含一次性启动令牌与 PSK，
    // 不能降级成"只有隐藏属性"。
    crate::plugin::fs_secure::restrict_to_current_user(&path)
        .map_err(|e| format!("收紧会话文件权限失败: {}", e))?;
    Ok(path)
}

/// 启动外部插件进程，返回进程 ID 与会话文件路径。
///
/// `psk` 是核心为该插件生成的预共享密钥：它被写进会话文件（而不是命令行），
/// 插件据此完成 PSK 挑战-应答。**没有它插件连不上核心**——这是外部插件
/// 唯一的密钥交付路径。
///
/// # 只服务原生 `process` 轨道
///
/// `runtime.kind = "process"`：直接执行 `runtime.entry`（插件目录内的可执行文件）。
/// Node 插件**不**走这里：它们由 Node Host 以 fork worker 的形式拉起
/// （`manager::launch_host`），既不需要会话文件，也不经过回环网关。
///
/// B14 删除了"核心用共享 Bun 执行 Node 脚本"的旧轨道，因此这里遇到
/// `kind = node` 会明确报错，而不是换一个解释器顶替。
pub fn spawn(
    record: &PluginRecord,
    endpoint: &str,
    token: &str,
    psk: &[u8; 32],
    data_dir: &Path,
) -> Result<(std::process::Child, PathBuf), String> {
    if record.source != PluginSource::External {
        return Err(format!("{} 不是外部插件，无需启动进程", record.id()));
    }

    let manifest = &record.manifest;
    let entry = manifest
        .resolve_entry(&record.dir)
        .ok_or_else(|| format!("插件 {} 未声明入口文件", record.id()))?;

    // 纵深防御：即使清单校验被绕过，也不允许启动插件目录之外的文件。
    // 先判存在再判越界：`is_within` 对不存在的路径会 canonicalize 失败，
    // 顺序反了会把"文件缺失"误报成"路径越界"。
    if !entry.is_file() {
        return Err(format!("插件入口文件不存在: {}", entry.display()));
    }
    if !is_within(&record.dir, &entry) {
        return Err(format!(
            "拒绝启动插件目录之外的文件: {}",
            entry.display()
        ));
    }

    let workdir = manifest.resolve_workdir(&record.dir);
    if !is_within(&record.dir, &workdir) {
        return Err(format!(
            "拒绝在插件目录之外设置工作目录: {}",
            workdir.display()
        ));
    }

    let runtime_dir = session_dir(data_dir);
    // 可写状态统一放 PluginData/：写进插件目录会让目录级验签失败（见 plugin_data）
    let plugin_data = crate::plugin::plugin_data::ensure(data_dir, record.id())?;
    let session = write_session_file(
        &runtime_dir,
        record.id(),
        endpoint,
        token,
        &hex::encode(psk),
        &plugin_data,
        manifest.limits.heartbeat_ms,
    )?;

    let mut cmd = match manifest.runtime.kind {
        RuntimeKind::Process => std::process::Command::new(&entry),
        RuntimeKind::Node => {
            // B14 删除了"核心拉起 Bun + 回环 WebSocket"的旧 Node 轨道。Node 插件现在
            // 一律走 Node Host 的 worker（`manager::launch_host`），不该出现在这里。
            // 真走到了说明清单校验或路由有缺口——明确报错，不要悄悄用别的解释器顶替。
            return Err(format!(
                "插件 {} 是 Node 轨道（engine=host），应由 Node Host 拉起，不应该由核心直接启动",
                record.id()
            ));
        }
        RuntimeKind::Builtin => {
            return Err(format!("内置插件 {} 不应被拉起", record.id()));
        }
    };
    cmd.current_dir(&workdir);

    // 控制台子系统的插件被拉起时不该弹黑框：日志走 `plugin.log`，
    // 不是 stdout。插件作者因此也不必写 `#![windows_subsystem = "windows"]`。
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        /// `CREATE_NO_WINDOW`
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    for arg in &manifest.runtime.args {
        cmd.arg(substitute(arg, endpoint, &session));
    }
    // 若清单没有显式声明会话参数，默认追加一条，保证插件能拿到连接信息。
    if !manifest
        .runtime
        .args
        .iter()
        .any(|a| a.contains("{token_file}"))
    {
        cmd.arg("--mclink-session").arg(&session);
    }

    // 只透传清单声明的环境变量，避免插件继承核心进程的全部环境（可能含敏感信息）。
    cmd.env_clear();
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    for key in [
        "PATH",
        "SYSTEMROOT",
        "WINDIR",
        "TEMP",
        "TMP",
        "LANG",
        "HOME",
    ] {
        if let Ok(value) = std::env::var(key) {
            env.insert(key.to_string(), value);
        }
    }
    for (k, v) in &manifest.runtime.env {
        env.insert(k.clone(), v.clone());
    }
    cmd.envs(env);

    let child = cmd
        .spawn()
        .map_err(|e| format!("启动插件进程失败 {}: {}", entry.display(), e))?;
    // 把 `Child` 交回调用方保管，而不是只给一个 pid：句柄被丢弃后
    // 既无法 `wait` 回收（Unix 上留下僵尸进程），也无法在超时/退出时 `kill`
    // （Windows 上应用退出后插件进程会继续残留）。见 manager 的 `children` 表。
    Ok((child, session))
}

fn substitute(template: &str, endpoint: &str, session_file: &Path) -> String {
    template
        .replace("{endpoint}", endpoint)
        .replace("{token_file}", &session_file.to_string_lossy())
}

/// `child` 是否位于 `parent` 之内（用于阻止路径逃逸）。
fn is_within(parent: &Path, child: &Path) -> bool {
    let Ok(parent) = parent.canonicalize() else {
        return false;
    };
    let Ok(child) = child.canonicalize() else {
        // 目标尚不存在时，退化为对父目录与文件名的判断。
        return match (child.parent(), child.file_name()) {
            (Some(dir), Some(name)) => dir
                .canonicalize()
                .map(|d| d == parent && !name.is_empty())
                .unwrap_or(false),
            _ => false,
        };
    };
    child.starts_with(&parent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_descriptor_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "mclink-session-{}",
            crate::plugin::crypto::random_hex(5)
        ));
        let psk = [7u8; 32];
        let data = dir.join("PluginData").join("dev.example.a");
        let path = write_session_file(
            &dir,
            "dev.example.a",
            "ws://127.0.0.1:1/plugin",
            "tok",
            &hex::encode(psk),
            &data,
            5000,
        )
        .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let desc: SessionDescriptor = serde_json::from_str(&text).unwrap();
        assert_eq!(desc.plugin_id, "dev.example.a");
        assert_eq!(desc.token, "tok");
        assert_eq!(desc.protocol, PROTOCOL_VERSION);
        // PSK 必须能原样取回：这是外部插件完成握手的唯一来源
        assert_eq!(desc.psk, hex::encode(psk));
        // 数据目录必须是 PluginData/ 下那份，而不是插件安装目录
        assert_eq!(desc.data_dir, data.to_string_lossy());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn substitute_replaces_placeholders() {
        let out = substitute(
            "--s {token_file} --e {endpoint}",
            "ws://127.0.0.1:9/plugin",
            Path::new("C:/x/s.json"),
        );
        assert!(out.contains("ws://127.0.0.1:9/plugin"));
        assert!(out.contains("s.json"));
    }

    #[test]
    fn is_within_rejects_escaping_paths() {
        let dir = std::env::temp_dir();
        assert!(is_within(&dir, &dir.join("child.txt")));
        assert!(!is_within(&dir.join("a"), &dir.join("b.txt")));
    }
}
