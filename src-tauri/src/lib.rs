mod capabilities;
mod config;
mod detect;
mod elevate;
mod exit_guard;
mod i18n;
mod mst;
mod logger;
mod office;
mod process;
mod profiles;
mod py_bridge;
mod safe;
mod secret;
mod session_probe;
mod tasks;
mod toolchain;
mod window_state;

use std::time::Duration;
use tauri::{
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager, RunEvent, WindowEvent,
};

/// 启动入口：
/// - `launched_by_autostart` 由 main.rs 检测 `--autostart` 参数后传入。
///   为 true 时窗口保持隐藏（tauri.conf.json visible: false），DSH 由
///   process::start_internal 在延迟 15 秒后静默拉起；用户点托盘图标恢复窗口。
///   为 false（用户手动双击）时 setup 中立即 show 主窗口，行为与旧版一致。
pub fn run(launched_by_autostart: bool) {
    // 启动期只判定一次：安全模式专用入口（`--safe` / `--safe-mode` / `DSH_SAFE_MODE=1`）下
    // 关闭整条窗口布局记忆，让窗口老老实实取 tauri.conf.json 的初始大小与位置。
    // 说明：安全模式本身是"停掉日常实例、用独立家目录重启安全实例"，但**桌面外壳不重启**
    // （同一个进程、同一个 main 窗口），所以点按钮进出时这里恒为 false —— 那条路径的
    // 窗口隔离由 window_state 的显式接管负责。这个开关是为「安全模式将来作为独立入口
    // 重新拉起本程序」预留的，接上后窗口记忆这边不用再改。
    let launch_safe = window_state::is_safe_mode_at_launch();
    tauri::Builder::default()
        // 单实例锁必须最先注册：第二次启动时聚焦已有窗口，而不是再启动一个 DSH
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            // 单例二次唤醒：隐藏的最小化窗口同样要 show + unminimize + set_focus
            show_main_window(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        // 官方开机自启插件：注册时传 `--autostart` 参数，启动时由 main.rs 检测
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .args(["--autostart"])
                .app_name("DSH Desktop")
                .build(),
        )
        // 窗口布局记忆（大小 / 位置 / 最大化）：官方 tauri-plugin-window-state。
        // 必须在窗口创建之前注册 —— 插件靠 on_window_ready 钩子做首次恢复。
        // 运行期进安全模式的隔离见 window_state.rs 的模块文档。
        .plugin(window_state::plugin(launch_safe))
        .manage(process::AppState::with_autostart(launched_by_autostart))
        // 安全模式状态（Child 句柄 / 激活标志 / 进入报告）：应用退出与窗口销毁时
        // 由 process::cleanup_sync → safe::cleanup_safe_sync 兜底清理，防孤儿进程占用 3081
        .manage(safe::SafeState::new())
        // 退出闸：活跃任务注册表（壳内长任务，对账式同步）+ 交互握手的应答通道
        .manage(tasks::TaskRegistry::new())
        .manage(exit_guard::ExitGuardState::new())
        .invoke_handler(tauri::generate_handler![
            process::get_config,
            process::save_config,
            // 首选项「npm 缓存位置」：同步进 npm 自己的 ~/.npmrc（最小行编辑）+ 读回实际生效值
            process::apply_npm_cache,
            process::npm_cache_info,
            // 用户环境变量 DSH_HOME 的**自动**同步（没有开关）：家目录非默认 → 写入、
            // 改回默认 → 按归属规则删值；只影响用户另外打开的终端（本程序启动 DSH 时
            // 显式注入、覆盖继承值），写/删 HKCU\Environment + 读回现值
            process::apply_dsh_home_env,
            process::dsh_home_env_info,
            // 「安装/卸载」弹窗 Python 块内的 DeepSeek OCR 付费开关（第五步-b）：
            // 读 HKCU\Environment 的 DSH_DEEPSEEK_OCR + 凭据文件 key 存在性（只判存在）；
            // 写/删该值 + WM_SETTINGCHANGE 广播 —— 桥接由插件 spawn、重启 DSH 后才看到新值。
            process::deepseek_ocr_info,
            process::deepseek_ocr_set,
            // 首选项「npm 全局目录」：读状态（零风险）+ 点按钮把它加进用户 PATH。
            // 用户自己配了 prefix 的机器上，终端里 `dsh` 能不能直接敲就看这个。
            process::npm_path_status,
            process::apply_npm_path,
            // 首选项「包源 registry 对齐」：读是零风险的（info 自动刷），写要用户点按钮
            process::registry_align_info,
            process::registry_align_apply,
            process::registry_restore,
            process::get_status,
            process::start_dsh,
            process::stop_dsh,
            process::restart_dsh,
            // Profile：托盘与设置页共用的两条命令（切换 / 列表）
            profiles::switch_profile,
            profiles::list_profiles,
            // P4：新建与归档（归档只改名，绝不硬删）
            profiles::create_profile,
            profiles::archive_profile,
            // 设置页「打开目录」与托盘共用；托盘路径把错误转成日志
            profiles::open_profiles_dir,
            // P5：桌面能力（新建时预装 / 设置页给已有 profile 补装）
            capabilities::list_desktop_capabilities,
            capabilities::install_capabilities,
            process::connect_existing,
            process::set_dsh_webview_visible,
            // 工具栏模式（固定显示 / 自动隐藏）：收起状态由前端上报，光标探测兜底
            // 「鼠标回到窗口顶部」这件事（收起时触发条被原生子 webview 盖住）
            process::set_toolbar_hidden,
            process::probe_toolbar_hotzone,
            process::set_toolbar_mode,
            process::refresh_dsh_page,
            process::check_versions,
            process::update_dsh,
            process::detect_npm_package,
            process::pick_exec_path,
            process::pick_folder,
            // 首选项「自选背景音乐」：挑音频文件（过滤器只列 WebView2 能解码的格式），
            // 以及把**已保存的那一个**文件读出来回传给前端在内存里播放
            // （刻意不走 assetProtocol —— 它是关着的，见 pick_music_file 的注释）
            process::pick_music_file,
            process::read_startup_music,
            process::is_autostart_enabled,
            process::set_autostart,
            process::was_launched_by_autostart,
            // 工具命令
            process::check_port,
            // 桌面端自身版本号（首选项顶部的版本行；右上角那个「版本」是 DSH 的）
            process::desktop_version,
            process::open_log_dir,
            process::open_in_browser,
            process::detect_environment,
            // 首次运行引导安装
            process::setup_install_node,
            process::setup_install_dsh,
            // 向导「缺少 pnpm」一步：`npm install -g pnpm`（Node 自动安装成功后也会自动补装）
            process::setup_install_pnpm,
            // 首选项最底部「卸载 DSH」：npm 删包 + 收尾（npm 不会回收的空 scope 目录、
            // 我们写进 ~/.npmrc 的 prefix=）+ 事后追问是否顺带卸载 pnpm
            process::uninstall_dsh,
            process::uninstall_pnpm,
            // 权限不足时的补救：弹一次正规 UAC，把那几个删不掉的 pnpm 文件提权删掉
            process::uninstall_pnpm_elevated,
            // 首选项「Python 环境」块：只读状态 + 基本安装 + 数据分析扩展包
            process::python_status,
            process::setup_install_python,
            process::setup_install_python_extra,
            // 卸载：两颗按钮装好了就变成「卸载…」，走同一套任务管道
            process::setup_uninstall_python,
            process::setup_uninstall_python_extra,
            // Python 能力桥接：只读查状态（释放 + 注册由「进入 DSH 时自动激活」承担，
            // 刻意不提供手动部署命令 —— 它与自动激活完全重叠，多一颗按钮只会
            // 让人误以为「装完还得再点一下」）
            py_bridge::bridge_status,
            // OnlyOffice 能力桥接（P3）：状态探测 + 一键安装/卸载/清扫。
            // 释放与注册同样由「进入 DSH 时自动激活」承担（office::activate_pending）。
            office::office_status,
            office::setup_install_office,
            office::setup_uninstall_office,
            office::setup_office_cleanup,
            // 记忆，技能与工具（dsh-tool-search + dsh-memory2skill）：一颗按钮一次装两个包。
            // 与 Python 桥接不同，这里**必须**提供安装/卸载命令 —— 它装的是两个从未
            // 装过的可选插件，没有任何前置动作能触发；但同样不提供「重新部署」：
            // 注册失败由 mst::activate_pending 在下次进入 DSH 时重试（见 mst.rs 头注）。
            mst::mst_status,
            mst::mst_install,
            mst::mst_uninstall,
            process::finish_setup,
            process::set_language,
            // 首次运行向导的「Node 版本过低」告警：保留旧版本并继续（只写 node_min_ack 一个键）
            process::remember_node_min_version_notice,
            // 安全模式：独立纯净家目录（%USERPROFILE%\.dsh-safe，端口 3081）
            safe::enter_safe_mode,
            safe::exit_safe_mode,
            safe::get_safe_status,
            // 退出闸：弹窗拉取任务列表、按钮回传选择、启动时读上次的事故记录
            exit_guard::get_active_tasks,
            exit_guard::exit_decision,
            exit_guard::get_last_session_killed,
            // 工具链模块（toolchain/）：七项工具状态（node/pnpm/dsh/python 受管 +
            // rust/msvc/webview2 探测）；安装/卸载命令随受管实现一并接入
            toolchain::toolchain_status,
            toolchain::toolchain_open_guide,
            toolchain::toolchain_install,
            toolchain::toolchain_uninstall,
            toolchain::toolchain_prune,
            // 显式把 DSH 切换到受管副本（只有用户点按钮才改 cfg.dsh_path，
            // 装完不自动改写 —— 不抢用户已有的配置）
            toolchain::toolchain_use_managed,
        ])
        .setup(move |app| {
            // ---- 0. 按用户配置初始化界面语言与外观（后续所有 launcher 日志/托盘菜单文案跟随语言） ----
            let initial_cfg = config::load(app.handle());
            i18n::set_lang(&initial_cfg.language);
            // 原生标题栏深浅与外观设置对齐（页面内部的 data-theme 由 main.js 应用）
            apply_window_theme(app.handle(), &initial_cfg.appearance);

            // ---- 1. 主窗口只在手动启动（非开机自启）时立即显示并聚焦。
            //        关闭拦截统一放在下方 Builder::on_window_event 中处理（hide 而非销毁）。 ----
            if let Some(main) = app.get_webview_window("main") {
                // 缓存主窗口句柄：内嵌 webview 创建后按 label 查找会失效（见 AppState 注释），
                // 热区探测 / 托盘恢复 / 安全模式改标题全指望这份缓存。
                app.state::<process::AppState>().set_main_window(main.clone());
                if !launched_by_autostart {
                    let _ = main.show();
                    let _ = main.set_focus();
                }
                // 预填主窗口尺寸缓存：几何同步的真值来源（见 process::AppState 字段注释）。
                // 必须在首次内嵌 add_child 之前做 —— 之后 get_webview_window("main") 会读不到。
                // 即便这里失败也无妨：第一次 Resized 会用事件自带的窗口句柄补上。
                if let (Ok(scale), Ok(size)) = (main.scale_factor(), main.inner_size()) {
                    let logical: tauri::LogicalSize<f64> = size.to_logical(scale);
                    app.state::<process::AppState>().set_main_window_logical(
                        logical.width,
                        logical.height,
                    );
                }
            }

            // ---- 2. 构建托盘菜单（文案随界面语言；Profile 子菜单现读磁盘） ----
            let tray_menu = build_tray_menu(app.handle())?;

            // ---- 3. 创建托盘图标（使用打包进二进制的默认窗口图标，已是替换后的鲸鱼图标） ----
            // with_id("main")：rebuild_tray 靠 tray_by_id("main") 找回托盘图标。
            // 默认 id 拿不到 —— 菜单重建会静默失败（菜单一直是旧的）。
            let _tray = TrayIconBuilder::with_id("main")
                .icon(app.default_window_icon().unwrap().clone())
                .tooltip("DSH Desktop")
                .menu(&tray_menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|tray, event| {
                    let app_handle = tray.app_handle();
                    match event.id().as_ref() {
                        "show_window" => {
                            show_main_window(app_handle);
                        }
                        "toggle_autostart" => {
                            use tauri_plugin_autostart::ManagerExt;
                            let mgr = app_handle.autolaunch();
                            let currently = mgr.is_enabled().unwrap_or(false);
                            let result = if currently {
                                mgr.disable()
                            } else {
                                mgr.enable()
                            };
                            match result {
                                Err(e) => {
                                    let line = i18n::fmt("log_tray_autostart_fail", &[&e.to_string()]);
                                    process::log_launcher(app_handle, &line);
                                }
                                Ok(()) => {
                                    let new_state = !currently;
                                    let line = i18n::fmt(
                                        "log_tray_autostart_state",
                                        &[&i18n::t(if new_state { "word_on" } else { "word_off" })],
                                    );
                                    process::log_launcher(app_handle, &line);
                                    // 重建托盘菜单：勾选状态从系统真实注册状态重读，
                                    // 比维护一个可能过期的勾选可靠。
                                    rebuild_tray(app_handle);
                                    // 通知前端同步设置开关
                                    let _ = app_handle.emit(
                                        "autostart-changed",
                                        process::LogEvent {
                                            stream: "launcher".to_string(),
                                            line: if new_state {
                                                "on".to_string()
                                            } else {
                                                "off".to_string()
                                            },
                                        },
                                    );
                                }
                            }
                        }
                        "quit_app" => {
                            // 托盘退出同样过退出闸：有长任务在跑时先问人（交互线程会把
                            // 隐藏的主窗口唤回来再弹窗），无任务时行为与旧版一致。
                            exit_guard::request_exit(app_handle, exit_guard::ExitSource::Tray);
                        }
                        // 「启动 / 停止 DSH」：与工具栏原来的按钮同一套后端命令。
                        // 失败只记日志 + 提示，不 panic —— 托盘菜单点错了不该让程序出事。
                        "start_dsh" => {
                            let a = app_handle.clone();
                            tauri::async_runtime::spawn(async move {
                                if let Err(e) = process::start_dsh(a.clone()).await {
                                    process::log_launcher(&a, &format!("[tray] 启动 DSH 失败：{e}"));
                                }
                            });
                        }
                        "stop_dsh" => {
                            let a = app_handle.clone();
                            tauri::async_runtime::spawn(async move {
                                if let Err(e) = process::stop_dsh(a.clone()).await {
                                    process::log_launcher(&a, &format!("[tray] 停止 DSH 失败：{e}"));
                                }
                            });
                        }
                        // 新建 Profile：窗口可能藏在托盘，先唤回，再让前端开设置页 + 新建框。
                        // 两个 DOM 操作都在渲染端，后端只负责把「用户要新建」这个意图送过去。
                        "profile_new" => {
                            let a = app_handle.clone();
                            tauri::async_runtime::spawn(async move {
                                show_main_window(&a);
                                let _ = a.emit("profile-create-prompt", ());
                            });
                        }
                        "profile_open_dir" => {
                            let a = app_handle.clone();
                            tauri::async_runtime::spawn(async move {
                                if let Err(e) = profiles::open_profiles_dir(a.clone()) {
                                    // 托盘路径保持「失败只记日志、不弹窗」的老纪律
                                    process::log_launcher(
                                        &a,
                                        &format!("[tray] 打开 Profile 目录失败：{e}"),
                                    );
                                }
                            });
                        }
                        // Profile 子菜单：菜单项 id 形如 "profile:<name>"。
                        // 托盘回调跑在主线程，任何等待都不能在这里做 —— 一律 spawn。
                        id if profiles::parse_menu_id(id).is_some() => {
                            let name = profiles::parse_menu_id(id).unwrap_or_default().to_string();
                            let a = app_handle.clone();
                            tauri::async_runtime::spawn(async move {
                                if let Err(e) =
                                    profiles::switch_profile(a.clone(), name, None).await
                                {
                                    // 与现有托盘分支同一风格：失败只记日志，绝不 panic
                                    process::log_launcher(&a, &format!("[tray] 切换 Profile 失败：{e}"));
                                    // 但不能只有日志：托盘操作时窗口可能藏在托盘，用户什么都看不到。
                                    // 先唤回窗口，再让前端弹 toast（toast 现在会临时让出内嵌页）。
                                    show_main_window(&a);
                                    let _ = a.emit("profile-switch-failed", e);
                                }
                            });
                        }
                        _ => {}
                    }
                })
                .on_tray_icon_event(|tray, event| {
                    // 左键单击/双击 → 直接显示主窗口（show_menu_on_left_click = false）
                    match event {
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } => {
                            show_main_window(tray.app_handle());
                        }
                        TrayIconEvent::DoubleClick { .. } => {
                            show_main_window(tray.app_handle());
                        }
                        _ => {}
                    }
                })
                .build(app)?;

            Ok(())
        })
        .on_window_event(|window, event| match event {
            // 拦截主窗口关闭：按设置页「点击窗口 X 时」决定隐藏到托盘或退出程序
            WindowEvent::CloseRequested { api, .. } if window.label() == "main" => {
                let quit_on_close = {
                    let app = window.app_handle();
                    config::load(app).close_action.trim().eq_ignore_ascii_case("quit")
                };
                if quit_on_close {
                    // 先拦下再走退出闸：无任务时 perform_exit 里的 app.exit(0) 会销毁窗口，
                    // 与旧行为等价；有任务时窗口必须活着渲染弹窗。
                    // 这个回调在主线程上，所以这里只做 prevent_close + CAS + spawn，
                    // 任何等待都发生在 exit_guard 的 helper 线程里。
                    api.prevent_close();
                    exit_guard::request_exit(window.app_handle(), exit_guard::ExitSource::Close);
                } else {
                    api.prevent_close();
                    // 直接用事件中的窗口句柄隐藏，避免窗口查找失败导致点 X 无反应
                    let _ = window.hide();
                }
            }
            // 窗口尺寸变化时同步内嵌 DSH Webview 的大小（工具栏 43.2px 之下填满）。
            // 先刷新尺寸缓存：用**事件自带的窗口句柄**读，不查 get_webview_window —
            // 内嵌 webview 创建后那个查找会读不到，而缓存才是几何真值来源
            // （v1.3.2 日志实证：resize 全部退回 1024x640 兜底 → 页面缩小跳左上）。
            WindowEvent::Resized(size) if window.label() == "main" => {
                if let Ok(scale) = window.scale_factor() {
                    let logical: tauri::LogicalSize<f64> = size.to_logical(scale);
                    window
                        .app_handle()
                        .state::<process::AppState>()
                        .set_main_window_logical(logical.width, logical.height);
                }
                process::sync_dsh_webview_size(window.app_handle());
            }
            // 跨显示器拖放导致的 DPI 缩放变化：Windows 不保证一定伴随 Resized，
            // 逻辑尺寸可能因此变化，同样用事件自带的句柄刷新缓存再同步。
            // 注意：WindowEvent 是 non-exhaustive enum，结构体变体模式必须带 `..`（E0638）
            WindowEvent::ScaleFactorChanged {
                scale_factor,
                new_inner_size,
                ..
            } if window.label() == "main" => {
                let logical: tauri::LogicalSize<f64> = new_inner_size.to_logical(*scale_factor);
                window
                    .app_handle()
                    .state::<process::AppState>()
                    .set_main_window_logical(logical.width, logical.height);
                process::sync_dsh_webview_size(window.app_handle());
            }
            // 真正销毁时清理 DSH 进程（CloseRequested 已被拦截转 hide，正常路径不会到这里）
            WindowEvent::Destroyed if window.label() == "main" => {
                process::cleanup_sync(window.app_handle());
            }
            _ => {}
        })
        .build(tauri::generate_context!())
        .expect("failed to build tauri application")
        .run(|app, event| {
            match event {
                // 退出兜底（ExitRequested 早于 Exit 且窗口尚在）：本次会话进过安全模式时，
                // 把日常布局写回窗口并落盘，别让安全模式的窗口尺寸留在 .window-state.json 里。
                // 之所以放在 ExitRequested 而不是 Exit：Exit 阶段窗口可能已被销毁，
                // 那时 get_webview_window 返回 None，兜底会静默失效。
                RunEvent::ExitRequested { .. } => {
                    window_state::persist_before_exit(app);
                    process::cleanup_sync(app);
                }
                // 退出兜底清理：无论正常退出还是异常退出路径，都尝试结束 DSH 进程树
                RunEvent::Exit => {
                    // 系统关机 / 未经 perform_exit 的退出路径（tao 收 WM_ENDSESSION → 同步
                    // 派发 LoopDestroyed → 这里）：文件不存在才补写一条 system 记录。
                    // perform_exit 已经写过（正常退出也写空列表）时是 no-op。
                    // 必须排在 cleanup_sync 之前：那一步之后进程随时可能没了。
                    exit_guard::persist_exit_state_fallback(app);
                    process::cleanup_sync(app);
                }
                _ => {}
            }
        });
}

