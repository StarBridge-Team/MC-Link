//! Node 运行时可下载清单：来源、解析与校验。
//!
//! # 为什么有两段来源
//!
//! 清单本来只在资源服务器上（`runtime/node/<os>/manifest.json`）。但资源服务器未备案、
//! 或只是暂时不可达时，"装不上运行时"会让**所有** `engine=host` 插件直接不可用。
//! 因此拉清单失败时改从 `nodejs.org/dist` 的 `SHASUMS256.txt` 现取版本与哈希：
//! 官方清单就是 Node 的正式分发渠道，哈希仍由 `download_verified` 强制校验，安全性不变。
//! 顺序固定为"自家 → 官方"，不要反过来（自家能下发国内镜像，失败率更低）。

use serde::{Deserialize, Serialize};

use crate::asset_server::{assets_server_url, join};

/// 资源服务器上的 Node 运行时清单。
///
/// `urls` 指向官方 Node LTS 压缩包（Windows zip / Unix tar.gz）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeRuntimeManifest {
    pub version: String,
    pub urls: Vec<String>,
    pub sha256: String,
    #[serde(default)]
    pub size: Option<u64>,
}

/// 官方 Node 分发根地址。
const OFFICIAL_DIST: &str = "https://nodejs.org/dist";

/// 国内镜像（npmmirror 的 Node 二进制目录，路径与官方一致）。
const MIRROR_DIST: &str = "https://registry.npmmirror.com/-/binary/node";

fn manifest_url() -> String {
    let os = std::env::consts::OS;
    join(
        &assets_server_url(std::path::Path::new("")),
        &format!("runtime/node/{os}/manifest.json"),
    )
}

fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败: {e}"))
}

/// 当前平台的压缩包后缀（与 [`super::archive`] 接受的格式保持一致）。
fn platform_suffix() -> Result<&'static str, String> {
    if cfg!(target_os = "windows") {
        Ok("-win-x64.zip")
    } else if cfg!(target_os = "linux") {
        Ok("-linux-x64.tar.gz")
    } else {
        Err("当前平台没有官方 Node 压缩包".to_string())
    }
}

/// 从 `SHASUMS256.txt` 里挑出指定后缀的包，返回 `(版本, 文件名, sha256)`。
///
/// 抽成"后缀参数化"是为了能同时在 Windows 与 Linux 上测两种后缀：
/// 这个文件里的换行/空格格式由官方决定，是唯一需要盯住的格式契约。
fn parse_shasums_for(text: &str, suffix: &str) -> Result<(String, String, String), String> {
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(hash), Some(file)) = (parts.next(), parts.next()) else {
            continue;
        };
        if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        if !file.ends_with(suffix) {
            continue;
        }
        let Some(version) = file
            .strip_prefix("node-")
            .and_then(|rest| rest.strip_suffix(suffix))
        else {
            continue;
        };
        if !version.starts_with('v') || version.len() < 2 {
            continue;
        }
        return Ok((
            version.to_string(),
            file.to_string(),
            hash.to_ascii_lowercase(),
        ));
    }
    Err(format!("官方 SHASUMS256 里没有 {suffix} 的压缩包"))
}

/// 当前平台的 `SHASUMS256.txt` 解析（见 [`parse_shasums_for`]）。
fn parse_shasums(text: &str) -> Result<(String, String, String), String> {
    parse_shasums_for(text, platform_suffix()?)
}

/// 从资源服务器拉清单（失败不代表不可用，见 [`fetch_manifest`]）。
async fn fetch_asset_manifest() -> Result<NodeRuntimeManifest, String> {
    let url = manifest_url();
    let resp = http_client()?
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("拉取 Node 运行时清单失败（{url}）: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Node 运行时清单返回 {}（{url}）", resp.status()));
    }
    let manifest: NodeRuntimeManifest = resp
        .json()
        .await
        .map_err(|e| format!("解析 Node 运行时清单失败: {e}"))?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

