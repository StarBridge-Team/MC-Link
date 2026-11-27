mod bridge;
mod bootstrap;
mod build_channel;
mod commands;
mod core;
mod domain;
mod engine;
mod hmcl;
mod logging;
mod persist;
mod portable;
mod tuning;
mod state;
mod utils;
use hmcl::*;
use commands::*;
mod asset_server;
mod assets;
mod background;
mod cache;
mod community;
mod config;
mod datadir;
mod deep_link;
mod downloader;
mod effect;
mod legal;
mod m3;
/// 取色能力的只读探针，仅供 `examples/` 与调试使用。
///
/// # 为什么要有这个出口
///
/// 取色会对**用户真实的壁纸**解码（实测有 3840×2160 的 JPEG），而单元测试只能用手写的
/// 小规模 PNG。两者的栈占用完全不同 —— 曾经出现"测试全过、真机上主线程爆栈"的情况，
/// 因为测试线程的栈比主线程大。
/// 留一个能直接喂真实文件的入口，才复现得了这类与输入规模相关的问题。
pub mod seed_probe {
    /// 从本地图片提取 M3 种子色（`#rrggbb`）。
    pub fn extract_seed_from_file(path: &std::path::Path) -> Result<String, String> {
        crate::m3::extract::extract_seed_from_file(path)
    }

    /// 只做"解码 + 缩放"，不做取色。
    ///
    /// 用于把问题定位到具体某一步：如果它不崩而 `extract_seed_from_file` 崩，
    /// 那问题就在量化/打分，而不在解码或缩放。
    pub fn decode_and_resize_only(path: &std::path::Path) -> Result<String, String> {
        crate::m3::extract::decode_and_resize_only(path)
    }

    /// **在当前线程**直接取色（不切大栈线程）。
    ///
    /// 专门用于测量"需要多大栈"：调用方自己控制线程与 `stack_size`。
    /// 生产代码不应走这个入口。
    pub fn extract_seed_from_file_inline(path: &std::path::Path) -> Result<String, String> {
        crate::m3::extract::extract_seed_from_file_inline(path)
    }
}
mod mgr;
mod plugin;
mod runtime;
mod setting_meta;
mod setup;
mod tray;
mod window;
mod action;
mod update;
use m3::commands::*;

use datadir::resolve_data_dir;
use mgr::AppMgr;
use plugin::PluginManager;
use state::AppState;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_deep_link::DeepLinkExt;

/// 资源白名单补白失败时通知前端的事件名。
///
/// 资源加载降级不该让应用起不来，但必须**可诊断**：没有它，用户只看到一片空白的
/// 背景图，却不知道是"文件丢了"还是"白名单没加上"。
/// 载荷：`{ reason: string, directory: string }`。
pub(crate) const ASSET_SCOPE_ERROR_EVENT: &str = "mclink://app/asset-scope-error";

/// 更新落地失败时通知前端的事件名。
///
/// 载荷：`{ reason: string, target: string }`——`reason` 是人可读的中文原因。
pub(crate) const UPDATE_INSTALL_ERROR_EVENT: &str = "update-install-error";

/// 启动后延迟发事件：setup 阶段前端还没挂上监听，立即发会被丢掉。
///
/// 3 秒足够 webview 加载完并让前端注册监听；更稳的做法是前端另开一个查询命令。
fn emit_after_startup(app: &AppHandle, event: &str, payload: serde_json::Value) {
    let app = app.clone();
    let event = event.to_string();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(3));
        let _ = app.emit(&event, payload);
    });
}

/// 初始化插件子系统。
///
/// 同步部分（清单加载、内置插件注册、游戏画像）立即完成；需要网络的网关绑定
/// 交给后台任务，避免拖慢窗口启动。
fn init_plugin_subsystem(app: &tauri::App, data_dir: &std::path::Path) -> Result<(), String> {
    let manager = PluginManager::new(data_dir)?;
    manager.attach_app(app.handle().clone());
    app.manage(manager.clone());

    tauri::async_runtime::spawn(async move {
        if let Err(e) = manager.start().await {
            eprintln!("[插件] 网关启动失败，外部插件将不可用: {}", e);
        }
    });
    Ok(())
}