/// 托盘菜单（每次重建都从配置与磁盘现读，不缓存任何句柄）。
///
/// 为什么要重建而不是改文案：Profile 子菜单的内容取决于磁盘上的 profiles 目录，
/// 句柄方案在菜单结构变化时整个失效；而重建的成本是毫秒级。
fn build_tray_menu(app: &tauri::AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{
        CheckMenuItemBuilder, MenuBuilder, MenuItemBuilder, SubmenuBuilder,
    };
    let cfg = config::load(app);
    let active = config::active_profile(&cfg.profile);
    let autostart_on = {
        use tauri_plugin_autostart::ManagerExt;
        app.autolaunch().is_enabled().unwrap_or(false)
    };
    let profiles_dir = config::validate_home_dir(&cfg.dsh_home_dir)
        .map(|h| std::path::PathBuf::from(h).join("profiles"))
        .unwrap_or_default();

    let show = MenuItemBuilder::new(i18n::t("tray_show")).id("show_window").build(app)?;
    let start = MenuItemBuilder::new(i18n::t("tray_start_dsh")).id("start_dsh").build(app)?;
    let stop = MenuItemBuilder::new(i18n::t("tray_stop_dsh")).id("stop_dsh").build(app)?;
    let auto = CheckMenuItemBuilder::new(i18n::t("tray_autostart"))
        .id("toggle_autostart")
        .checked(autostart_on)
        .build(app)?;
    let quit = MenuItemBuilder::new(i18n::t("tray_quit")).id("quit_app").build(app)?;

    // Profile 子菜单：列出本机 profile，当前项打勾，无 Web 界面的置灰
    // （点了必然 wait_ready 超时 —— 一个 profile 只能有一个 app，见 is_web_capable）。
    let mut sub = SubmenuBuilder::new(app, i18n::t("tray_profile"));
    for p in profiles::list(&profiles_dir) {
        let label = if p.has_web_app {
            p.name.clone()
        } else {
            format!("{}{}", p.name, i18n::t("tray_profile_no_web"))
        };
        let item = CheckMenuItemBuilder::new(label)
            .id(profiles::menu_id_for(&p.name))
            .checked(p.name == active)
            .enabled(p.has_web_app)
            .build(app)?;
        sub = sub.item(&item);
    }
    // 新建走前端模态框（要填名字），所以这里只发事件、不直接调命令
    let new_item = MenuItemBuilder::new(i18n::t("tray_profile_new"))
        .id("profile_new")
        .build(app)?;
    let open_dir = MenuItemBuilder::new(i18n::t("tray_profile_open_dir"))
        .id("profile_open_dir")
        .build(app)?;
    let submenu = sub.separator().item(&new_item).item(&open_dir).build()?;

    MenuBuilder::new(app)
        .item(&show)
        .separator()
        .item(&submenu)
        .separator()
        .item(&start)
        .item(&stop)
        .separator()
        .item(&auto)
        .separator()
        .item(&quit)
        .build()
}