/// 官方源兜底：从 `latest-v<major>.x/SHASUMS256.txt` 现取版本与哈希。
///
/// 不硬编码版本与哈希：Node LTS 的补丁版本随时在涨，写死一个哈希会在下次补丁发布后
/// 直接失效；而 `SHASUMS256.txt` 本身就是官方的哈希清单，配合下载端的强制校验足够。
async fn official_fallback(major: &str) -> Result<NodeRuntimeManifest, String> {
    let series = format!("latest-v{}.x", major.trim());
    let url = format!("{OFFICIAL_DIST}/{series}/SHASUMS256.txt");
    let text = http_client()?
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("拉取官方 Node 清单失败（{url}）: {e}"))?
        .error_for_status()
        .map_err(|e| format!("官方 Node 清单返回错误（{url}）: {e}"))?
        .text()
        .await
        .map_err(|e| format!("读取官方 Node 清单失败: {e}"))?;

    let (version, file, sha256) = parse_shasums(&text)?;
    let manifest = NodeRuntimeManifest {
        version: version.trim_start_matches('v').to_string(),
        urls: vec![
            format!("{OFFICIAL_DIST}/{version}/{file}"),
            format!("{MIRROR_DIST}/{version}/{file}"),
        ],
        sha256,
        size: None,
    };
    validate_manifest(&manifest)?;
    Ok(manifest)
}

/// 拉取运行时可下载清单：自家资源服务器优先，失败后转官方源。
pub async fn fetch_manifest(major: &str) -> Result<NodeRuntimeManifest, String> {
    match fetch_asset_manifest().await {
        Ok(manifest) => Ok(manifest),
        Err(primary) => {
            tracing::warn!(
                target: "node_host",
                "资源服务器清单不可用（{primary}），改用官方 Node 源兜底"
            );
            official_fallback(major)
                .await
                .map_err(|fallback| format!("{primary}；官方源兜底也失败: {fallback}"))
        }
    }
}

/// 清单完整性校验（纯函数）。
pub fn validate_manifest(manifest: &NodeRuntimeManifest) -> Result<(), String> {
    if manifest.version.trim().is_empty() {
        return Err("Node 运行时清单缺少 version".to_string());
    }
    if manifest.sha256.trim().len() != 64 || !manifest.sha256.chars().all(|c| c.is_ascii_hexdigit())
    {
        return Err("Node 运行时清单的 sha256 必须是 64 位十六进制".to_string());
    }
    if manifest.urls.iter().all(|u| u.trim().is_empty()) {
        return Err("Node 运行时清单没有可用的下载地址".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_requires_sha256_and_download_url() {
        let manifest = NodeRuntimeManifest {
            version: "24.11.1".into(),
            urls: vec!["https://example.invalid/node-v24.11.1-win-x64.zip".into()],
            sha256: "ab".repeat(32),
            size: Some(1),
        };
        validate_manifest(&manifest).unwrap();

        let no_hash = NodeRuntimeManifest {
            sha256: "xyz".into(),
            ..manifest.clone()
        };
        assert!(validate_manifest(&no_hash).is_err());

        let no_url = NodeRuntimeManifest {
            urls: vec!["   ".into()],
            ..manifest
        };
        assert!(validate_manifest(&no_url).is_err());
    }

    /// 资源服务器清单拉不到时的唯一剩余输入就是官方 `SHASUMS256.txt`，
    /// 它的行格式（两个空格、平台后缀）是这段兜底逻辑的全部契约。
    #[test]
    fn shasums_pick_the_platform_package() {
        let text = "\
87245483164e626bcc267117435d5642609c53df37a26cc51d9545cc9956b49a  node-v24.23.0-linux-x64.tar.gz
7f8cb5585b380e593928948c25f94dedea987f5f5a8d51fbbf3b2a1511cc8772  node-v24.23.0-win-x64.zip
";
        let (version, file, hash) = parse_shasums_for(text, "-win-x64.zip").unwrap();
        assert_eq!(version, "v24.23.0");
        assert_eq!(file, "node-v24.23.0-win-x64.zip");
        assert!(hash.starts_with("7f8cb558"), "{hash}");

        let (version, file, _) = parse_shasums_for(text, "-linux-x64.tar.gz").unwrap();
        assert_eq!(version, "v24.23.0");
        assert_eq!(file, "node-v24.23.0-linux-x64.tar.gz");
    }

    #[test]
    fn shasums_reject_malformed_or_mismatched_entries() {
        // 哈希不是 64 位十六进制：不能当成可信条目（宁可报错也不装未校验的包）
        assert!(parse_shasums_for("deadbeef  node-v24.1.0-win-x64.zip\n", "-win-x64.zip").is_err());
        assert!(parse_shasums_for("", "-win-x64.zip").is_err());
        // 后缀不匹配：Linux 包不能拿来满足 Windows 的请求
        let line = format!("{}  node-v24.1.0-win-x64.zip\n", "ab".repeat(32));
        assert!(parse_shasums_for(&line, "-linux-x64.tar.gz").is_err());
    }
}
