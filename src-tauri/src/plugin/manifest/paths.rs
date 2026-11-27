//! 清单里的路径/ID/入口扩展名校验。
//!
//! 这些是纯函数，和清单结构无关；拆出来让 `manifest.rs` 保持在行数上限内。

use std::path::{Component, Path};

/// 判断是否为 Node 入口脚本（扩展名大小写不敏感）。
///
/// 只认这三种扩展名：`.ts` 也能被 Bun 直接跑，但我们**刻意不支持**——发布包里的
/// TypeScript 会让"用户机器上跑的到底是什么"变得不确定（Bun 版本一变，转译规则就变）。
/// 作者应当在构建期用 `bun build` 产出 `.js`。
pub fn is_node_script(entry: &str) -> bool {
    let lower = entry.trim().to_ascii_lowercase();
    [".js", ".mjs", ".cjs"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

/// Host 轨道的 CJS 入口判定。
///
/// v1 只支持 CJS：ESM 的 `import` 无法被 `Module._load` 钩子可靠拦截，
/// 而 `engine=host` 的卖点之一就是"代理层有统一落点"。
pub fn is_host_entry(entry: &str) -> bool {
    let lower = entry.trim().to_ascii_lowercase();
    lower.ends_with(".js") || lower.ends_with(".cjs")
}

/// 校验插件 ID：小写字母、数字、点、短横线、下划线；至少两段。
pub fn validate_plugin_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > 96 {
        return Err("插件 ID 长度非法".to_string());
    }
    if !id.contains('.') {
        return Err(format!("插件 ID 必须是反向域名风格（至少两段）: {}", id));
    }
    let ok = id
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_'));
    if !ok {
        return Err(format!("插件 ID 含非法字符: {}", id));
    }
    if id.starts_with('.') || id.ends_with('.') || id.contains("..") {
        return Err(format!("插件 ID 点号位置非法: {}", id));
    }
    Ok(())
}

/// 判断是否为不越界的相对路径。
///
/// 拒绝绝对路径、盘符前缀、`..` 以及路径分隔符混合等一切可能逃逸插件目录的写法。
///
/// # 为什么显式识别盘符而不是只靠 `is_absolute()`
///
/// `is_absolute()` 跟随**编译平台**：Linux 上 `Path::new("C:/evil.exe")` 不是绝对路径，
/// `C:` 只是个普通文件名组件，于是会**通过**校验。同一份清单在 Windows 与 Linux
/// 构建下被解释成不同结果 —— 审计记录过的"平台相关行为漂移"。
/// 这里改为按字符串直接拒绝，判定在所有平台一致。
pub fn is_safe_relative_path(p: &str) -> bool {
    let p = p.trim();
    if p.is_empty() {
        return false;
    }

    // Windows 盘符：`C:` / `C:/` / `C:\`
    let bytes = p.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return false;
    }
    // UNC：`\\server\share` 或 `//server/share`
    if p.starts_with(r"\\") || p.starts_with("//") {
        return false;
    }
    // 反斜杠一律拒绝（合法相对路径只用 `/`）
    if p.contains('\\') {
        return false;
    }

    let path = Path::new(p);
    if path.is_absolute() {
        return false;
    }
    for comp in path.components() {
        match comp {
            Component::Normal(_) => {}
            _ => return false,
        }
    }
    true
}