/// 重建托盘菜单（切语言、切自启、切 profile 后都要调）。
///
/// `set_menu` 与菜单项构造内部都会自己投递到主线程，所以这里再包一层是安全的
/// （`run_on_main_thread` 在主线程上是内联执行，不会死锁）。
pub fn rebuild_tray(app: &tauri::AppHandle) {
    let app = app.clone();
    let _ = app.clone().run_on_main_thread(move || {
        if let Ok(menu) = build_tray_menu(&app) {
            if let Some(tray) = app.tray_by_id("main") {
                let _ = tray.set_menu(Some(menu));
            }
        }
    });
}

/// 把外观设置映射到原生窗口主题（标题栏深浅）。
/// light/dark 强制对应主题；system → None 表示跟随操作系统。
/// 这会影响窗口内所有 webview 的 prefers-color-scheme，但内嵌 DSH 页面自身的
/// 深浅由 DSH 配置的 ui-theme.preference 决定（cordis.patch.yml；已在 process::save_config 同步），
/// 两者取值一致，不会打架。
fn theme_for(appearance: &str) -> Option<tauri::Theme> {
    match config::normalize_appearance(appearance) {
        "light" => Some(tauri::Theme::Light),
        "dark" => Some(tauri::Theme::Dark),
        _ => None, // system：交还给操作系统决定
    }
}

