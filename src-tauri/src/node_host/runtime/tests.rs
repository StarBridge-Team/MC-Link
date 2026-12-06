use std::path::Path;

use super::*;

fn temp_layout() -> RootLayout {
    let root = std::env::temp_dir().join(format!(
        "mclink-node-runtime-{}",
        crate::plugin::crypto::random_hex(6)
    ));
    std::fs::create_dir_all(&root).unwrap();
    RootLayout::new(root)
}

/// 按平台写入 `node(.exe)`：Unix 下它在 `bin/` 子目录，必须先建父目录
/// （Windows 平铺，父目录就是安装目录本身）。少了这一步 Linux CI 会全红。
fn write_node_exe(dir: &Path, bytes: &[u8]) {
    let exe = node_exe(dir);
    if let Some(parent) = exe.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&exe, bytes).unwrap();
}

#[test]
fn missing_runtime_is_actionable() {
    std::env::remove_var(DEV_OVERRIDE_ENV);
    let layout = temp_layout();
    let err = resolve(&layout, "24").unwrap_err();
    assert!(err.contains("未安装"), "{err}");
    assert_eq!(status(&layout, "24").source, "missing");
    let _ = std::fs::remove_dir_all(&layout.root);
}

#[test]
fn installed_layout_is_detected() {
    std::env::remove_var(DEV_OVERRIDE_ENV);
    let layout = temp_layout();
    let dir = node_dir(&layout, "24");
    std::fs::create_dir_all(&dir).unwrap();
    write_node_exe(&dir, b"fake");
    std::fs::write(
        state_path(&dir),
        serde_json::json!({ "version": "24.11.1", "sha256": "ab", "installed_at": 1 })
            .to_string(),
    )
    .unwrap();
    assert!(resolve(&layout, "24").unwrap().is_file());
    assert_eq!(status(&layout, "24").version.as_deref(), Some("24.11.1"));
    let _ = std::fs::remove_dir_all(&layout.root);
}

#[test]
fn manifest_requires_sha256_and_archive_url() {
    let manifest = NodeRuntimeManifest {
        version: "24.11.1".into(),
        urls: vec!["https://example.invalid/node-v24.11.1-win-x64.zip".into()],
        sha256: "ab".repeat(32),
        size: Some(1),
    };
    validate_manifest(&manifest).unwrap();
    assert_eq!(archive_file_name(&manifest).unwrap(), "node.zip");

    let no_hash = NodeRuntimeManifest {
        sha256: "xyz".into(),
        ..manifest.clone()
    };
    assert!(validate_manifest(&no_hash).is_err());

    let no_archive = NodeRuntimeManifest {
        urls: vec!["https://example.invalid/node.tar.xz".into()],
        ..manifest
    };
    assert!(archive_file_name(&no_archive).is_err());
}


// ---------------------------------------------------------------
// `.prev` 回滚（B13 故障注入）
//
// 这些用例不走网络：只喂一个"解压好的目录"，直接验证替换/回滚的现场。
// 真实的下载 + 解压由 `ensure` 负责，与回滚是两件事。
// ---------------------------------------------------------------

/// 造一对"旧运行时 / 新运行时"目录，返回 (layout, dir, prev, staging)。
fn swap_fixture(tag: &str) -> (RootLayout, PathBuf, PathBuf, PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "mclink-node-prev-{}-{}",
        tag,
        crate::plugin::crypto::random_hex(6)
    ));
    std::fs::create_dir_all(&root).unwrap();
    let layout = RootLayout::new(root);
    let dir = node_dir(&layout, "24");
    let prev = prev_dir(&layout, "24");
    // 旧运行时：带安装记录，删掉就再也回不来
    std::fs::create_dir_all(&dir).unwrap();
    write_node_exe(&dir, b"old-node");
    std::fs::write(
        state_path(&dir),
        serde_json::json!({ "version": "24.1.0", "sha256": "ab", "installed_at": 1 })
            .to_string(),
    )
    .unwrap();
    // 新运行时：解压结果（顶层就是包根目录）
    let staging = layout.node_runtime_dir().join("24.tmp-test");
    std::fs::create_dir_all(&staging).unwrap();
    write_node_exe(&staging, b"new-node");
    std::fs::write(
        state_path(&staging),
        serde_json::json!({ "version": "24.2.0", "sha256": "cd", "installed_at": 2 })
            .to_string(),
    )
    .unwrap();
    (layout, dir, prev, staging)
}