/// 重新执行所有打开动作（首页刷新按钮触发，用于重新扫描局域网游戏）。
#[tauri::command]
async fn run_open_actions(app: AppHandle) -> Result<(), String> {
    let mgr: Arc<crate::action::ActionManager> =
        app.state::<Arc<crate::action::ActionManager>>().inner().clone();
    mgr.run_open_actions(app).await;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let context = tauri::generate_context!();

    // 官方更新插件只有在配置了签名公钥时才有意义：它的签名校验不可关闭，
    // 没填 pubkey 就根本无法完成校验。因此没配就不注册，避免启动阶段报错，
    // 更新流程会自动回退到自研路径（见 update/plugin_updater.rs）。
    let updater_configured = update::plugin_configured(&context.config().plugins);
    // 记下来供"能否自动安装"与选资产使用：Linux/macOS 只有插件可用时才支持自更新
    update::plugin_record_configured(updater_configured);

    let mut builder = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_deep_link::init())
        // 单实例 + 深链热路径。
        //
        // # 为什么 `_args` 看起来没用却能工作
        //
        // 插件在**调用本回调之前**就已经把 argv 转交给了 deep-link 插件
        // （转发逻辑由 `deep-link` feature 开关，见 Cargo.toml 的说明）——
        // 也就是说 `mclink://` 的解析发生在这里之前，本回调只负责"把窗口叫到前面"。
        //
        // # 便携版注意事项
        //
        // 单实例的判定标识只由 `identifier`（`com.cugo.mc-link`）构成，**与 exe 路径无关**
        // （`windows.rs:65-67` 的 `{identifier}-sim`）。因此同一台机器上**任意两份便携版
        // 都互斥**：复制一份改个名放进另一个目录，后启动的那份会向先启动者发 WM_COPYDATA
        // 然后 `exit(0)`。这是刻意接受的取舍——联机核心会监听端口、持有房间状态，
        // 跑两份实例本身就是未定义行为。
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if !args.is_empty() {
                // 留痕：出问题时（"点了链接没反应"）这是唯一能看出"第二个实例确实起来了"的线索
                eprintln!("[单实例] 已有实例在运行，已转交参数: {:?}", args);
            }
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .manage(AppState)
        .setup(|app| {
            // 数据目录解析不出来就**启动失败**：旧实现回退到相对路径 `"."`，
            // 那是进程工作目录 —— 设置、插件密钥、会话令牌全落到那里，
            // 换个启动方式数据就"不见了"。环境坏了就让用户看到明确报错。
            let data_dir = resolve_data_dir(app)?;
            let _layout = crate::bootstrap::init_runtime(&data_dir)?;
            // 把实际数据目录加入 asset 协议白名单。
            //
            // `tauri.conf.json` 里只写了 `$APPDATA/**`，而**便携版的数据目录是 exe
            // 同目录**（见 `datadir.rs::resolve_data_dir`），不在 `$APPDATA` 之下 ——
            // 那样收窄 scope 会让便携版的背景图/字体/图标全部加载失败。
            //
            // 这里在运行时补上真实目录，既保住了静态配置的收窄（非便携环境只放行
            // 应用数据目录，不再是过去的 `**`），又让便携版照常工作。
            // 失败不阻断启动：只是资源加载可能降级，日志足够定位。
            //
            // 不写 `#[cfg(feature = "protocol-asset")]`：那是 **Tauri crate 自己的 feature**
            // （在 `Cargo.toml` 的 `tauri = { features = [...] }` 里开启），本 crate 的 cfg
            // 看不到它，写了只会得到 "unexpected cfg condition value" 告警。
            // 该方法本来就只在启用该 feature 时存在，而本项目始终启用。
            {
                use tauri::Manager;
                let scope = app.asset_protocol_scope();
                if let Err(e) = scope.allow_directory(&data_dir, true) {
                    // 不阻断启动：资源降级不该让应用起不来。
                    // 但必须**可诊断** —— 只写一行日志的话，用户看到的是"背景图/图标全没了"，
                    // 而便携版的数据目录恰好在 exe 同目录，最容易踩到这条。
                    let reason = format!(
                        "无法把数据目录加入资源白名单（{}）：{}。背景图、图标与字体可能加载失败",
                        data_dir.display(),
                        e
                    );
                    eprintln!("[资源] {}", reason);
                    emit_after_startup(
                        app.handle(),
                        ASSET_SCOPE_ERROR_EVENT,
                        serde_json::json!({
                            "reason": reason,
                            "directory": data_dir.to_string_lossy(),
                        }),
                    );
                }
            }

            // 清理上一次自动更新留下的旧 exe 备份与下载残留；此时旧进程必然已退出。
            //
            // 上一次落地失败时把原因告诉前端：否则用户只看到"应用退出后没更新，也没重启"。
            if let Some(failure) = update::cleanup_leftovers(&data_dir) {
                eprintln!("[更新] 上一次更新落地失败: {}", failure.reason);
                emit_after_startup(
                    app.handle(),
                    UPDATE_INSTALL_ERROR_EVENT,
                    serde_json::json!({
                        "reason": failure.reason,
                        "target": failure.target,
                    }),
                );
            }

            let mgr = Arc::new(AppMgr::new(data_dir.clone())?);
            app.manage(mgr.clone());

            // 离线账号：`Setting/account.yml` 的唯一读写方。
            app.manage(domain::account::AccountService::new(data_dir.clone()));

            // 在线账号（棱镜 Prism）：`account-auth.yml` 的唯一读写方，与离线身份互不影响。
            app.manage(domain::account::AuthService::new(data_dir.clone()));

            // 代理池：启动时刷新一次（命中当天缓存则不发请求）。
            // 失败不影响启动——没有远端列表时内置 3 个源照常可用。
            {
                let mgr = mgr.clone();
                tauri::async_runtime::spawn(async move {
                    domain::proxy::pool::refresh(mgr.data_dir(), mgr.http()).await;
                });
            }

            if let Err(e) = config::check::check_config_version(&data_dir) {
                eprintln!("[配置检查] {}", e);
            }

            // 托盘是**可选增强功能**，建不起来（Linux 缺 appindicator、精简发行版没有
            // D-Bus 会话）不该让整个应用启动失败。主窗口与联机功能都不依赖托盘。
            // 托盘面板的预建已经是同样的口径（只打日志、不阻断）。
            if let Err(e) = tray::setup_tray(app.handle()) {
                eprintln!("[托盘] 创建失败，托盘不可用（应用其余功能正常）: {}", e);
            }
            // 托盘面板预建常驻：右键时只 show/hide，不冷建 WebView。
            if let Err(e) = window::widget::ensure_tray_panel(app.handle()) {
                eprintln!("[托盘] 面板初始化失败（右键菜单将不可用）: {}", e);
            }

            // 主窗口只能被**隐藏**，不能被销毁。
            //
            // 托盘面板是常驻窗口，所以"最后一个窗口关闭 → 进程退出"不再成立：
            // 主窗口一旦被销毁，进程会活着但托盘左键找不到它——用户看到"应用还在，
            // 但怎么点都叫不出来"。CloseRequested 覆盖标题栏关闭键、Alt+F4、
            // 任务栏右键关闭，统一改成隐藏。
            // 贴靠布局覆盖层：记录每个窗口上报过的按钮矩形（用于去重）。
            // 真正的原生子窗口在第一次收到矩形时创建，见 `window::snap`。
            app.manage(Arc::new(window::snap::SnapTracker::default()));

            // 系统关了"最小化/最大化动画"时留一行日志：那种情况下最小化瞬间完成，
            // 很容易被误判成窗口实现有问题（详见 `window::animation` 的文档）。
            window::animation::log_system_animation_state();

            if let Some(main) = app.get_webview_window("main") {
                let window = main.clone();
                main.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        let _ = window.hide();
                    }
                });
            }
            if let Err(e) = init_plugin_subsystem(app, &data_dir) {
                eprintln!("[插件] 子系统初始化失败: {}", e);
            }

            // 房间编排门面：权威状态在 Rust，窗口只是视图。
            //
            // 插件子系统初始化失败时不登记 `RoomMgr`：此时任何房间命令都会因
            // "状态不存在"而报错，比让用户点下去看到一个假的空列表更诚实。
            if let Some(plugins) = app
                .try_state::<Arc<PluginManager>>()
                .map(|s| s.inner().clone())
            {
                let sink = bridge::events::TauriSink::new(app.handle().clone());
                let registry = domain::room::RoomRegistry::new(sink);
                app.manage(mgr::room::RoomMgr::new(registry, plugins));
            } else {
                eprintln!("[联机] 插件子系统不可用，房间功能将不可用");
            }

            // 应用打开时动作管理器：注册内置打开动作（扫描局域网游戏）并在启动后执行。
            let action_mgr = Arc::new(crate::action::ActionManager::new());
            crate::action::register_builtin_open_actions(&action_mgr);
            app.manage(action_mgr.clone());
            let am = action_mgr.clone();
            let apph = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                am.run_open_actions(apph).await;
            });
            // 用已保存的设置预应用窗口效果，避免启动瞬间先闪一下平台默认效果。
            //
            // 染色浓度与明暗必须一并传入：材质是"半透明纯色 + 染色层"，只传效果名会让
            // 带染色的用户先看到一帧默认材质，再被前端 `applyAll()` 纠正 —— 同一种闪烁。
            let pers = mgr.read().personalization().unwrap_or_default();
            let dark = match pers.theme_mode.as_str() {
                "dark" => true,
                // 跟随系统：这里读不到系统偏好，交给前端的 `syncWindowEffect` 兜底纠正；
                // 预应用只求"不闪"，取浅色即可（首帧本来也是浅色）。
                _ => false,
            };
            effect::setup_window_effects(app, &pers.transparent_effect, pers.effect_tint, dark);

            // 运行时可调参数（下载并发/超时、插件握手、网关并发）也按已保存的设置预应用，
            // 否则这些项要等用户再保存一次才生效。
            tuning::apply(&pers);

            // 登记 mclink:// 深链接。**是否登记由安装形态决定**（见 deep_link::should_register_scheme）：
            // 安装版由安装器/系统登记，程序再写一遍会在卸载或挪动安装目录后残留失效的协议项；
            // 便携版与 Linux 没有安装器可用，只能自己登记。
            //
            // 登记动作交给官方插件：它写的注册项是 `"<exe>" "%1"`，与插件自己解析命令行
            // 参数的约定一致。此前自写的实现写的是 `"<exe>" --deep-link "%1"`（两个参数），
            // 而插件只认"恰好一个 URL 参数"，便携版的深链接会被静默丢弃。
            if deep_link::should_register_scheme() {
                if let Err(e) = app.deep_link().register_all() {
                    eprintln!("[深链接] 协议登记失败: {}", e);
                }
            }

            let handle = app.handle().clone();
            app.deep_link().on_open_url(move |event| {
                deep_link::handle_deep_link(&handle, &event.urls());
            });

            #[cfg(desktop)]
            {
                use tauri_plugin_global_shortcut::{
                    Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState,
                };

                let chord_pressed = Arc::new(AtomicBool::new(false));
                let chord_handler = chord_pressed.clone();

                app.handle().plugin(
                    tauri_plugin_global_shortcut::Builder::new()
                        .with_handler(move |app_handle, shortcut, event| {
                            if event.state() == ShortcutState::Pressed {
                                if shortcut.matches(Modifiers::ALT, Code::KeyM) {
                                    chord_handler.store(true, Ordering::SeqCst);
                                    let reset = chord_handler.clone();
                                    std::thread::spawn(move || {
                                        std::thread::sleep(Duration::from_secs(1));
                                        reset.store(false, Ordering::SeqCst);
                                    });
                                }
                                if shortcut.matches(Modifiers::ALT, Code::KeyO) {
                                    if chord_handler.load(Ordering::SeqCst) {
                                        if let Some(window) = app_handle.get_webview_window("main")
                                        {
                                            let _ = window.show();
                                            let _ = window.set_focus();
                                        }
                                    }
                                }
                            }
                        })
                        .build(),
                )?;

                let alt_m = Shortcut::new(Some(Modifiers::ALT), Code::KeyM);
                let alt_o = Shortcut::new(Some(Modifiers::ALT), Code::KeyO);
                if let Err(e) = app.global_shortcut().register(alt_m) {
                    eprintln!("[热键] ALT+M 注册失败(可能已被其他程序占用): {}", e);
                }
                if let Err(e) = app.global_shortcut().register(alt_o) {
                    eprintln!("[热键] ALT+O 注册失败(可能已被其他程序占用): {}", e);
                }
            }

            Ok(())
        });

    if updater_configured {
        builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
    }

    let app = builder
        .invoke_handler(tauri::generate_handler![
            drag_window,
            resize_drag,
            exit_app,
            show_main_window,
            close_self_window,
            hide_self_window,
            resize_window,
            system_wallpaper_seed,
            system_accent_seed,
            get_region_info,
            get_ip_info,
            get_app_version,
            get_tauri_version,
            account_get,
            account_register,
            account_session_get, account_login, account_login_cancel, account_logout,
            get_setting,
            save_setting,
            get_personalization,
            save_personalization,
            get_default_effect,
            set_window_effect,
            set_window_dark_mode,
            get_background_files,
            get_background_file_url,
            fetch_remote_background,
            extract_background_seed,
            init_app,
            prepare_app,
            get_asset_url,
            read_asset_text,
            check_update_command,
            download_update_command,
            install_update_command,
            clear_update_cache_command,
            get_runtime_info_command,
            get_setup_state_command,
            complete_setup_command,
            update_setup_command,
            reset_setup_command,
            community_fetch_command,
            community_clear_cache_command,
            legal_fetch_command,
            accept_eula_command,
            set_first_game_command,
            game_recommend_command,
            get_setting_meta,
            get_setting_manifest,
            clear_setting_meta_cache_command,
            generate_m3_scheme,
            plugin_list,
            plugin_gateway,
            game_list,
            plugin_route_plan,
            plugin_set_enabled,
            plugin_set_grants,
            plugin_set_blocked,
            plugin_reload,
            plugin_runtime_status,
            plugin_runtime_install,
            plugin_install_file,
            plugin_uninstall,
            widget_mount,
            widget_action,
            widget_unmount,
            market_list,
            market_install,
            hmcl_list_themes,
            hmcl_theme_seed,
            room_prepare,
            room_start_host,
            room_join,
            room_leave,
            room_snapshot,
            room_refresh,
            room_list,
            room_window_open,
            room_window_focus,
            room_window_close,
            settings_window_open,
            snap_set_bounds,
            app_show_connect,
            connect_scan,
            connect_local_games,
            run_open_actions,
            write_clipboard_text,
        ])
        .build(context)
        .expect("error while building tauri application");

    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            if let Some(manager) = app_handle.try_state::<Arc<PluginManager>>() {
                manager.shutdown();
            }
        }
    });
}