/// 应用外观到主窗口的原生标题栏（启动时与保存设置时各调用一次）。
pub fn apply_window_theme(app: &tauri::AppHandle, appearance: &str) {
    let theme = theme_for(appearance);
    let app = app.clone();
    // 窗口操作需主线程（与 show_main_window 同理）
    let _ = app.clone().run_on_main_thread(move || {
        // 走缓存句柄：保存外观设置往往发生在内嵌 webview 创建之后，按 label 查找会返回 None
        if let Some(main) = process::main_window_handle(&app) {
            let _ = main.set_theme(theme);
        }
    });
}

/// pub(crate)：退出闸的托盘路径需要先把隐藏的主窗口唤回来，否则弹窗开在一个看不见的窗口里
pub(crate) fn show_main_window(app: &tauri::AppHandle) {
    // 关键：托盘菜单/图标事件回调运行在后台线程，必须切回主线程才能操作窗口，
    // 否则 show()/set_focus() 会静默失败，表现为“点了托盘无法打开窗口”。
    let app = app.clone();
    // 克隆一份作为 run_on_main_thread 的接收者，闭包内移动的是另一份
    let _ = app.clone().run_on_main_thread(move || {
        // 走缓存句柄：托盘点击往往发生在内嵌 webview 创建之后，按 label 查找会返回 None
        if let Some(w) = process::main_window_handle(&app) {
            let _ = w.show();
            let _ = w.unminimize();
            let _ = w.set_focus();

            // Windows WebView2 在 hide() 后再 show() 偶尔白屏/假死：
            // 用宽度 +1/-1 的微小 resize 强制触发 WebView 重绘。
            if let Ok(size) = w.inner_size() {
                let _ = w.set_size(tauri::PhysicalSize::new(size.width + 1, size.height));
                std::thread::sleep(Duration::from_millis(10));
                let _ = w.set_size(size);
            }
            // 尺寸抖动后再次确认焦点（Windows 焦点抢占需要最后再执行一次）
            let _ = w.set_focus();
        } else if let Some(win) = app.get_window("main") {
            // 兜底：webview window 查找失败时直接操作原生窗口
            let _ = win.show();
            let _ = win.unminimize();
            let _ = win.set_focus();
        }
    });
}