fn exe_contents(dir: &Path) -> Option<Vec<u8>> {
    std::fs::read(node_exe(dir)).ok()
}

#[test]
fn swap_replaces_old_runtime_and_drops_prev() {
    let (layout, dir, prev, staging) = swap_fixture("ok");
    swap_into_place(&staging, &dir, &prev, SwapFault::None).unwrap();

    assert_eq!(exe_contents(&dir).unwrap(), b"new-node");
    assert!(!prev.exists(), "成功安装后不应留下 .prev（每代一份 100 MB 级目录）");
    assert!(!staging.exists(), "解压目录已被整目录移走");
    assert_eq!(
        installed_state(&dir).map(|s| s.version),
        Some("24.2.0".to_string())
    );
    let _ = std::fs::remove_dir_all(&layout.root);
}

/// 旧目录已移到 `.prev`、新目录没就位：必须回到旧运行时，且旧版本记录还在。
#[test]
fn fault_after_backup_restores_old_runtime() {
    let (layout, dir, prev, staging) = swap_fixture("after-backup");
    let err = swap_into_place(&staging, &dir, &prev, SwapFault::AfterBackup).unwrap_err();
    assert!(err.contains("after-backup"), "{err}");

    assert_eq!(exe_contents(&dir).unwrap(), b"old-node", "旧运行时必须回来");
    assert!(!prev.exists(), "回滚后不应残留 .prev");
    assert_eq!(
        installed_state(&dir).map(|s| s.version),
        Some("24.1.0".to_string()),
        "安装记录必须还是旧版本（新版本从未生效）"
    );
    // 解析路径还能拿到可执行文件：用户不会被"运行时未安装"卡住
    assert!(resolve(&layout, "24").is_ok());
    let _ = std::fs::remove_dir_all(&layout.root);
}

/// 新目录已就位、记录还没写：必须回滚到旧运行时，不能留下"半新半旧"。
#[test]
fn fault_after_swap_restores_old_runtime() {
    let (layout, dir, prev, staging) = swap_fixture("after-swap");
    let err = swap_into_place(&staging, &dir, &prev, SwapFault::AfterSwap).unwrap_err();
    assert!(err.contains("after-swap"), "{err}");

    assert_eq!(exe_contents(&dir).unwrap(), b"old-node");
    assert!(!prev.exists());
    assert_eq!(
        installed_state(&dir).map(|s| s.version),
        Some("24.1.0".to_string())
    );
    let _ = std::fs::remove_dir_all(&layout.root);
}

/// 崩溃场景：进程死在两次 rename 之间，目标目录不在、`.prev` 还在。
/// 下次 `resolve` / `status` 必须自己接回来，而不是报"未安装"。
#[test]
fn interrupted_install_is_recovered_on_next_resolve() {
    std::env::remove_var(DEV_OVERRIDE_ENV);
    let (layout, dir, prev, _staging) = swap_fixture("recover");
    std::fs::rename(&dir, &prev).unwrap();
    assert!(!dir.exists(), "模拟崩溃后的现场");

    // status 是诊断界面读的那个函数，先验它
    let status = status(&layout, "24");
    assert!(status.installed, "应把 .prev 认成已安装: {status:?}");
    assert!(dir.is_dir());
    assert!(!prev.exists());
    assert!(resolve(&layout, "24").unwrap().is_file());
    let _ = std::fs::remove_dir_all(&layout.root);
}

/// 首次安装（没有旧目录）失败时不该创建 `.prev`，也不该谎报成功。
#[test]
fn fault_without_previous_install_leaves_nothing_behind() {
    let root = std::env::temp_dir().join(format!(
        "mclink-node-first-{}",
        crate::plugin::crypto::random_hex(6)
    ));
    std::fs::create_dir_all(&root).unwrap();
    let layout = RootLayout::new(root);
    let dir = node_dir(&layout, "24");
    let prev = prev_dir(&layout, "24");
    let staging = layout.node_runtime_dir().join("24.tmp-first");
    std::fs::create_dir_all(&staging).unwrap();

    let err = swap_into_place(&staging, &dir, &prev, SwapFault::AfterSwap).unwrap_err();
    assert!(err.contains("after-swap"), "{err}");
    assert!(!prev.exists(), "没有旧运行时就不该有 .prev");
    assert!(!dir.exists(), "没有旧运行时就没有可恢复的东西");
    let _ = std::fs::remove_dir_all(&layout.root);
}
